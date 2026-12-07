//! 서버와 데스크톱 앱이 함께 쓰는 형식: 역할, 권한, 메뉴, 요청·응답.
//! 메뉴는 권한에서 계산한다. 서버가 계산해 내려 주므로 데스크톱과 브라우저가 같은 메뉴를 본다.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod design;
pub mod llm;
pub mod review;

/// 프로젝트 안에서의 권한. 역할은 권한의 묶음이고, 검사는 늘 권한으로 한다(역할 이름으로 하지 않는다).
pub mod perm {
    pub const PROJECT_VIEW: &str = "project.view";
    /// 내부용 보기: 내부 메모, 감사 기록, 작업본
    pub const DESIGN_INTERNAL: &str = "design.internal";
    pub const COMMENT_WRITE: &str = "comment.write";
    /// 다른 사람의 코멘트 고치기·지우기, 공유 여부 정하기
    pub const COMMENT_MODERATE: &str = "comment.moderate";
    /// 세션 만들기, 회의 세션 정하기, 확정·공유·취소·폐기
    pub const SESSION_MANAGE: &str = "session.manage";
    /// 확정해 공유한 피드백 읽기
    pub const FEEDBACK_READ: &str = "feedback.read";
    pub const FILES_READ: &str = "files.read";
    pub const FILES_WRITE: &str = "files.write";
    pub const MEMBER_MANAGE: &str = "member.manage";
    pub const PROJECT_SETTINGS: &str = "project.settings";
    /// 연결된 Git 저장소와 그 상태 보기
    pub const REPO_VIEW: &str = "repo.view";
    /// 저장소를 다시 받아 오기
    pub const REPO_SYNC: &str = "repo.sync";
    /// Git 연결(토큰)과 저장소를 넣고 빼기
    pub const REPO_MANAGE: &str = "repo.manage";
    /// 설계 작업: 작업본 검사, 버전 만들기와 되돌리기, 처리 결과 적기
    pub const DESIGN_WORK: &str = "design.work";

    pub const ALL: &[&str] = &[
        PROJECT_VIEW, DESIGN_INTERNAL, COMMENT_WRITE, COMMENT_MODERATE, SESSION_MANAGE, FEEDBACK_READ, FILES_READ, FILES_WRITE, MEMBER_MANAGE,
        PROJECT_SETTINGS, REPO_VIEW, REPO_SYNC, REPO_MANAGE, DESIGN_WORK,
    ];
}

/// 시스템 전체 권한(프로젝트 밖). 지금은 시스템 관리자 한 가지다.
pub mod sysperm {
    pub const USERS: &str = "system.users";
    pub const PROJECTS: &str = "system.projects";
    /// 쓸 수 있는 Git 호스트(주소)를 정하기
    pub const GIT_HOSTS: &str = "system.git-hosts";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub description: String,
    pub permissions: Vec<String>,
    /// 기본 역할은 지우거나 권한을 바꿀 수 없다
    pub builtin: bool,
}

/// 기본 역할 세 가지. 서버가 시작할 때 DB에 맞춰 넣는다. 역할은 DB의 표라서 뒤에 프로젝트별 역할을 더할 수 있다.
pub fn builtin_roles() -> Vec<Role> {
    use perm::*;
    let role = |id: &str, name: &str, description: &str, permissions: &[&str]| Role {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
        builtin: true,
    };
    vec![
        role("admin", "관리자", "프로젝트의 구성원과 설정을 관리하고, 피드백 세션을 열고 검토·확정함", ALL),
        role("developer", "개발자", "내부용 보기로 설계를 보고 코멘트를 달며, 확정된 피드백을 읽고 반영함", &[PROJECT_VIEW, DESIGN_INTERNAL, COMMENT_WRITE, FEEDBACK_READ, FILES_READ, FILES_WRITE, REPO_VIEW, REPO_SYNC, DESIGN_WORK]),
        role("customer", "고객", "회의용 보기로 화면과 문서를 보고 코멘트를 닮", &[PROJECT_VIEW, COMMENT_WRITE]),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    /// 메뉴 묶음의 제목
    pub section: String,
    /// `ready`: 쓸 수 있음. `planned`: 다음 단계에서 만들 기능(눌러도 안내만 나온다)
    pub stage: String,
}

struct MenuDef {
    id: &'static str,
    label: &'static str,
    section: &'static str,
    /// 이 가운데 하나라도 있으면 보인다
    any_of: &'static [&'static str],
    stage: &'static str,
}

const PROJECT_MENU: &[MenuDef] = &[
    // 1→4단계 핵심 리빌드·설계 흐름 순서로 배치한다(고객에게는 overview·review 만 노출)
    MenuDef { id: "overview", label: "개요 · 허브", section: "워크플로", any_of: &[perm::PROJECT_VIEW], stage: "ready" },
    MenuDef { id: "analysis", label: "분석 · 설계", section: "워크플로", any_of: &[perm::DESIGN_INTERNAL], stage: "ready" },
    MenuDef { id: "review", label: "설계 검토", section: "워크플로", any_of: &[perm::PROJECT_VIEW], stage: "ready" },
    MenuDef { id: "feedback", label: "확정된 피드백", section: "워크플로", any_of: &[perm::FEEDBACK_READ], stage: "ready" },
    MenuDef { id: "work", label: "설계 작업", section: "워크플로", any_of: &[perm::DESIGN_WORK], stage: "ready" },
    MenuDef { id: "develop", label: "구현 · 추적", section: "워크플로", any_of: &[perm::DESIGN_WORK], stage: "ready" },
    // 참고 저장소·자료 및 실행 인프라
    MenuDef { id: "repos", label: "Git 저장소", section: "컨텍스트 · 환경", any_of: &[perm::REPO_VIEW], stage: "ready" },
    MenuDef { id: "files", label: "자료실", section: "컨텍스트 · 환경", any_of: &[perm::FILES_READ], stage: "ready" },
    MenuDef { id: "infra", label: "인프라 · IaC", section: "컨텍스트 · 환경", any_of: &[perm::DESIGN_INTERNAL], stage: "ready" },
    MenuDef { id: "devenv", label: "개발환경", section: "컨텍스트 · 환경", any_of: &[perm::DESIGN_INTERNAL], stage: "ready" },
    // 프로젝트 운영·권한
    MenuDef { id: "members", label: "구성원 · 권한", section: "관리", any_of: &[perm::MEMBER_MANAGE], stage: "ready" },
    MenuDef { id: "settings", label: "프로젝트 설정", section: "관리", any_of: &[perm::PROJECT_SETTINGS], stage: "ready" },
];

const GLOBAL_MENU: &[MenuDef] = &[
    MenuDef { id: "projects", label: "프로젝트 허브", section: "워크스페이스", any_of: &[], stage: "ready" },
    MenuDef { id: "users", label: "계정 관리", section: "시스템 관리", any_of: &[sysperm::USERS], stage: "ready" },
    MenuDef { id: "git-hosts", label: "Git 호스트", section: "시스템 관리", any_of: &[sysperm::GIT_HOSTS], stage: "ready" },
];

fn menu_of(defs: &[MenuDef], permissions: &[String]) -> Vec<MenuItem> {
    defs.iter()
        .filter(|d| d.any_of.is_empty() || d.any_of.iter().any(|p| permissions.iter().any(|x| x == p)))
        .map(|d| MenuItem { id: d.id.into(), label: d.label.into(), section: d.section.into(), stage: d.stage.into() })
        .collect()
}

/// 프로젝트 안에서 보이는 메뉴
pub fn project_menu(permissions: &[String]) -> Vec<MenuItem> {
    menu_of(PROJECT_MENU, permissions)
}

/// 프로젝트 밖(로그인 직후)에서 보이는 메뉴
pub fn global_menu(system_permissions: &[String]) -> Vec<MenuItem> {
    menu_of(GLOBAL_MENU, system_permissions)
}

pub fn has(permissions: &[String], permission: &str) -> bool {
    permissions.iter().any(|p| p == permission)
}

// ---- 요청 · 응답 ---------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub system_admin: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    /// `desktop` 또는 `web`. 기록에만 쓴다
    #[serde(default)]
    pub client: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    pub token: String,
    pub user: User,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub archived: bool,
    /// 이 사람의 이 프로젝트 역할. 시스템 관리자가 구성원이 아닌 프로젝트를 볼 때는 `admin`
    pub role_id: String,
    pub role_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub user: User,
    pub system_permissions: Vec<String>,
    pub menu: Vec<MenuItem>,
    pub projects: Vec<ProjectSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSettings {
    /// 내부용 보기 권한이 있는 사람에게 작업본(design/)을 '작업본' 버전으로 보인다
    #[serde(default)]
    pub show_work: bool,
    /// 내부용 보기 권한이 없는 사람(고객)에게 보일 버전. 비어 있으면 모든 버전
    #[serde(default)]
    pub customer_versions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDetail {
    #[serde(flatten)]
    pub summary: ProjectSummary,
    pub permissions: Vec<String>,
    pub menu: Vec<MenuItem>,
    /// 관리 권한이 있는 사람에게만 내려간다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<ProjectSettings>,
    /// 설계 원본이 오는 곳. `git`: 연결한 Git 저장소. `folder`: 서버 컴퓨터의 폴더. `none`: 아직 없음
    #[serde(default)]
    pub design_source: String,
    /// 설계 원본을 지금 읽을 수 있는지(Git 저장소는 처음 받아 온 뒤부터)
    #[serde(default)]
    pub design_ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProject {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 서버가 있는 컴퓨터에서 이 프로젝트의 설계 저장소가 놓인 폴더(design/, versions/, data/ 가 있는 곳).
    /// 비우면 폴더 없이 만든다. 설계 원본은 프로젝트의 [저장소]에서 Git 저장소를 연결해 받는다
    #[serde(default)]
    pub root_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProject {
    pub name: Option<String>,
    pub description: Option<String>,
    pub root_path: Option<String>,
    pub archived: Option<bool>,
    pub settings: Option<ProjectSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub user_id: String,
    pub email: String,
    pub name: String,
    pub role_id: String,
    pub role_name: String,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetMember {
    pub email: String,
    pub role_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUser {
    pub email: String,
    pub name: String,
    pub password: String,
    #[serde(default)]
    pub system_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateUser {
    pub name: Option<String>,
    pub password: Option<String>,
    /// 자기 비밀번호를 바꿀 때 함께 보내는 지금 비밀번호. 관리자가 남의 비밀번호를 다시 정할 때는 필요 없다
    #[serde(default)]
    pub current_password: Option<String>,
    pub system_admin: Option<bool>,
    pub active: Option<bool>,
}

/// 서버가 FEEDEV 서버인지, 처음 설정(첫 관리자 계정 만들기)이 필요한지
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    /// 늘 `feedev`. 그 주소에 다른 프로그램이 떠 있는 것과 구별한다
    pub service: String,
    pub version: String,
    /// 계정이 하나도 없다
    pub needs_setup: bool,
    /// 앱에서 처음 설정을 할 수 있다(앱이 띄운 이 컴퓨터의 서버일 때)
    pub can_setup: bool,
}

/// 첫 관리자 계정 만들기. 서버를 띄운 앱만 아는 표(`token`)가 있어야 한다
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRequest {
    pub token: String,
    pub email: String,
    pub name: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    /// 한 번만 쓸 수 있는 짧은 수명의 표. 웹뷰가 `/auth/ticket/<표>?next=<주소>`를 열면 그 웹뷰에 로그인 쿠키가 놓인다
    pub ticket: String,
}

/// 확정해 공유한 피드백 한 건
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    pub session_id: String,
    pub title: String,
    pub date: String,
    pub version_id: String,
    pub shared_at: String,
    pub count: usize,
    pub withdrawn: bool,
    pub has_response: bool,
    /// 작업자가 읽는 글(Markdown)
    pub markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub id: String,
    pub name: String,
    /// `rfp` · `requirement` · `as-is` · `etc`
    pub category: String,
    pub size: i64,
    pub content_type: String,
    pub note: String,
    pub uploaded_by: String,
    pub uploaded_at: String,
}

// ---- Git 호스트 · 연결 · 저장소 ---------------------------------------------

pub const GIT_PROVIDERS: &[(&str, &str)] = &[("github", "GitHub"), ("gitlab", "GitLab"), ("bitbucket", "Bitbucket")];
/// 저장소의 쓰임. `design`: 설계 원본(프로젝트에 하나). `as-is`: 분석할 기존 시스템의 코드. `code`: 새로 만드는 코드
pub const REPO_ROLES: &[(&str, &str)] = &[("design", "설계 원본"), ("as-is", "AS-IS 코드"), ("code", "개발 코드")];

/// 쓸 수 있는 Git 호스트. 시스템 관리자가 정한다. 프로젝트에서는 이 가운데서 골라 토큰만 넣는다
/// (프로젝트 관리자가 서버더러 아무 주소에나 요청을 보내게 할 수 없게).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GitHost {
    pub id: String,
    /// `github` · `gitlab` · `bitbucket`
    pub provider: String,
    pub name: String,
    /// 저장소 주소의 앞부분. 예: `https://github.com`
    pub base_url: String,
    /// REST API의 앞부분. 예: `https://api.github.com`
    pub api_url: String,
    pub builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGitHost {
    pub provider: String,
    pub name: String,
    pub base_url: String,
    /// 비우면 종류에 맞는 기본 자리(`<주소>/api/v3`, `<주소>/api/v4`)를 쓴다
    #[serde(default)]
    pub api_url: String,
}

/// 프로젝트의 Git 연결. 토큰은 서버가 암호화해 두고 다시 내보내지 않는다
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GitConnection {
    pub id: String,
    pub host_id: String,
    pub host_name: String,
    pub provider: String,
    pub label: String,
    pub username: String,
    /// 토큰의 끝 네 글자. 어느 토큰인지 알아보는 데만 쓴다
    pub token_hint: String,
    /// 호스트가 알려 준 계정 이름. 확인하지 못했으면 비어 있다
    pub account: String,
    pub repo_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGitConnection {
    pub host_id: String,
    pub label: String,
    /// Bitbucket의 API 토큰일 때만: Atlassian 계정 이메일. 나머지는 비운다
    #[serde(default)]
    pub username: String,
    pub token: String,
}

/// 연결의 토큰을 새 것으로 바꾼다(만료되기 전에, 또는 만료된 뒤에). 저장소는 그대로 둔다
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotateGitToken {
    pub token: String,
    /// Bitbucket의 API 토큰일 때만: 계정 이메일. 비우면 넣어 둔 것을 그대로 쓴다
    #[serde(default)]
    pub username: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRepo {
    pub id: String,
    pub connection_id: String,
    pub connection_label: String,
    pub host_name: String,
    pub role: String,
    /// `소유자/이름`
    pub path: String,
    pub branch: String,
    /// 저장소 안에서 설계 원본이 놓인 폴더. 비어 있으면 맨 위
    pub subdir: String,
    pub web_url: String,
    /// `syncing` · `ready` · `error`
    pub state: String,
    pub error: String,
    pub head_commit: String,
    pub head_subject: String,
    pub head_at: Option<String>,
    pub synced_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddProjectRepo {
    pub connection_id: String,
    pub path: String,
    pub role: String,
    /// 비우면 저장소의 기본 가지
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub subdir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGit {
    pub connections: Vec<GitConnection>,
    pub repos: Vec<ProjectRepo>,
}

/// 연결한 토큰으로 볼 수 있는 저장소(고르기 목록용)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteRepoSummary {
    pub path: String,
    pub private: bool,
}

/// 확정한 피드백을 저장소에 올린 기록
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Publication {
    pub session_id: String,
    pub branch: String,
    pub commit: String,
    /// 병합 요청(풀 리퀘스트)의 주소. 가지만 올리고 요청을 만들지 못했으면 비어 있다
    pub change_url: String,
    pub change_number: String,
    pub error: String,
    pub published_at: String,
    pub published_by: String,
}

// ---- 설계 작업 -------------------------------------------------------------

/// 작업본과 버전의 지금 상태
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignStatus {
    /// 설계 원본이 오는 곳. `folder`: 서버 컴퓨터의 폴더. `git`: 연결한 Git 저장소. `none`: 아직 없음
    pub source: String,
    /// 이 서버에서 작업본을 다룰 수 있는지(폴더로 등록한 프로젝트)
    pub can_work: bool,
    /// 작업 폴더(서버 컴퓨터의 경로). 서버가 이 컴퓨터에서 돌 때 코드 에이전트가 여기서 일한다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Git 저장소에서 설계 원본을 받는 경우 그 저장소 정보(로컬 작업 공간 준비와 PR 올리기에 쓴다)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_repo: Option<ProjectRepo>,
    /// 작업본(`design/model.json`)이 있는지
    pub has_design: bool,
    /// 작업본과 내용이 같은 버전. 없으면 버전으로 남기지 않은 변경이 있다
    #[serde(default)]
    pub same_as: Option<String>,
    pub versions: Vec<design::version::Manifest>,
    /// 작업본을 내부용 보기에 '작업본' 버전으로 보이는지
    pub show_work: bool,
    /// 설계 원본을 처음 만들 수 있는지(폴더에 작업본이 없고, 프로젝트 설정 권한이 있을 때)
    pub can_init: bool,
}

/// 검사 결과
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub passed: bool,
    /// 한 줄 요약(`검사 통과: 화면 3 · …` 또는 `검사 실패 2건`)
    pub summary: String,
    pub errors: Vec<String>,
}

/// 구성도 다시 만들기 결과
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FigureReport {
    pub generated: Vec<String>,
    pub stale: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckoutRequest {
    pub id: String,
    /// 버전으로 남기지 않은 변경을 버리고 되돌린다
    #[serde(default)]
    pub force: bool,
}

// ---- 저장소 묶음 · 작업 PR · 실행 이력 · 독립 리뷰 --------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RepoTreeEntry {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoBundleFile {
    pub path: String,
    /// base64 로 인코딩한 파일 내용
    pub content_base64: String,
}

/// 서버가 받아 둔 저장소의 파일 묶음(로컬 작업 공간이나 참고 자료 스테이징용)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoBundle {
    pub repo_id: String,
    pub path: String,
    pub role: String,
    pub branch: String,
    pub subdir: String,
    pub head_commit: String,
    pub files: Vec<RepoBundleFile>,
    #[serde(default)]
    pub skipped: usize,
}

/// 로컬 작업 공간에서 바뀐 설계 파일 묶음을 Git 저장소 새 가지로 올리고 병합 요청을 만든다
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitWorkFile {
    /// 설계 원본 폴더 기준 상대 경로(`design/...`, `versions/<새 버전>/...`, `data/responses/<세션>.json`)
    pub path: String,
    /// `None` 이면 저장소에서 지운다. `Some` 이면 base64 내용으로 쓰거나 덮어쓴다
    #[serde(default)]
    pub content_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitWorkPr {
    /// 만들 가지 이름(비우면 `feedev/work-<시각>`). 기준 가지에는 올리지 않는다
    #[serde(default)]
    pub branch: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 이 작업에서 반영한 피드백 세션(있으면)
    #[serde(default)]
    pub session_id: String,
    /// 이 작업에서 새로 만든 버전(있으면 검증 후 함께 올린다)
    #[serde(default)]
    pub version_id: String,
    pub files: Vec<SubmitWorkFile>,
}

/// 이미 로컬에서 올린 가지에 대해 병합 요청(풀 리퀘스트)만 만든다
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateDesignPr {
    pub branch: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkSubmission {
    pub branch: String,
    pub commit: String,
    pub change_url: String,
    pub change_number: String,
    pub error: String,
}

/// 에이전트 실행 이력(DB 영속화)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentRun {
    pub id: String,
    /// `feedback` · `instruction` · `fix` · `review-fix`
    pub kind: String,
    #[serde(default)]
    pub session_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub agent_session_id: String,
    #[serde(default)]
    pub branch: String,
    pub prompt: String,
    /// `running` · `succeeded` · `failed` · `stopped`
    pub status: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub turns: Option<i32>,
    #[serde(default)]
    pub check_passed: Option<bool>,
    #[serde(default)]
    pub check_summary: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub log_tail: String,
    pub user_name: String,
    pub created_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentRun {
    pub kind: String,
    #[serde(default)]
    pub session_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub branch: String,
    pub prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FinishAgentRun {
    /// `succeeded` · `failed` · `stopped`
    pub status: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub agent_session_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub turns: Option<i32>,
    #[serde(default)]
    pub check_passed: Option<bool>,
    #[serde(default)]
    pub check_summary: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub log_tail: String,
}

/// 교차 모델 독립 리뷰 기록(DB 영속화)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DesignReviewRecord {
    pub id: String,
    /// `llm` · `agent`
    pub reviewer_kind: String,
    pub reviewer_label: String,
    pub model: String,
    pub external: bool,
    pub approval_text: String,
    pub bundle_digest: String,
    pub file_count: i32,
    pub p0: i32,
    pub p1: i32,
    pub p2: i32,
    pub p3: i32,
    pub summary: String,
    pub findings: Value,
    pub markdown: String,
    pub user_name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateDesignReview {
    pub reviewer_kind: String,
    pub reviewer_label: String,
    pub model: String,
    pub external: bool,
    #[serde(default)]
    pub approval_text: String,
    pub bundle_digest: String,
    pub file_count: i32,
    pub p0: i32,
    pub p1: i32,
    pub p2: i32,
    pub p3: i32,
    pub summary: String,
    pub findings: Value,
    pub markdown: String,
}

pub const RESPONSE_STATUSES: &[&str] = &["반영", "보류", "범위 검토"];

/// 코멘트 한 건의 처리 결과. 회의용 보기에 그대로 나온다
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ResponseItem {
    /// `반영` · `보류` · `범위 검토`
    pub status: String,
    /// 반영한 버전
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default)]
    pub note: String,
    /// 이 코멘트로 바뀐 항목의 번호
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
}

/// 세션의 처리 결과(`data/responses/<세션>.json`)
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Responses {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub result_version: String,
    #[serde(default)]
    pub responded_at: String,
    /// 코멘트 번호 → 처리 결과. 적은 차례를 지킨다
    #[serde(default)]
    pub items: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// 형식이 정해지지 않은 응답을 그대로 넘길 때
pub type Json = Value;

// ---- Phase 2 & 3: 분석·초안, 구현 태스크 DAG, 검증 실행, 양방향 추적 ---------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunAnalysisRequest {
    /// 분석할 자료실 파일 ID 목록(비어 있으면 자료실 전체의 텍스트/YAML/JSON 파일)
    #[serde(default)]
    pub file_ids: Vec<String>,
    /// 분석할 AS-IS 저장소 ID 목록(비어 있으면 준비된 AS-IS 저장소 전체)
    #[serde(default)]
    pub repo_ids: Vec<String>,
    /// 이 컴퓨터(로컬 서버)에 있는 기존 코드 폴더 경로(Git 등록 없이 직접 리빌드 분석)
    #[serde(default)]
    pub local_code_paths: Vec<String>,
    /// 원격 서버 사용 시 데스크톱 앱이 로컬 기존 코드 폴더를 직접 정적 분석해 보낸 결과
    #[serde(default)]
    pub client_as_is: Option<design::analyze::AsIsReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisReportRecord {
    pub id: String,
    pub summary: String,
    pub as_is: design::analyze::AsIsReport,
    pub extracted: design::analyze::DocExtractResult,
    pub user_name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyDraftRequest {
    /// 적용할 분석 리포트 ID (비우면 가장 최근 리포트 사용)
    #[serde(default)]
    pub analysis_id: String,
    /// `true` 이면 폴더 프로젝트의 `design/` 에 바로 기록(기존 design/ 없을 때만 또는 force 시)
    #[serde(default)]
    pub write_to_folder: bool,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffAndTasksResponse {
    pub diff: design::diff::SemanticDiff,
    pub tasks: Vec<design::diff::ImplTaskDraft>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImplTaskRecord {
    pub id: String,
    pub task_key: String,
    pub from_version: String,
    pub to_version: String,
    /// `db` · `backend` · `frontend` · `infra` · `test`
    pub layer: String,
    pub title: String,
    pub description: String,
    pub depends_on: Vec<String>,
    pub refs: Vec<String>,
    pub context_slice: Value,
    /// `todo` · `running` · `review` · `done` · `blocked`
    pub status: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub pr_url: String,
    #[serde(default)]
    pub note: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateTasksRequest {
    #[serde(default)]
    pub from_version: String,
    /// 비우면 `work` 또는 최신 버전
    #[serde(default)]
    pub to_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateImplTask {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TestRunRecord {
    pub id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    pub command: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub summary: String,
    pub linked_refs: Vec<String>,
    pub output_tail: String,
    pub user_name: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTestRun {
    #[serde(default)]
    pub task_id: Option<String>,
    pub command: String,
    pub passed: bool,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub duration_ms: i64,
    pub summary: String,
    #[serde(default)]
    pub linked_refs: Vec<String>,
    #[serde(default)]
    pub output_tail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunTraceRequest {
    #[serde(default)]
    pub version: String,
    /// 지정하지 않으면 연결된 `code` 저장소 중 첫 준비된 저장소 사용
    #[serde(default)]
    pub repo_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_menus_preserve_role_boundaries_and_pipeline_order() {
        let roles = builtin_roles();
        let perms = |id: &str| roles.iter().find(|r| r.id == id).unwrap().permissions.clone();
        let ids = |items: Vec<MenuItem>| items.into_iter().map(|m| m.id).collect::<Vec<_>>();

        // 고객은 개요와 설계 검토만 본다
        assert_eq!(ids(project_menu(&perms("customer"))), vec!["overview", "review"]);

        // 개발자는 1→4단계 파이프라인 순서대로 보고 관리 메뉴는 보지 않는다
        let dev_menu = project_menu(&perms("developer"));
        let dev_ids = ids(dev_menu.clone());
        assert_eq!(&dev_ids[..6], &["overview", "analysis", "review", "feedback", "work", "develop"]);
        assert!(!dev_ids.contains(&"members".to_string()) && !dev_ids.contains(&"settings".to_string()));
        assert!(dev_menu.iter().all(|m| !m.section.is_empty()));

        // 관리자는 관리 묶음까지 모두 본다
        let admin_ids = ids(project_menu(&perms("admin")));
        assert!(admin_ids.contains(&"members".to_string()) && admin_ids.contains(&"settings".to_string()));

        // 시스템 메뉴 순서 보존
        assert_eq!(ids(global_menu(&[])), vec!["projects"]);
        assert_eq!(ids(global_menu(&[sysperm::USERS.into(), sysperm::GIT_HOSTS.into()])), vec!["projects", "users", "git-hosts"]);
    }
}
