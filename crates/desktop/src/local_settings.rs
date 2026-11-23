//! 이 컴퓨터의 연결 설정: LLM 연결과 코드 에이전트.
//! 서버에 올리지 않는다. 이 컴퓨터에서 도는 모델과 이 컴퓨터에 설치된 에이전트는 이 컴퓨터에서만 뜻이 있기 때문이다.
//!
//! API 키는 설정 파일에 적지 않고 운영체제의 키 보관소(macOS 키체인, Windows 자격 증명 관리자, Linux Secret Service)에 둔다.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use feedev_core::llm::Connection;
use serde::{Deserialize, Serialize};

use crate::local_server::app_dir;

/// 에이전트 하나에 대해 이 컴퓨터에서 정한 것
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentSettings {
    /// 실행 파일의 자리. 비어 있으면 알아서 찾는다
    pub path: String,
    /// 모델 이름. 비어 있으면 에이전트의 기본 모델
    pub model: String,
    /// 덧붙일 명령 인자
    pub extra_args: String,
    /// 이 에이전트를 돌릴 LLM 연결. 비어 있으면 에이전트 자신의 로그인을 쓴다
    pub llm: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalSettings {
    pub llm: Vec<Connection>,
    pub default_llm: String,
    pub agents: BTreeMap<String, AgentSettings>,
    pub default_agent: String,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에 둔 설계 작업 폴더(Git 저장소 프로젝트·원격 서버용)
    pub workspaces: BTreeMap<String, String>,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에 둔 개발 코드(`code`) 저장소 폴더
    pub code_workspaces: BTreeMap<String, String>,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에 둔 기존 코드(`as-is`) 폴더
    pub as_is_workspaces: BTreeMap<String, String>,
}

impl LocalSettings {
    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.llm.iter().find(|c| c.id == id)
    }
    pub fn agent(&self, id: &str) -> AgentSettings {
        self.agents.get(id).cloned().unwrap_or_default()
    }
    pub fn workspace_key(server: &str, slug: &str) -> String {
        format!("{}|{slug}", server.trim_end_matches('/'))
    }
    pub fn workspace_for(&self, server: &str, slug: &str) -> Option<PathBuf> {
        self.workspaces.get(&Self::workspace_key(server, slug)).map(|p| p.trim()).filter(|p| !p.is_empty()).map(PathBuf::from)
    }
    pub fn set_workspace(&mut self, server: &str, slug: &str, path: Option<String>) {
        let key = Self::workspace_key(server, slug);
        match path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
            Some(p) => {
                self.workspaces.insert(key, p);
            }
            None => {
                self.workspaces.remove(&key);
            }
        }
    }
    pub fn code_workspace_for(&self, server: &str, slug: &str) -> Option<PathBuf> {
        self.code_workspaces.get(&Self::workspace_key(server, slug)).map(|p| p.trim()).filter(|p| !p.is_empty()).map(PathBuf::from)
    }
    pub fn set_code_workspace(&mut self, server: &str, slug: &str, path: Option<String>) {
        let key = Self::workspace_key(server, slug);
        match path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
            Some(p) => {
                self.code_workspaces.insert(key, p);
            }
            None => {
                self.code_workspaces.remove(&key);
            }
        }
    }
    pub fn as_is_workspace_for(&self, server: &str, slug: &str) -> Option<PathBuf> {
        self.as_is_workspaces.get(&Self::workspace_key(server, slug)).map(|p| p.trim()).filter(|p| !p.is_empty()).map(PathBuf::from)
    }
    pub fn set_as_is_workspace(&mut self, server: &str, slug: &str, path: Option<String>) {
        let key = Self::workspace_key(server, slug);
        match path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) {
            Some(p) => {
                self.as_is_workspaces.insert(key, p);
            }
            None => {
                self.as_is_workspaces.remove(&key);
            }
        }
    }
}

fn settings_file(dir: &Path) -> PathBuf {
    dir.join("connections.json")
}

pub fn load_from(dir: &Path) -> LocalSettings {
    std::fs::read_to_string(settings_file(dir)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// 쓰다가 끊겨도 반쯤 쓰인 파일이 남지 않게 옆에 쓰고 이름을 바꾼다
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&tmp)?.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, file)
}

pub fn save_to(dir: &Path, settings: &LocalSettings) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|_| "설정을 적지 못했습니다".to_string())?;
    write_private(&settings_file(dir), &text).map_err(|_| format!("설정 파일을 쓰지 못했습니다: {}", settings_file(dir).display()))
}

pub fn load() -> LocalSettings {
    load_from(&app_dir())
}
pub fn save(settings: &LocalSettings) -> Result<(), String> {
    save_to(&app_dir(), settings)
}

// ---- API 키 ---------------------------------------------------------------

/// 키를 두는 곳
pub enum SecretStore {
    /// 운영체제의 키 보관소
    Keychain,
    /// 파일(이 계정만 읽을 수 있게). 키 보관소를 쓸 수 없는 환경과 시험에서 쓴다
    File(PathBuf),
}

const KEYCHAIN_SERVICE: &str = "FEEDEV";

impl SecretStore {
    /// `FEEDEV_SECRET_STORE=file` 이면 앱이 쓰는 폴더의 파일에, 아니면 운영체제의 키 보관소에 둔다
    pub fn current() -> Self {
        if std::env::var("FEEDEV_SECRET_STORE").as_deref() == Ok("file") { Self::File(app_dir().join("secrets.json")) } else { Self::Keychain }
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Self::Keychain if cfg!(target_os = "macos") => "macOS 키체인",
            Self::Keychain if cfg!(windows) => "Windows 자격 증명 관리자",
            Self::Keychain => "운영체제의 키 보관소",
            Self::File(_) => "이 계정만 읽을 수 있는 파일",
        }
    }

    fn account(id: &str) -> String {
        format!("llm-{id}")
    }

    fn file_map(file: &Path) -> BTreeMap<String, String> {
        std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn set(&self, id: &str, value: &str) -> Result<(), String> {
        match self {
            Self::Keychain => keyring::Entry::new(KEYCHAIN_SERVICE, &Self::account(id)).and_then(|entry| entry.set_password(value)).map_err(|err| format!("키를 {}에 넣지 못했습니다: {err}", self.describe())),
            Self::File(file) => {
                let mut map = Self::file_map(file);
                map.insert(id.to_string(), value.to_string());
                write_private(file, &serde_json::to_string_pretty(&map).unwrap_or_default()).map_err(|_| "키를 파일에 쓰지 못했습니다".to_string())
            }
        }
    }

    /// 넣어 둔 키. 없으면 `None`
    pub fn get(&self, id: &str) -> Result<Option<String>, String> {
        match self {
            Self::Keychain => match keyring::Entry::new(KEYCHAIN_SERVICE, &Self::account(id)).and_then(|entry| entry.get_password()) {
                Ok(value) => Ok(Some(value)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(err) => Err(format!("키를 {}에서 읽지 못했습니다: {err}", self.describe())),
            },
            Self::File(file) => Ok(Self::file_map(file).get(id).cloned()),
        }
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        match self {
            Self::Keychain => match keyring::Entry::new(KEYCHAIN_SERVICE, &Self::account(id)).and_then(|entry| entry.delete_credential()) {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(err) => Err(format!("키를 {}에서 지우지 못했습니다: {err}", self.describe())),
            },
            Self::File(file) => {
                let mut map = Self::file_map(file);
                if map.remove(id).is_some() {
                    write_private(file, &serde_json::to_string_pretty(&map).unwrap_or_default()).map_err(|_| "키 파일을 쓰지 못했습니다".to_string())?;
                }
                Ok(())
            }
        }
    }
}

/// 키가 어디서 왔는지(화면에 알려 준다)
#[derive(Debug, Clone, PartialEq)]
pub enum KeySource {
    Stored,
    /// 그 이름의 환경 변수
    Env(&'static str),
    None,
}

/// 연결에 쓸 키를 찾는다: 넣어 둔 키가 먼저, 없으면 공급자가 정한 환경 변수.
pub fn key_for(store: &SecretStore, conn: &Connection) -> Result<(String, KeySource), String> {
    if let Some(key) = store.get(&conn.id)? {
        return Ok((key, KeySource::Stored));
    }
    for name in conn.preset().map_or(&[][..], |p| p.key_env) {
        if let Ok(value) = std::env::var(name)
            && !value.trim().is_empty()
        {
            return Ok((value.trim().to_string(), KeySource::Env(name)));
        }
    }
    Ok((String::new(), KeySource::None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-local-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn conn(id: &str, preset: &str) -> Connection {
        Connection { id: id.into(), preset: preset.into(), label: "시험".into(), base_url: "http://localhost:11434".into(), model: "m".into(), context_window: 0, timeout_secs: 0 }
    }

    #[test]
    fn settings_round_trip_and_keys_stay_out_of_the_file() {
        let dir = fresh("settings");
        assert_eq!(load_from(&dir), LocalSettings::default(), "파일이 없으면 빈 설정");
        let mut settings = LocalSettings { llm: vec![conn("a", "ollama")], default_llm: "a".into(), ..Default::default() };
        settings.agents.insert("claude".into(), AgentSettings { model: "opus".into(), llm: "a".into(), ..Default::default() });
        settings.set_workspace("https://feedev.example.com/", "isos", Some("/tmp/ws/isos".into()));
        settings.set_as_is_workspace("https://feedev.example.com/", "isos", Some("/tmp/legacy/isos".into()));
        assert_eq!(settings.workspace_for("https://feedev.example.com", "isos").as_deref(), Some(Path::new("/tmp/ws/isos")));
        assert_eq!(settings.as_is_workspace_for("https://feedev.example.com", "isos").as_deref(), Some(Path::new("/tmp/legacy/isos")));
        save_to(&dir, &settings).unwrap();
        assert_eq!(load_from(&dir), settings);
        settings.set_workspace("https://feedev.example.com", "isos", None);
        settings.set_as_is_workspace("https://feedev.example.com", "isos", None);
        assert_eq!(settings.workspace_for("https://feedev.example.com", "isos"), None);
        assert_eq!(settings.as_is_workspace_for("https://feedev.example.com", "isos"), None);
        let store = SecretStore::File(dir.join("secrets.json"));
        store.set("a", "sk-secret-value").unwrap();
        // 키는 설정 파일에 들어가지 않는다
        assert!(!std::fs::read_to_string(settings_file(&dir)).unwrap().contains("sk-secret-value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [settings_file(&dir), dir.join("secrets.json")] {
                assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", file.display());
            }
        }
        // 깨진 설정 파일은 빈 설정으로 읽는다(앱이 멈추지 않게)
        std::fs::write(settings_file(&dir), "{ 깨진 파일").unwrap();
        assert_eq!(load_from(&dir), LocalSettings::default());
    }

    #[test]
    fn stored_key_wins_and_delete_is_idempotent() {
        let dir = fresh("keys");
        let store = SecretStore::File(dir.join("secrets.json"));
        let c = conn("k1", "openai-compatible");
        assert_eq!(key_for(&store, &c).unwrap(), (String::new(), KeySource::None));
        store.set("k1", "first").unwrap();
        store.set("k1", "second").unwrap();
        assert_eq!(key_for(&store, &c).unwrap(), ("second".to_string(), KeySource::Stored));
        store.delete("k1").unwrap();
        store.delete("k1").unwrap();
        assert_eq!(store.get("k1").unwrap(), None);
    }

    /// 운영체제의 키 보관소에 실제로 넣고 읽고 지워 본다. 사용자의 키 보관소를 건드리므로 보통 때는 돌리지 않는다:
    /// `cargo test -p feedev-desktop keychain -- --ignored`
    #[test]
    #[ignore]
    fn keychain_round_trip() {
        let store = SecretStore::Keychain;
        let id = format!("selftest-{}", std::process::id());
        assert_eq!(store.get(&id).unwrap(), None);
        store.set(&id, "feedev-selftest-value").unwrap();
        assert_eq!(store.get(&id).unwrap().as_deref(), Some("feedev-selftest-value"));
        store.delete(&id).unwrap();
        assert_eq!(store.get(&id).unwrap(), None);
    }
}
