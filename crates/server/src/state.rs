//! 서버 상태, 로그인 확인, 프로젝트 접근 확인.

use std::{collections::HashMap, net::SocketAddr, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, Instant}};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::{SaltString, rand_core::OsRng}};
use axum::{extract::FromRequestParts, http::{header, request::Parts}};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use feedev_core::{ProjectSettings, ProjectSummary, User, perm, sysperm};
use rand::RngCore;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::{aws_emulator::AwsEmulatorManager, error::{AppError, AppResult}, gitcmd::Git, githost::HostClient, secrets::SecretBox, storage::Storage};

pub const COOKIE: &str = "feedev_session";

pub struct Config {
    /// 검토 화면(브라우저용) 파일이 있는 폴더
    pub shell_dir: PathBuf,
    /// https 뒤에 둘 때 켠다. 쿠키에 Secure 를 붙인다
    pub cookie_secure: bool,
    /// 서버가 쓰는 폴더(전체 경로). 받아 온 저장소, 검토 기록, 자료실, 암호화 열쇠가 이 아래에 있다
    pub data_dir: PathBuf,
    /// 처음 설정(첫 관리자 계정 만들기)을 앱에서 할 수 있게 하는 표. 데스크톱 앱이 이 컴퓨터에 서버를 띄울 때만 준다
    pub setup_token: Option<String>,
    /// 서버가 듣는 주소. 이 컴퓨터에서만 접속되는지 보고, 로컬 백엔드 실호출이 서버 자신의 포트로 가지 않게 막는다
    pub bind: SocketAddr,
    /// 서버가 다른 컴퓨터에서도 접속되게 떠 있을 때(공유 서버)도 '로컬 백엔드 실호출'을 허용한다. 호출은 서버 컴퓨터의 127.0.0.1 로 간다
    pub allow_live_backend: bool,
}

pub struct AppState {
    pub db: PgPool,
    pub cfg: Config,
    pub storage: Storage,
    pub secrets: SecretBox,
    pub git: Git,
    pub hosts: HostClient,
    pub aws_emulator: AwsEmulatorManager,
    /// 프로젝트마다 하나. 읽는 요청은 함께 들어오고, 세션 파일을 고쳐 쓰거나 받아 온 저장소를 새로 펴는 동안에는 혼자 들어온다
    locks: Mutex<HashMap<Uuid, Arc<tokio::sync::RwLock<()>>>>,
    /// 저장소마다 하나: 같은 사본에서 git 을 둘 이상 함께 돌리지 않는다(동기화와 올리기)
    repo_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// 로그인 실패 횟수(계정별). 잇달아 틀리면 잠시 받지 않는다
    failures: Mutex<HashMap<String, (u32, Instant)>>,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(db: PgPool, cfg: Config, storage: Storage, secrets: SecretBox, git: Git, hosts: HostClient) -> Self {
        let aws_emulator = AwsEmulatorManager::new(cfg.data_dir.clone());
        Self { db, cfg, storage, secrets, git, hosts, aws_emulator, locks: Mutex::default(), repo_locks: Mutex::default(), failures: Mutex::default() }
    }

    pub fn project_lock(&self, id: Uuid) -> Arc<tokio::sync::RwLock<()>> {
        self.locks.lock().unwrap().entry(id).or_default().clone()
    }
    pub fn repo_lock(&self, id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        self.repo_locks.lock().unwrap().entry(id).or_default().clone()
    }
    /// 받아 온 저장소를 두는 자리. 이름은 서버가 만든 번호뿐이다(사용자가 준 글자가 경로에 들어가지 않는다)
    pub fn repo_dir(&self, project: Uuid, repo: Uuid) -> PathBuf {
        self.cfg.data_dir.join("repos").join(project.to_string()).join(repo.to_string())
    }
    /// 설계 원본을 Git 저장소에서 받는 프로젝트의 검토 기록(세션, 확정본)을 두는 자리
    pub fn review_dir(&self, project: Uuid) -> PathBuf {
        self.cfg.data_dir.join("review").join(project.to_string())
    }

    const MAX_FAILURES: u32 = 5;
    const LOCK_FOR: Duration = Duration::from_secs(60);

    pub fn login_locked(&self, email: &str) -> bool {
        let mut map = self.failures.lock().unwrap();
        match map.get(email) {
            Some((n, at)) if *n >= Self::MAX_FAILURES && at.elapsed() < Self::LOCK_FOR => true,
            Some((n, at)) if *n >= Self::MAX_FAILURES && at.elapsed() >= Self::LOCK_FOR => {
                map.remove(email);
                false
            }
            _ => false,
        }
    }
    pub fn login_failed(&self, email: &str) {
        let mut map = self.failures.lock().unwrap();
        if map.len() > 10_000 {
            map.clear(); // 틀린 주소를 끝없이 보내 기억을 채우지 못하게
        }
        let entry = map.entry(email.to_string()).or_insert((0, Instant::now()));
        entry.0 += 1;
        entry.1 = Instant::now();
    }
    pub fn login_ok(&self, email: &str) {
        self.failures.lock().unwrap().remove(email);
    }

    pub async fn audit(&self, user: Option<Uuid>, project: Option<Uuid>, action: &str, detail: serde_json::Value) {
        let res = sqlx::query("insert into audit_log (user_id, project_id, action, detail) values ($1, $2, $3, $4)")
            .bind(user)
            .bind(project)
            .bind(action)
            .bind(detail)
            .execute(&self.db)
            .await;
        if let Err(err) = res {
            tracing::error!("기록을 남기지 못했습니다({action}): {err}");
        }
    }
}

// ---- 비밀번호 · 토큰 -------------------------------------------------------

pub fn hash_password(password: &str) -> AppResult<String> {
    if password.chars().count() < 10 {
        return Err(AppError::bad("비밀번호는 10자 이상이어야 합니다"));
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(password.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| anyhow::anyhow!("비밀번호 해시: {e}").into())
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok()).unwrap_or(false)
}

pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// DB에는 토큰의 해시만 둔다. DB를 읽은 사람이 그 값으로 로그인하지 못하게
pub fn token_hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

// ---- 로그인한 사람 ---------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub system_admin: bool,
    pub token_hash: String,
}

impl AuthUser {
    pub fn to_user(&self) -> User {
        User { id: self.id.to_string(), email: self.email.clone(), name: self.name.clone(), system_admin: self.system_admin, active: true }
    }
    pub fn system_permissions(&self) -> Vec<String> {
        if self.system_admin { vec![sysperm::USERS.into(), sysperm::PROJECTS.into(), sysperm::GIT_HOSTS.into()] } else { vec![] }
    }
    pub fn require_system_admin(&self) -> AppResult<()> {
        if self.system_admin { Ok(()) } else { Err(AppError::forbidden("시스템 관리자만 할 수 있습니다")) }
    }
}

pub fn token_of(parts: &Parts) -> Option<String> {
    if let Some(value) = parts.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some(token) = value.strip_prefix("Bearer ") {
            return Some(token.trim().to_string());
        }
    let cookies = parts.headers.get(header::COOKIE)?.to_str().ok()?;
    cookies.split(';').filter_map(|pair| pair.trim().split_once('=')).find(|(k, _)| *k == COOKIE).map(|(_, v)| v.to_string())
}

pub async fn user_of_token(db: &PgPool, token: &str) -> AppResult<Option<AuthUser>> {
    let hash = token_hash(token);
    let row = sqlx::query(
        "select u.id, u.email, u.name, u.system_admin from auth_sessions s join users u on u.id = s.user_id \
         where s.token_hash = $1 and s.expires_at > now() and u.active",
    )
    .bind(&hash)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| AuthUser { id: r.get("id"), email: r.get("email"), name: r.get("name"), system_admin: r.get("system_admin"), token_hash: hash }))
}

impl FromRequestParts<Shared> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, Self::Rejection> {
        let token = token_of(parts).ok_or_else(AppError::unauthorized)?;
        user_of_token(&state.db, &token).await?.ok_or_else(AppError::unauthorized)
    }
}

// ---- 프로젝트 접근 ---------------------------------------------------------

/// 설계 원본을 읽는 곳과 검토 기록을 쓰는 곳
#[derive(Debug, Clone)]
pub struct DesignSource {
    /// `versions/`, `design/` 이 있는 폴더
    pub root: PathBuf,
    /// 세션과 확정본을 쓰는 폴더
    pub store: PathBuf,
    /// 저장소에 올라와 있는 기록(읽기만). Git 저장소에서 받을 때만 있다
    pub repo_data: Option<PathBuf>,
    /// 설계 원본 저장소. Git 저장소에서 받을 때만 있다
    pub repo: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct ProjectCtx {
    pub id: Uuid,
    pub summary: ProjectSummary,
    /// 지금 읽을 수 있는 설계 원본. 저장소를 아직 받지 못했거나 연결하지 않았으면 없다
    pub design: Option<DesignSource>,
    /// 받아 왔지만 `design/` 도 `versions/` 도 없어 준비되지 않은 설계 저장소(예: 기존 코드 저장소를 '설계 원본'으로 넣음).
    /// 검토에는 쓰지 않고, 빈 설계 저장소에 첫 설계를 병합 요청으로 올릴 때만 쓴다
    pub unready_design: Option<DesignSource>,
    /// `git` · `folder` · `none`
    pub design_source: &'static str,
    /// 서버 컴퓨터의 폴더로 등록한 프로젝트의 그 폴더
    pub folder: Option<String>,
    pub settings: ProjectSettings,
    pub permissions: Vec<String>,
}

impl ProjectCtx {
    pub fn can(&self, permission: &str) -> bool {
        feedev_core::has(&self.permissions, permission)
    }
    pub fn require(&self, permission: &str, what: &str) -> AppResult<()> {
        if self.can(permission) { Ok(()) } else { Err(AppError::forbidden(format!("{what} 권한이 없습니다"))) }
    }
}

/// 이 사람이 볼 수 있는 프로젝트를 찾는다. 구성원이 아니면 없는 프로젝트와 똑같이 답한다(있다는 사실도 알리지 않는다).
pub async fn project_ctx(state: &AppState, user: &AuthUser, slug: &str) -> AppResult<ProjectCtx> {
    let missing = || AppError::not_found("없는 프로젝트입니다");
    let row = sqlx::query(
        "select p.id, p.slug, p.name, p.description, p.root_path, p.settings, p.archived, r.id as role_id, r.name as role_name, r.permissions, \
         d.id as design_repo, d.subdir as design_subdir \
         from projects p left join memberships m on m.project_id = p.id and m.user_id = $2 left join roles r on r.id = m.role_id \
         left join project_repos d on d.project_id = p.id and d.role = 'design' where p.slug = $1",
    )
    .bind(slug)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(missing)?;
    let role_id: Option<String> = row.get("role_id");
    // 시스템 관리자는 구성원이 아닌 프로젝트도 관리자 권한으로 본다
    let (role_id, role_name, mut permissions) = match role_id {
        Some(id) => (id, row.get::<String, _>("role_name"), row.get::<Vec<String>, _>("permissions")),
        None if user.system_admin => ("admin".to_string(), "관리자".to_string(), perm::ALL.iter().map(|p| p.to_string()).collect()),
        None => return Err(missing()),
    };
    // 시스템 관리자는 이 프로젝트의 역할과 상관없이 구성원과 설정을 관리한다(자기 역할을 낮춘 뒤에도 앱에서 되돌릴 수 있게).
    // 볼 수 있는 것(내부용 보기 등)은 역할을 따른다. 고객 역할로 회의용 화면을 미리 볼 수 있게
    if user.system_admin {
        for manage in [perm::MEMBER_MANAGE, perm::PROJECT_SETTINGS] {
            if !feedev_core::has(&permissions, manage) {
                permissions.push(manage.to_string());
            }
        }
    }
    let id: Uuid = row.get("id");
    let settings: ProjectSettings = serde_json::from_value(row.get("settings")).unwrap_or_default();
    let folder: Option<String> = row.get::<Option<String>, _>("root_path").filter(|f| !f.is_empty());
    // 설계 저장소를 연결했으면 그쪽이 원본이다. 받아 오기 전에는 원본이 없는 것으로 본다(폴더와 섞어 읽지 않는다).
    // 받아 왔어도 design/ 도 versions/ 도 없으면 설계 원본이 아니므로 준비됨으로 보지 않는다(저장소 줄에 경고가 남는다)
    let (design, unready_design, design_source) = match (row.get::<Option<Uuid>, _>("design_repo"), &folder) {
        (Some(repo), _) => {
            let dir = state.repo_dir(id, repo);
            let subdir: String = row.get::<Option<String>, _>("design_subdir").unwrap_or_default();
            let root = if subdir.is_empty() { dir.clone() } else { dir.join(subdir) };
            let synced = dir.join(".git").exists();
            let ready = synced && is_design_tree(&root);
            let source = DesignSource { repo_data: Some(root.join("data")), root, store: state.review_dir(id), repo: Some(repo) };
            match (ready, synced) {
                (true, _) => (Some(source), None, "git"),
                (false, true) => (None, Some(source), "git"),
                (false, false) => (None, None, "git"),
            }
        }
        (None, Some(folder)) => {
            let root = PathBuf::from(folder);
            (Some(DesignSource { store: root.join("data"), root, repo_data: None, repo: None }), None, "folder")
        }
        (None, None) => (None, None, "none"),
    };
    Ok(ProjectCtx {
        id,
        summary: ProjectSummary { id: id.to_string(), slug: row.get("slug"), name: row.get("name"), description: row.get("description"), archived: row.get("archived"), role_id, role_name },
        design,
        unready_design,
        design_source,
        folder,
        settings,
        permissions,
    })
}

/// 설계 원본으로 읽을 수 있는 폴더인지: `design/`(작업본)이나 `versions/`(고정 버전)가 있어야 한다
pub fn is_design_tree(root: &Path) -> bool {
    root.join("design").is_dir() || root.join("versions").is_dir()
}

pub fn valid_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 40
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn clean_email(email: &str) -> AppResult<String> {
    let email = email.trim().to_lowercase();
    let ok = email.len() <= 200 && email.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !email.contains(char::is_whitespace));
    if ok { Ok(email) } else { Err(AppError::bad("이메일 형식이 맞지 않습니다")) }
}
