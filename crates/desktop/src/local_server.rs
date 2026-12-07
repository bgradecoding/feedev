//! 이 컴퓨터의 서버.
//! 앱 묶음에 서버가 함께 들어 있으면, 앱을 열 때 띄우고 앱을 닫을 때 끈다. 사용자는 앱만 열면 된다.
//! 서버를 따로 띄워 둔 경우(여럿이 붙는 서버)에는 그것을 그대로 쓰고, 끄지도 않는다.

use std::{
    fs::OpenOptions,
    net::{TcpStream, ToSocketAddrs},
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

/// 서버의 글에 나오는 환경 변수 이름을 앱이 읽는 이름으로 바꾼다(앱에서는 DB 주소를 `FEEDEV_DATABASE_URL`로 정한다)
fn app_env_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while let Some(at) = rest.find("DATABASE_URL") {
        out.push_str(&rest[..at]);
        if !out.ends_with("FEEDEV_") {
            out.push_str("FEEDEV_");
        }
        out.push_str("DATABASE_URL");
        rest = &rest[at + "DATABASE_URL".len()..];
    }
    out.push_str(rest);
    out
}

/// 서버가 뜨다가 멈췄을 때 기록에서 까닭을 찾는다
fn failure_reason(log: &std::path::Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let reason = text.lines().rev().find_map(|line| line.trim().strip_prefix("Error: ")).or_else(|| text.lines().rev().find(|l| !l.trim().is_empty())).unwrap_or("");
    if reason.is_empty() { "까닭을 알 수 없습니다".into() } else { app_env_names(&reason.chars().take(300).collect::<String>()) }
}

/// 이 컴퓨터의 서버가 쓸 DB 주소. 서버에는 `DATABASE_URL`로 넘긴다
fn database_url() -> String {
    std::env::var("FEEDEV_DATABASE_URL").unwrap_or_else(|_| "postgres://localhost/feedev".into())
}

/// DB 주소에서 붙을 곳을 꺼낸다(서버가 쓰는 규칙과 같게: 호스트를 비우면 흔한 소켓 폴더, 없으면 localhost)
#[derive(Debug, PartialEq)]
enum PgTarget {
    Tcp(String, u16),
    Socket(PathBuf),
    /// 읽지 못한 주소. 미리 막지 않고 서버가 직접 붙어 보게 한다
    Unknown,
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pg_target(url: &str) -> PgTarget {
    let Some(rest) = url.trim().strip_prefix("postgres://").or_else(|| url.trim().strip_prefix("postgresql://")) else { return PgTarget::Unknown };
    let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
    let authority = main.split('/').next().unwrap_or("");
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (mut host, mut port) = if let Some(inner) = hostport.strip_prefix('[') {
        let Some((h, after)) = inner.split_once(']') else { return PgTarget::Unknown };
        (h.to_string(), after.strip_prefix(':').map(|p| p.parse::<u16>().ok()))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.parse::<u16>().ok())),
            None => (hostport.to_string(), None),
        }
    };
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("host", v)) => host = v.to_string(),
            Some(("port", v)) => port = Some(v.parse::<u16>().ok()),
            _ => {}
        }
    }
    let port = match port {
        Some(Some(p)) => p,
        Some(None) => return PgTarget::Unknown,
        None => std::env::var("PGPORT").ok().and_then(|p| p.parse().ok()).unwrap_or(5432),
    };
    let host = decode(&host);
    if host.starts_with('/') {
        return PgTarget::Socket(PathBuf::from(host).join(format!(".s.PGSQL.{port}")));
    }
    if host.is_empty() {
        for dir in ["/var/run/postgresql", "/private/tmp", "/tmp"] {
            let socket = PathBuf::from(dir).join(format!(".s.PGSQL.{port}"));
            if socket.exists() {
                return PgTarget::Socket(socket);
            }
        }
        return PgTarget::Tcp("localhost".into(), port);
    }
    PgTarget::Tcp(host, port)
}

/// PostgreSQL이 그 주소에서 받는지 1초 안에 본다. 꺼져 있으면 서버를 띄우고 40초를 기다리지 않는다
fn postgres_listening(target: &PgTarget) -> bool {
    match target {
        PgTarget::Tcp(host, port) => (host.as_str(), *port).to_socket_addrs().map(|addrs| addrs.into_iter().any(|addr| TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok())).unwrap_or(false),
        #[cfg(unix)]
        PgTarget::Socket(path) => std::os::unix::net::UnixStream::connect(path).is_ok(),
        #[cfg(not(unix))]
        PgTarget::Socket(_) => true,
        PgTarget::Unknown => true,
    }
}

/// PostgreSQL이 꺼져 있을 때 할 일. 주소의 계정과 비밀번호는 보이지 않는다
fn postgres_down_message(target: &PgTarget) -> String {
    let place = match target {
        PgTarget::Tcp(host, port) => format!("{host}:{port}"),
        PgTarget::Socket(path) => path.display().to_string(),
        PgTarget::Unknown => "DB 주소".into(),
    };
    let custom = std::env::var_os("FEEDEV_DATABASE_URL").is_some();
    format!(
        "PostgreSQL이 꺼져 있습니다({place}에 붙지 못했습니다). 터미널에서 brew services start postgresql@14 를 실행한 뒤 [다시 시도]를 누르십시오. {}",
        if custom { "DB 주소는 FEEDEV_DATABASE_URL 환경 변수에 적은 것을 씁니다." } else { "다른 DB를 쓰려면 FEEDEV_DATABASE_URL 환경 변수로 주소를 정하십시오." }
    )
}

/// 앱 묶음에 서버가 들어 있는지(이 컴퓨터에서 시작할 수 있는지)
pub fn has_bundle() -> bool {
    bundled().is_some()
}

/// 이 컴퓨터에 이미 떠 있는 FEEDEV 서버만 찾는다. 서버를 띄우지 않으므로 DB도 만들지 않는다
pub fn running() -> Result<Option<Ready>, String> {
    let known_token = || SETUP_TOKEN.lock().unwrap().clone();
    match probe(&url()) {
        Probe::Feedev(status) => Ok(Some(Ready { setup_token: known_token().filter(|_| status.can_setup), status, started: false })),
        Probe::Other => Err(format!("{}번 포트를 다른 프로그램이 쓰고 있어 이 컴퓨터의 서버를 띄우지 못했습니다. 그 프로그램을 끄고 다시 시도하십시오", port())),
        Probe::Nothing => Ok(None),
    }
}

/// 이 컴퓨터의 서버를 쓸 수 있게 한다. 이미 떠 있으면 그대로 쓰고, 없으면 묶음에 든 서버를 띄운다(DB가 없으면 서버가 만든다).
/// 묶음에 서버가 없고 떠 있는 것도 없으면 `None` 이다(서버를 직접 띄우거나 다른 서버 주소를 적어야 한다).
pub fn ensure() -> Result<Option<Ready>, String> {
    let url = url();
    let known_token = || SETUP_TOKEN.lock().unwrap().clone();
    if let Some(ready) = running()? {
        return Ok(Some(ready));
    }
    let Some(bundle) = bundled() else { return Ok(None) };
    let database_url = database_url();
    let target = pg_target(&database_url);
    if !postgres_listening(&target) {
        return Err(postgres_down_message(&target));
    }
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
        .env("DATABASE_URL", &database_url)
        // 설계 폴더를 비운 채 만든 프로젝트는 앱 폴더 안에 새 설계 작업 폴더를 만들어 바로 시작한다
        .env("FEEDEV_AUTO_PROJECT_FOLDERS", "1")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_where_postgres_should_listen() {
        assert_eq!(pg_target("postgres://localhost/feedev"), PgTarget::Tcp("localhost".into(), 5432));
        assert_eq!(pg_target("postgresql://me:s%40cret@db.example.com:6543/feedev?sslmode=require"), PgTarget::Tcp("db.example.com".into(), 6543));
        assert_eq!(pg_target("postgres://[::1]:5433/feedev"), PgTarget::Tcp("::1".into(), 5433));
        assert_eq!(pg_target("postgres://localhost/feedev?host=%2Fvar%2Frun%2Fpg&port=5444"), PgTarget::Socket(PathBuf::from("/var/run/pg/.s.PGSQL.5444")));
        assert_eq!(pg_target("postgres://localhost:abc/feedev"), PgTarget::Unknown);
        assert_eq!(pg_target("mysql://localhost/feedev"), PgTarget::Unknown);
    }

    /// 아무도 받지 않는 포트: 이 시험이 쥔 연결의 이쪽 포트다. 연결을 쥐고 있는 동안에는 다른 프로그램이 빈 포트로 받아 가지 못하고,
    /// 그 포트에서 받는 것도 없다(포트를 잡았다 놓으면 그 사이에 다른 시험이나 서버가 잡을 수 있어 시험이 흔들렸다)
    fn port_nobody_listens_on() -> (std::net::TcpListener, TcpStream, u16) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let port = held.local_addr().unwrap().port();
        (listener, held, port)
    }

    #[test]
    fn notices_a_stopped_postgres_quickly() {
        let (listener, _held, port) = port_nobody_listens_on();
        let started = Instant::now();
        assert!(!postgres_listening(&PgTarget::Tcp("127.0.0.1".into(), port)));
        assert!(started.elapsed() < Duration::from_secs(3), "꺼진 것을 알아채는 데 너무 오래 걸렸습니다");
        assert!(postgres_listening(&PgTarget::Tcp("127.0.0.1".into(), listener.local_addr().unwrap().port())));
        // 읽지 못한 주소는 막지 않는다(서버가 직접 붙어 본다)
        assert!(postgres_listening(&PgTarget::Unknown));
    }

    #[test]
    fn says_what_to_do_when_postgres_is_down() {
        let text = postgres_down_message(&PgTarget::Tcp("127.0.0.1".into(), 5432));
        assert!(text.contains("127.0.0.1:5432"));
        assert!(text.contains("brew services start postgresql@14"));
        assert!(text.contains("[다시 시도]"));
        assert!(text.contains("FEEDEV_DATABASE_URL"));
    }

    #[test]
    fn server_messages_use_the_app_setting_name() {
        assert_eq!(app_env_names("DB에 붙지 못했습니다. PostgreSQL 이 떠 있는지, DATABASE_URL 이 맞는지 확인하십시오"), "DB에 붙지 못했습니다. PostgreSQL 이 떠 있는지, FEEDEV_DATABASE_URL 이 맞는지 확인하십시오");
        assert_eq!(app_env_names("FEEDEV_DATABASE_URL 과 DATABASE_URL"), "FEEDEV_DATABASE_URL 과 FEEDEV_DATABASE_URL");
        assert_eq!(app_env_names("다른 까닭"), "다른 까닭");
    }
}
