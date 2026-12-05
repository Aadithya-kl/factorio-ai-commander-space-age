use super::*;
use std::{
    fs,
    net::{TcpListener, TcpStream, UdpSocket},
};

const TEST_KEY: &str = "launcher-test-token";

#[test]
#[ignore = "requires an installed Windows Factorio 2.1 and a compiled fai-agent.exe"]
fn windows_launcher_starts_and_attaches_without_paid_api() {
    let exe = PathBuf::from(std::env::var_os("FAI_LAUNCHER_SMOKE_AGENT").unwrap());
    let mut prefs = Preferences::default();
    prefs.factorio = std::env::var("FAI_LAUNCHER_SMOKE_FACTORIO").unwrap();
    prefs.remember = true;
    prefs.game_port = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    prefs.local_rcon_port = listener.local_addr().unwrap().port();
    drop(listener);
    let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mod/factorio_ai_bridge");
    let home =
        std::env::temp_dir().join(format!("fai-launcher-smoke-{:016x}", rand::random::<u64>()));
    eprintln!("Windows test data: {}", home.display());

    let mock = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_base = format!("http://{}", mock.local_addr().unwrap());
    let fake_api = thread::spawn(move || {
        for _ in 0..2 {
            mock_models(mock.accept().unwrap().0);
        }
    });
    let request = |preferences, remote_password: String| Request {
        preferences,
        home: home.clone(),
        bundle: bundle.clone(),
        key: TEST_KEY.into(),
        remote_password,
    };
    let (local, directory, join) = launch(request(prefs.clone(), String::new()), &exe, &api_base);
    local.stop();
    let join = join.expect("opening a local game should be available");
    let mod_info =
        fs::read_to_string(join.mods.join(fai::core::rcon::MOD_NAME).join("info.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&mod_info).unwrap()["version"],
        MOD_VERSION
    );
    assert!(TcpStream::connect(("127.0.0.1", prefs.local_rcon_port)).is_err());
    let original = directory.join("game/saves/world.zip");
    let snapshot = fs::read(&original).expect("local server saved its new world");
    assert!(snapshot.starts_with(b"PK"));
    assert!(fs::read_to_string(directory.join("agent.log"))
        .unwrap()
        .contains(AGENT_READY));

    prefs.save = original.to_string_lossy().into_owned();
    let mut game =
        LocalGame::start(&prefs, &home, &bundle, &AtomicBool::new(false), |_| {}).unwrap();
    let rcon = game.rcon.clone();
    let admins = super::super::game::local_admins(Path::new(&prefs.factorio));
    let outcome = || {
        await_bridge(Some(&mut game), &rcon, &AtomicBool::new(false)).unwrap();
        let mut console =
            fai::core::rcon::RconConnection::new(&rcon.host, rcon.port, &rcon.password, 2.0, 3.0);
        console.connect().unwrap();
        // `/admins` only lists players already in the save, so ask the server
        // whether each local account is on the admin list it was started with.
        for name in &admins {
            let reply = console.execute(&format!("/promote {name}")).unwrap();
            let reply = String::from_utf8_lossy(&reply);
            eprintln!("admin check {name}: {}", reply.trim());
            assert!(reply.contains("already in the admin list"), "{name} is not a server admin");
        }
        prefs.mode = Mode::Remote;
        prefs.remote_host = rcon.host.clone();
        prefs.remote_port = rcon.port;
        let (remote, folder, join) = launch(request(prefs, rcon.password.clone()), &exe, &api_base);
        remote.stop();
        assert!(join.is_none());
        assert!(fs::read_to_string(folder.join("agent.log"))
            .unwrap()
            .contains(AGENT_READY));
        assert!(FactorioBridge::new(rcon.clone()).ping().is_ok());
        assert!(game.process.try_wait().unwrap().is_none());
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(outcome));
    let world = game.directory.join("game/saves/world.zip");
    let before = fs::metadata(&world).unwrap().modified().unwrap();
    game.abort_startup();
    drop(game);
    let after = fs::metadata(&world).unwrap().modified().unwrap();
    eprintln!("world.zip rewritten on stop: {}", after > before);
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
    assert!(
        fs::read(original).unwrap() == snapshot,
        "source save changed"
    );
    let stored = Preferences::load(&home).unwrap().credentials().unwrap();
    assert!(stored.0 == TEST_KEY && stored.1 == rcon.password);
    for config in [home.join("launcher.json"), directory.join("agent.toml")] {
        let text = fs::read_to_string(config).unwrap();
        assert!(!text.contains(TEST_KEY) && !text.contains(&rcon.password));
    }
    fake_api.join().unwrap();
    fs::remove_dir_all(home).unwrap();
}

fn mock_models(mut stream: TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let mut request = BufReader::new(&mut stream);
    let mut line = String::new();
    request.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "GET /models HTTP/1.1");
    let mut authorized = false;
    loop {
        line.clear();
        request.read_line(&mut line).unwrap();
        if line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim() == format!("Bearer {TEST_KEY}");
            }
        }
    }
    assert!(authorized, "API key was not sent to the local mock");
    let body = json!({"data":[{"id":DEEPSEEK_DEFAULT_MODEL}]}).to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

struct RunningTest {
    cancel: Arc<AtomicBool>,
    worker: thread::JoinHandle<Result<()>>,
}

impl RunningTest {
    fn stop(self) {
        self.cancel.store(true, Ordering::Release);
        self.worker.join().unwrap().unwrap();
    }
}

fn launch(
    request: Request,
    exe: &Path,
    api_base: &str,
) -> (RunningTest, PathBuf, Option<JoinGame>) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = {
        let stop = cancel.clone();
        let exe = exe.to_owned();
        let api_base = api_base.to_owned();
        thread::spawn(move || supervise(request, &stop, &tx, &exe, &api_base))
    };
    let mut directory = None;
    loop {
        match rx.recv_timeout(Duration::from_secs(190)) {
            Ok(Event::Folder(path)) => directory = Some(path),
            Ok(Event::Progress(stage)) => eprintln!("{stage}"),
            Ok(Event::Running { join, .. }) => {
                return (RunningTest { cancel, worker }, directory.unwrap(), join);
            }
            Ok(_) => continue,
            Err(error) => {
                cancel.store(true, Ordering::Release);
                panic!(
                    "launcher never became ready: {error}, {:?}",
                    worker.join().unwrap()
                );
            }
        }
    }
}
