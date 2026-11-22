//! 프로젝트 단위의 검토 주소(`/p/<프로젝트>/…`)와 파일 내보내기.
//! 브라우저로 들어오는 고객과 데스크톱 앱의 가운데 웹뷰가 같은 주소를 쓴다.

use std::path::{Path as FsPath, PathBuf};

use axum::{
    Json,
    extract::{Path, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use feedev_core::perm;
use serde::Deserialize;
use serde_json::Value;

use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard};

use crate::{
    error::{AppError, AppResult},
    gitapi,
    review::Rv,
    state::{AuthUser, ProjectCtx, Shared, project_ctx, token_of, user_of_token},
};

fn mime(path: &FsPath) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// `base` 아래의 파일만 내보낸다. 상위 폴더 조각, 역슬래시, 바깥을 가리키는 링크는 받지 않는다.
fn serve(base: &FsPath, rel: &str) -> AppResult<Response> {
    if rel.split('/').any(|part| part.is_empty() || part == "." || part == ".." || part.contains(['\\', '\0'])) {
        return Err(AppError::not_found("없는 주소입니다"));
    }
    let base = base.canonicalize().map_err(|_| AppError::not_found("없는 파일입니다"))?;
    let file = base.join(rel).canonicalize().map_err(|_| AppError::not_found("없는 파일입니다"))?;
    if !file.starts_with(&base) {
        return Err(AppError::forbidden("접근할 수 없는 경로입니다"));
    }
    if !file.is_file() {
        return Err(AppError::not_found("없는 파일입니다"));
    }
    let bytes = std::fs::read(&file)?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime(&file))),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            (header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
        ],
        bytes,
    )
        .into_response())
}

/// 이 사람의 권한으로 이 프로젝트의 검토 기록을 다루는 손잡이. 설계 원본이 아직 없으면 그 까닭을 답한다.
pub fn rv_of(ctx: &ProjectCtx, user: &AuthUser) -> AppResult<Rv> {
    ctx.require(perm::PROJECT_VIEW, "프로젝트 보기")?;
    let design = ctx.design.clone().ok_or_else(|| {
        AppError::conflict(match ctx.design_source {
            "git" => "설계 저장소를 아직 받아 오지 못했습니다. [저장소] 메뉴에서 동기화 상태를 확인하십시오",
            _ => "이 프로젝트에는 아직 설계 원본이 없습니다. 관리자가 [저장소] 메뉴에서 설계 저장소를 연결해야 합니다",
        })
    })?;
    Ok(Rv {
        internal: ctx.can(perm::DESIGN_INTERNAL),
        manage: ctx.can(perm::SESSION_MANAGE),
        moderate: ctx.can(perm::COMMENT_MODERATE),
        write: ctx.can(perm::COMMENT_WRITE),
        login: user.email.clone(),
        name: user.name.clone(),
        root: design.root,
        store: design.store,
        repo_data: design.repo_data,
        settings: ctx.settings.clone(),
    })
}

/// 읽는 요청. 받아 온 저장소를 새로 펴는 동안에는 기다린다(반쯤 바뀐 파일을 읽지 않게)
async fn rv(state: &Shared, user: &AuthUser, slug: &str) -> AppResult<(Rv, OwnedRwLockReadGuard<()>)> {
    let ctx = project_ctx(state, user, slug).await?;
    let guard = state.project_lock(ctx.id).read_owned().await;
    // 기다리는 사이에 저장소가 처음 받아졌을 수 있다. 잠금을 잡은 뒤에 다시 본다
    let ctx = project_ctx(state, user, slug).await?;
    Ok((rv_of(&ctx, user)?, guard))
}

/// 세션 파일을 읽고 고쳐 쓰는 요청. 프로젝트마다 한 번에 하나씩 한다
async fn rv_write(state: &Shared, user: &AuthUser, slug: &str) -> AppResult<(Rv, ProjectCtx, OwnedRwLockWriteGuard<()>)> {
    let ctx = project_ctx(state, user, slug).await?;
    let guard = state.project_lock(ctx.id).write_owned().await;
    let ctx = project_ctx(state, user, slug).await?;
    Ok((rv_of(&ctx, user)?, ctx, guard))
}

/// 프로젝트를 볼 수 있는 사람인지만 본다(검토 화면의 파일은 설계 원본이 없어도 내보낸다)
async fn viewer(state: &Shared, user: &AuthUser, slug: &str) -> AppResult<ProjectCtx> {
    let ctx = project_ctx(state, user, slug).await?;
    ctx.require(perm::PROJECT_VIEW, "프로젝트 보기")?;
    Ok(ctx)
}

// ---- 로그인 화면(브라우저) -----------------------------------------------------

const PORTAL_HTML: &str = include_str!("../web/index.html");
const PORTAL_JS: &str = include_str!("../web/portal.js");
const PORTAL_CSS: &str = include_str!("../web/portal.css");

fn asset(body: &'static str, content_type: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "no-store"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], body).into_response()
}

pub async fn portal() -> Response {
    asset(PORTAL_HTML, "text/html; charset=utf-8")
}
pub async fn portal_js() -> Response {
    asset(PORTAL_JS, "text/javascript; charset=utf-8")
}
pub async fn portal_css() -> Response {
    asset(PORTAL_CSS, "text/css; charset=utf-8")
}

// ---- 검토 화면과 설계 파일 -----------------------------------------------------

/// 검토 화면. 로그인하지 않았으면 로그인 화면으로 보낸다.
pub async fn shell(State(state): State<Shared>, Path(slug): Path<String>, req: Request) -> AppResult<Response> {
    let (parts, _) = req.into_parts();
    let user = match token_of(&parts) {
        Some(token) => user_of_token(&state.db, &token).await?,
        None => None,
    };
    let Some(user) = user else { return Ok(Redirect::to(&format!("/?next=/p/{slug}/")).into_response()) };
    // 프로젝트 주소 아래에 묶인 길에서는 주소의 앞부분이 잘려 온다. 사용자가 실제로 연 주소를 본다
    let opened = parts.extensions.get::<axum::extract::OriginalUri>().map(|u| u.0.path().to_string()).unwrap_or_else(|| parts.uri.path().to_string());
    if !opened.ends_with('/') {
        return Ok(Redirect::permanent(&format!("/p/{slug}/")).into_response()); // 화면이 옆 파일을 상대 주소로 부른다
    }
    viewer(&state, &user, &slug).await?;
    serve(&state.cfg.shell_dir, "index.html")
}

pub async fn shell_asset(State(state): State<Shared>, user: AuthUser, Path((slug, path)): Path<(String, String)>) -> AppResult<Response> {
    viewer(&state, &user, &slug).await?;
    serve(&state.cfg.shell_dir, &path)
}

/// 화면과 그 자산만 내보낸다. 원본(model.json)은 내부 메모가 들어 있어 주소로 직접 열 수 없고, 보기에 맞춰 거른 것만 API로 준다.
/// 화면 HTML에는 CSP를 붙여 미리보기 화면이 인증 쿠키로 같은 도메인의 API를 호출하거나 외부로 통신하지 못하게 막고,
/// assets 에서는 HTML을 차단하고 SVG에 sandbox CSP를 붙여 저장형 XSS 우회를 막는다.
pub async fn version_file(State(state): State<Shared>, user: AuthUser, Path((slug, version, kind, path)): Path<(String, String, String, String)>) -> AppResult<Response> {
    let (rv, _guard) = rv(&state, &user, &slug).await?;
    if !["screens", "assets"].contains(&kind.as_str()) {
        return Err(AppError::not_found("없는 주소입니다"));
    }
    let low_path = path.to_ascii_lowercase();
    if kind == "assets" && (low_path.ends_with(".html") || low_path.ends_with(".htm") || low_path.ends_with(".xhtml")) {
        return Err(AppError::not_found("없는 주소입니다"));
    }
    let base: PathBuf = rv.version_dir(&version)?.join(&kind);
    let mut res = serve(&base, &path)?;
    res.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if kind == "screens" {
        res.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self' 'unsafe-inline' data:; connect-src 'none'; form-action 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; frame-ancestors 'self'"),
        );
    } else if low_path.ends_with(".svg") {
        res.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
        );
    }
    Ok(res)
}

#[derive(Deserialize)]
pub struct View {
    #[serde(default)]
    view: String,
}

pub async fn state(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Value>> {
    let (rv, _guard) = rv(&state, &user, &slug).await?;
    Ok(Json(rv.state()?))
}

pub async fn model(State(state): State<Shared>, user: AuthUser, Path((slug, version)): Path<(String, String)>, Query(q): Query<View>) -> AppResult<Json<Value>> {
    let (rv, _guard) = rv(&state, &user, &slug).await?;
    Ok(Json(rv.model(&version, q.view == "internal")?))
}

pub async fn prose(State(state): State<Shared>, user: AuthUser, Path((slug, version)): Path<(String, String)>, Query(q): Query<View>) -> AppResult<Json<Value>> {
    let (rv, _guard) = rv(&state, &user, &slug).await?;
    Ok(Json(rv.prose(&version, q.view == "internal")?))
}

pub async fn session(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, String)>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let (rv, _guard) = rv(&state, &user, &slug).await?;
    let mut session = rv.session(&id)?;
    // 저장소에 올린 기록은 세션을 관리하는 사람에게만 붙인다
    if ctx.can(perm::SESSION_MANAGE) {
        session["publication"] = serde_json::to_value(gitapi::latest_publication(&state.db, ctx.id, &id).await?)?;
    }
    Ok(Json(session))
}

pub async fn inbox(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<feedev_core::InboxItem>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::FEEDBACK_READ, "확정된 피드백 보기")?;
    let (rv, _guard) = rv(&state, &user, &slug).await?;
    Ok(Json(rv.inbox()?))
}

/// 세션 파일을 읽고 고쳐 쓰는 요청은 프로젝트마다 한 번에 하나씩 한다.
macro_rules! locked {
    ($state:expr, $user:expr, $slug:expr, |$rv:ident, $pid:ident| $body:expr) => {{
        let ($rv, ctx, _guard) = rv_write(&$state, &$user, &$slug).await?;
        let $pid = ctx.id;
        $body
    }};
}

pub async fn create_session(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<Value>) -> AppResult<(StatusCode, Json<Value>)> {
    let created = locked!(state, user, slug, |rv, pid| {
        let created = rv.create_session(&body)?;
        state.audit(Some(user.id), Some(pid), "session.create", serde_json::json!({ "session": created["id"] })).await;
        created
    });
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn meeting_session(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<Value>) -> AppResult<Json<Value>> {
    Ok(Json(locked!(state, user, slug, |rv, _pid| rv.choose_meeting_session(&body)?)))
}

pub async fn add_comment(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, String)>, Json(body): Json<Value>) -> AppResult<(StatusCode, Json<Value>)> {
    Ok((StatusCode::CREATED, Json(locked!(state, user, slug, |rv, _pid| rv.add_comment(&id, &body)?))))
}

pub async fn update_comment(State(state): State<Shared>, user: AuthUser, Path((slug, id, cid)): Path<(String, String, String)>, Json(body): Json<Value>) -> AppResult<Json<Value>> {
    Ok(Json(locked!(state, user, slug, |rv, _pid| rv.update_comment(&id, &cid, &body)?)))
}

pub async fn delete_comment(State(state): State<Shared>, user: AuthUser, Path((slug, id, cid)): Path<(String, String, String)>) -> AppResult<Json<Value>> {
    Ok(Json(locked!(state, user, slug, |rv, _pid| rv.delete_comment(&id, &cid)?)))
}

pub async fn session_action(State(state): State<Shared>, user: AuthUser, Path((slug, id, action)): Path<(String, String, String)>, body: Option<Json<Value>>) -> AppResult<Json<Value>> {
    let body = body.map(|b| b.0).unwrap_or(Value::Null);
    let out = locked!(state, user, slug, |rv, pid| {
        // 저장소에 올린 확정본은 여기서 공유를 취소해도 저장소에 남는다. 그래서 올린 뒤에는 취소하지 않고 폐기한다
        if action == "unshare" && gitapi::latest_publication(&state.db, pid, &id).await?.is_some() {
            return Err(AppError::conflict("이미 저장소에 올린 세션입니다. 새 세션을 열거나 세션을 폐기하십시오"));
        }
        let out = match action.as_str() {
            "share" => rv.share(&id)?,
            "unshare" => rv.unshare(&id)?,
            "discard" => rv.discard(&id, &body)?,
            _ => return Err(AppError::not_found("없는 주소입니다")),
        };
        state.audit(Some(user.id), Some(pid), &format!("session.{action}"), serde_json::json!({ "session": id })).await;
        out
    });
    Ok(Json(out))
}

// ---- 서버 쪽 오류를 어느 요청에서 났는지와 함께 남기기 -------------------------------

/// 서버 잘못으로 끝난 요청의 방식과 주소를 기록에 남긴다. 주소의 물음표 뒤와 본문은 남기지 않는다.
pub async fn log_failures(req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let res = next.run(req).await;
    if res.status().is_server_error() {
        tracing::error!("{method} {path} → {}", res.status().as_u16());
    }
    res
}

// ---- 다른 사이트가 보낸 요청 막기 ------------------------------------------------

/// 바꾸는 요청에 출처(Origin)가 붙어 있으면 이 서버의 주소와 같아야 한다.
/// 브라우저는 다른 사이트에서 보낸 요청에 출처를 붙인다. 데스크톱 앱은 붙이지 않는다.
pub async fn same_origin(req: Request, next: Next) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
        if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            let authority = origin.split_once("://").map(|(_, rest)| rest).unwrap_or("");
            if authority.is_empty() || !authority.eq_ignore_ascii_case(host) {
                return AppError::forbidden("허용하지 않는 출처입니다").into_response();
            }
        }
    }
    next.run(req).await
}
