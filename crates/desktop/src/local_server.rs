//! 이 컴퓨터의 서버.
//! 앱 묶음에 서버가 함께 들어 있으면, 앱을 열 때 띄우고 앱을 닫을 때 끈다. 사용자는 앱만 열면 된다.
//! 서버를 따로 띄워 둔 경우(여럿이 붙는 서버)에는 그것을 그대로 쓰고, 끄지도 않는다.

use std::{
    fs::OpenOptions,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use feedev_core::SetupStatus;

/// 앱이 띄운 서버와, 그 서버에 준 처음 설정용 표
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
static SETUP_TOKEN: Mutex<Option<String>> = Mutex::new(None);

fn port() -> u16 {
    std::env::var("FEEDEV_LOCAL_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(4320)
}

/// 이 컴퓨터의 서버 주소
pub fn url() -> String {
    format!("http://127.0.0.1:{}", port())
}

/// 앱이 쓰는 폴더: 로그인 화면이 기억하는 것, 이 컴퓨터의 서버가 쓰는 자료
pub fn app_dir() -> PathBuf {
    std::env::var_os("FEEDEV_APP_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("FEEDEV"))
}

struct Bundled {
    server: PathBuf,
    shell: PathBuf,
}

/// 앱 묶음 안의 서버와 브라우저용 검토 화면. 묶지 않고 돌릴 때(개발 중)는 없다
fn bundled() -> Option<Bundled> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let server = std::env::var_os("FEEDEV_SERVER_BIN").map(PathBuf::from).unwrap_or_else(|| dir.join(if cfg!(windows) { "feedev-server.exe" } else { "feedev-server" }));
    let shell = std::env::var_os("FEEDEV_SHELL_DIR").map(PathBuf::from).or_else(|| Some(dir.parent()?.join("Resources").join("app")))?;
    (server.is_file() && shell.join("index.html").is_file()).then_some(Bundled { server, shell })
}

enum Probe {
    Feedev(SetupStatus),
    Nothing,
    /// 그 주소에 다른 프로그램이 떠 있다
    Other,
}

fn probe(url: &str) -> Probe {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_millis(600)).timeout(Duration::from_secs(3)).redirects(0).build();
    match agent.get(&format!("{url}/api/setup")).call() {
        Ok(res) => match res.into_json::<SetupStatus>() {
            Ok(status) if status.service == "feedev" => Probe::Feedev(status),
            _ => Probe::Other,
        },
        Err(ureq::Error::Transport(err)) if err.kind() == ureq::ErrorKind::ConnectionFailed => Probe::Nothing,
        Err(_) => Probe::Other,
    }
}

pub struct Ready {
    pub status: SetupStatus,
    /// 처음 설정을 할 수 있는 표. 이 앱이 띄운 서버일 때만 있다
    pub setup_token: Option<String>,
    /// 이번에 이 앱이 띄웠는지(이미 떠 있던 것을 쓰는 것이 아닌지)
    pub started: bool,
}

fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "난수를 얻지 못했습니다".to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// 서버가 뜨다가 멈췄을 때 기록에서 까닭을 찾는다
fn failure_reason(log: &std::path::Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let reason = text.lines().rev().find_map(|line| line.trim().strip_prefix("Error: ")).or_else(|| text.lines().rev().find(|l| !l.trim().is_empty())).unwrap_or("");
    if reason.is_empty() { "까닭을 알 수 없습니다".into() } else { reason.chars().take(300).collect() }
}

/// 이 컴퓨터의 서버를 쓸 수 있게 한다. 이미 떠 있으면 그대로 쓰고, 없으면 묶음에 든 서버를 띄운다.
/// 묶음에 서버가 없고 떠 있는 것도 없으면 `None` 이다(서버를 직접 띄우거나 다른 서버 주소를 적어야 한다).
pub fn ensure() -> Result<Option<Ready>, String> {
    let url = url();
    let known_token = || SETUP_TOKEN.lock().unwrap().clone();
    match probe(&url) {
        Probe::Feedev(status) => return Ok(Some(Ready { setup_token: known_token().filter(|_| status.can_setup), status, started: false })),
        Probe::Other => return Err(format!("{}번 포트를 다른 프로그램이 쓰고 있어 이 컴퓨터의 서버를 띄우지 못했습니다. 그 프로그램을 끄고 다시 시도하십시오", port())),
        Probe::Nothing => {}
    }
    let Some(bundle) = bundled() else { return Ok(None) };
    let dir = app_dir();
    let data = dir.join("server");
    std::fs::create_dir_all(&data).map_err(|_| format!("앱이 쓰는 폴더를 만들지 못했습니다: {}", data.display()))?;
    let log_path = dir.join("server.log");
    let log = OpenOptions::new().create(true).write(true).truncate(true).open(&log_path).map_err(|_| "서버 기록 파일을 만들지 못했습니다".to_string())?;
    let log_err = log.try_clone().map_err(|_| "서버 기록 파일을 만들지 못했습니다".to_string())?;
    let token = new_token()?;
    // Finder에서 연 앱은 PATH 가 짧다. 서버가 git 을 찾을 수 있게 흔한 자리를 덧붙인다
    let path = format!("{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin", std::env::var("PATH").unwrap_or_default());
    let child = Command::new(&bundle.server)
        .arg("serve")
        .args(["--bind", &format!("127.0.0.1:{}", port())])
        .arg("--shell-dir")
        .arg(&bundle.shell)
        .arg("--data-dir")
        .arg(&data)
        .args(["--create-db", "--exit-with-parent"])
        .env("FEEDEV_SETUP_TOKEN", &token)
        .env("DATABASE_URL", std::env::var("FEEDEV_DATABASE_URL").unwrap_or_else(|_| "postgres://localhost/feedev".into()))
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log_err)
        .spawn()
        .map_err(|_| "앱에 든 서버를 띄우지 못했습니다".to_string())?;
    *CHILD.lock().unwrap() = Some(child);
    *SETUP_TOKEN.lock().unwrap() = Some(token);

    // 처음에는 DB를 만들고 구조를 맞추느라 조금 걸린다
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if let Probe::Feedev(status) = probe(&url) {
            return Ok(Some(Ready { setup_token: known_token().filter(|_| status.can_setup), status, started: true }));
        }
        let exited = CHILD.lock().unwrap().as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))));
        if exited {
            *CHILD.lock().unwrap() = None;
            return Err(format!("이 컴퓨터의 서버가 뜨지 못했습니다: {}", failure_reason(&log_path)));
        }
        if Instant::now() > deadline {
            stop();
            return Err(format!("이 컴퓨터의 서버가 시간 안에 뜨지 않았습니다. 기록: {}", log_path.display()));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 앱이 띄운 서버를 끈다. 앱을 닫을 때 부른다. 따로 띄워 둔 서버는 건드리지 않는다
pub fn stop() {
    if let Some(mut child) = CHILD.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}
