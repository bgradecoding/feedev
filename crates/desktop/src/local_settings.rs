//! 이 컴퓨터의 연결 설정, 외관, 작업 공간.
//! 서버에 올리지 않는다. 이 컴퓨터에서 도는 모델과 이 컴퓨터에 설치된 에이전트는 이 컴퓨터에서만 뜻이 있기 때문이다.
//!
//! API 키는 설정 파일에 적지 않고 운영체제의 키 보관소(macOS 키체인, Windows 자격 증명 관리자, Linux Secret Service)에 둔다.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use feedev_core::llm::{Connection, ModelInfo, ReasoningEffort};
use gpui_kit::{
    App, WindowAppearance,
    component::{scroll::ScrollbarMode, theme::{Theme, ThemeMode}},
    px,
};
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
    /// 추론(생각하기) 강도 기본값
    pub effort: ReasoningEffort,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

// 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
#[allow(dead_code)]
impl ThemePreference {
    pub const ALL: &[Self] = &[Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "시스템 설정",
            Self::Light => "라이트",
            Self::Dark => "다크",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollbarPreference {
    #[default]
    Scrolling,
    Hover,
    Always,
}

// 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
#[allow(dead_code)]
impl ScrollbarPreference {
    pub const ALL: &[Self] = &[Self::Scrolling, Self::Hover, Self::Always];

    pub fn label(self) -> &'static str {
        match self {
            Self::Scrolling => "스크롤할 때",
            Self::Hover => "마우스 올릴 때",
            Self::Always => "항상 표시",
        }
    }

    pub fn to_mode(self) -> ScrollbarMode {
        match self {
            Self::Scrolling => ScrollbarMode::Scrolling,
            Self::Hover => ScrollbarMode::Hover,
            Self::Always => ScrollbarMode::Always,
        }
    }
}

/// 외관 · 화면 표시 설정 (Zed / Antigravity 스타일)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearanceSettings {
    pub theme: ThemePreference,
    /// 0 이면 기본값(16px)
    pub font_size: u32,
    /// 0 이면 기본값(13px)
    pub mono_font_size: u32,
    /// 좌측 사이드바 아이콘 레일 축소 여부(`⌘B`)
    pub sidebar_collapsed: bool,
    pub scrollbar: ScrollbarPreference,
}

// 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
#[allow(dead_code)]
impl AppearanceSettings {
    pub fn effective_font_size(&self) -> f32 {
        match self.font_size {
            13..=20 => self.font_size as f32,
            _ => 16.0,
        }
    }

    pub fn effective_mono_font_size(&self) -> f32 {
        match self.mono_font_size {
            11..=18 => self.mono_font_size as f32,
            _ => 13.0,
        }
    }
}

/// 코드 에이전트가 구현 저장소(`code`)에서 사용할 수 있는 도구 범위 정책 (Antigravity 권한 정책 참고)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodeToolPolicy {
    /// 작업 가지 안에서 파일 편집과 테스트/빌드 쉘 실행 허용(기본)
    #[default]
    WorkspaceWrite,
    /// 쉘(Bash) 도구 제외, 파일 읽기·검색·편집만 허용(검증 명령은 앱이 별도 실행)
    StrictEditOnly,
}

impl CodeToolPolicy {
    pub const ALL: &[Self] = &[Self::WorkspaceWrite, Self::StrictEditOnly];

    pub fn label(self) -> &'static str {
        match self {
            Self::WorkspaceWrite => "작업 공간 쓰기 + 빌드·테스트 허용 (권장)",
            Self::StrictEditOnly => "엄격 제한 (쉘 제외 · 파일 편집만 허용)",
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_timeout_mins() -> u32 {
    40
}

/// 에이전트 실행 정책 · 보안 관문 설정 (Antigravity Global/Agent Settings 참고)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExecutionPolicy {
    /// 에이전트 실행 전 `.feedev/checkpoint/` 에 자동 백업
    #[serde(default = "default_true")]
    pub auto_checkpoint: bool,
    /// 에이전트 작업 종료 직후 자동으로 정적 정합성 검사 실행
    #[serde(default = "default_true")]
    pub auto_check_after_work: bool,
    /// 코드 구현(`develop`) 단계의 에이전트 권한 범위
    pub code_tool_policy: CodeToolPolicy,
    /// 에이전트 1회 최대 실행 시간(분)
    #[serde(default = "default_timeout_mins")]
    pub agent_timeout_mins: u32,
    /// 독립 리뷰 시 작성 에이전트와 다른 모델 계열을 우선 선택
    #[serde(default = "default_true")]
    pub prefer_cross_family_reviewer: bool,
    /// 외부 모델 전송뿐 아니라 로컬 모델 리뷰에서도 작업자 승인 문구를 요구할지(엄격 감사 모드)
    #[serde(default)]
    pub strict_local_review_approval: bool,
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            auto_checkpoint: true,
            auto_check_after_work: true,
            code_tool_policy: CodeToolPolicy::WorkspaceWrite,
            agent_timeout_mins: 40,
            prefer_cross_family_reviewer: true,
            strict_local_review_approval: false,
        }
    }
}

impl ExecutionPolicy {
    pub fn effective_timeout_mins(&self) -> u64 {
        match self.agent_timeout_mins {
            5..=180 => u64::from(self.agent_timeout_mins),
            _ => 40,
        }
    }
}

/// 즐겨찾기 모델 (`★` 표시 및 `⌥M` 빠른 순환용 — Zed favorite_models 참고)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FavoriteModel {
    /// 대상 코드 에이전트(`claude`, `codex` 등). 비어 있으면 순수 LLM 연결 즐겨찾기
    pub agent_id: String,
    /// 라우팅할 LLM 연결 ID. 비어 있으면 에이전트 자체 로그인 사용
    pub llm_id: String,
    pub model: String,
    pub effort: ReasoningEffort,
}

/// 이 컴퓨터에서 끝낸 에이전트 대화 하나(이어가기 후보). 서버의 실행 기록에는 다른 사람·다른 컴퓨터의 대화도 있어서 거기서 고르지 않는다
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentSessionMark {
    pub agent: String,
    pub session_id: String,
    /// 그 대화가 끝난 시각(RFC 3339)
    pub at: String,
    /// 그 대화가 일한 폴더
    pub folder: String,
}

/// 이 컴퓨터에서 마지막으로 올린 설계 작업 PR(가지는 올렸는데 PR 만 실패했을 때 PR 만 다시 만든다)
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkSubmissionMark {
    pub branch: String,
    pub commit: String,
    pub title: String,
    pub description: String,
    pub change_url: String,
    pub change_number: String,
    pub error: String,
    /// 올린 시각(RFC 3339)
    pub at: String,
    /// 서버가 알린 결과: `created` · `updated` · `same` · `partial`(가지만 올라감). 예전 기록은 비어 있다
    pub outcome: String,
    /// 서버가 알린 다음 할 일(화면에 그대로 보인다)
    pub next_step: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalSettings {
    pub llm: Vec<Connection>,
    pub default_llm: String,
    pub agents: BTreeMap<String, AgentSettings>,
    pub default_agent: String,
    /// 기본 추론 강도
    pub default_effort: ReasoningEffort,
    /// 즐겨찾기한 모델 목록 (`★`)
    pub favorite_models: Vec<FavoriteModel>,
    /// 공급자 연결별로 [모델 불러오기]로 받아 둔 모델 목록 캐시
    pub cached_models: BTreeMap<String, Vec<ModelInfo>>,
    /// 외관 · 화면 설정
    pub ui: AppearanceSettings,
    /// 에이전트 실행 · 보안 정책
    pub policy: ExecutionPolicy,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에 둔 설계 작업 폴더(Git 저장소 프로젝트·원격 서버용)
    pub workspaces: BTreeMap<String, String>,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에 둔 개발 코드(`code`) 저장소 폴더
    pub code_workspaces: BTreeMap<String, String>,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에 둔 기존 코드(`as-is`) 폴더
    pub as_is_workspaces: BTreeMap<String, String>,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에서 마지막으로 끝낸 Claude 대화(이어가기 후보)
    pub agent_sessions: BTreeMap<String, AgentSessionMark>,
    /// `<서버 주소>|<프로젝트 slug>` → 이 컴퓨터에서 마지막으로 올린 설계 작업 PR
    pub work_submissions: BTreeMap<String, WorkSubmissionMark>,
}

impl LocalSettings {
    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.llm.iter().find(|c| c.id == id)
    }
    /// 기본 LLM 연결을 정한다. 그 연결이 없으면(이미 지웠으면) 바꾸지 않고 `false`(없는 연결을 기본으로 가리키지 않게)
    pub fn set_default_llm(&mut self, id: &str) -> bool {
        if self.connection(id).is_none() {
            return false;
        }
        self.default_llm = id.to_string();
        true
    }
    /// LLM 연결과 그 연결을 가리키는 것(모델 캐시 · 즐겨찾기 · 기본 연결 · 에이전트가 쓰던 연결)을 뺀다
    fn forget_connection(&mut self, id: &str) {
        self.llm.retain(|c| c.id != id);
        self.cached_models.remove(id);
        self.favorite_models.retain(|f| f.llm_id != id);
        if self.default_llm == id {
            self.default_llm = self.llm.first().map(|c| c.id.clone()).unwrap_or_default();
        }
        for agent in self.agents.values_mut() {
            if agent.llm == id {
                agent.llm.clear();
            }
        }
    }
    pub fn agent(&self, id: &str) -> AgentSettings {
        self.agents.get(id).cloned().unwrap_or_default()
    }
    pub fn is_favorite(&self, agent_id: &str, llm_id: &str, model: &str) -> bool {
        let model = model.trim();
        !model.is_empty()
            && self
                .favorite_models
                .iter()
                .any(|f| f.agent_id == agent_id && f.llm_id == llm_id && f.model == model)
    }
    /// 즐겨찾기를 토글한다. 새로 추가됐으면 `true`, 해제됐으면 `false` 반환
    pub fn toggle_favorite(&mut self, mut fav: FavoriteModel) -> bool {
        fav.model = fav.model.trim().to_string();
        if fav.model.is_empty() {
            return false;
        }
        let before = self.favorite_models.len();
        self.favorite_models
            .retain(|f| !(f.agent_id == fav.agent_id && f.llm_id == fav.llm_id && f.model == fav.model));
        if self.favorite_models.len() < before {
            false
        } else {
            self.favorite_models.push(fav);
            true
        }
    }
    /// 지정한 에이전트에 쓸 수 있는 즐겨찾기 모델을 순서대로 순환(`⌥M`)
    pub fn next_favorite_for_agent(&self, agent_id: &str, cur_llm: &str, cur_model: &str) -> Option<FavoriteModel> {
        let candidates: Vec<&FavoriteModel> = self
            .favorite_models
            .iter()
            .filter(|f| (f.agent_id == agent_id || f.agent_id.is_empty()) && !f.model.trim().is_empty())
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let pos = candidates
            .iter()
            .position(|f| f.llm_id == cur_llm && f.model == cur_model.trim());
        let next_ix = pos.map(|i| (i + 1) % candidates.len()).unwrap_or(0);
        Some(candidates[next_ix].clone())
    }
    /// 현재 기본 에이전트와 활성 모델을 상태 표시줄·푸터용 한 줄 요약으로 돌려준다
    // 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
    #[allow(dead_code)]
    pub fn active_ai_summary(&self) -> String {
        let agent_label = match self.default_agent.as_str() {
            "claude" => "Claude Code",
            "codex" => "Codex CLI",
            "opencode" => "OpenCode",
            "gemini" => "Gemini CLI",
            "cline" => "Cline CLI",
            "aider" => "Aider",
            "" => "",
            other => other,
        };
        if !agent_label.is_empty() {
            let cfg = self.agent(&self.default_agent);
            let model = if !cfg.model.trim().is_empty() {
                cfg.model.trim().to_string()
            } else if let Some(conn) = self.connection(&cfg.llm) {
                if conn.model.trim().is_empty() { conn.label.clone() } else { conn.model.clone() }
            } else {
                "기본 모델".to_string()
            };
            return format!("{agent_label} · {model}");
        }
        if let Some(conn) = self.connection(&self.default_llm).or_else(|| self.llm.first()) {
            let model = if conn.model.trim().is_empty() { "모델 미지정" } else { conn.model.as_str() };
            return format!("{} · {model}", conn.label);
        }
        "AI 모델 · 에이전트 설정".to_string()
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
    pub fn agent_session_for(&self, server: &str, slug: &str) -> Option<&AgentSessionMark> {
        self.agent_sessions.get(&Self::workspace_key(server, slug)).filter(|m| !m.session_id.trim().is_empty())
    }
    pub fn set_agent_session(&mut self, server: &str, slug: &str, mark: Option<AgentSessionMark>) {
        let key = Self::workspace_key(server, slug);
        match mark.filter(|m| !m.session_id.trim().is_empty()) {
            Some(m) => {
                self.agent_sessions.insert(key, m);
            }
            None => {
                self.agent_sessions.remove(&key);
            }
        }
    }
    pub fn work_submission_for(&self, server: &str, slug: &str) -> Option<&WorkSubmissionMark> {
        self.work_submissions.get(&Self::workspace_key(server, slug)).filter(|m| !m.branch.trim().is_empty())
    }
    pub fn set_work_submission(&mut self, server: &str, slug: &str, mark: Option<WorkSubmissionMark>) {
        let key = Self::workspace_key(server, slug);
        match mark.filter(|m| !m.branch.trim().is_empty()) {
            Some(m) => {
                self.work_submissions.insert(key, m);
            }
            None => {
                self.work_submissions.remove(&key);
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

// 백그라운드 작업이 기록을 남기는 중에 테마를 바꿔도 한쪽의 변경이 사라지지 않게 읽기부터 교체까지 묶는다.
static SETTINGS_WRITE: Mutex<()> = Mutex::new(());

/// 화면은 읽기에 실패하면 기본값으로 열지만, 저장할 때는 파일이 없는 경우에만 기본값으로 시작한다.
fn read_for_update(dir: &Path) -> Result<(LocalSettings, serde_json::Value), String> {
    let file = settings_file(dir);
    let invalid = || format!("설정 파일을 읽지 못해 저장하지 않았습니다. {}", file.display());
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((LocalSettings::default(), serde_json::json!({}))),
        Err(_) => return Err(invalid()),
    };
    let document: serde_json::Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    if !document.is_object() || document.get("ui").is_some_and(|v| !v.is_object()) {
        return Err(invalid());
    }
    let settings = LocalSettings::deserialize(&document).map_err(|_| invalid())?;
    Ok((settings, document))
}

fn write_settings(dir: &Path, settings: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|_| "설정을 적지 못했습니다".to_string())?;
    write_private(&settings_file(dir), &text).map_err(|_| format!("설정 파일을 쓰지 못했습니다: {}", settings_file(dir).display()))
}

/// 빠른 전환은 테마만 바꾼다. 다른 버전이 추가한 필드도 그대로 둔다.
pub fn save_theme(preference: ThemePreference) -> Result<(), String> {
    save_theme_in(&app_dir(), preference)
}
fn save_theme_in(dir: &Path, preference: ThemePreference) -> Result<(), String> {
    let _guard = SETTINGS_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let (_, mut document) = read_for_update(dir)?;
    document["ui"]["theme"] = serde_json::json!(preference);
    write_settings(dir, &document)
}

pub fn load() -> LocalSettings {
    load_from(&app_dir())
}

/// 작업 공간·모델 등의 화면에서 이전에 읽어 둔 설정을 저장할 때, 그 사이 다른 곳에서 고른 테마를 유지한다.
pub fn save(settings: &LocalSettings) -> Result<(), String> {
    save_to(&app_dir(), settings)
}
fn save_to(dir: &Path, settings: &LocalSettings) -> Result<(), String> {
    let _guard = SETTINGS_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let (current, document) = read_for_update(dir)?;
    if document.pointer("/ui/theme").is_some() && current.ui.theme != settings.ui.theme {
        let mut merged = settings.clone();
        merged.ui.theme = current.ui.theme;
        return write_settings(dir, &merged);
    }
    write_settings(dir, settings)
}

/// 지금 파일의 설정을 읽어 `change` 를 더해 저장하고, 저장한 설정을 돌려준다.
/// 화면이 열 때 읽어 둔 설정을 통째로 저장하면 그 사이 다른 화면이 적은 것을 덮는다(예: 다른 메뉴에서 도는 설계 작업이 끝나며 남긴 이어가기 후보 · PR 기록).
/// 연결 설정 화면처럼 오래 열려 있는 화면은 이것으로 저장한다
pub fn update(change: impl FnOnce(&mut LocalSettings)) -> Result<LocalSettings, String> {
    update_in(&app_dir(), change)
}
fn update_in(dir: &Path, change: impl FnOnce(&mut LocalSettings)) -> Result<LocalSettings, String> {
    let _guard = SETTINGS_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let (mut settings, _) = read_for_update(dir)?;
    change(&mut settings);
    write_settings(dir, &settings)?;
    Ok(settings)
}

/// 연결을 지우지 못했을 때 알릴 글과, 그래도 키는 지웠는지(키를 지운 뒤 설정을 쓰지 못해 연결만 남았으면 참)
#[derive(Debug, Clone, PartialEq)]
pub struct RemoveFailed {
    pub message: String,
    pub key_removed: bool,
}

/// LLM 연결 하나를 지우고 저장한 설정을 돌려준다. 키를 먼저 지우고, 지운 뒤에만 설정에서 연결을 뺀다.
/// 키를 지우지 못하면(키체인 접근을 거부했거나 잠김) 설정을 그대로 둔다: 목록에 남은 연결로 다시 지울 수 있고, 키만 남아 지울 길이 없어지지 않는다
pub fn remove_connection(id: &str) -> Result<LocalSettings, RemoveFailed> {
    remove_connection_in(&app_dir(), &SecretStore::current(), id)
}
fn remove_connection_in(dir: &Path, store: &SecretStore, id: &str) -> Result<LocalSettings, RemoveFailed> {
    store.delete(id).map_err(|err| RemoveFailed { message: format!("{err} — 연결은 지우지 않고 그대로 두었습니다. {}에 접근할 수 있는지 확인한 뒤 다시 지우십시오.", store.describe()), key_removed: false })?;
    update_in(dir, |settings| settings.forget_connection(id)).map_err(|err| RemoveFailed { message: format!("{err} — 키는 지웠지만 연결은 목록에 남았습니다. 다시 지우십시오."), key_removed: true })
}

/// 저장된 외관 설정(테마 모드, 기본 글꼴 크기, 고정폭 글꼴 크기, 스크롤바 동작)을 GPUI 전역 테마에 반영한다
pub fn apply_appearance(settings: &LocalSettings, window_appearance: Option<WindowAppearance>, cx: &mut App) {
    let target_mode = match settings.ui.theme {
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::System => match window_appearance {
            Some(WindowAppearance::Dark | WindowAppearance::VibrantDark) => ThemeMode::Dark,
            Some(WindowAppearance::Light | WindowAppearance::VibrantLight) => ThemeMode::Light,
            None => cx.window_appearance().into(),
        },
    };
    Theme::change(target_mode, None, cx);
    let font_px = settings.ui.effective_font_size();
    let mono_px = settings.ui.effective_mono_font_size();
    let scrollbar = settings.ui.scrollbar.to_mode();
    Theme::update(cx, |theme| {
        theme.font_size = px(font_px);
        theme.mono_font_size = px(mono_px);
        theme.scrollbar_mode = scrollbar;
    });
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
        // 이전 버전 설정 파일(새 필드가 없는 JSON)도 안전한 기본값으로 읽는다
        std::fs::write(settings_file(&dir), r#"{"defaultAgent":"claude"}"#).unwrap();
        let legacy = load_from(&dir);
        assert_eq!(legacy.default_agent, "claude");
        assert!(legacy.policy.auto_checkpoint && legacy.policy.auto_check_after_work);
        assert_eq!(legacy.policy.effective_timeout_mins(), 40);
        assert_eq!(legacy.ui.theme, ThemePreference::System);
    }

    #[test]
    fn a_theme_change_preserves_connections_work_and_unknown_preferences() {
        let dir = fresh("theme");
        let file = settings_file(&dir);
        save_theme_in(&dir, ThemePreference::Dark).unwrap();
        assert_eq!(load_from(&dir).ui.theme, ThemePreference::Dark);

        let mut original = serde_json::json!({
            "llm": [conn("local", "ollama")],
            "agents": { "codex": { "model": "example-model", "other": true } },
            "workspaces": { "server|demo": "/tmp/work" },
            "ui": { "fontSize": 18, "otherSize": 7 },
            "other": [1, 2],
        });
        std::fs::write(&file, original.to_string()).unwrap();
        for mode in [ThemePreference::Light, ThemePreference::Dark, ThemePreference::System] {
            save_theme_in(&dir, mode).unwrap();
            original["ui"]["theme"] = serde_json::json!(mode);
            let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
            assert_eq!(stored, original);
            assert_eq!(load_from(&dir).ui.theme, mode);
        }
    }

    #[test]
    fn saving_an_older_workspace_or_policy_does_not_reset_the_theme() {
        let dir = fresh("theme-stale");
        let mut opened = load_from(&dir);
        save_theme_in(&dir, ThemePreference::Dark).unwrap();
        opened.set_workspace("server", "demo", Some("/tmp/demo".into()));
        save_to(&dir, &opened).unwrap();
        let saved = update_in(&dir, |settings| settings.policy.auto_checkpoint = false).unwrap();
        assert_eq!(saved.ui.theme, ThemePreference::Dark);
        assert_eq!(saved.workspace_for("server", "demo").as_deref(), Some(Path::new("/tmp/demo")));
        assert_eq!(load_from(&dir), saved);
    }

    #[test]
    fn a_theme_change_leaves_a_broken_settings_file_untouched() {
        let dir = fresh("theme-invalid");
        let file = settings_file(&dir);
        for invalid in ["{", "[]", r#"{"ui":[]}"#, r#"{"ui":{"theme":"invalid"}}"#, r#"{"workspaces":false}"#] {
            std::fs::write(&file, invalid).unwrap();
            assert!(save_theme_in(&dir, ThemePreference::Dark).is_err());
            assert!(save_to(&dir, &LocalSettings::default()).is_err());
            assert!(update_in(&dir, |s| s.default_agent = "codex".into()).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
        }
    }

    #[test]
    fn favorite_models_toggle_and_cycle_in_order() {
        let mut settings = LocalSettings::default();
        let f1 = FavoriteModel { agent_id: "claude".into(), llm_id: String::new(), model: "sonnet".into(), effort: ReasoningEffort::Medium };
        let f2 = FavoriteModel { agent_id: "claude".into(), llm_id: "ollama1".into(), model: "qwen3-coder:30b".into(), effort: ReasoningEffort::High };
        assert!(settings.toggle_favorite(f1.clone()));
        assert!(settings.toggle_favorite(f2.clone()));
        assert!(settings.is_favorite("claude", "", "sonnet"));
        assert_eq!(settings.next_favorite_for_agent("claude", "", "sonnet"), Some(f2.clone()));
        assert_eq!(settings.next_favorite_for_agent("claude", "ollama1", "qwen3-coder:30b"), Some(f1.clone()));
        assert!(!settings.toggle_favorite(f1));
        assert!(!settings.is_favorite("claude", "", "sonnet"));
    }

    #[test]
    fn resume_candidates_and_submissions_are_kept_per_project_on_this_computer() {
        let dir = fresh("marks");
        let mut settings = LocalSettings::default();
        assert!(settings.agent_session_for("http://127.0.0.1:4320", "order").is_none());
        let mark = AgentSessionMark { agent: "claude".into(), session_id: "sess-1".into(), at: "2026-11-29T12:00:00Z".into(), folder: "/tmp/ws".into() };
        settings.set_agent_session("http://127.0.0.1:4320/", "order", Some(mark.clone()));
        // 빈 세션 번호는 남기지 않는다
        settings.set_agent_session("http://127.0.0.1:4320", "other", Some(AgentSessionMark::default()));
        let sub = WorkSubmissionMark { branch: "feedev/work-1".into(), commit: "abc".into(), title: "1차 반영".into(), error: "PR 실패".into(), outcome: "partial".into(), next_step: "같은 내용으로 다시 올리면 PR만 다시 만듭니다".into(), ..Default::default() };
        settings.set_work_submission("http://127.0.0.1:4320", "order", Some(sub.clone()));
        save_to(&dir, &settings).unwrap();
        let back = load_from(&dir);
        assert_eq!(back.agent_session_for("http://127.0.0.1:4320", "order"), Some(&mark));
        assert!(back.agent_session_for("http://127.0.0.1:4320", "other").is_none());
        assert_eq!(back.work_submission_for("http://127.0.0.1:4320", "order"), Some(&sub));
        // 예전 설정 파일(새 칸 없음)도 그대로 읽힌다
        std::fs::write(settings_file(&dir), r#"{"defaultAgent":"claude"}"#).unwrap();
        assert_eq!(load_from(&dir).default_agent, "claude");
    }

    /// 연결 설정 화면은 열 때 읽은 설정을 들고 있다. 그 사이 다른 메뉴에서 도는 설계 작업이 이어가기 후보 · PR 기록을 남겨도,
    /// 그 화면이 저장할 때(`update`) 지금 파일에 바꾼 것만 더하므로 남긴 것을 덮지 않는다
    #[test]
    fn a_settings_screen_saves_only_its_change_over_what_others_wrote_meanwhile() {
        let dir = fresh("update");
        let opened = load_from(&dir);
        let mut running = load_from(&dir);
        let mark = AgentSessionMark { agent: "claude".into(), session_id: "sess-9".into(), at: "2026-11-30T09:00:00Z".into(), folder: "/tmp/ws".into() };
        running.set_agent_session("http://127.0.0.1:4320", "order", Some(mark.clone()));
        running.set_work_submission("http://127.0.0.1:4320", "order", Some(WorkSubmissionMark { branch: "feedev/work-2".into(), ..Default::default() }));
        save_to(&dir, &running).unwrap();
        // 화면이 들고 있던 것은 그 기록을 모른다
        assert!(opened.agent_session_for("http://127.0.0.1:4320", "order").is_none());
        let saved = update_in(&dir, |s| {
            s.default_effort = ReasoningEffort::High;
            s.default_agent = "codex".into();
        })
        .unwrap();
        let back = load_from(&dir);
        assert_eq!(back, saved);
        assert_eq!((back.default_effort, back.default_agent.as_str()), (ReasoningEffort::High, "codex"));
        assert_eq!(back.agent_session_for("http://127.0.0.1:4320", "order"), Some(&mark));
        assert!(back.work_submission_for("http://127.0.0.1:4320", "order").is_some());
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

    /// 연결 지우기는 키를 먼저 지우고, 지운 뒤에만 설정에서 연결을 뺀다. 키를 지우지 못하면(키체인 접근 거부 · 잠김) 목록 · 설정 · 키를 그대로 두어
    /// 남은 연결로 다시 지울 수 있게 한다. 키를 지운 뒤 설정을 쓰지 못해도 목록(설정 파일)에 연결이 남아 다시 지울 수 있다
    #[test]
    fn removing_a_connection_changes_nothing_when_its_key_cannot_be_deleted() {
        let dir = fresh("remove");
        let store = SecretStore::File(dir.join("secrets.json"));
        let mut settings = LocalSettings { llm: vec![conn("a", "openai-compatible"), conn("b", "ollama")], default_llm: "a".into(), ..Default::default() };
        settings.agents.insert("claude".into(), AgentSettings { llm: "a".into(), ..Default::default() });
        settings.cached_models.insert("a".into(), vec![ModelInfo { id: "m".into(), label: String::new(), context: None }]);
        settings.favorite_models.push(FavoriteModel { agent_id: "claude".into(), llm_id: "a".into(), model: "m".into(), effort: ReasoningEffort::Medium });
        save_to(&dir, &settings).unwrap();
        store.set("a", "sk-a").unwrap();

        // 키 파일을 고쳐 쓰지 못하게 한다(옆에 쓰는 임시 파일 자리에 폴더가 있다): 키체인이 지우기를 거부한 것과 같다
        std::fs::create_dir_all(dir.join("secrets.tmp")).unwrap();
        let err = remove_connection_in(&dir, &store, "a").unwrap_err();
        assert_eq!(load_from(&dir), settings, "목록 · 기본 연결 · 즐겨찾기 · 에이전트가 쓰는 연결을 바꾸지 않는다");
        assert_eq!(store.get("a").unwrap().as_deref(), Some("sk-a"), "키도 남아 다시 지울 수 있다");
        // 화면은 키를 다시 읽지 않는다(바뀐 것이 없고, 키체인이 접근을 또 묻지 않게)
        assert!(!err.key_removed);
        assert!(err.message.contains("연결은 지우지 않고 그대로 두었습니다") && err.message.contains(store.describe()) && err.message.ends_with("다시 지우십시오."), "{err:?}");
        std::fs::remove_dir_all(dir.join("secrets.tmp")).unwrap();

        // 키는 지웠는데 설정 파일을 쓰지 못했다: 연결은 목록에 남고(파일 그대로) 키만 없다. 다시 지우면 마저 지운다
        std::fs::create_dir_all(dir.join("connections.tmp")).unwrap();
        let err = remove_connection_in(&dir, &store, "a").unwrap_err();
        assert_eq!(load_from(&dir), settings);
        assert_eq!(store.get("a").unwrap(), None);
        // 키는 지웠으므로 화면은 키 자리를 다시 읽는다
        assert!(err.key_removed && err.message.contains("키는 지웠지만 연결은 목록에 남았습니다"), "{err:?}");
        std::fs::remove_dir_all(dir.join("connections.tmp")).unwrap();

        let saved = remove_connection_in(&dir, &store, "a").unwrap();
        assert_eq!(load_from(&dir), saved, "돌려준 설정이 파일과 같다(화면 목록을 이것으로 맞춘다)");
        assert_eq!(saved.llm.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b"]);
        assert_eq!(saved.default_llm, "b", "기본 연결은 남은 첫 연결로");
        assert!(saved.favorite_models.is_empty() && !saved.cached_models.contains_key("a") && saved.agent("claude").llm.is_empty(), "{saved:?}");
        assert_eq!(store.get("a").unwrap(), None);

        // 이미 지운 연결은 기본으로 정하지 않는다(기본 연결이 없는 연결을 가리키지 않게)
        let mut after = saved.clone();
        assert!(!after.set_default_llm("a"));
        assert_eq!(after.default_llm, "b");
        assert!(after.set_default_llm("b"));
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
