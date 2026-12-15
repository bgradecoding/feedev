//! 설계 작업: 작업본 검사, 버전 만들기와 되돌리기, 새 프로젝트의 설계 원본 만들기, 처리 결과 적기.
//! 기존 도구에서는 작업자가 저장소에서 `tools/check.mjs`, `tools/version.mjs`를 돌려 하던 일이다.
//! 서버 컴퓨터의 폴더로 등록한 프로젝트에서만 한다. 설계 원본을 Git 저장소에서 받는 프로젝트는 저장소에서 작업하고
//! 병합한 것을 받아 온다(받아 온 사본을 서버가 고치지 않는다).

use std::{
    fs, io,
    path::{Path as FsPath, PathBuf},
};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use feedev_core::{
    CheckResult, CheckoutRequest, CreateDesignPr, DesignSourceFile, DesignSourceList, DesignStatus, FigureReport, Responses, SubmitWorkPr, WorkSubmission, WriteDesignSourceFile,
    design::{analyze, browser, check, devenv, diff, export, figures, html, infra, review_gate, source, spec, trace, version},
    perm,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::OwnedRwLockWriteGuard;

use crate::{
    error::{AppError, AppResult},
    gitapi,
    state::{AuthUser, ProjectCtx, Shared, project_ctx},
    web::rv_of,
};

/// 새 프로젝트에 놓는 설계 원본: 쓰는 규칙, 프로젝트 검사 설정, 예시 화면 하나, 화면이 함께 쓰는 파일.
/// 검사를 통과하는 가장 작은 한 벌이다. 실제 내용을 쓸 때 예시를 지운다.
const TEMPLATE: &[(&str, &str)] = &[
    ("AGENTS.md", include_str!("../template/AGENTS.md")),
    ("design/model.json", include_str!("../template/design/model.json")),
    ("design/feedev.json", include_str!("../template/design/feedev.json")),
    ("design/screens/ex-010.html", include_str!("../template/design/screens/ex-010.html")),
    ("design/assets/base.css", include_str!("../template/design/assets/base.css")),
    ("design/assets/proto.js", include_str!("../template/design/assets/proto.js")),
    ("design/assets/mock.js", include_str!("../template/design/assets/mock.js")),
];

/// 프로젝트 폴더에 설계 원본을 처음 놓는다. `design/` 은 옆에 다 만든 뒤 이름을 바꿔 놓고, 이미 있는 규칙 파일은 건드리지 않는다.
pub fn scaffold(root: &FsPath, project_name: &str) -> io::Result<Vec<String>> {
    if root.join("design").exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "design/ 이 이미 있습니다"));
    }
    let fresh = root.join(format!(".design-new-{}", std::process::id()));
    let _ = fs::remove_dir_all(&fresh);
    let name = serde_json::to_string(project_name).map_err(io::Error::other)?;
    let mut written = Vec::new();
    let made = (|| -> io::Result<()> {
        for (path, text) in TEMPLATE {
            let Some(rel) = path.strip_prefix("design/") else { continue };
            let target = fresh.join(rel);
            fs::create_dir_all(target.parent().expect("폴더"))?;
            let body = if *path == "design/model.json" { text.replace("\"__PROJECT__\"", &name) } else { text.to_string() };
            fs::write(target, body)?;
            written.push(path.to_string());
        }
        fs::rename(&fresh, root.join("design"))
    })();
    if let Err(err) = made {
        let _ = fs::remove_dir_all(&fresh);
        return Err(err);
    }
    for (path, text) in TEMPLATE.iter().filter(|(p, _)| !p.starts_with("design/")) {
        if !root.join(path).exists() {
            fs::write(root.join(path), text)?;
            written.push(path.to_string());
        }
    }
    for dir in ["versions", "data"] {
        fs::create_dir_all(root.join(dir))?;
    }
    Ok(written)
}

fn now() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// 이 서버가 작업본을 다루는 폴더. 권한과 프로젝트의 종류를 함께 본다
fn work_root(ctx: &ProjectCtx) -> AppResult<PathBuf> {
    ctx.require(perm::DESIGN_WORK, "설계 작업")?;
    match (ctx.design_source, &ctx.folder) {
        ("folder", Some(folder)) => Ok(PathBuf::from(folder)),
        ("git", _) => Err(AppError::conflict("설계 원본을 Git 저장소에서 받는 프로젝트입니다. 작업은 저장소에서 하고, 병합한 뒤 [저장소]에서 다시 받으면 여기에 나타납니다")),
        // 설계 원본이 없을 때는 검토 화면(rv_of)·작업본 확인(verify)과 같은 글로 알린다
        _ => Err(crate::web::no_design_conflict(ctx)),
    }
}

async fn status_of(state: &Shared, ctx: &ProjectCtx) -> AppResult<DesignStatus> {
    let folder = if ctx.design_source == "folder" { ctx.folder.clone() } else { None };
    let (has_design, same_as, versions) = match (&folder, &ctx.design) {
        (Some(root), _) => {
            let st = version::status(FsPath::new(root))?;
            (st.has_design, st.same_as, st.versions)
        }
        (None, Some(design)) => (design.root.join("design").join("model.json").is_file(), None, version::manifests(&design.root)),
        _ => (false, None, Vec::new()),
    };
    let design_repo = if ctx.design_source == "git" { gitapi::design_repo_summary(&state.db, ctx.id).await? } else { None };
    let can_init = folder.as_ref().is_some_and(|root| FsPath::new(root).is_dir() && !FsPath::new(root).join("design").exists()) && ctx.can(perm::PROJECT_SETTINGS);
    Ok(DesignStatus { source: ctx.design_source.into(), can_work: folder.is_some(), folder, design_repo, has_design, same_as, versions, show_work: ctx.settings.show_work, can_init })
}

/// 작업본을 바꾸는 요청. 프로젝트마다 한 번에 하나씩 한다(검토 화면이 반쯤 바뀐 파일을 읽지 않게)
async fn locked(state: &Shared, user: &AuthUser, slug: &str) -> AppResult<(ProjectCtx, PathBuf, OwnedRwLockWriteGuard<()>)> {
    let ctx = project_ctx(state, user, slug).await?;
    work_root(&ctx)?;
    let guard = state.project_lock(ctx.id).write_owned().await;
    let ctx = project_ctx(state, user, slug).await?;
    let root = work_root(&ctx)?;
    Ok((ctx, root, guard))
}

fn need_design(root: &FsPath) -> AppResult<()> {
    if root.join("design").join("model.json").is_file() { Ok(()) } else { Err(AppError::conflict("작업본(design/model.json)이 없습니다. 먼저 설계 원본을 만드십시오")) }
}

pub async fn status(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<DesignStatus>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "설계 상태 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let mut st = status_of(&state, &ctx).await?;
    if !ctx.can(perm::DESIGN_WORK) {
        st.folder = None;
        st.can_work = false;
        st.can_init = false;
    }
    Ok(Json(st))
}

pub async fn init(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<(StatusCode, Json<DesignStatus>)> {
    let (ctx, root, _guard) = locked(&state, &user, &slug).await?;
    ctx.require(perm::PROJECT_SETTINGS, "설계 원본 만들기")?;
    if !root.is_dir() {
        return Err(AppError::conflict("프로젝트 폴더가 없습니다. 폴더를 만든 뒤 다시 하십시오"));
    }
    if root.join("design").exists() {
        return Err(AppError::conflict("이미 설계 원본(design/)이 있습니다"));
    }
    let written = scaffold(&root, &ctx.summary.name)?;
    // 아직 버전이 없으므로 작업본을 내부용 보기에 보여야 화면이 보인다. 고객에게는 보이지 않는다
    sqlx::query("update projects set settings = settings || $2 where id = $1").bind(ctx.id).bind(json!({ "showWork": true })).execute(&state.db).await?;
    state.audit(Some(user.id), Some(ctx.id), "design.init", json!({ "files": written.len() })).await;
    let ctx = project_ctx(&state, &user, &slug).await?;
    Ok((StatusCode::CREATED, Json(status_of(&state, &ctx).await?)))
}

pub async fn run_check(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<CheckResult>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let root = work_root(&ctx)?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    need_design(&root)?;
    let report = check::check(&root.join("design"), check::Options { work: true });
    Ok(Json(CheckResult { passed: report.passed(), summary: report.summary(), errors: report.errors }))
}

pub async fn regenerate_figures(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<FigureReport>> {
    let (ctx, root, _guard) = locked(&state, &user, &slug).await?;
    need_design(&root)?;
    let report = figures::sync(&root.join("design"), false).map_err(AppError::bad)?;
    state.audit(Some(user.id), Some(ctx.id), "design.figures", json!({ "generated": report.generated.len() })).await;
    Ok(Json(report))
}

fn version_error(err: version::Error) -> AppError {
    match err {
        version::Error::Invalid(m) => AppError::bad(m),
        version::Error::Conflict(m) => AppError::conflict(m),
        version::Error::Check(report) => AppError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("검사를 통과하지 못해 버전을 만들지 않았습니다({}건). [검사]로 내용을 확인하십시오", report.errors.len())),
        version::Error::Io(err) => err.into(),
    }
}

pub async fn snapshot(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<version::NewVersion>) -> AppResult<(StatusCode, Json<version::Manifest>)> {
    let (ctx, root, _guard) = locked(&state, &user, &slug).await?;
    need_design(&root)?;
    // 적은 세션이 이 프로젝트의 기록에 있어야 한다(없는 번호가 고객에게 보이는 버전 기록에 남지 않게)
    let missing = version::missing_sessions(&root, &body.sessions);
    if !missing.is_empty() {
        return Err(AppError::bad(format!("이 프로젝트에 없는 세션입니다: {}. 반영한 세션 번호를 [설계 검토]의 세션 목록에서 확인하십시오", missing.join(", "))));
    }
    let manifest = version::snapshot(&root, &body, &now()).map_err(version_error)?;
    state.audit(Some(user.id), Some(ctx.id), "design.snapshot", json!({ "version": manifest.id, "basedOn": manifest.based_on, "sessions": manifest.sessions })).await;
    Ok((StatusCode::CREATED, Json(manifest)))
}

pub async fn checkout(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<CheckoutRequest>) -> AppResult<Json<DesignStatus>> {
    let (ctx, root, _guard) = locked(&state, &user, &slug).await?;
    version::checkout(&root, &body.id, body.force).map_err(version_error)?;
    state.audit(Some(user.id), Some(ctx.id), "design.checkout", json!({ "version": body.id, "force": body.force })).await;
    Ok(Json(status_of(&state, &ctx).await?))
}

pub async fn verify(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업")?;
    // Git 설계 저장소면 받아 오지 못했는지, design/·versions/ 가 없는지 검토 화면과 같은 글로 알린다
    let design = ctx.design.as_ref().ok_or_else(|| crate::web::no_design_conflict(&ctx))?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let changed = version::verify(&design.root)?;
    Ok(Json(json!({ "versions": version::manifests(&design.root).len(), "changed": changed })))
}

pub async fn write_responses(State(state): State<Shared>, user: AuthUser, Path((slug, session)): Path<(String, String)>, Json(body): Json<Responses>) -> AppResult<Json<Value>> {
    let (ctx, _root, _guard) = locked(&state, &user, &slug).await?;
    let saved = rv_of(&ctx, &user)?.write_responses(&session, &body)?;
    state.audit(Some(user.id), Some(ctx.id), "responses.write", json!({ "session": session, "items": body.items.len() })).await;
    Ok(Json(saved))
}

pub async fn submit_pr(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<SubmitWorkPr>) -> AppResult<Json<WorkSubmission>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    Ok(Json(gitapi::submit_design_work(&state, &user, &ctx, body).await?))
}

pub async fn create_pr(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<CreateDesignPr>) -> AppResult<Json<WorkSubmission>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    Ok(Json(gitapi::create_design_pr(&state, &user, &ctx, body).await?))
}

// ---- 설계 소스 파일 목록 · 읽기 · 쓰기 -----------------------------------------------

#[derive(Deserialize, Default)]
pub struct SourceVersionQuery {
    #[serde(default)]
    pub version: String,
}

#[derive(Deserialize, Default)]
pub struct SourceFileQuery {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub path: String,
}

// 기존 소스 편집기와 같은 형식에, 읽어 둔 내용을 바탕으로 고칠 때 쓸 식별자만 덧붙인다.
#[derive(Serialize)]
pub struct SourceSnapshot {
    #[serde(flatten)]
    file: DesignSourceFile,
    revision: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceWrite {
    #[serde(flatten)]
    file: WriteDesignSourceFile,
    expected_revision: Option<String>,
}

fn source_revision(content: &str) -> String {
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

impl SourceSnapshot {
    fn new(file: DesignSourceFile) -> Self {
        Self { revision: source_revision(&file.content), file }
    }
}

fn source_writability(ctx: &ProjectCtx, ver: &str) -> (bool, String) {
    if ver != "work" {
        return (false, format!("고정 버전({ver})은 읽기 전용입니다. 고치려면 작업본으로 전환하십시오."));
    }
    if !ctx.can(perm::DESIGN_WORK) {
        return (false, "설계 작업 권한이 없어 읽기만 할 수 있습니다.".into());
    }
    if ctx.design_source == "git" {
        return (
            false,
            "Git 설계 저장소입니다. [설계 작업] 탭에서 로컬 작업 공간을 내려받아 고친 뒤 PR로 올리십시오.".into(),
        );
    }
    if ctx.design_source != "folder" || ctx.folder.is_none() {
        return (false, "설계 작업 폴더가 연결되어 있지 않습니다.".into());
    }
    (true, String::new())
}

pub async fn list_source_files(
    State(state): State<Shared>,
    user: AuthUser,
    Path(slug): Path<String>,
    Query(q): Query<SourceVersionQuery>,
) -> AppResult<Json<DesignSourceList>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "설계 소스 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let ctx = project_ctx(&state, &user, &slug).await?;
    let design = ctx.design.as_ref().ok_or_else(|| crate::web::no_design_conflict(&ctx))?;
    let ver = if q.version.trim().is_empty() { "work" } else { q.version.trim() };
    let files = source::list_files(&design.root, ver).map_err(AppError::bad)?;
    let has_work = design.root.join("design").join("model.json").is_file();
    let can_work = ctx.can(perm::DESIGN_WORK) && ctx.design_source == "folder" && ctx.folder.is_some();
    let (writable, read_only_reason) = source_writability(&ctx, ver);
    Ok(Json(DesignSourceList {
        version: ver.to_string(),
        writable,
        read_only_reason,
        has_work,
        can_work,
        files,
    }))
}

pub async fn read_source_file(
    State(state): State<Shared>,
    user: AuthUser,
    Path(slug): Path<String>,
    Query(q): Query<SourceFileQuery>,
) -> AppResult<Json<SourceSnapshot>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "설계 소스 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let ctx = project_ctx(&state, &user, &slug).await?;
    let design = ctx.design.as_ref().ok_or_else(|| crate::web::no_design_conflict(&ctx))?;
    let ver = if q.version.trim().is_empty() { "work" } else { q.version.trim() };
    let path = q.path.trim();
    let content = source::read_file(&design.root, ver, path).map_err(|msg| {
        if msg.starts_with("파일이 없습니다:") {
            AppError::not_found(msg)
        } else {
            AppError::bad(msg)
        }
    })?;
    let (writable, _) = source_writability(&ctx, ver);
    Ok(Json(SourceSnapshot::new(DesignSourceFile {
        version: ver.to_string(),
        path: path.to_string(),
        content,
        writable,
    })))
}

/// 프로젝트 쓰기 잠금을 잡은 채로 현재 작업본을 대조하고 저장한다. 삭제된 파일도 다시 만들지 않는다.
fn save_source(root: &FsPath, body: SourceWrite) -> AppResult<SourceSnapshot> {
    let path = body.file.path.trim();
    if let Some(expected) = body.expected_revision {
        let changed = || AppError::conflict("작업본이 변경되거나 삭제되어 저장하지 않았습니다. 화면을 다시 불러온 뒤 시도하십시오.");
        let current = source::read_file(root, "work", path).map_err(|msg| {
            if msg.starts_with("파일이 없습니다:") { changed() } else { AppError::bad(msg) }
        })?;
        if source_revision(&current) != expected {
            return Err(changed());
        }
    }
    source::write_work_file(root, path, &body.file.content).map_err(|msg| {
        if msg.starts_with("JSON 문법 오류") {
            AppError::new(StatusCode::UNPROCESSABLE_ENTITY, msg)
        } else {
            AppError::bad(msg)
        }
    })?;
    Ok(SourceSnapshot::new(DesignSourceFile {
        version: "work".into(),
        path: path.to_string(),
        content: body.file.content,
        writable: true,
    }))
}

pub async fn write_source_file(
    State(state): State<Shared>,
    user: AuthUser,
    Path(slug): Path<String>,
    Json(body): Json<SourceWrite>,
) -> AppResult<Json<SourceSnapshot>> {
    let (ctx, root, _guard) = locked(&state, &user, &slug).await?;
    let saved = save_source(&root, body)?;
    state
        .audit(
            Some(user.id),
            Some(ctx.id),
            "design.file.write",
            json!({ "path": saved.file.path, "bytes": saved.file.content.len() }),
        )
        .await;
    Ok(Json(saved))
}

#[derive(Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    view: String,
}

/// 설계 문서를 Markdown 으로 내보낸다. 그림은 글자(SVG)로 함께 준다. 내부용은 내부용 보기 권한이 있어야 한다
pub async fn export_docs(State(state): State<Shared>, user: AuthUser, Path((slug, version)): Path<(String, String)>, Query(q): Query<ExportQuery>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let rv = rv_of(&ctx, &user)?;
    let internal = q.view == "internal";
    if internal && !ctx.can(perm::DESIGN_INTERNAL) {
        return Err(AppError::forbidden("내부용 보기 권한이 없습니다"));
    }
    let base = rv.version_dir(&version)?;
    let exported = export::markdown(&base, internal).map_err(|m| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, m))?;
    // 그림은 글자로 읽히는 것(SVG)만 싣는다
    let figures: Vec<Value> = exported.figures.iter().filter_map(|src| fs::read_to_string(base.join("assets").join(src)).ok().map(|text| json!({ "name": src, "text": text }))).collect();
    Ok(Json(json!({ "files": exported.files, "figures": figures })))
}

/// 설계 문서를 읽기용 한 파일 HTML 로 내보낸다
pub async fn export_html(State(state): State<Shared>, user: AuthUser, Path((slug, version)): Path<(String, String)>, Query(q): Query<ExportQuery>) -> AppResult<Response> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let rv = rv_of(&ctx, &user)?;
    let internal = q.view == "internal";
    if internal && !ctx.can(perm::DESIGN_INTERNAL) {
        return Err(AppError::forbidden("내부용 보기 권한이 없습니다"));
    }
    let base = rv.version_dir(&version)?;
    let label = if version == "work" { "작업본" } else { version.as_str() };
    let date = Utc::now().format("%Y-%m-%d").to_string();
    let page = html::render_folder(&base, label, &date, internal, None).map_err(|m| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, m))?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        page,
    )
        .into_response())
}

// ---- 명령 줄 도구 ---------------------------------------------------------------

/// 서버 없이 폴더에 대고 쓰는 설계 도구. 코드 에이전트가 작업 중에 검사를 돌릴 때 쓴다
#[derive(clap::Subcommand)]
pub enum DesignCommand {
    /// 작업본(design/)을 검사한다. --version 을 주면 그 버전을 검사한다
    Check {
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        version: Option<String>,
    },
    /// 버전 목록
    List {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 만든 뒤 내용이 바뀐 버전이 있는지 본다
    Verify {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 작업본을 새 버전으로 남긴다(검사를 통과해야 한다)
    Snapshot {
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        based_on: Option<String>,
        /// 반영한 피드백 세션(쉼표로 이음)
        #[arg(long, default_value = "")]
        sessions: String,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 작업본을 그 버전으로 되돌린다
    Checkout {
        id: String,
        /// 버전으로 남기지 않은 변경을 버린다
        #[arg(long)]
        force: bool,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 설계 문서를 Markdown 폴더(--out) 또는 읽기용 한 파일 HTML(--html)로 내보낸다
    Docs {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        html: Option<PathBuf>,
        /// --html 일 때 이 컴퓨터의 크롬으로 화면 기본 상태 그림을 찍어 넣는다
        #[arg(long)]
        shots: bool,
        #[arg(long)]
        version: Option<String>,
        /// 내부 메모를 붙인다(밖으로 내보내지 않는다)
        #[arg(long)]
        internal: bool,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 원본(model.json)에서 모델 기반 구성도(screens.svg, flow-*.svg)를 만들거나 낡은 그림을 찾는다
    Figures {
        #[arg(long)]
        check: bool,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 이 컴퓨터의 헤드리스 크롬으로 모든 화면의 폭·상태 전환·콘솔 오류를 검증한다
    VerifyScreens {
        #[arg(long)]
        version: Option<String>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 독립 리뷰 묶음을 모아 외부 전송 전 개인정보·비밀값 판정 결과를 보인다
    ReviewScan {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// OpenAPI 3.1, PostgreSQL DDL, Gherkin, 권한 매트릭스를 생성해 폴더에 내보낸다
    Spec {
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        version: Option<String>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 두 버전 사이의 시맨틱 Diff 와 구현 태스크 DAG 를 보인다
    Diff {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// AS-IS 코드 폴더 및/또는 RFP·OpenAPI 문서를 정적 분석하고 선택적으로 초안 설계를 합성한다
    Analyze {
        #[arg(long)]
        code: Option<PathBuf>,
        #[arg(long = "doc")]
        docs: Vec<PathBuf>,
        #[arg(long)]
        draft_out: Option<PathBuf>,
        #[arg(long)]
        force: bool,
        #[arg(long, default_value = "신규 프로젝트")]
        name: String,
        #[arg(long)]
        json_out: Option<PathBuf>,
    },
    /// Terraform · Kubernetes · Docker Compose 구성을 내보내고 보안·Drift 감사를 돌린다
    Infra {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        version: Option<String>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 개발환경(Devcontainer · docker-compose.dev.yml · .env.example · seed.sql)을 내보낸다
    Devenv {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        version: Option<String>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 설계 원본과 코드 폴더를 대조해 양방향 추적표·Spec Drift·인계 리포트를 만든다
    Trace {
        #[arg(long)]
        code: PathBuf,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        test_cmd: Option<String>,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// 빈 폴더에 설계 원본을 처음 놓는다
    Init {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
}

fn print_report(report: &check::Report) -> bool {
    if report.passed() {
        println!("{}", report.summary());
    } else {
        eprintln!("{}", report.summary());
        for e in &report.errors {
            eprintln!(" - {e}");
        }
    }
    report.passed()
}

/// 끝난 값이 참이면 성공이다
pub fn run_cli(command: DesignCommand) -> anyhow::Result<bool> {
    use anyhow::{Context, bail};
    let folder = |root: &FsPath, version: &Option<String>| -> anyhow::Result<PathBuf> {
        match version {
            Some(v) if version::valid_id(v) => Ok(root.join("versions").join(v)),
            Some(v) => bail!("버전 이름이 맞지 않습니다: {v}"),
            None => Ok(root.join("design")),
        }
    };
    Ok(match command {
        DesignCommand::Check { root, version } => print_report(&check::check(&folder(&root, &version)?, check::Options { work: version.is_none() })),
        DesignCommand::List { root } => {
            let st = version::status(&root).context("폴더를 읽지 못했습니다")?;
            for m in &st.versions {
                let same = if st.same_as.as_deref() == Some(m.id.as_str()) { "\t(작업본과 같음)" } else { "" };
                println!("{}\t{}\t기준 {}\t{}{same}", m.id, m.created_at.get(..16).unwrap_or(&m.created_at), m.based_on.as_deref().unwrap_or("-"), m.title);
            }
            if st.has_design && st.same_as.is_none() {
                println!("작업본에 버전으로 남기지 않은 변경이 있음");
            }
            true
        }
        DesignCommand::Verify { root } => {
            let changed = version::verify(&root).context("버전을 읽지 못했습니다")?;
            if changed.is_empty() {
                println!("버전 {}개 모두 만들 때와 같음", version::manifests(&root).len());
            } else {
                eprintln!("만든 뒤 내용이 바뀐 버전: {}", changed.join(", "));
            }
            changed.is_empty()
        }
        DesignCommand::Snapshot { id, title, based_on, sessions, note, root } => {
            let new = version::NewVersion { id, title, based_on, sessions: sessions.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(), note };
            // 세션 기록을 받아 둔 폴더에서는 적은 세션이 있는지 본다(받아 두지 않은 작업 공간도 있어 막지는 않는다)
            if root.join("data/sessions").is_dir() || root.join("data/inbox").is_dir() {
                let missing = version::missing_sessions(&root, &new.sessions);
                if !missing.is_empty() {
                    eprintln!("주의: 이 폴더의 data/sessions, data/inbox 에 없는 세션입니다: {}. 번호가 맞는지 확인하십시오", missing.join(", "));
                }
            }
            match version::snapshot(&root, &new, &now()) {
                Ok(m) => {
                    println!("버전 {} 을 만들었습니다 ({})", m.id, &m.tree_hash[..12]);
                    true
                }
                Err(version::Error::Check(report)) => {
                    print_report(&report);
                    eprintln!("검사를 통과하지 못해 버전을 만들지 않았습니다");
                    false
                }
                Err(err) => bail!("{err}"),
            }
        }
        DesignCommand::Checkout { id, force, root } => match version::checkout(&root, &id, force) {
            Ok(()) => {
                println!("작업본을 {id} 로 되돌렸습니다");
                true
            }
            Err(err) => bail!("{err}"),
        },
        DesignCommand::Docs { out, html: html_out, shots, version, internal, root } => {
            if out.is_none() && html_out.is_none() {
                bail!("--out <폴더> 또는 --html <파일> 이 필요합니다");
            }
            let base = folder(&root, &version)?;
            if let Some(out) = out {
                let exported = export::markdown(&base, internal).map_err(|m| anyhow::anyhow!(m))?;
                export::write_to(&base, &exported, &out).with_context(|| format!("내보낼 폴더에 쓰지 못했습니다: {}", out.display()))?;
                println!("{}에서 문서 {}종을 내보냈습니다{}: {}", version.as_deref().unwrap_or("작업본"), exported.files.len(), if internal { "(내부용 — 밖으로 내보내지 않는다)" } else { "" }, out.display());
                for f in &exported.files {
                    println!("  {}  {}", f.name, f.size);
                }
            }
            if let Some(file) = html_out {
                let date = Utc::now().format("%Y-%m-%d").to_string();
                let captured = if shots { Some(browser::capture_shots(&base).map_err(|m| anyhow::anyhow!(m))?) } else { None };
                let page = html::render_folder(&base, version.as_deref().unwrap_or("작업본"), &date, internal, captured.as_ref()).map_err(|m| anyhow::anyhow!(m))?;
                if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&file, &page)?;
                println!("읽기용 HTML 을 만들었습니다: {} ({} KB)", file.display(), page.len() / 1024);
            }
            true
        }
        DesignCommand::Figures { check, root } => {
            let report = figures::sync(&root.join("design"), check).map_err(|m| anyhow::anyhow!(m))?;
            if check {
                if report.stale.is_empty() {
                    println!("모델 기반 구성도가 최신입니다");
                    true
                } else {
                    eprintln!("낡았거나 없는 구성도: {}", report.stale.join(", "));
                    false
                }
            } else {
                println!("구성도 {}개를 갱신했습니다: {}", report.generated.len(), report.generated.join(", "));
                true
            }
        }
        DesignCommand::VerifyScreens { version, root } => {
            let base = folder(&root, &version)?;
            let report = browser::verify_screens(&base).map_err(|m| anyhow::anyhow!(m))?;
            println!("{}", report.summary);
            for r in &report.results {
                if !r.passed {
                    eprintln!(" - {} ({}): {:?} {:?} {:?}", r.screen_id, r.width, r.console_errors, r.state_errors, r.layout_issues);
                }
            }
            report.chrome_found && report.passed
        }
        DesignCommand::ReviewScan { root } => {
            let bundle = review_gate::collect_bundle(&root).map_err(|m| anyhow::anyhow!(m))?;
            let report = review_gate::scan_outgoing(&bundle);
            println!("리뷰 묶음: 파일 {}개 · {} KB · sha256 {}", report.files.len(), report.total_bytes / 1024, &report.digest[..16]);
            for w in &report.warnings {
                println!(" 주의: {w}");
            }
            for b in &report.blocks {
                eprintln!(" 차단: {}:{} — {}", b.file, b.line, b.reason);
            }
            !report.blocked
        }
        DesignCommand::Spec { out, version, root } => {
            let base = folder(&root, &version)?;
            let bundle = spec::generate_bundle(&base).map_err(|m| anyhow::anyhow!(m))?;
            for f in &bundle.files {
                let target = out.join(&f.path);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&target, &f.content)?;
            }
            println!(
                "구현 명세 {}개 생성: {} (IF {}/{} 계약 · 엔티티 {} · 시나리오 {})",
                bundle.files.len(),
                out.display(),
                bundle.coverage.interfaces_with_contract,
                bundle.coverage.interfaces_total,
                bundle.coverage.entities_total,
                bundle.coverage.scenarios_total
            );
            true
        }
        DesignCommand::Diff { from, to, json: as_json, root } => {
            let to_dir = folder(&root, &to)?;
            let to_model: Value = serde_json::from_str(&fs::read_to_string(to_dir.join("model.json"))?)?;
            let from_model = match &from {
                Some(v) => Some(serde_json::from_str::<Value>(&fs::read_to_string(folder(&root, &Some(v.clone()))?.join("model.json"))?)?),
                None => None,
            };
            let d = diff::semantic_diff(from.as_deref().unwrap_or(""), from_model.as_ref(), to.as_deref().unwrap_or("work"), &to_model);
            let dag = diff::build_task_dag(&d, &to_model);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&json!({ "diff": d, "tasks": dag }))?);
            } else {
                println!("시맨틱 Diff ({} -> {}): 추가 {} · 수정 {} · 삭제 {}", d.from_label, d.to_label, d.added, d.modified, d.removed);
                println!("구현 태스크 DAG {}건:", dag.len());
                for t in &dag {
                    println!("  {} [{}] {} (선행: {})", t.task_key, t.layer, t.title, if t.depends_on.is_empty() { "-".into() } else { t.depends_on.join(", ") });
                }
            }
            true
        }
        DesignCommand::Analyze { code, docs, draft_out, force, name, json_out } => {
            if code.is_none() && docs.is_empty() {
                bail!("--code <폴더> 또는 --doc <문서> 중 하나 이상을 주어야 합니다");
            }
            let as_is = code.as_deref().map(analyze::analyze_codebase).unwrap_or_default();
            let mut extracted = analyze::DocExtractResult::default();
            let mut seq = 1usize;
            for doc_path in &docs {
                let text = fs::read_to_string(doc_path).with_context(|| format!("문서를 읽지 못했습니다: {}", doc_path.display()))?;
                let fname = doc_path.file_name().and_then(|n| n.to_str()).unwrap_or("doc");
                let part = analyze::extract_from_document(fname, &text, seq);
                seq += part.requirements.len();
                extracted.requirements.extend(part.requirements);
                extracted.endpoints.extend(part.endpoints);
                extracted.open_questions.extend(part.open_questions);
                extracted.out_of_scope.extend(part.out_of_scope);
            }
            let mut combined_eps = extracted.endpoints.clone();
            combined_eps.extend(as_is.endpoints.clone());
            let unique_eps = analyze::dedup_endpoints(&combined_eps);
            println!(
                "통합 분석: 코드 파일 {}개 · 프레임워크 {:?} · 요구사항 {}건 · API {}건 · 엔티티 {}건 · 미결 질문 {}건",
                as_is.files_scanned,
                as_is.frameworks,
                extracted.requirements.len(),
                unique_eps.len(),
                as_is.entities.len(),
                extracted.open_questions.len()
            );
            for d in &as_is.debt_notes {
                println!(" - {d}");
            }
            if let Some(jout) = json_out {
                if let Some(parent) = jout.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&jout, serde_json::to_string_pretty(&json!({ "asIs": as_is, "extracted": extracted, "uniqueEndpoints": unique_eps }))?)?;
                println!("분석 JSON 저장: {}", jout.display());
            }
            if let Some(out_root) = draft_out {
                if out_root.join("design/model.json").is_file() && !force {
                    bail!("이미 {} 에 design/model.json 이 있습니다. 덮어쓰려면 --force 를 붙이십시오", out_root.display());
                }
                // 기존 design/ 이 있으면 그 번호를 이어받고, 지우지 않고 체크포인트로 옮긴 뒤 새로 쓴다(남은 낡은 파일과 섞이지 않게)
                let previous: Option<Value> = fs::read_to_string(out_root.join("design/model.json")).ok().and_then(|t| serde_json::from_str(&t).ok());
                let draft = analyze::synthesize_rebuild_design_with(&name, &as_is, &extracted, previous.as_ref());
                if out_root.join("design").exists() {
                    let slot = crate::pipeline::checkpoint_design(&out_root, json!({ "reason": "명령 줄 초안으로 design/ 을 바꾸기 전", "at": Utc::now().to_rfc3339() })).context("기존 design/ 을 체크포인트로 옮기지 못했습니다")?;
                    println!("기존 design/ 을 옮겨 두었습니다: {}", slot.display());
                }
                for w in &draft.warnings {
                    println!(" - {w}");
                }
                for f in &draft.files {
                    let target = out_root.join(&f.path);
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&target, &f.content)?;
                }
                if !out_root.join("AGENTS.md").exists() {
                    fs::write(out_root.join("AGENTS.md"), include_str!("../template/AGENTS.md"))?;
                }
                for dir in ["versions", "data"] {
                    fs::create_dir_all(out_root.join(dir))?;
                }
                let rep = check::check(&out_root.join("design"), check::Options { work: true });
                println!("초안 합성: {} ({})", out_root.display(), rep.summary());
                return Ok(rep.passed());
            }
            true
        }
        DesignCommand::Infra { out, version, root } => {
            let base = folder(&root, &version)?;
            let bundle = infra::generate_bundle(&base).map_err(|m| anyhow::anyhow!(m))?;
            if let Some(dir) = out {
                for f in bundle.files.iter().chain(&bundle.local_aws.files) {
                    let target = dir.join(&f.path);
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&target, &f.content)?;
                    #[cfg(unix)]
                    if f.path.ends_with(".sh") {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o755));
                    }
                }
                println!("IaC 파일 {}개 + 로컬 AWS 에뮬레이터 파일 {}개 생성: {}", bundle.files.len(), bundle.local_aws.files.len(), dir.display());
            }
            println!("{}", bundle.audit.summary);
            println!("{}", bundle.local_aws.summary);
            for f in &bundle.audit.findings {
                eprintln!(" - [{}] {} ({}): {}", f.severity, f.rule, f.target, f.message);
            }
            bundle.audit.passed
        }
        DesignCommand::Devenv { out, version, root } => {
            let base = folder(&root, &version)?;
            let bundle = devenv::generate_bundle(&base, true).map_err(|m| anyhow::anyhow!(m))?;
            if let Some(dir) = out {
                for f in &bundle.files {
                    let target = dir.join(&f.path);
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&target, &f.content)?;
                }
                println!("개발환경 파일 {}개 생성: {}", bundle.files.len(), dir.display());
            }
            for rt in &bundle.runtimes {
                println!(" - {}: {}", rt.label, if rt.available { rt.version.as_str() } else { "없음" });
            }
            true
        }
        DesignCommand::Trace { code, version, test_cmd, strict, json: as_json, out, root } => {
            let base = folder(&root, &version)?;
            let model: Value = serde_json::from_str(&fs::read_to_string(base.join("model.json"))?)?;
            let mut runs = Vec::new();
            let mut test_ok = true;
            if let Some(cmd_str) = test_cmd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let output = std::process::Command::new(if cfg!(windows) { "cmd" } else { "/bin/sh" })
                    .args(if cfg!(windows) { vec!["/C", cmd_str] } else { vec!["-c", cmd_str] })
                    .current_dir(&code)
                    .output()
                    .with_context(|| format!("테스트 명령을 실행하지 못했습니다: {cmd_str}"))?;
                let passed = output.status.success();
                test_ok = passed;
                runs.push(trace::TestRunSummary {
                    id: "cli-run-1".into(),
                    command: cmd_str.to_string(),
                    passed,
                    summary: if passed { "CLI 자동 테스트 통과".into() } else { format!("CLI 자동 테스트 실패 (code {:?})", output.status.code()) },
                    linked_refs: Vec::new(),
                    created_at: Utc::now().to_rfc3339(),
                });
            }
            let rep = trace::analyze_code_trace(&model, &code, &runs);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!(
                    "양방향 추적: 요구사항 {}건 중 구현 {}건 · 검증 {}건 ({}%) · Drift {}건",
                    rep.requirements_total, rep.implemented_count, rep.verified_count, rep.coverage_pct, rep.drifts.len()
                );
                for d in &rep.drifts {
                    println!(" - [{}] {} ({}): {}", d.severity, d.target, d.kind, d.detail);
                }
            }
            if let Some(file) = out {
                if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent)?;
                }
                // 코드 폴더의 .git 설정에 적힌 명령이 돌지 않게 git 을 띄우지 않고 .git 의 파일에서 머리 커밋을 읽는다
                let commit_sha = code_commit_of(&code).unwrap_or_else(|| "-".into());
                let meta_header = format!(
                    "<!-- generatedAt: {} | designVersion: {} | codeCommit: {} -->\n\n> 생성 시각: {} · 기준 설계: {} · 코드 커밋: `{}`\n\n",
                    Utc::now().to_rfc3339(),
                    version.as_deref().unwrap_or("work"),
                    commit_sha,
                    Utc::now().format("%Y-%m-%d %H:%M UTC"),
                    version.as_deref().unwrap_or("work"),
                    commit_sha
                );
                fs::write(&file, format!("{meta_header}{}", rep.handover_markdown))?;
                if !as_json {
                    println!("시험 결과서 · 추적표 저장: {}", file.display());
                }
            }
            let drift_ok = if strict {
                rep.drifts.iter().all(|d| d.severity != "P0" && d.severity != "P1")
            } else {
                rep.drifts.iter().all(|d| d.severity != "P0")
            };
            test_ok && drift_ok
        }
        DesignCommand::Init { name, root } => {
            fs::create_dir_all(&root)?;
            let written = scaffold(&root, &name).context("설계 원본을 놓지 못했습니다")?;
            println!("설계 원본을 놓았습니다: {} ({}개 파일)", root.display(), written.len());
            true
        }
    })
}

/// 인계 리포트에 적을 코드 커밋(앞 7자). 코드 폴더가 저장소의 하위 폴더여도 git 처럼 가장 가까운 위 폴더의 `.git` 을 찾는다.
/// git 을 띄우지 않고 그 `.git` 의 파일(HEAD · refs · packed-refs)에서 읽는다(`pipeline::git_head_of`)
fn code_commit_of(code: &FsPath) -> Option<String> {
    let code = code.canonicalize().ok()?;
    let top = code.ancestors().find(|dir| dir.join(".git").exists())?;
    crate::pipeline::git_head_of(top).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_revision_keeps_legacy_clients_and_protects_save_and_undo() {
        let root = std::env::temp_dir().join(format!("feedev-revision-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("design")).unwrap();
        let path = "design/screens/example.html";
        let save = |body: Value| save_source(&root, serde_json::from_value(body).unwrap());
        // 기존 편집기는 리비전 없이 새 파일을 만들고, 응답에 추가된 필드를 무시할 수 있다.
        let original = save(json!({ "path": path, "content": "abc" })).unwrap();
        let reply = serde_json::to_value(&original).unwrap();
        assert_eq!(reply["revision"], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(serde_json::from_value::<DesignSourceFile>(reply).unwrap(), original.file);

        let update = json!({ "path": path, "content": "수정본\n", "expectedRevision": original.revision });
        let changed = save(update.clone()).unwrap();
        assert_eq!(changed.revision, source_revision("수정본\n"));
        assert_eq!(save(update).err().unwrap().status, StatusCode::CONFLICT);
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "수정본\n");
        let undo = json!({ "path": path, "content": original.file.content, "expectedRevision": changed.revision });
        assert_eq!(save(undo).unwrap().revision, original.revision);
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "abc");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn guarded_source_write_does_not_recreate_deleted_files_or_skip_validation() {
        let root = std::env::temp_dir().join(format!("feedev-revision-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("design")).unwrap();
        let path = "design/model.json";
        fs::write(root.join(path), "{}").unwrap();
        let save = |path: &str| {
            let body = json!({ "path": path, "content": "broken", "expectedRevision": source_revision("{}") });
            save_source(&root, serde_json::from_value(body).unwrap()).err().unwrap().status
        };
        assert_eq!(save("design/../design/model.json"), StatusCode::BAD_REQUEST);
        assert_eq!(save(path), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "{}");
        fs::remove_file(root.join(path)).unwrap();
        assert_eq!(save(path), StatusCode::CONFLICT);
        assert!(!root.join(path).exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// 인계 리포트의 코드 커밋: 코드 폴더가 저장소의 하위 폴더여도(예: backend/) 위 폴더의 .git 에서 읽고, 가장 가까운 .git 에서 멈춘다
    #[test]
    fn handover_code_commit_is_read_from_the_nearest_git_folder() {
        let root = std::env::temp_dir().join(format!("feedev-code-commit-{}", uuid::Uuid::new_v4()));
        let id = "0123456789abcdef0123456789abcdef01234567";
        fs::create_dir_all(root.join("app/.git/refs/heads")).unwrap();
        fs::create_dir_all(root.join("app/backend/src")).unwrap();
        fs::write(root.join("app/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(root.join("app/.git/refs/heads/main"), format!("{id}\n")).unwrap();
        assert_eq!(code_commit_of(&root.join("app")).as_deref(), Some("0123456"));
        assert_eq!(code_commit_of(&root.join("app/backend/src")).as_deref(), Some("0123456"), "하위 폴더에서도 위 저장소의 커밋");
        // 가장 가까운 .git 이 아직 커밋이 없는 저장소면 더 위 저장소의 커밋을 가져오지 않는다
        fs::create_dir_all(root.join("app/backend/.git")).unwrap();
        fs::write(root.join("app/backend/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(code_commit_of(&root.join("app/backend/src")), None);
        assert_eq!(code_commit_of(&root.join("없는 폴더")), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_starter_design_passes_the_check_and_becomes_a_version() {
        let root = std::env::temp_dir().join(format!("feedev-scaffold-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // 프로젝트 이름에 따옴표가 있어도 원본이 깨지지 않는다
        let written = scaffold(&root, "시험 \"프로젝트\"").unwrap();
        assert!(written.contains(&"AGENTS.md".to_string()) && written.contains(&"design/model.json".to_string()));
        let report = check::check(&root.join("design"), check::Options { work: true });
        assert!(report.passed(), "{:#?}", report.errors);
        assert_eq!(report.summary(), "검사 통과: 화면 1 (목록에만 있는 화면 1) · 화면 항목 3 · 기능 2 · 동작 조건 2 · 인터페이스 1 · 동작 2");
        let model: Value = serde_json::from_str(&fs::read_to_string(root.join("design/model.json")).unwrap()).unwrap();
        assert_eq!(model["meta"]["project"], "시험 \"프로젝트\"");

        // 두 번 놓지 않는다. 있던 규칙 파일은 그대로 둔다
        assert!(scaffold(&root, "다시").is_err());
        fs::write(root.join("AGENTS.md"), "고친 규칙").unwrap();
        fs::remove_dir_all(root.join("design")).unwrap();
        scaffold(&root, "다시").unwrap();
        assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), "고친 규칙");

        let m = version::snapshot(&root, &version::NewVersion { id: "v0.1".into(), title: "첫 버전".into(), ..Default::default() }, "2026-11-22T00:00:00.000Z").unwrap();
        assert_eq!(version::tree_hash(&root.join("versions/v0.1")).unwrap(), m.tree_hash);
        let st = version::status(&root).unwrap();
        assert_eq!(st.same_as.as_deref(), Some("v0.1"));
        // 작업본을 고치면 '남기지 않은 변경'이 되고, 되돌리기는 물어본 뒤에만 한다
        fs::write(root.join("design/assets/base.css"), "body{}").unwrap();
        assert_eq!(version::status(&root).unwrap().same_as, None);
        assert!(matches!(version::checkout(&root, "v0.1", false), Err(version::Error::Conflict(_))));
        version::checkout(&root, "v0.1", true).unwrap();
        assert_eq!(version::status(&root).unwrap().same_as.as_deref(), Some("v0.1"));
        assert!(!root.join("design/manifest.json").exists());
        assert!(version::verify(&root).unwrap().is_empty());
        // 내보낸 문서는 다섯 종(글 문서가 없으므로 추적표는 없다)
        let exported = export::markdown(&root.join("versions/v0.1"), false).unwrap();
        assert_eq!(exported.files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["02-요구사항-정의서.md", "03-기능-정의서.md", "04-프로세스-정의서.md", "05-화면-정의서.md", "08-인터페이스-정의서.md"]);
        fs::remove_dir_all(root).unwrap();
    }
}
