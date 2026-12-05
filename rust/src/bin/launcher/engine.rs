use super::{
    game::{check_cancelled, supported_game, JoinGame, LocalGame},
    profile::{lock_session, session_dir, Mode, Preferences, MOD_VERSION},
};
use fai::core::{
    config::{DEEPSEEK_API_URL, DEEPSEEK_DEFAULT_MODEL},
    utils::atomic_write_text,
    Error, FactorioBridge, RconSettings, Result,
};
use serde_json::{json, Value};
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const AGENT_READY: &str = "FAI_AGENT_READY";

#[cfg(test)]
#[path = "smoke.rs"]
mod tests;

pub(super) struct Request {
    pub preferences: Preferences,
    pub home: PathBuf,
    pub bundle: PathBuf,
    pub key: String,
    pub remote_password: String,
}

pub(super) enum Event {
    Progress(String),
    Folder(PathBuf),
    Running {
        message: String,
        join: Option<JoinGame>,
    },
    ServerOnly(String),
    Finished {
        message: String,
        failed: bool,
    },
}

pub(super) struct Worker {
    pub cancel: Arc<AtomicBool>,
    pub events: Receiver<Event>,
}

impl Worker {
    pub fn launch(request: Request) -> Result<Self> {
        let agent_path = std::env::current_exe()?.with_file_name("fai-agent.exe");
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        thread::Builder::new()
            .name("fai-launcher".into())
            .spawn(move || {
                let finished = match supervise(request, &signal, &tx, &agent_path, DEEPSEEK_API_URL)
                {
                    Ok(()) => Event::Finished {
                        message: "已停止。".into(),
                        failed: false,
                    },
                    Err(_) if signal.load(Ordering::Acquire) => Event::Finished {
                        message: "已取消啟動。".into(),
                        failed: false,
                    },
                    Err(error) => Event::Finished {
                        message: error.to_string(),
                        failed: true,
                    },
                };
                let _ = tx.send(finished);
            })?;
        Ok(Self { cancel, events })
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn verify_deepseek(api_base: &str, key: &str) -> Result<()> {
    if key.is_empty() || key.len() > 512 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Error::Value("請填寫 DeepSeek API Key".into()));
    }
    let client = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .redirects(0)
        .build();
    let response = client
        .get(&format!("{api_base}/models"))
        .set("Authorization", &format!("Bearer {key}"))
        .call();
    match response {
        Ok(response) if response.status() == 200 => {
            let models: Value =
                serde_json::from_reader(response.into_reader().take(2 * 1024 * 1024))
                    .map_err(|_| Error::Command("DeepSeek 回傳的模型清單無法讀取".into()))?;
            if models["data"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["id"] == DEEPSEEK_DEFAULT_MODEL))
            {
                Ok(())
            } else {
                Err(Error::Command(format!(
                    "此 DeepSeek 帳號無法使用 {DEEPSEEK_DEFAULT_MODEL}"
                )))
            }
        }
        Err(ureq::Error::Status(401 | 403, _)) => Err(Error::Command(
            "DeepSeek 拒絕 API Key，請檢查密鑰或帳號權限。".into(),
        )),
        Err(ureq::Error::Status(code, _)) => {
            Err(Error::Command(format!("DeepSeek 回傳 HTTP {code}")))
        }
        Ok(response) => Err(Error::Command(format!(
            "DeepSeek 回傳 HTTP {}",
            response.status()
        ))),
        Err(ureq::Error::Transport(_)) => Err(Error::Command(
            "無法連線到 DeepSeek，請檢查此主機的網路。".into(),
        )),
    }
}

fn notify(events: &Sender<Event>, text: &str) {
    let _ = events.send(Event::Progress(text.into()));
}

fn supervise(
    mut request: Request,
    cancel: &AtomicBool,
    events: &Sender<Event>,
    agent_path: &Path,
    api_base: &str,
) -> Result<()> {
    if !agent_path.is_file() {
        return Err(Error::Io(
            "找不到同一目錄下的 fai-agent.exe，請完整解壓縮 ZIP".into(),
        ));
    }
    notify(events, "正在驗證 DeepSeek API Key…");
    verify_deepseek(api_base, &request.key)?;
    check_cancelled(cancel)?;
    let password =
        (!request.remote_password.is_empty()).then_some(request.remote_password.as_str());
    request
        .preferences
        .save(&request.home, &request.key, password)?;

    let mut local = if request.preferences.mode == Mode::Local {
        Some(LocalGame::start(
            &request.preferences,
            &request.home,
            &request.bundle,
            cancel,
            |stage| notify(events, stage),
        )?)
    } else {
        None
    };
    let (_remote_lock, directory, rcon) = if let Some(game) = &local {
        (None, game.directory.clone(), game.rcon.clone())
    } else {
        let prefs = &request.preferences;
        let directory = session_dir(
            &request.home,
            Mode::Remote,
            &[
                &prefs.remote_host,
                &prefs.remote_port.to_string(),
                &prefs.remote_save,
            ],
        );
        let lock = lock_session(&directory)?;
        let rcon = RconSettings {
            host: prefs.remote_host.clone(),
            port: prefs.remote_port,
            password: request.remote_password,
            ..Default::default()
        };
        (Some(lock), directory, rcon)
    };
    let _ = events.send(Event::Folder(directory.clone()));
    let startup = (|| {
        notify(events, "正在確認 RCON 和 Factorio AI Bridge 0.2.7…");
        await_bridge(local.as_mut(), &rcon, cancel)?;
        notify(events, "正在啟動 DeepSeek Agent…");
        let mut agent = Agent::spawn(
            agent_path,
            &directory,
            &request.bundle,
            &rcon,
            &request.key,
            api_base,
        )?;
        if let Err(error) = agent.await_ready(cancel) {
            agent.stop();
            return Err(error);
        }
        Ok(agent)
    })();
    let mut agent = match startup {
        Ok(agent) => agent,
        Err(error) => {
            if let Some(game) = &mut local {
                game.abort_startup();
            }
            return Err(error);
        }
    };
    let (message, join) = match &local {
        Some(game) => (
            format!(
                "Factorio 與 Agent 已就緒。遊戲連線埠 {}。加入後輸入 @ai 加指令。",
                game.join.port
            ),
            Some(game.join.clone()),
        ),
        None => (
            format!(
                "Agent 已連到 {}:{}。在遊戲聊天輸入 @ai 加指令。",
                rcon.host, rcon.port
            ),
            None,
        ),
    };
    let _ = events.send(Event::Running { message, join });

    let mut agent_alive = true;
    loop {
        if cancel.load(Ordering::Acquire) {
            notify(events, "正在停止 Agent，等待本機伺服器儲存並關閉…");
            if agent_alive {
                agent.stop();
                agent_alive = false;
            }
            if let Some(game) = &mut local {
                if let Err(error) = game.stop() {
                    cancel.store(false, Ordering::Release);
                    let _ = events.send(Event::ServerOnly(error.to_string()));
                    continue;
                }
            }
            return Ok(());
        }
        if let Some(game) = &mut local {
            if let Some(status) = game.process.try_wait()? {
                if agent_alive {
                    agent.stop();
                }
                return Err(Error::Command(format!(
                    "Factorio 伺服器已退出（{status}）。可從 {} 檢查記錄。",
                    game.directory.display()
                )));
            }
        }
        if agent_alive {
            if let Some(status) = agent.process.try_wait()? {
                let error = format!("Agent 已退出（{status}）。請查看 agent.log。");
                if local.is_none() {
                    return Err(Error::Command(error));
                }
                agent_alive = false;
                let _ = events.send(Event::ServerOnly(format!("{error} 本機遊戲仍在運行。")));
            }
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn await_bridge(
    mut game: Option<&mut LocalGame>,
    rcon: &RconSettings,
    stop: &AtomicBool,
) -> Result<()> {
    let local = game.is_some();
    let deadline = Instant::now() + Duration::from_secs(if local { 90 } else { 3 });
    let probe = FactorioBridge::new(RconSettings {
        connect_timeout_s: if local { 1.0 } else { 3.0 },
        timeout_s: if local { 2.0 } else { 4.0 },
        empty_retries: 0,
        ..rcon.clone()
    });
    loop {
        check_cancelled(stop)?;
        if let Some(game) = game.as_mut() {
            if let Some(status) = game.process.try_wait()? {
                return Err(Error::Command(format!(
                    "Factorio 啟動後退出（{status}）。請查看 {}。",
                    game.directory.join("factorio.log").display()
                )));
            }
        }
        match probe.connect() {
            Ok(()) => {
                let result = probe.ping().map_err(|_| {
                    Error::Command(format!(
                        "RCON 已連線，但遊戲內找不到 AI Bridge。請確認已啟用 Mod {MOD_VERSION}。"
                    ))
                })?;
                let version = result["mod"].as_str().unwrap_or("未知");
                if version != MOD_VERSION || result["protocol"] != 1 {
                    return Err(Error::Command(format!(
                        "伺服器 Mod 版本是 {version}，需要 AI Bridge {MOD_VERSION}。"
                    )));
                }
                if !result["base"].as_str().is_some_and(supported_game) {
                    return Err(Error::Command("此啟動器需要 Factorio 2.1".into()));
                }
                return Ok(());
            }
            Err(Error::RconAuth(_)) => return Err(Error::Command("伺服器拒絕 RCON 密碼。".into())),
            Err(_) if !local || Instant::now() >= deadline => {
                return Err(Error::Timeout(format!(
                    "連不上 RCON {}:{}。請檢查伺服器是否啟動和連線埠是否正確。",
                    rcon.host, rcon.port
                )))
            }
            Err(_) => thread::sleep(Duration::from_millis(350)),
        }
    }
}

struct Agent {
    process: Child,
    ready: Receiver<()>,
}

impl Agent {
    fn spawn(
        binary: &Path,
        directory: &Path,
        bundle: &Path,
        rcon: &RconSettings,
        key: &str,
        api_base: &str,
    ) -> Result<Self> {
        let config = directory.join("agent.toml");
        let ledger = directory.join("ledger").join("base_state.json");
        let options = toml::to_string_pretty(&json!({
            "state_file":ledger,
            "surface":"nauvis",
            "rcon":{"host":rcon.host,"port":rcon.port},
            "agent":{
                "provider":"openai",
                "base_url":api_base,
                "model":DEEPSEEK_DEFAULT_MODEL,
                "chat_only":true
            }
        }))
        .map_err(|err| Error::Value(format!("無法產生 Agent 設定：{err}")))?;
        atomic_write_text(&config, &options)?;
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .open(directory.join("agent.log"))?;
        let mut command = Command::new(binary);
        for (name, _) in std::env::vars_os().filter(|(name, _)| {
            name.to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("FAI_")
        }) {
            command.env_remove(name);
        }
        let home = bundle
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| Error::Io("找不到程式目錄".into()))?;
        let mut process = command
            .arg("--config")
            .arg(config)
            .arg("--managed")
            .env("FAI_HOME", home)
            .env("FAI_RCON_PASSWORD", &rcon.password)
            .env("FAI_LLM_API_KEY", key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log.try_clone()?))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| Error::Io(format!("無法啟動 Agent：{e}")))?;
        let stdout = process.stdout.take().expect("stdout configured as pipe");
        let (tx, ready) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            let mut log = log;
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let _ = log.write_all(&line);
                    }
                }
                if line
                    .strip_suffix(b"\n")
                    .and_then(|row| row.strip_suffix(b"\r").or(Some(row)))
                    == Some(AGENT_READY.as_bytes())
                {
                    let _ = tx.try_send(());
                }
            }
        });
        Ok(Self { process, ready })
    }

    fn await_ready(&mut self, stop: &AtomicBool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            check_cancelled(stop)?;
            if let Some(status) = self.process.try_wait()? {
                return Err(Error::Command(format!(
                    "Agent 無法啟動（{status}），請查看 agent.log。"
                )));
            }
            if self.ready.recv_timeout(Duration::from_millis(250)).is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(
                    "等待 Agent 確認連線逾時，請查看 agent.log。".into(),
                ));
            }
        }
    }

    fn stop(&mut self) {
        drop(self.process.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < deadline {
            if self.process.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
