use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::time::Duration;

fn exchange(stream: TcpStream, response: &Value) -> Value {
    stream
        .set_read_timeout(Some(Duration::from_secs(12)))
        .unwrap();
    let mut connection = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert!(connection.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        assert!(
            !lower.starts_with("authorization:"),
            "custom assistant received Authorization"
        );
        if let Some(n) = lower.strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    connection.read_exact(&mut body).unwrap();
    let reply = response.to_string();
    write!(connection.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.len(), reply).unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn native_agent_invokes_tools_and_does_not_forward_other_provider_keys() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let scratch = std::env::temp_dir().join(format!("fai-agent-test-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let config = scratch.join("standalone.toml");
    let transcript = scratch.join("transcript.jsonl");
    std::fs::write(&config, "state_file = 'base_state.json'\n").unwrap();
    let budget = scratch.join("budget.toml");
    std::fs::write(
        &budget,
        "state_file = 'base_state.json'\n[agent]\nmax_session_tokens = 3\n",
    )
    .unwrap();
    let service = std::thread::spawn(move || {
        for i in 0..3 {
            let tool = json!({"role":"assistant","content":null,"reasoning_content":"test fixture","tool_calls":[{"id":"mine","type":"function",
                "function":{"name":"calc_ratio","arguments":"{\"product\":\"iron-gear-wheel\",\"rate\":1}"}}]});
            let message = if i == 1 {
                json!({"role":"assistant","content":"ratio ok"})
            } else {
                tool
            };
            let body = exchange(
                listener.accept().unwrap().0,
                &json!({"choices":[{"message":message}],"usage":{"total_tokens":5}}),
            );
            if i == 1 {
                let messages = body["messages"].as_array().unwrap();
                let last = messages.last().unwrap();
                assert_eq!(messages[messages.len() - 2]["reasoning_content"], "test fixture");
                let result: Value =
                    serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                assert_eq!(last["tool_call_id"], "mine");
                assert!(result["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry[0] == "iron-gear-wheel"));
            }
        }
    });
    let run = |cfg: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_fai-agent"))
            .arg("--config")
            .arg(cfg)
            .args([
                "--provider",
                "openai",
                "--base-url",
                &url,
                "--once",
                "Calculate",
            ])
            .env_remove("FAI_LLM_API_KEY")
            .env("FAI_STATE_FILE", scratch.join("base_state.json"))
            .env("FAI_AGENT_TRANSCRIPT", &transcript)
            .env("FAI_RCON_PORT", "1")
            .env("FAI_RCON_HOST", "127.0.0.1")
            .env("OPENAI_API_KEY", "fake-openaikey")
            .env("DEEPSEEK_API_KEY", "fake-otherkey")
            .output()
            .unwrap()
    };
    let out = run(&config);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("ratio ok"));
    let recorded: Vec<Value> = std::fs::read_to_string(&transcript).unwrap().lines()
        .map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(recorded.iter().map(|event| event["kind"].as_str().unwrap()).collect::<Vec<_>>(),
        ["prompt", "llm", "tool", "llm", "reply"]);
    assert_eq!(recorded.last().unwrap()["usage"]["total_tokens"], 10);
    assert!(recorded.iter().all(|event| event["turn"] == 1 && event["ts_unix_ms"].as_u64().unwrap() > 0));
    let out = run(&budget);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("token 用量上限"));
    service.join().unwrap();
    std::fs::remove_dir_all(scratch).unwrap();
}
