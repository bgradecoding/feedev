//! 계정, 프로젝트, 구성원, 자료실.

use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use feedev_core::{
    CreateProject, CreateUser, FileEntry, LoginRequest, LoginResponse, Me, Member, ProjectDetail, ProjectFolder, ProjectSettings, ProjectSummary, Role, SetMember, SetupRequest, SetupStatus, Ticket, UpdateProject, UpdateUser, User, perm,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    state::{AuthUser, COOKIE, Shared, clean_email, hash_password, new_token, project_ctx, token_hash, valid_slug, verify_password},
};

fn cookie(state: &Shared, token: &str, max_age: i64) -> HeaderValue {
    let secure = if state.cfg.cookie_secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}")).expect("쿠키 값")
}

pub fn name_of(value: &str, max: usize, what: &str) -> AppResult<String> {
    let v: String = value.trim().chars().take(max).collect();
    if v.is_empty() { Err(AppError::bad(format!("{what} 값이 필요합니다"))) } else { Ok(v) }
}

/// 프로젝트 이름과 설명은 고객 화면(포털 목록, 검토 화면 제목)과 설계 문서에 보인다. 회의에 보이는 글과 같은 내부 표기 검사를 한다
fn customer_text(policy: &feedev_core::design::check::CheckPolicy, value: &str, what: &str) -> AppResult<()> {
    match policy.visible_text_hit(value) {
        Some(hit) => Err(AppError::bad(format!("{what}에 내부 표기 '{hit}' 가 있습니다. 이 글은 고객 화면과 설계 문서에 보이므로 다른 말로 쓰십시오"))),
        None => Ok(()),
    }
}

// ---- 로그인 --------------------------------------------------------------

async fn open_session(state: &Shared, user_id: Uuid, client: &str) -> AppResult<(String, i64)> {
    // 데스크톱 앱은 7일, 브라우저는 12시간
    let hours: i64 = if client == "desktop" { 24 * 7 } else { 12 };
    let token = new_token();
    sqlx::query("insert into auth_sessions (token_hash, user_id, client, expires_at) values ($1, $2, $3, now() + make_interval(hours => $4))")
        .bind(token_hash(&token))
        .bind(user_id)
        .bind(client)
        .bind(hours as i32)
        .execute(&state.db)
        .await?;
    Ok((token, hours * 3600))
}

pub async fn login(State(state): State<Shared>, Json(body): Json<LoginRequest>) -> AppResult<Response> {
    // 계정이 없을 때와 비밀번호가 틀렸을 때를 같은 말로 답한다(어느 주소가 등록되어 있는지 알리지 않는다)
    let wrong = || AppError::new(StatusCode::UNAUTHORIZED, "이메일 또는 비밀번호가 맞지 않습니다");
    let email = clean_email(&body.email).map_err(|_| wrong())?;
    if state.login_locked(&email) {
        return Err(AppError::new(StatusCode::TOO_MANY_REQUESTS, "로그인을 여러 번 틀렸습니다. 1분 뒤에 다시 해 주십시오"));
    }
    let row = sqlx::query("select id, email, name, system_admin, password_hash from users where email = $1 and active and auth_provider = 'local'").bind(&email).fetch_optional(&state.db).await?;
    let hash: Option<String> = row.as_ref().and_then(|r| r.get("password_hash"));
    // 계정이 없어도 같은 시간이 걸리게 해시 확인을 한 번 한다
    let ok = verify_password(hash.as_deref().unwrap_or("$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$Zm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFyZm8"), &body.password);
    let Some(row) = row.filter(|_| ok && hash.is_some()) else {
        state.login_failed(&email);
        state.audit(None, None, "login.failed", json!({ "email": email })).await;
        return Err(wrong());
    };
    state.login_ok(&email);
    let id: Uuid = row.get("id");
    let client = if body.client == "desktop" { "desktop" } else { "web" };
    let (token, max_age) = open_session(&state, id, client).await?;
    state.audit(Some(id), None, "login", json!({ "client": client })).await;
    let user = User { id: id.to_string(), email: row.get("email"), name: row.get("name"), system_admin: row.get("system_admin"), active: true };
    let mut res = Json(LoginResponse { token: token.clone(), user }).into_response();
    res.headers_mut().insert(header::SET_COOKIE, cookie(&state, &token, max_age));
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

// ---- 처음 설정 ------------------------------------------------------------

/// 로그인 없이 볼 수 있다. 계정 수 말고는 아무것도 알리지 않는다
pub async fn setup_status(State(state): State<Shared>) -> AppResult<Json<SetupStatus>> {
    let users: i64 = sqlx::query_scalar("select count(*) from users").fetch_one(&state.db).await?;
    Ok(Json(SetupStatus { service: "feedev".into(), version: env!("CARGO_PKG_VERSION").into(), needs_setup: users == 0, can_setup: users == 0 && state.cfg.setup_token.is_some() }))
}

/// 첫 관리자 계정을 만든다. 계정이 하나도 없을 때, 서버를 띄운 앱이 아는 표를 가져온 요청만 받는다.
/// 따로 띄운 서버에는 표가 없어서 이 길이 닫혀 있다(그때는 서버에서 `user-add --system-admin` 으로 만든다).
pub async fn setup(State(state): State<Shared>, Json(body): Json<SetupRequest>) -> AppResult<Response> {
    let expected = state.cfg.setup_token.as_deref().ok_or_else(|| AppError::forbidden("이 서버에서는 앱으로 처음 설정을 할 수 없습니다. 서버에서 관리자 계정을 만드십시오"))?;
    // 글자 수에 따라 걸리는 시간이 달라지지 않게 해시끼리 견준다
    if token_hash(&body.token) != token_hash(expected) {
        return Err(AppError::forbidden("처음 설정을 할 수 있는 요청이 아닙니다"));
    }
    let email = clean_email(&body.email)?;
    let name = name_of(&body.name, 60, "이름")?;
    let hash = hash_password(&body.password)?;
    let id = Uuid::new_v4();
    // 계정이 하나도 없을 때만 들어간다. 둘이 동시에 와도 하나만 된다.
    // 첫 관리자는 비밀번호를 스스로 정했으므로 처음 비밀번호 표시(must_change_password)를 켜지 않는다
    let made = sqlx::query("insert into users (id, email, name, password_hash, system_admin, must_change_password) select $1, $2, $3, $4, true, false where not exists (select 1 from users)").bind(id).bind(&email).bind(&name).bind(hash).execute(&state.db).await?;
    if made.rows_affected() == 0 {
        return Err(AppError::conflict("이미 계정이 있습니다. 로그인하십시오"));
    }
    let (token, max_age) = open_session(&state, id, "desktop").await?;
    state.audit(Some(id), None, "setup", json!({ "email": email })).await;
    let mut res = (StatusCode::CREATED, Json(LoginResponse { token: token.clone(), user: User { id: id.to_string(), email, name, system_admin: true, active: true } })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, cookie(&state, &token, max_age));
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

pub async fn logout(State(state): State<Shared>, user: AuthUser) -> AppResult<Response> {
    sqlx::query("delete from auth_sessions where token_hash = $1").bind(&user.token_hash).execute(&state.db).await?;
    let mut res = Json(json!({ "ok": true })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, cookie(&state, "", 0));
    Ok(res)
}

/// 데스크톱 앱의 웹뷰에 로그인을 넘길 때 쓰는 한 번짜리 표(1분)
pub async fn ticket(State(state): State<Shared>, user: AuthUser) -> AppResult<Json<Ticket>> {
    let ticket = new_token();
    sqlx::query("delete from auth_tickets where expires_at < now()").execute(&state.db).await?;
    sqlx::query("insert into auth_tickets (ticket_hash, user_id, expires_at) values ($1, $2, now() + interval '1 minute')").bind(token_hash(&ticket)).bind(user.id).execute(&state.db).await?;
    Ok(Json(Ticket { ticket }))
}

#[derive(Deserialize)]
pub struct Next {
    #[serde(default)]
    next: String,
}

pub async fn use_ticket(State(state): State<Shared>, Path(ticket): Path<String>, Query(q): Query<Next>) -> AppResult<Response> {
    let row = sqlx::query("delete from auth_tickets where ticket_hash = $1 and expires_at > now() returning user_id").bind(token_hash(&ticket)).fetch_optional(&state.db).await?;
    let user_id: Uuid = row.ok_or_else(|| AppError::forbidden("쓸 수 없는 표입니다"))?.get("user_id");
    let (token, max_age) = open_session(&state, user_id, "webview").await?;
    // 이 서버 안의 주소로만 보낸다(밖으로 보내는 주소를 받지 않는다)
    let next = if q.next.starts_with('/') && !q.next.starts_with("//") && !q.next.contains('\\') { q.next } else { "/".to_string() };
    let mut res = Redirect::to(&next).into_response();
    res.headers_mut().insert(header::SET_COOKIE, cookie(&state, &token, max_age));
    Ok(res)
}

// ---- 나 · 프로젝트 --------------------------------------------------------

async fn projects_of(state: &Shared, user: &AuthUser) -> AppResult<Vec<ProjectSummary>> {
    let rows = sqlx::query(
        "select p.id, p.slug, p.name, p.description, p.archived, r.id as role_id, r.name as role_name \
         from projects p left join memberships m on m.project_id = p.id and m.user_id = $1 left join roles r on r.id = m.role_id \
         where m.user_id is not null or $2 order by p.archived, p.name",
    )
    .bind(user.id)
    .bind(user.system_admin)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| ProjectSummary {
            id: r.get::<Uuid, _>("id").to_string(),
            slug: r.get("slug"),
            name: r.get("name"),
            description: r.get("description"),
            archived: r.get("archived"),
            role_id: r.get::<Option<String>, _>("role_id").unwrap_or_else(|| "admin".into()),
            role_name: r.get::<Option<String>, _>("role_name").unwrap_or_else(|| "관리자".into()),
        })
        .collect())
}

/// 프로젝트 등록 화면에서 고른 폴더와 대조할 목록. Git 설계 저장소가 있으면 기존 폴더는 원본이 아니다.
/// project_ctx와 같이 시스템 관리자도 프로젝트에 구성원으로 들어가 있으면 그 역할로 분석 이력을 본다.
pub async fn project_folders(State(state): State<Shared>, user: AuthUser) -> AppResult<Json<Vec<ProjectFolder>>> {
    user.require_system_admin()?;
    let rows = sqlx::query(
        "select p.slug, p.name, p.root_path, p.archived, \
                case when m.user_id is null or $2 = any(r.permissions) \
                     then (select count(*) from analysis_reports a where a.project_id = p.id) end as analysis_count \
         from projects p left join memberships m on m.project_id = p.id and m.user_id = $1 left join roles r on r.id = m.role_id \
         where p.root_path <> '' and not exists (select 1 from project_repos d where d.project_id = p.id and d.role = 'design') \
         order by p.archived, p.name, p.slug",
    )
    .bind(user.id)
    .bind(perm::DESIGN_INTERNAL)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows
        .into_iter()
        .map(|r| ProjectFolder {
            slug: r.get("slug"),
            name: r.get("name"),
            root_path: r.get("root_path"),
            archived: r.get("archived"),
            analysis_count: r.get("analysis_count"),
        })
        .collect()))
}

pub async fn me(State(state): State<Shared>, user: AuthUser) -> AppResult<Json<Me>> {
    let system_permissions = user.system_permissions();
    // 시스템 관리자가 만들어 주거나 다시 정해 준 비밀번호인지. 앱은 이 값이 참이면 먼저 [내 계정]에서 비밀번호를 바꾸게 한다
    let must_change_password: bool = sqlx::query_scalar("select must_change_password from users where id = $1").bind(user.id).fetch_optional(&state.db).await?.unwrap_or(false);
    Ok(Json(Me { menu: feedev_core::global_menu(&system_permissions), projects: projects_of(&state, &user).await?, user: user.to_user(), system_permissions, must_change_password }))
}

pub async fn roles(State(state): State<Shared>, _user: AuthUser) -> AppResult<Json<Vec<Role>>> {
    let rows = sqlx::query("select id, name, description, permissions, builtin from roles order by builtin desc, id").fetch_all(&state.db).await?;
    Ok(Json(rows.into_iter().map(|r| Role { id: r.get("id"), name: r.get("name"), description: r.get("description"), permissions: r.get("permissions"), builtin: r.get("builtin") }).collect()))
}

fn check_root(path: &str) -> AppResult<String> {
    let p = std::path::Path::new(path.trim());
    if !p.is_absolute() || !p.is_dir() {
        return Err(AppError::bad("설계 저장소 폴더가 없습니다. 서버가 있는 컴퓨터의 전체 경로를 적으십시오"));
    }
    Ok(p.to_string_lossy().into_owned())
}

// ---- 이 컴퓨터 서버 · 설계 작업 폴더 ---------------------------------------------

/// 데스크톱 앱이 이 컴퓨터에 띄운 서버인지(serve 의 `--auto-project-folders`, `FEEDEV_AUTO_PROJECT_FOLDERS`).
/// 켜져 있으면 폴더 없이 만든 프로젝트에 `<자료 폴더>/projects/<주소>/` 설계 작업 폴더를 만들어 준다
static AUTO_PROJECT_FOLDERS: AtomicBool = AtomicBool::new(false);

pub fn set_auto_project_folders(on: bool) {
    AUTO_PROJECT_FOLDERS.store(on, Ordering::Relaxed);
}

pub fn auto_project_folders() -> bool {
    AUTO_PROJECT_FOLDERS.load(Ordering::Relaxed)
}

/// 설계 원본이 없을 때의 안내(화면마다 처방이 다르지 않게 한 문구로 맞춘다)
pub fn no_design_message() -> &'static str {
    if auto_project_folders() {
        "이 프로젝트에는 아직 설계 원본이 없습니다. [분석 · 설계]에서 설계 작업 폴더를 정하십시오"
    } else {
        "이 프로젝트에는 아직 설계 원본이 없습니다. 관리자에게 설계 폴더 지정이나 설계 저장소 연결을 요청하십시오"
    }
}

/// 기존 코드 저장소로 보이는 폴더를 설계 작업 폴더로 쓰려 할 때의 안내. 판정은 `feedev_core::design::code_folder_signal`(데스크톱과 같은 기준)이 한다
pub fn code_folder_message(signal: &str) -> String {
    format!("이 폴더는 기존 코드 저장소로 보입니다(예: {signal}). 설계 작업 폴더는 기존 코드와 다른 빈 폴더로 정하십시오. 기존 코드는 [분석 · 설계]에서 AS-IS 폴더로 연결합니다.")
}

/// 프로젝트 만들기 요청. `allowCodeFolder` 는 기존 코드 폴더를 일부러 설계 폴더로 쓸 때(고급·API용)
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectBody {
    #[serde(flatten)]
    pub project: CreateProject,
    #[serde(default)]
    pub allow_code_folder: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectBody {
    #[serde(flatten)]
    pub project: UpdateProject,
    #[serde(default)]
    pub allow_code_folder: bool,
}

pub async fn create_project(State(state): State<Shared>, user: AuthUser, Json(body): Json<CreateProjectBody>) -> AppResult<(StatusCode, Json<ProjectSummary>)> {
    user.require_system_admin()?;
    let allow_code_folder = body.allow_code_folder;
    let body = body.project;
    if !valid_slug(&body.slug) {
        return Err(AppError::bad("프로젝트 주소는 영문 소문자로 시작하고 소문자·숫자·붙임표만 씁니다(40자까지)"));
    }
    let policy = feedev_core::design::check::CheckPolicy::default();
    customer_text(&policy, &body.name, "프로젝트 이름")?;
    customer_text(&policy, &body.description, "프로젝트 설명")?;
    let name = name_of(&body.name, 100, "프로젝트 이름")?;
    // 폴더를 비우면: 이 컴퓨터 서버는 앱 폴더 안에 새 설계 작업 폴더를 만들고, 다른 서버는 [저장소]에서 Git 저장소를 연결해 받는다
    let root = if !body.root_path.trim().is_empty() {
        let root = check_root(&body.root_path)?;
        if !allow_code_folder && let Some(signal) = feedev_core::design::code_folder_signal(std::path::Path::new(&root)) {
            return Err(AppError::bad(code_folder_message(&signal)));
        }
        Some(root)
    } else if auto_project_folders() {
        let dir = state.cfg.data_dir.join("projects").join(&body.slug);
        let taken: Option<Uuid> = sqlx::query_scalar("select id from projects where slug = $1").bind(&body.slug).fetch_optional(&state.db).await?;
        if taken.is_some() {
            return Err(AppError::conflict("이미 쓰는 프로젝트 주소입니다"));
        }
        std::fs::create_dir_all(&dir).map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("설계 작업 폴더를 만들지 못했습니다: {e}")))?;
        Some(dir.to_string_lossy().into_owned())
    } else {
        None
    };
    let id = Uuid::new_v4();
    let description: String = body.description.trim().chars().take(500).collect();
    let res = sqlx::query("insert into projects (id, slug, name, description, root_path) values ($1, $2, $3, $4, $5)").bind(id).bind(&body.slug).bind(&name).bind(&description).bind(&root).execute(&state.db).await;
    match res {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => return Err(AppError::conflict("이미 쓰는 프로젝트 주소입니다")),
        other => other?,
    };
    // 만든 사람을 관리자로 넣는다
    sqlx::query("insert into memberships (project_id, user_id, role_id) values ($1, $2, 'admin')").bind(id).bind(user.id).execute(&state.db).await?;
    state.audit(Some(user.id), Some(id), "project.create", json!({ "slug": body.slug })).await;
    Ok((StatusCode::CREATED, Json(ProjectSummary { id: id.to_string(), slug: body.slug, name, description, archived: false, role_id: "admin".into(), role_name: "관리자".into() })))
}

pub async fn project(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<ProjectDetail>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let manage = ctx.can(perm::PROJECT_SETTINGS);
    Ok(Json(ProjectDetail {
        menu: feedev_core::project_menu(&ctx.permissions),
        root_path: if manage { ctx.folder.clone() } else { None },
        settings: manage.then(|| ctx.settings.clone()),
        design_source: ctx.design_source.into(),
        design_ready: ctx.design.is_some(),
        summary: ctx.summary,
        permissions: ctx.permissions,
    }))
}

pub async fn update_project(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<UpdateProjectBody>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::PROJECT_SETTINGS, "프로젝트 설정")?;
    let allow_code_folder = body.allow_code_folder;
    let body = body.project;
    // 바꾸는 이름·설명에도 같은 검사를 한다(프로젝트의 검사 설정을 따른다. 그대로 둔 값은 다시 보지 않는다)
    let policy = ctx.design.as_ref().map(|d| feedev_core::design::check::CheckPolicy::load(&d.root.join("design"))).unwrap_or_default();
    if let Some(changed) = body.name.as_deref().filter(|n| n.trim() != ctx.summary.name) {
        customer_text(&policy, changed, "프로젝트 이름")?;
    }
    if let Some(changed) = body.description.as_deref().filter(|d| d.trim() != ctx.summary.description) {
        customer_text(&policy, changed, "프로젝트 설명")?;
    }
    let name = body.name.as_deref().map(|n| name_of(n, 100, "프로젝트 이름")).transpose()?;
    // 저장소 폴더는 서버 컴퓨터의 경로라서 시스템 관리자만 바꾼다. 빈 문자열이면 폴더 연결을 해제한다
    let (change_root, root): (bool, Option<String>) = match body.root_path.as_deref() {
        Some(path) => {
            user.require_system_admin()?;
            if path.trim().is_empty() {
                (true, None)
            } else {
                let root = check_root(path)?;
                // 지금 폴더를 그대로 다시 보낸 것은 막지 않는다(이미 쓰던 폴더)
                if !allow_code_folder && ctx.folder.as_deref() != Some(root.as_str()) && let Some(signal) = feedev_core::design::code_folder_signal(std::path::Path::new(&root)) {
                    return Err(AppError::bad(code_folder_message(&signal)));
                }
                (true, Some(root))
            }
        }
        None => (false, None),
    };
    let settings = body.settings.map(|s: ProjectSettings| serde_json::to_value(s)).transpose()?;
    sqlx::query("update projects set name = coalesce($2, name), description = coalesce($3, description), root_path = case when $4 then $5 else root_path end, archived = coalesce($6, archived), settings = coalesce($7, settings) where id = $1")
        .bind(ctx.id)
        .bind(name)
        .bind(body.description.map(|d| d.trim().chars().take(500).collect::<String>()))
        .bind(change_root)
        .bind(root)
        .bind(body.archived)
        .bind(settings)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "project.update", json!({})).await;
    Ok(Json(json!({ "ok": true })))
}

// ---- 구성원 --------------------------------------------------------------

pub async fn members(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<Member>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::MEMBER_MANAGE, "구성원 관리")?;
    let rows = sqlx::query("select u.id, u.email, u.name, u.active, r.id as role_id, r.name as role_name from memberships m join users u on u.id = m.user_id join roles r on r.id = m.role_id where m.project_id = $1 order by r.id, u.name")
        .bind(ctx.id)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(rows.into_iter().map(|r| Member { user_id: r.get::<Uuid, _>("id").to_string(), email: r.get("email"), name: r.get("name"), role_id: r.get("role_id"), role_name: r.get("role_name"), active: r.get("active") }).collect()))
}

/// 구성원을 넣거나 역할을 바꾼다. 계정은 시스템 관리자가 먼저 만들어 둔다.
pub async fn set_member(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<SetMember>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::MEMBER_MANAGE, "구성원 관리")?;
    let email = clean_email(&body.email)?;
    let target: Option<Uuid> = sqlx::query_scalar("select id from users where email = $1").bind(&email).fetch_optional(&state.db).await?;
    let target = target.ok_or_else(|| AppError::not_found("등록되지 않은 계정입니다. 시스템 관리자에게 계정을 먼저 요청하십시오"))?;
    let role_ok: Option<String> = sqlx::query_scalar("select id from roles where id = $1").bind(&body.role_id).fetch_optional(&state.db).await?;
    if role_ok.is_none() {
        return Err(AppError::bad("없는 역할입니다"));
    }
    // 관리자의 역할을 바꾸면 그 프로젝트에 관리자가 남는지 본다. 누가 바꾸든(시스템 관리자가 자기 역할을 바꿀 때도) 같다
    if body.role_id != "admin" {
        let current: Option<String> = sqlx::query_scalar("select role_id from memberships where project_id = $1 and user_id = $2").bind(ctx.id).bind(target).fetch_optional(&state.db).await?;
        if current.as_deref() == Some("admin") {
            guard_last_admin(&state, ctx.id, target).await?;
        }
    }
    sqlx::query("insert into memberships (project_id, user_id, role_id) values ($1, $2, $3) on conflict (project_id, user_id) do update set role_id = excluded.role_id").bind(ctx.id).bind(target).bind(&body.role_id).execute(&state.db).await?;
    state.audit(Some(user.id), Some(ctx.id), "member.set", json!({ "email": email, "role": body.role_id })).await;
    Ok(Json(json!({ "ok": true })))
}

/// 마지막 관리자가 빠지면 프로젝트를 관리할 사람이 없어진다
async fn guard_last_admin(state: &Shared, project: Uuid, leaving: Uuid) -> AppResult<()> {
    let others: i64 = sqlx::query_scalar("select count(*) from memberships where project_id = $1 and role_id = 'admin' and user_id <> $2").bind(project).bind(leaving).fetch_one(&state.db).await?;
    if others == 0 { Err(AppError::conflict("프로젝트에 관리자가 한 명은 있어야 합니다. 다른 구성원을 먼저 관리자로 정한 뒤 바꾸십시오")) } else { Ok(()) }
}

pub async fn remove_member(State(state): State<Shared>, user: AuthUser, Path((slug, user_id)): Path<(String, Uuid)>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::MEMBER_MANAGE, "구성원 관리")?;
    let role: Option<String> = sqlx::query_scalar("select role_id from memberships where project_id = $1 and user_id = $2").bind(ctx.id).bind(user_id).fetch_optional(&state.db).await?;
    match role.as_deref() {
        None => return Err(AppError::not_found("구성원이 아닙니다")),
        Some("admin") => guard_last_admin(&state, ctx.id, user_id).await?,
        _ => {}
    }
    sqlx::query("delete from memberships where project_id = $1 and user_id = $2").bind(ctx.id).bind(user_id).execute(&state.db).await?;
    state.audit(Some(user.id), Some(ctx.id), "member.remove", json!({ "userId": user_id })).await;
    Ok(Json(json!({ "ok": true })))
}

// ---- 계정(시스템 관리자) ----------------------------------------------------

pub async fn users(State(state): State<Shared>, user: AuthUser) -> AppResult<Json<Vec<User>>> {
    user.require_system_admin()?;
    let rows = sqlx::query("select id, email, name, system_admin, active from users order by active desc, name").fetch_all(&state.db).await?;
    Ok(Json(rows.into_iter().map(|r| User { id: r.get::<Uuid, _>("id").to_string(), email: r.get("email"), name: r.get("name"), system_admin: r.get("system_admin"), active: r.get("active") }).collect()))
}

/// 계정을 만든다. `must_change_password` 를 켜면 그 사람이 처음 로그인했을 때 앱이 비밀번호를 먼저 바꾸게 한다
/// (남이 정해 준 처음 비밀번호. 첫 설정의 첫 관리자처럼 스스로 정한 비밀번호는 끈다)
pub async fn insert_user(db: &sqlx::PgPool, body: &CreateUser, must_change_password: bool) -> AppResult<User> {
    let email = clean_email(&body.email)?;
    let name = name_of(&body.name, 60, "이름")?;
    let hash = hash_password(&body.password)?;
    let id = Uuid::new_v4();
    let res = sqlx::query("insert into users (id, email, name, password_hash, system_admin, must_change_password) values ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(&email)
        .bind(&name)
        .bind(hash)
        .bind(body.system_admin)
        .bind(must_change_password)
        .execute(db)
        .await;
    match res {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(AppError::conflict("이미 등록된 이메일입니다")),
        Err(err) => Err(err.into()),
        Ok(_) => Ok(User { id: id.to_string(), email, name, system_admin: body.system_admin, active: true }),
    }
}

pub async fn create_user(State(state): State<Shared>, user: AuthUser, Json(body): Json<CreateUser>) -> AppResult<(StatusCode, Json<User>)> {
    user.require_system_admin()?;
    // 시스템 관리자가 정해 준 처음 비밀번호다. 그 사람이 처음 로그인하면 앱이 먼저 바꾸게 한다
    let created = insert_user(&state.db, &body, true).await?;
    state.audit(Some(user.id), None, "user.create", json!({ "email": created.email, "mustChangePassword": true })).await;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn update_user(State(state): State<Shared>, user: AuthUser, Path(id): Path<Uuid>, Json(body): Json<UpdateUser>) -> AppResult<Json<Value>> {
    // 자기 이름과 비밀번호는 스스로 바꾼다. 그 밖에는 시스템 관리자만
    let own = id == user.id;
    if !(own && body.system_admin.is_none() && body.active.is_none()) {
        user.require_system_admin()?;
    }
    if own && (body.system_admin == Some(false) || body.active == Some(false)) {
        return Err(AppError::conflict("자기 계정의 관리자 권한을 빼거나 계정을 멈출 수 없습니다"));
    }
    let name = body.name.as_deref().map(|n| name_of(n, 60, "이름")).transpose()?;
    // 자기 비밀번호를 바꿀 때는 지금 비밀번호를 다시 받는다(열어 둔 화면을 남이 만져 비밀번호를 바꾸지 못하게)
    if own && body.password.is_some() {
        let current: Option<String> = sqlx::query_scalar("select password_hash from users where id = $1").bind(id).fetch_optional(&state.db).await?.flatten();
        let given = body.current_password.as_deref().ok_or_else(|| AppError::bad("지금 비밀번호를 함께 적으십시오"))?;
        if !current.is_some_and(|hash| verify_password(&hash, given)) {
            return Err(AppError::forbidden("지금 비밀번호가 맞지 않습니다"));
        }
    }
    let hash = body.password.as_deref().map(hash_password).transpose()?;
    // 처음 비밀번호 표시: 본인이 자기 비밀번호를 바꾸면 끈다. 시스템 관리자가 남의 비밀번호를 다시 정해 주면 켠다(그 사람이 다음에 로그인하면 바꾸게)
    let must_change_password: Option<bool> = hash.as_ref().map(|_| !own);
    let done = sqlx::query(
        "update users set name = coalesce($2, name), password_hash = coalesce($3, password_hash), system_admin = coalesce($4, system_admin), active = coalesce($5, active), \
         must_change_password = coalesce($6, must_change_password) where id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(&hash)
    .bind(body.system_admin)
    .bind(body.active)
    .bind(must_change_password)
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("없는 계정입니다"));
    }
    // 비밀번호를 바꾸거나 계정을 멈추면 열려 있던 로그인을 모두 닫는다(지금 이 로그인은 남긴다)
    if hash.is_some() || body.active == Some(false) {
        sqlx::query("delete from auth_sessions where user_id = $1 and token_hash <> $2").bind(id).bind(&user.token_hash).execute(&state.db).await?;
    }
    state.audit(Some(user.id), None, "user.update", json!({ "userId": id, "password": hash.is_some(), "mustChangePassword": must_change_password })).await;
    Ok(Json(json!({ "ok": true })))
}

// ---- 자료실 --------------------------------------------------------------

const CATEGORIES: &[&str] = &["rfp", "requirement", "as-is", "etc"];
pub const MAX_UPLOAD: usize = 256 * 1024 * 1024;

pub async fn files(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<FileEntry>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::FILES_READ, "자료실 보기")?;
    let rows = sqlx::query("select f.id, f.name, f.category, f.size, f.content_type, f.note, coalesce(u.name, '') as uploaded_by, f.uploaded_at from project_files f left join users u on u.id = f.uploaded_by where f.project_id = $1 order by f.uploaded_at desc")
        .bind(ctx.id)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| FileEntry {
                id: r.get::<Uuid, _>("id").to_string(),
                name: r.get("name"),
                category: r.get("category"),
                size: r.get("size"),
                content_type: r.get("content_type"),
                note: r.get("note"),
                uploaded_by: r.get("uploaded_by"),
                uploaded_at: r.get::<chrono::DateTime<chrono::Utc>, _>("uploaded_at").to_rfc3339(),
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    name: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    note: String,
}

/// 파일 내용을 요청 본문에 그대로 싣는다. 이름과 구분은 주소의 값으로 받는다.
pub async fn upload(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Query(q): Query<UploadQuery>, headers: HeaderMap, body: Bytes) -> AppResult<(StatusCode, Json<Value>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::FILES_WRITE, "자료 올리기")?;
    // 이름은 목록에 보이는 글자일 뿐이다. 저장하는 자리에는 쓰지 않는다
    let name: String = q.name.trim().chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\')).take(200).collect();
    if name.is_empty() {
        return Err(AppError::bad("파일 이름이 필요합니다"));
    }
    let category = if q.category.is_empty() { "etc" } else { q.category.as_str() };
    if !CATEGORIES.contains(&category) {
        return Err(AppError::bad("자료 구분이 맞지 않습니다"));
    }
    if body.is_empty() {
        return Err(AppError::bad("빈 파일은 올릴 수 없습니다"));
    }
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).filter(|v| v.len() <= 100).unwrap_or("application/octet-stream").to_string();
    let id = Uuid::new_v4();
    let key = format!("{}/{}", ctx.id, id);
    let size = body.len() as i64;
    state.storage.put(&key, body.to_vec(), &content_type).await?;
    sqlx::query("insert into project_files (id, project_id, name, category, size, content_type, note, storage_key, uploaded_by) values ($1, $2, $3, $4, $5, $6, $7, $8, $9)")
        .bind(id)
        .bind(ctx.id)
        .bind(&name)
        .bind(category)
        .bind(size)
        .bind(&content_type)
        .bind(q.note.trim().chars().take(500).collect::<String>())
        .bind(&key)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "file.upload", json!({ "name": name, "size": size, "category": category })).await;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

pub async fn download(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Response> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::FILES_READ, "자료실 보기")?;
    let row = sqlx::query("select name, storage_key from project_files where id = $1 and project_id = $2").bind(id).bind(ctx.id).fetch_optional(&state.db).await?.ok_or_else(|| AppError::not_found("없는 자료입니다"))?;
    let bytes = state.storage.get(row.get("storage_key")).await?;
    state.audit(Some(user.id), Some(ctx.id), "file.download", json!({ "fileId": id })).await;
    let name: String = row.get("name");
    // 올린 파일을 브라우저가 화면으로 열지 않게 늘 내려받기로 준다(올린 HTML이 이 서버의 이름으로 실행되지 않게)
    let disposition = format!("attachment; filename*=UTF-8''{}", percent(&name));
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream")),
            (header::CONTENT_DISPOSITION, HeaderValue::from_str(&disposition).unwrap_or(HeaderValue::from_static("attachment"))),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        bytes,
    )
        .into_response())
}

fn percent(name: &str) -> String {
    name.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub async fn delete_file(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::FILES_WRITE, "자료 지우기")?;
    let row = sqlx::query("delete from project_files where id = $1 and project_id = $2 returning storage_key, name").bind(id).bind(ctx.id).fetch_optional(&state.db).await?.ok_or_else(|| AppError::not_found("없는 자료입니다"))?;
    state.storage.delete(row.get("storage_key")).await?;
    state.audit(Some(user.id), Some(ctx.id), "file.delete", json!({ "name": row.get::<String, _>("name") })).await;
    Ok(Json(json!({ "ok": true })))
}
