//! Git 호스트, 프로젝트의 Git 연결과 저장소, 확정한 피드백을 저장소에 올리기.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use feedev_core::{
    AddProjectRepo, CreateDesignPr, CreateGitConnection, CreateGitHost, GitConnection, GitHost, InfraSubmission, ProjectGit, ProjectRepo, Publication, REPO_ROLES, RemoteRepoSummary, RepoBundle, RepoBundleFile, RepoTreeEntry, RotateGitToken, SubmitWorkPr,
    WorkSubmission,
    design::{check, version},
    perm,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    api::name_of,
    error::{AppError, AppResult},
    gitcmd::{GitError, HeadInfo, PublishFile, Remote, valid_branch, valid_subdir},
    githost::{Cred, Host, NewChange, Provider, clean_repo_path},
    state::{AuthUser, ProjectCtx, Shared, is_design_tree, project_ctx},
    web::rv_of,
};

fn git_failed(err: GitError) -> AppError {
    let status = match err {
        GitError::Auth | GitError::NotFound | GitError::BranchNotFound | GitError::EmptyRepo => StatusCode::BAD_REQUEST,
        GitError::NothingToPublish | GitError::NonFastForward => StatusCode::CONFLICT,
        GitError::Missing => StatusCode::SERVICE_UNAVAILABLE,
        GitError::Network | GitError::Timeout | GitError::Other(_) => StatusCode::BAD_GATEWAY,
    };
    AppError::new(status, err.message())
}

fn when(value: Option<DateTime<Utc>>) -> Option<String> {
    value.map(|t| t.to_rfc3339())
}

// ---- 호스트(시스템 관리자가 정한다) ---------------------------------------------

/// 호스트 주소를 다듬는다. https 만 받는다. http 는 이 컴퓨터(시험용 호스트)일 때만 받는다.
fn clean_url(input: &str, what: &str) -> AppResult<String> {
    let bad = || AppError::bad(format!("{what}는 https:// 로 시작하는 주소여야 합니다. 예: https://gitlab.example.com"));
    let url = input.trim().trim_end_matches('/');
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority.rsplit_once(':').map_or(authority, |(host, port)| if port.bytes().all(|b| b.is_ascii_digit()) { host } else { authority });
    let plain = rest.len() <= 200 && !host.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~' | b':' | b'/')) && !rest.contains("//") && !rest.split('/').any(|s| s == "." || s == "..");
    match scheme {
        _ if !plain => Err(bad()),
        "https" => Ok(url.to_string()),
        "http" if matches!(host, "127.0.0.1" | "localhost") => Ok(url.to_string()),
        _ => Err(bad()),
    }
}

fn host_of(row: &PgRow) -> GitHost {
    GitHost { id: row.get::<Uuid, _>("id").to_string(), provider: row.get("provider"), name: row.get("name"), base_url: row.get("base_url"), api_url: row.get("api_url"), builtin: row.get("builtin") }
}

/// 널리 쓰는 세 곳은 처음부터 넣어 둔다
pub async fn seed_hosts(db: &PgPool) -> anyhow::Result<()> {
    for (provider, name, base) in [("github", "GitHub", "https://github.com"), ("gitlab", "GitLab", "https://gitlab.com"), ("bitbucket", "Bitbucket", "https://bitbucket.org")] {
        let api = Provider::parse(provider).and_then(|p| p.default_api(base)).unwrap_or_default();
        sqlx::query("insert into git_hosts (id, provider, name, base_url, api_url, builtin) values ($1, $2, $3, $4, $5, true) on conflict (base_url) do update set provider = excluded.provider, api_url = excluded.api_url, builtin = true")
            .bind(Uuid::new_v4())
            .bind(provider)
            .bind(name)
            .bind(base)
            .bind(api)
            .execute(db)
            .await?;
    }
    Ok(())
}

pub async fn hosts(State(state): State<Shared>, user: AuthUser) -> AppResult<Json<Vec<GitHost>>> {
    if !user.system_admin {
        let allowed: bool = sqlx::query_scalar(
            "select exists(select 1 from memberships m join roles r on r.id = m.role_id \
             where m.user_id = $1 and ($2 = any(r.permissions) or $3 = any(r.permissions)))",
        )
        .bind(user.id)
        .bind(perm::REPO_VIEW)
        .bind(perm::REPO_MANAGE)
        .fetch_one(&state.db)
        .await?;
        if !allowed {
            return Err(AppError::forbidden("Git 호스트 목록을 볼 권한이 없습니다"));
        }
    }
    let rows = sqlx::query("select id, provider, name, base_url, api_url, builtin from git_hosts order by builtin desc, name").fetch_all(&state.db).await?;
    Ok(Json(rows.iter().map(host_of).collect()))
}

pub async fn insert_host(db: &PgPool, body: &CreateGitHost) -> AppResult<GitHost> {
    let provider = Provider::parse(&body.provider).ok_or_else(|| AppError::bad("호스트 종류는 github, gitlab, bitbucket 가운데 하나입니다"))?;
    let name = name_of(&body.name, 60, "호스트 이름")?;
    let base = clean_url(&body.base_url, "호스트 주소")?;
    let api = if body.api_url.trim().is_empty() {
        provider.default_api(&base).ok_or_else(|| AppError::bad("직접 운영하는 Bitbucket은 API 주소를 함께 적어야 합니다. Bitbucket Data Center의 API는 아직 지원하지 않습니다"))?
    } else {
        clean_url(&body.api_url, "API 주소")?
    };
    let id = Uuid::new_v4();
    let res = sqlx::query("insert into git_hosts (id, provider, name, base_url, api_url) values ($1, $2, $3, $4, $5)").bind(id).bind(&body.provider).bind(&name).bind(&base).bind(&api).execute(db).await;
    match res {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(AppError::conflict("이름이나 주소가 같은 호스트가 이미 있습니다")),
        Err(err) => Err(err.into()),
        Ok(_) => Ok(GitHost { id: id.to_string(), provider: body.provider.clone(), name, base_url: base, api_url: api, builtin: false }),
    }
}

pub async fn create_host(State(state): State<Shared>, user: AuthUser, Json(body): Json<CreateGitHost>) -> AppResult<(StatusCode, Json<GitHost>)> {
    user.require_system_admin()?;
    let host = insert_host(&state.db, &body).await?;
    state.audit(Some(user.id), None, "git.host.create", json!({ "name": host.name, "baseUrl": host.base_url })).await;
    Ok((StatusCode::CREATED, Json(host)))
}

pub async fn delete_host(State(state): State<Shared>, user: AuthUser, Path(id): Path<Uuid>) -> AppResult<Json<Value>> {
    user.require_system_admin()?;
    let row = sqlx::query("select builtin, (select count(*) from git_connections c where c.host_id = h.id) as used from git_hosts h where id = $1").bind(id).fetch_optional(&state.db).await?.ok_or_else(|| AppError::not_found("없는 호스트입니다"))?;
    if row.get::<bool, _>("builtin") {
        return Err(AppError::conflict("처음부터 들어 있는 호스트는 지울 수 없습니다"));
    }
    if row.get::<i64, _>("used") > 0 {
        return Err(AppError::conflict("이 호스트를 쓰는 연결이 있습니다. 프로젝트에서 연결을 먼저 지우십시오"));
    }
    sqlx::query("delete from git_hosts where id = $1").bind(id).execute(&state.db).await?;
    state.audit(Some(user.id), None, "git.host.delete", json!({ "hostId": id })).await;
    Ok(Json(json!({ "ok": true })))
}

// ---- 연결(프로젝트의 토큰) -----------------------------------------------------

struct Connection {
    host: Host,
    cred: Cred,
}

impl Connection {
    fn remote(&self, path: &str) -> Remote {
        Remote { url: self.host.clone_url(path), username: self.host.git_username(&self.cred).into(), token: self.cred.token.clone(), plain_http: self.host.allows_plain_http() }
    }
}

fn seal_context(connection: Uuid) -> String {
    format!("git-connection:{connection}")
}

/// 이 프로젝트의 연결을 찾아 토큰을 푼다. 다른 프로젝트의 연결 번호로는 찾지 못한다.
async fn load_connection(state: &Shared, project: Uuid, id: Uuid) -> AppResult<Connection> {
    let row = sqlx::query("select c.username, c.token_sealed, h.provider, h.base_url, h.api_url from git_connections c join git_hosts h on h.id = c.host_id where c.id = $1 and c.project_id = $2")
        .bind(id)
        .bind(project)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found("없는 연결입니다"))?;
    let provider = Provider::parse(row.get("provider")).ok_or_else(|| AppError::bad("호스트 종류가 맞지 않습니다"))?;
    let token = state.secrets.open(row.get("token_sealed"), &seal_context(id))?;
    Ok(Connection { host: Host { provider, base_url: row.get("base_url"), api_url: row.get("api_url") }, cred: Cred { username: row.get("username"), token } })
}

fn repo_of(row: &PgRow) -> ProjectRepo {
    ProjectRepo {
        id: row.get::<Uuid, _>("id").to_string(),
        connection_id: row.get::<Uuid, _>("connection_id").to_string(),
        connection_label: row.get("label"),
        host_name: row.get("host_name"),
        role: row.get("role"),
        path: row.get("path"),
        branch: row.get("branch"),
        subdir: row.get("subdir"),
        web_url: row.get("web_url"),
        state: row.get("state"),
        error: row.get("error"),
        head_commit: row.get("head_commit"),
        head_subject: row.get("head_subject"),
        head_at: when(row.get("head_at")),
        synced_at: when(row.get("synced_at")),
    }
}

const REPO_COLUMNS: &str = "r.id, r.connection_id, c.label, h.name as host_name, r.role, r.path, r.branch, r.subdir, r.web_url, r.state, r.error, r.head_commit, r.head_subject, r.head_at, r.synced_at";

async fn repo_by_id(db: &PgPool, project: Uuid, id: Uuid) -> AppResult<ProjectRepo> {
    let sql = format!("select {REPO_COLUMNS} from project_repos r join git_connections c on c.id = r.connection_id join git_hosts h on h.id = c.host_id where r.id = $1 and r.project_id = $2");
    Ok(repo_of(&sqlx::query(&sql).bind(id).bind(project).fetch_optional(db).await?.ok_or_else(|| AppError::not_found("없는 저장소입니다"))?))
}

pub async fn design_repo_summary(db: &PgPool, project: Uuid) -> AppResult<Option<ProjectRepo>> {
    let sql = format!("select {REPO_COLUMNS} from project_repos r join git_connections c on c.id = r.connection_id join git_hosts h on h.id = c.host_id where r.project_id = $1 and r.role = 'design' limit 1");
    Ok(sqlx::query(&sql).bind(project).fetch_optional(db).await?.as_ref().map(repo_of))
}

pub async fn project_git(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<ProjectGit>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_VIEW, "저장소 보기")?;
    let rows = sqlx::query(
        "select c.id, c.host_id, h.name as host_name, h.provider, c.label, c.username, c.token_hint, c.account, (select count(*) from project_repos r where r.connection_id = c.id) as repo_count \
         from git_connections c join git_hosts h on h.id = c.host_id where c.project_id = $1 order by c.created_at",
    )
    .bind(ctx.id)
    .fetch_all(&state.db)
    .await?;
    // 토큰은 내보내지 않는다. 연결을 관리하지 않는 사람에게는 끝 글자와 계정도 보이지 않는다
    let manage = ctx.can(perm::REPO_MANAGE);
    let connections = rows
        .iter()
        .map(|r| GitConnection {
            id: r.get::<Uuid, _>("id").to_string(),
            host_id: r.get::<Uuid, _>("host_id").to_string(),
            host_name: r.get("host_name"),
            provider: r.get("provider"),
            label: r.get("label"),
            username: if manage { r.get("username") } else { String::new() },
            token_hint: if manage { r.get("token_hint") } else { String::new() },
            account: if manage { r.get("account") } else { String::new() },
            repo_count: r.get("repo_count"),
        })
        .collect();
    let sql = format!("select {REPO_COLUMNS} from project_repos r join git_connections c on c.id = r.connection_id join git_hosts h on h.id = c.host_id where r.project_id = $1 order by r.role, r.path");
    let repos = sqlx::query(&sql).bind(ctx.id).fetch_all(&state.db).await?.iter().map(repo_of).collect();
    Ok(Json(ProjectGit { connections, repos }))
}

pub async fn create_connection(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<CreateGitConnection>) -> AppResult<(StatusCode, Json<Value>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_MANAGE, "Git 연결 관리")?;
    let label = name_of(&body.label, 60, "연결 이름")?;
    let host_id: Uuid = body.host_id.parse().map_err(|_| AppError::bad("호스트를 고르십시오"))?;
    let row = sqlx::query("select provider, base_url, api_url from git_hosts where id = $1").bind(host_id).fetch_optional(&state.db).await?.ok_or_else(|| AppError::bad("없는 호스트입니다"))?;
    let provider = Provider::parse(row.get("provider")).ok_or_else(|| AppError::bad("호스트 종류가 맞지 않습니다"))?;
    let host = Host { provider, base_url: row.get("base_url"), api_url: row.get("api_url") };
    let cred = clean_cred(provider, &body.username, &body.token)?;
    let (username, token) = (cred.username.as_str(), cred.token.as_str());
    // 넣기 전에 호스트에 물어 토큰이 살아 있는지 본다. 틀린 토큰은 넣지 않는다
    let account = state.hosts.account(&host, &cred).await?.unwrap_or_default();
    let id = Uuid::new_v4();
    let hint = token_hint(token);
    sqlx::query("insert into git_connections (id, project_id, host_id, label, username, token_sealed, token_hint, account, created_by) values ($1, $2, $3, $4, $5, $6, $7, $8, $9)")
        .bind(id)
        .bind(ctx.id)
        .bind(host_id)
        .bind(&label)
        .bind(username)
        .bind(state.secrets.seal(token, &seal_context(id))?)
        .bind(&hint)
        .bind(&account)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "git.connection.create", json!({ "label": label, "host": host.base_url })).await;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "account": account }))))
}

/// 토큰과 계정 이메일의 모양을 본다. git 에 한 줄씩 넘기는 값이라 줄을 바꾸는 글자가 섞이면 받지 않는다.
fn clean_cred(provider: Provider, username: &str, token: &str) -> AppResult<Cred> {
    let token = token.trim();
    if token.len() < 8 || token.len() > 1000 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(AppError::bad("토큰 형식이 맞지 않습니다. 발급받은 토큰을 그대로 붙여 넣으십시오"));
    }
    let username = username.trim();
    if username.len() > 200 || username.contains(':') || !username.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(AppError::bad("계정 이메일 형식이 맞지 않습니다"));
    }
    if !username.is_empty() && provider != Provider::Bitbucket {
        return Err(AppError::bad("계정 이메일은 Bitbucket의 API 토큰을 넣을 때만 적습니다"));
    }
    Ok(Cred { username: username.to_string(), token: token.to_string() })
}

/// 어느 토큰인지 알아보는 데 쓰는 끝 네 글자. 짧은 토큰은 남기지 않는다
fn token_hint(token: &str) -> String {
    if token.len() >= 12 { token[token.len() - 4..].to_string() } else { String::new() }
}

/// 연결의 토큰을 바꾼다. 새 토큰이 살아 있는지 먼저 확인하고, 틀리면 넣어 둔 토큰을 그대로 둔다.
pub async fn rotate_token(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>, Json(body): Json<RotateGitToken>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_MANAGE, "Git 연결 관리")?;
    let current = load_connection(&state, ctx.id, id).await?;
    // 계정 이메일을 비우면 넣어 둔 것을 그대로 쓴다
    let username = if body.username.trim().is_empty() { current.cred.username.clone() } else { body.username.clone() };
    let cred = clean_cred(current.host.provider, &username, &body.token)?;
    let account = state.hosts.account(&current.host, &cred).await?;
    sqlx::query("update git_connections set token_sealed = $3, token_hint = $4, username = $5, account = coalesce($6, account) where id = $1 and project_id = $2")
        .bind(id)
        .bind(ctx.id)
        .bind(state.secrets.seal(&cred.token, &seal_context(id))?)
        .bind(token_hint(&cred.token))
        .bind(&cred.username)
        .bind(&account)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "git.connection.rotate", json!({ "connectionId": id })).await;
    Ok(Json(json!({ "ok": true, "account": account.unwrap_or_default() })))
}

pub async fn delete_connection(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_MANAGE, "Git 연결 관리")?;
    let used: i64 = sqlx::query_scalar("select count(*) from project_repos where connection_id = $1 and project_id = $2").bind(id).bind(ctx.id).fetch_one(&state.db).await?;
    if used > 0 {
        return Err(AppError::conflict("이 연결로 넣은 저장소가 있습니다. 저장소를 먼저 빼십시오"));
    }
    let done = sqlx::query("delete from git_connections where id = $1 and project_id = $2").bind(id).bind(ctx.id).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("없는 연결입니다"));
    }
    state.audit(Some(user.id), Some(ctx.id), "git.connection.delete", json!({ "connectionId": id })).await;
    Ok(Json(json!({ "ok": true })))
}

/// 이 연결의 토큰으로 볼 수 있는 저장소(고르기 목록)
pub async fn connection_repos(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<Vec<RemoteRepoSummary>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_MANAGE, "Git 연결 관리")?;
    let connection = load_connection(&state, ctx.id, id).await?;
    Ok(Json(state.hosts.repos(&connection.host, &connection.cred).await?))
}

// ---- 저장소 ----------------------------------------------------------------

pub async fn add_repo(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<AddProjectRepo>) -> AppResult<(StatusCode, Json<ProjectRepo>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_MANAGE, "저장소 관리")?;
    if !REPO_ROLES.iter().any(|(id, _)| *id == body.role) {
        return Err(AppError::bad("저장소의 쓰임이 맞지 않습니다"));
    }
    let subdir = body.subdir.trim().trim_matches('/');
    if !valid_subdir(subdir) {
        return Err(AppError::bad("저장소 안의 폴더 이름이 맞지 않습니다. 예: design-review"));
    }
    let wanted = body.branch.trim();
    if !wanted.is_empty() && !valid_branch(wanted) {
        return Err(AppError::bad("가지 이름이 맞지 않습니다"));
    }
    let connection_id: Uuid = body.connection_id.parse().map_err(|_| AppError::bad("연결을 고르십시오"))?;
    let connection = load_connection(&state, ctx.id, connection_id).await?;
    let path = clean_repo_path(&connection.host, &body.path)?;
    // git 으로 직접 물어본다: 토큰이 이 저장소를 읽을 수 있는지, 가지가 있는지
    let head = state.git.ls_remote(&connection.remote(&path), (!wanted.is_empty()).then_some(wanted)).await.map_err(git_failed)?;
    let branch = if wanted.is_empty() {
        head.default_branch.ok_or_else(|| AppError::bad("저장소의 기본 가지를 알 수 없습니다. 가지 이름을 적으십시오"))?
    } else if head.branch_commit.is_some() {
        wanted.to_string()
    } else {
        return Err(git_failed(GitError::BranchNotFound));
    };
    if !valid_branch(&branch) {
        return Err(AppError::bad("이 저장소의 기본 가지 이름은 여기서 쓸 수 없습니다. 다른 가지 이름을 적으십시오"));
    }
    let id = Uuid::new_v4();
    let res = sqlx::query("insert into project_repos (id, project_id, connection_id, role, path, branch, subdir, web_url, created_by) values ($1, $2, $3, $4, $5, $6, $7, $8, $9)")
        .bind(id)
        .bind(ctx.id)
        .bind(connection_id)
        .bind(&body.role)
        .bind(&path)
        .bind(&branch)
        .bind(subdir)
        .bind(connection.host.web_url(&path))
        .bind(user.id)
        .execute(&state.db)
        .await;
    match res {
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            return Err(AppError::conflict(if e.constraint() == Some("project_repos_one_design") { "설계 원본 저장소는 프로젝트에 하나만 둡니다. 바꾸려면 먼저 있던 것을 빼십시오" } else { "이미 넣은 저장소입니다" }));
        }
        other => other?,
    };
    state.audit(Some(user.id), Some(ctx.id), "git.repo.add", json!({ "path": path, "role": body.role, "branch": branch })).await;
    spawn_sync(state.clone(), id);
    Ok((StatusCode::CREATED, Json(repo_by_id(&state.db, ctx.id, id).await?)))
}

pub async fn sync_repo(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<ProjectRepo>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_SYNC, "저장소 동기화")?;
    // 이미 돌고 있으면 또 띄우지 않는다
    let started = sqlx::query("update project_repos set state = 'syncing', error = '' where id = $1 and project_id = $2 and state <> 'syncing'").bind(id).bind(ctx.id).execute(&state.db).await?;
    if started.rows_affected() == 0 {
        let repo = repo_by_id(&state.db, ctx.id, id).await?; // 없으면 여기서 '없는 저장소'로 답한다
        return Err(AppError::conflict(format!("{} 저장소는 이미 동기화하는 중입니다", repo.path)));
    }
    spawn_sync(state.clone(), id);
    Ok(Json(repo_by_id(&state.db, ctx.id, id).await?))
}

pub async fn remove_repo(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_MANAGE, "저장소 관리")?;
    let repo = repo_by_id(&state.db, ctx.id, id).await?;
    if repo.state == "syncing" {
        return Err(AppError::conflict("동기화하는 중에는 뺄 수 없습니다. 끝난 뒤에 다시 하십시오"));
    }
    let lock = state.repo_lock(id);
    let _git = lock.lock().await;
    sqlx::query("delete from project_repos where id = $1 and project_id = $2").bind(id).bind(ctx.id).execute(&state.db).await?;
    // 검토 요청이 읽고 있지 않을 때 받아 온 사본을 지운다. 서버가 맡은 검토 기록은 남는다
    let project = state.project_lock(ctx.id);
    let _write = project.write().await;
    let _ = tokio::fs::remove_dir_all(state.repo_dir(ctx.id, id)).await;
    state.audit(Some(user.id), Some(ctx.id), "git.repo.remove", json!({ "path": repo.path })).await;
    Ok(Json(json!({ "ok": true })))
}

struct RepoTarget {
    project: Uuid,
    path: String,
    branch: String,
    role: String,
    subdir: String,
    connection: Connection,
}

async fn repo_target(state: &Shared, id: Uuid) -> AppResult<RepoTarget> {
    let row = sqlx::query("select project_id, connection_id, path, branch, role, subdir from project_repos where id = $1").bind(id).fetch_optional(&state.db).await?.ok_or_else(|| AppError::not_found("없는 저장소입니다"))?;
    let project: Uuid = row.get("project_id");
    Ok(RepoTarget { project, path: row.get("path"), branch: row.get("branch"), role: row.get("role"), subdir: row.get("subdir"), connection: load_connection(state, project, row.get("connection_id")).await? })
}

async fn run_sync(state: &Shared, id: Uuid) -> Result<(HeadInfo, String), String> {
    let target = repo_target(state, id).await.map_err(|e| {
        e.report("저장소 동기화");
        e.message
    })?;
    let dir = state.repo_dir(target.project, id);
    let lock = state.repo_lock(id);
    let _git = lock.lock().await;
    // 설계 원본은 올릴 때 이력이 필요해 통째로 받는다. 분석할 코드는 지금 모습만 받는다
    state.git.fetch(&target.connection.remote(&target.path), &dir, &target.branch, target.role != "design").await.map_err(|e| e.message())?;
    // 받아 온 것을 작업 폴더에 펴는 동안에는 이 프로젝트의 검토 요청을 잠시 세운다(반쯤 바뀐 파일을 읽지 않게)
    let project = state.project_lock(target.project);
    let _write = project.write().await;
    let head = state.git.checkout(&dir, &target.branch).await.map_err(|e| e.message())?;
    Ok((head, design_warning(&target, &dir)))
}

/// 설계 원본으로 넣은 저장소를 받았는데 design/ 도 versions/ 도 없으면 저장소 줄에 남길 경고(설계 원본으로 쓰지 않는다).
/// 기존 코드 저장소를 쓰임 '설계 원본'으로 넣으면 그 전의 버전이 검토에서 말없이 사라지므로 까닭과 할 일을 알린다
fn design_warning(target: &RepoTarget, dir: &std::path::Path) -> String {
    if target.role != "design" {
        return String::new();
    }
    let root = if target.subdir.is_empty() { dir.to_path_buf() } else { dir.join(&target.subdir) };
    if is_design_tree(&root) {
        return String::new();
    }
    let place = if target.subdir.is_empty() { "이 저장소".to_string() } else { format!("이 저장소의 {} 폴더", target.subdir) };
    format!(
        "설계 원본 아님: {place}에 design/ 도 versions/ 도 없어 설계 검토에 쓰지 않습니다. 기존 코드 저장소라면 이 저장소를 빼고 쓰임을 'AS-IS 코드'로 다시 넣으십시오. 새 설계 저장소라면 [설계 작업]에서 첫 설계를 올려 병합한 뒤 다시 동기화하십시오"
    )
}

/// 저장소를 뒤에서 받아 온다. 끝나면 상태를 적는다. 요청은 기다리지 않고 돌아가고, 앱이 상태를 다시 물어본다.
pub fn spawn_sync(state: Shared, id: Uuid) {
    tokio::spawn(async move {
        let done = match run_sync(&state, id).await {
            Ok((head, warning)) => {
                let at = DateTime::parse_from_rfc3339(&head.at).ok().map(|t| t.with_timezone(&Utc));
                sqlx::query("update project_repos set state = 'ready', error = $5, head_commit = $2, head_subject = $3, head_at = $4, synced_at = now() where id = $1")
                    .bind(id)
                    .bind(&head.commit)
                    .bind(&head.subject)
                    .bind(at)
                    .bind(&warning)
                    .execute(&state.db)
                    .await
            }
            Err(message) => sqlx::query("update project_repos set state = 'error', error = $2 where id = $1").bind(id).bind(message.chars().take(500).collect::<String>()).execute(&state.db).await,
        };
        if let Err(err) = done {
            tracing::error!("저장소 상태를 적지 못했습니다({id}): {err}");
        }
    });
}

/// 서버가 꺼질 때 돌던 동기화는 끝나지 못했다. 다시 띄울 때 그 표시를 걷어 낸다.
pub async fn clear_stale_syncs(db: &PgPool) -> anyhow::Result<()> {
    sqlx::query("update project_repos set state = 'error', error = '서버가 다시 시작되어 동기화가 멈췄습니다. 다시 동기화하십시오' where state = 'syncing'").execute(db).await?;
    Ok(())
}

// ---- 확정한 피드백을 저장소에 올리기 ----------------------------------------------

fn publication_of(row: &PgRow) -> Publication {
    Publication {
        session_id: row.get("session_id"),
        branch: row.get("branch"),
        commit: row.get("commit_sha"),
        change_url: row.get("change_url"),
        change_number: row.get("change_number"),
        error: row.get("error"),
        published_at: row.get::<DateTime<Utc>, _>("published_at").to_rfc3339(),
        published_by: row.get("published_by_name"),
    }
}

const PUBLICATION_COLUMNS: &str = "p.id, p.session_id, p.branch, p.commit_sha, p.content_hash, p.change_url, p.change_number, p.error, p.published_at, coalesce(u.name, '') as published_by_name";

async fn latest_publication_row(db: &PgPool, project: Uuid, session: &str) -> AppResult<Option<PgRow>> {
    let sql = format!("select {PUBLICATION_COLUMNS} from review_publications p left join users u on u.id = p.published_by where p.project_id = $1 and p.session_id = $2 order by p.published_at desc limit 1");
    Ok(sqlx::query(&sql).bind(project).bind(session).fetch_optional(db).await?)
}

pub async fn latest_publication(db: &PgPool, project: Uuid, session: &str) -> AppResult<Option<Publication>> {
    Ok(latest_publication_row(db, project, session).await?.as_ref().map(publication_of))
}

fn one_line(value: &str, max: usize) -> String {
    value.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect::<String>().trim().to_string()
}

/// 확정한 세션의 기록과 확정본을 새 가지에 커밋해 올리고, 기준 가지에 합치자는 요청을 만든다.
/// 기준 가지에 바로 올리지 않는다. 합치는 것은 사람이 호스트에서 승인한다.
pub async fn publish(State(state): State<Shared>, user: AuthUser, Path((slug, session_id)): Path<(String, String)>) -> AppResult<Json<Publication>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::SESSION_MANAGE, "저장소에 올리기")?;
    let rv = rv_of(&ctx, &user)?;
    let repo_id = ctx.design.as_ref().and_then(|d| d.repo).ok_or_else(|| AppError::conflict("설계 원본을 Git 저장소에서 받는 프로젝트에서만 저장소에 올릴 수 있습니다"))?;
    // 파일을 모으는 사이에 세션이 바뀌지 않게 한다
    let (session, files) = {
        let lock = state.project_lock(ctx.id);
        let _write = lock.write().await;
        rv.publish_files(&session_id)?
    };
    let content_hash = {
        let mut hasher = Sha256::new();
        for (path, content) in &files {
            hasher.update(path.as_bytes());
            match content {
                Some(bytes) => {
                    hasher.update([1u8]);
                    hasher.update((bytes.len() as u64).to_be_bytes());
                    hasher.update(bytes);
                }
                None => hasher.update([0u8]),
            }
        }
        hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };

    let target = repo_target(&state, repo_id).await?;
    let text = |key: &str| session.get(key).and_then(Value::as_str).unwrap_or("");
    let discarded = text("status") == "discarded";
    let title = one_line(&if discarded { format!("피드백 세션 폐기 {session_id} · {}", text("title")) } else { format!("피드백 확정본 {session_id} · {}", text("title")) }, 200);
    let comments = session.get("comments").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let included = comments.iter().filter(|c| c.get("include").and_then(Value::as_bool) != Some(false)).count();
    let prefix = if target.subdir.is_empty() { String::new() } else { format!("{}/", target.subdir) };
    let details = if discarded {
        format!("FEEDEV에서 폐기한 피드백 세션입니다.\n\n- 세션: {session_id} · {}\n- 기준 버전: {}\n- 사유: {}\n- 올린 사람: {}\n\n병합하면 `{prefix}data/inbox/{session_id}.withdrawn.json` 으로 작업자에게 철회를 알립니다.", one_line(text("title"), 100), text("versionId"), one_line(text("discardReason"), 300), user.name)
    } else {
        format!(
            "FEEDEV에서 확정한 피드백입니다.\n\n- 세션: {session_id} · {}\n- 기준 버전: {}\n- 회의 일자: {}\n- 확정 코멘트: {included}건 (제외 {}건)\n- 올린 사람: {}\n\n병합하면 작업자가 `{prefix}data/inbox/{session_id}.md` 를 읽고 반영 작업을 시작합니다.",
            one_line(text("title"), 100),
            text("versionId"),
            text("date"),
            comments.len() - included,
            user.name
        )
    };

    let last = latest_publication_row(&state.db, ctx.id, &session_id).await?;
    let same = last.as_ref().filter(|row| row.get::<String, _>("content_hash") == content_hash);
    let (row_id, branch) = match same {
        // 같은 내용을 이미 올렸다. 요청까지 만들었으면 그대로 돌려주고, 요청만 못 만들었으면 요청을 다시 만든다
        Some(row) if !row.get::<String, _>("change_url").is_empty() => return Ok(Json(publication_of(row))),
        Some(row) => (row.get::<Uuid, _>("id"), row.get::<String, _>("branch")),
        None => {
            let earlier: i64 = sqlx::query_scalar("select count(*) from review_publications where project_id = $1 and session_id = $2").bind(ctx.id).bind(&session_id).fetch_one(&state.db).await?;
            // 올릴 때마다 새 가지를 쓴다. 이미 올린 가지를 덮어쓰지 않는다
            let branch = if earlier == 0 { format!("feedev/feedback-{session_id}") } else { format!("feedev/feedback-{session_id}-{}", earlier + 1) };
            let files: Vec<_> = files.into_iter().map(|(path, content)| (format!("{prefix}{path}"), content)).collect();
            let dir = state.repo_dir(ctx.id, repo_id);
            let published = {
                let lock = state.repo_lock(repo_id);
                let _git = lock.lock().await;
                state.git.publish(&target.connection.remote(&target.path), &dir, &target.branch, &branch, &files, &format!("{title}\n\n{details}"), &user.name, &user.email).await
            };
            let published = match published {
                Err(GitError::NothingToPublish) => return Err(AppError::conflict("저장소에 이미 같은 내용이 있습니다. 올릴 것이 없습니다")),
                other => other.map_err(git_failed)?,
            };
            let id = Uuid::new_v4();
            sqlx::query("insert into review_publications (id, project_id, repo_id, session_id, branch, commit_sha, content_hash, published_by) values ($1, $2, $3, $4, $5, $6, $7, $8)")
                .bind(id)
                .bind(ctx.id)
                .bind(repo_id)
                .bind(&session_id)
                .bind(&branch)
                .bind(&published.commit)
                .bind(&content_hash)
                .bind(user.id)
                .execute(&state.db)
                .await?;
            state.audit(Some(user.id), Some(ctx.id), "session.publish", json!({ "session": session_id, "branch": branch, "commit": published.commit })).await;
            (id, branch)
        }
    };

    // 가지는 올라갔다. 합치자는 요청을 만든다. 여기서 실패해도 올린 가지는 남고, 다시 누르면 요청만 다시 만든다
    let connection = &target.connection;
    let change = NewChange { repo: &target.path, source: &branch, target: &target.branch, title: &title, body: &details };
    match state.hosts.create_change(&connection.host, &connection.cred, &change).await {
        Ok(change) => sqlx::query("update review_publications set change_url = $2, change_number = $3, error = '' where id = $1").bind(row_id).bind(&change.url).bind(&change.number).execute(&state.db).await?,
        Err(err) => {
            let word = connection.host.provider.change_word();
            sqlx::query("update review_publications set error = $2 where id = $1").bind(row_id).bind(format!("가지는 올렸지만 {} 만들지 못했습니다: {}", object_word(word), err.message)).execute(&state.db).await?
        }
    };
    latest_publication(&state.db, ctx.id, &session_id).await?.map(Json).ok_or_else(|| AppError::not_found("올린 기록을 찾지 못했습니다"))
}

// ---- 저장소 파일 목록 · 로컬 작업공간/참고자료 묶음 · 설계 작업 PR 올리기 ---------

const MAX_TREE_FILES: usize = 2000;
const MAX_BUNDLE_FILE: u64 = 2 * 1024 * 1024;
const MAX_BUNDLE_TOTAL: usize = 24 * 1024 * 1024;

fn resolve_repo_root(base: &std::path::Path, subdir: &str) -> AppResult<std::path::PathBuf> {
    let clean = subdir.trim().trim_matches('/');
    if clean.is_empty() {
        return Ok(base.to_path_buf());
    }
    if !valid_subdir(clean) {
        return Err(AppError::bad("하위 폴더 경로가 맞지 않습니다"));
    }
    let joined = base.join(clean);
    if !joined.is_dir() {
        return Err(AppError::conflict("저장소 안의 지정된 하위 폴더를 찾지 못했습니다"));
    }
    let canon_base = base.canonicalize().map_err(|_| AppError::conflict("저장소 폴더를 열지 못했습니다"))?;
    let canon_sub = joined.canonicalize().map_err(|_| AppError::conflict("저장소 하위 폴더를 열지 못했습니다"))?;
    if !canon_sub.starts_with(&canon_base) {
        return Err(AppError::bad("하위 폴더가 저장소 바깥을 가리킵니다"));
    }
    Ok(canon_sub)
}

fn walk_repo_files(dir: &std::path::Path, rel: &str, depth: usize, skip_dotfiles: bool, out: &mut Vec<(String, std::path::PathBuf, u64)>) {
    if depth > 24 || out.len() >= MAX_TREE_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        if out.len() >= MAX_TREE_FILES {
            break;
        }
        if name == ".git" || name == ".feedev" || name == "node_modules" || name == "target" {
            continue;
        }
        if skip_dotfiles && name.starts_with('.') {
            continue;
        }
        let full = dir.join(&name);
        let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if meta.is_dir() {
            walk_repo_files(&full, &path, depth + 1, skip_dotfiles, out);
        } else if meta.is_file() {
            out.push((path, full, meta.len()));
        }
    }
}

/// 설계 저장소 묶음에 꼭 필요한 경로만 고른다(`design/`, `AGENTS.md`, `feedev.json`, `data/inbox/`, `data/responses/`, `versions/*/manifest.json`).
/// 과거 고정 버전 본체, `data/sessions/`, 점 파일(`.gitignore` 등), 저장소의 다른 코드는 담지 않는다.
fn collect_design_bundle_files(root: &std::path::Path, out: &mut Vec<(String, std::path::PathBuf, u64)>) {
    let mut push_single = |rel: &str| {
        let full = root.join(rel);
        if let Ok(meta) = std::fs::symlink_metadata(&full)
            && !meta.file_type().is_symlink()
            && meta.is_file()
        {
            out.push((rel.to_string(), full, meta.len()));
        }
    };
    push_single("AGENTS.md");
    push_single("feedev.json");
    for sub in ["design", "data/inbox", "data/responses"] {
        let dir = root.join(sub);
        if let Ok(meta) = std::fs::symlink_metadata(&dir)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
        {
            walk_repo_files(&dir, sub, 0, true, out);
        }
    }
    let versions_dir = root.join("versions");
    if let Ok(meta) = std::fs::symlink_metadata(&versions_dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
        && let Ok(entries) = std::fs::read_dir(&versions_dir)
    {
        let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        names.sort();
        for name in names {
            if !version::valid_id(&name) {
                continue;
            }
            let manifest = versions_dir.join(&name).join("manifest.json");
            if let Ok(m) = std::fs::symlink_metadata(&manifest)
                && !m.file_type().is_symlink()
                && m.is_file()
            {
                out.push((format!("versions/{name}/manifest.json"), manifest, m.len()));
            }
        }
    }
}

pub async fn repo_tree(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<Vec<RepoTreeEntry>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::REPO_VIEW, "저장소 보기")?;
    let repo = repo_by_id(&state.db, ctx.id, id).await?;
    if repo.state != "ready" {
        return Err(AppError::conflict("저장소가 아직 준비되지 않았습니다. 먼저 동기화하십시오"));
    }
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let base = state.repo_dir(ctx.id, id);
    let root = resolve_repo_root(&base, &repo.subdir)?;
    let mut found = Vec::new();
    walk_repo_files(&root, "", 0, false, &mut found);
    Ok(Json(found.into_iter().map(|(path, _, size)| RepoTreeEntry { path, size }).collect()))
}

/// 받아 둔 저장소(`design`, `as-is`, `code`)의 파일 묶음을 내려 준다.
/// 로컬 작업 공간 초기화(Git 프로젝트)나 에이전트 참고 자료 스테이징(AS-IS 코드)에 쓴다.
pub async fn repo_bundle(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<RepoBundle>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업")?;
    let repo = repo_by_id(&state.db, ctx.id, id).await?;
    if repo.state != "ready" {
        return Err(AppError::conflict("저장소가 아직 준비되지 않았습니다. 먼저 동기화하십시오"));
    }
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let base = state.repo_dir(ctx.id, id);
    let root = resolve_repo_root(&base, &repo.subdir)?;
    let mut found = Vec::new();
    if repo.role == "design" {
        collect_design_bundle_files(&root, &mut found);
    } else {
        walk_repo_files(&root, "", 0, true, &mut found);
    }
    let mut files = Vec::new();
    let mut total = 0usize;
    let mut skipped = 0usize;
    for (rel, full, size) in found {
        if !safe_rel_path(&rel) {
            skipped += 1;
            continue;
        }
        if size > MAX_BUNDLE_FILE || total + (size as usize) > MAX_BUNDLE_TOTAL {
            skipped += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else {
            skipped += 1;
            continue;
        };
        total += bytes.len();
        files.push(RepoBundleFile { path: rel, content_base64: STANDARD.encode(&bytes) });
    }
    Ok(Json(RepoBundle {
        repo_id: repo.id,
        path: repo.path,
        role: repo.role,
        branch: repo.branch,
        subdir: repo.subdir,
        head_commit: repo.head_commit,
        files,
        skipped,
    }))
}

fn safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 240
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && !part.starts_with('.'))
}

/// 올릴 파일들의 내용 해시(경로 순). 같은 내용을 두 번 올리지 않는 데 쓴다
fn files_hash(files: &[PublishFile]) -> String {
    let mut sorted: Vec<&PublishFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (path, content) in sorted {
        hasher.update(path.as_bytes());
        hasher.update([0u8]);
        match content {
            Some(bytes) => {
                hasher.update([1u8]);
                hasher.update((bytes.len() as u64).to_be_bytes());
                hasher.update(bytes);
            }
            None => hasher.update([0u8]),
        }
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 설계 작업을 저장소에 올린 기록 한 줄
struct Submitted {
    id: Uuid,
    branch: String,
    commit: String,
    content_hash: String,
    change_url: String,
    change_number: String,
    /// 올린 사람(계정이 지워졌으면 없음). 같은 가지를 새 내용으로 바꿀 수 있는지 볼 때 쓴다
    submitted_by: Option<Uuid>,
}

const SUBMISSION_COLUMNS: &str = "id, branch, commit_sha, content_hash, change_url, change_number, submitted_by";

fn submitted_of(row: &PgRow) -> Submitted {
    Submitted {
        id: row.get("id"),
        branch: row.get("branch"),
        commit: row.get("commit_sha"),
        content_hash: row.get("content_hash"),
        change_url: row.get("change_url"),
        change_number: row.get("change_number"),
        submitted_by: row.get("submitted_by"),
    }
}

/// 비워 둔 가지 이름 대신 쓸 이름: 시각에 짧은 난수 조각을 붙인다(같은 초에 두 사람이 올려도 가지가 겹쳐 서로 덮어쓰지 않게)
fn auto_work_branch() -> String {
    let tail: String = Uuid::new_v4().simple().to_string().chars().take(6).collect();
    format!("feedev/work-{}-{tail}", Utc::now().format("%Y%m%d-%H%M%S"))
}

/// 막힌 가지 대신 쓰라고 권할 새 이름: 끝이 `-<수>` 이면 그 수를 하나 올리고, 아니면 `-2` 를 붙인다
fn next_branch_name(branch: &str) -> String {
    let next = match branch.rsplit_once('-') {
        Some((head, n)) if !head.is_empty() && !n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()) => format!("{head}-{}", n.parse::<u64>().unwrap_or(1) + 1),
        _ => format!("{branch}-2"),
    };
    if valid_branch(&next) { next } else { "feedev/work-2".into() }
}

/// 다른 사람을 가리키는 말: 이름을 알면 '다른 사람(이름)', 모르면(계정이 지워짐 등) '다른 사람'
fn other_person(owner: Option<&str>) -> String {
    owner.map(str::trim).filter(|n| !n.is_empty()).map(|n| format!("다른 사람({n})")).unwrap_or_else(|| "다른 사람".into())
}

/// 같은 가지에 다른 사람이 FEEDEV로 올린 커밋이 머리일 때의 409. 덮어쓰면 그 사람의 변경이 열린 PR 에서 빠진다
fn others_branch_conflict(branch: &str, owner: Option<&str>) -> AppError {
    let who = other_person(owner);
    AppError::conflict(format!(
        "가지 {branch} 는 {who}이 FEEDEV로 올린 가지라 덮어쓰지 않았습니다. 덮어쓰면 그 사람의 변경이 열린 PR에서 빠집니다. 새 가지 이름(예: {})으로 올리십시오",
        next_branch_name(branch)
    ))
}

/// 다른 사람이 같은 가지에 이미 같은 내용을 올렸을 때의 다음 할 일. 그 가지는 다른 사람의 것이라 고쳐 다시 올리면 막히므로(409) 새 가지 이름을 권한다
fn others_same_step(branch: &str, owner: Option<&str>, after: &str) -> String {
    format!(
        "같은 내용을 {}이 가지 {branch} 에 이미 올렸습니다. 리뷰를 반영하려면 고친 뒤 새 가지 이름(예: {})으로 올리십시오(다른 사람이 올린 가지는 덮어쓰지 않습니다). {after}",
        other_person(owner),
        next_branch_name(branch)
    )
}

/// 올린 사람의 이름(계정이 지워졌으면 없음)
async fn user_name_of(db: &PgPool, id: Option<Uuid>) -> AppResult<Option<String>> {
    Ok(match id {
        Some(id) => sqlx::query_scalar("select name from users where id = $1").bind(id).fetch_optional(db).await?,
        None => None,
    })
}

/// 이 가지에 마지막으로 올린 기록
async fn last_submission_on(db: &PgPool, project: Uuid, repo: Uuid, branch: &str) -> AppResult<Option<Submitted>> {
    let sql = format!("select {SUBMISSION_COLUMNS} from design_submissions where project_id = $1 and repo_id = $2 and branch = $3 order by submitted_at desc limit 1");
    Ok(sqlx::query(&sql).bind(project).bind(repo).bind(branch).fetch_optional(db).await?.as_ref().map(submitted_of))
}

/// 같은 내용을 마지막으로 올린 기록. 그 가지에 뒤에 다른 내용을 올렸으면 없는 것으로 본다
async fn last_submission_of(db: &PgPool, project: Uuid, repo: Uuid, content_hash: &str) -> AppResult<Option<Submitted>> {
    let sql = format!("select {SUBMISSION_COLUMNS} from design_submissions where project_id = $1 and repo_id = $2 and content_hash = $3 order by submitted_at desc limit 1");
    let Some(found) = sqlx::query(&sql).bind(project).bind(repo).bind(content_hash).fetch_optional(db).await?.as_ref().map(submitted_of) else { return Ok(None) };
    let latest = last_submission_on(db, project, repo, &found.branch).await?;
    Ok(latest.filter(|l| l.id == found.id))
}

/// 올린 뒤 화면에 보일 다음 할 일. `found` 는 병합 요청을 새로 만들지 않고, 그 가지에 이미 열려 있던 요청(호스트에서 직접 만든 것 등)을 찾아 이은 때다
fn next_step_of(outcome: &str, word: &str, version_id: &str, found: bool) -> String {
    let after_merge = if version_id.is_empty() {
        "호스트에서 병합한 뒤 [저장소]에서 설계 원본 저장소를 동기화하면 설계 검토에 반영됩니다".to_string()
    } else {
        format!("호스트에서 병합한 뒤 [저장소]에서 설계 원본 저장소를 동기화하면 새 버전 {version_id} 이 설계 검토에 보입니다")
    };
    let found_line = format!("호스트에 이미 열려 있는 {} 찾아 연결했습니다", object_word(word));
    match (outcome, found) {
        ("partial", _) => format!("가지는 올라갔습니다. 같은 내용으로 다시 올리면 가지는 그대로 두고 {word}만 다시 만듭니다(호스트에서 직접 만들어도 됩니다)"),
        ("same", true) => format!("{found_line}. 리뷰를 반영하려면 고친 뒤 같은 가지 이름으로 다시 올리십시오. 열린 {word}에 새 내용이 반영됩니다. {after_merge}"),
        ("same", false) => format!("같은 내용을 이미 올렸습니다. 리뷰를 반영하려면 고친 뒤 같은 가지 이름으로 다시 올리십시오. 열린 {word}에 새 내용이 반영됩니다. {after_merge}"),
        ("updated", true) => format!("{found_line}. 그 {word}에 새 내용이 반영되었습니다. {after_merge}"),
        ("updated", false) => format!("열린 {word}에 새 내용이 반영되었습니다. {after_merge}"),
        (_, true) => format!("{found_line}. {after_merge}"),
        _ => after_merge,
    }
}

fn valid_commit(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 낱말 끝 받침에 맞춰 목적격 조사를 붙인다('병합 요청을', '풀 리퀘스트를')
pub(crate) fn object_word(word: &str) -> String {
    let batchim = word.chars().last().is_some_and(|c| ('가'..='힣').contains(&c) && (c as u32 - 0xAC00) % 28 != 0);
    format!("{word}{}", if batchim { "을" } else { "를" })
}

/// 병합 요청을 만든(또는 찾은) 결과. 만들지 못했으면 주소·번호가 비고 `error` 에 까닭이 있다(부분 실패)
struct Opened {
    url: String,
    number: String,
    error: String,
    /// 새로 만들지 않고 그 가지에 이미 열려 있던 요청(호스트에서 직접 만든 것 등)을 찾아 이은 것
    found: bool,
}

impl Opened {
    /// 이번에 한 일: 주소가 없으면 부분 실패(`partial`), 이미 열려 있던 요청을 찾았으면 `found_as`
    /// (같은 내용을 다시 올렸으면 `same`, 가지를 새 내용으로 바꿨으면 `updated`. 그 요청이 새 커밋을 따라온다), 아니면 새로 만듦(`created`)
    fn outcome(&self, found_as: &'static str) -> &'static str {
        if self.url.is_empty() {
            "partial"
        } else if self.found {
            found_as
        } else {
            "created"
        }
    }
}

/// 호스트에 병합 요청을 만든다. 가지는 이미 올라가 있다. 그 가지에 열린 요청이 이미 있어 호스트가 거절하면(호스트에서 직접 만든 것 등)
/// 그 요청을 찾아 돌려준다(`found`). 만들지도 찾지도 못하면 빈 주소·번호와 까닭을 돌려준다(부분 실패)
async fn request_change(state: &Shared, target: &RepoTarget, branch: &str, title: &str, details: &str) -> Opened {
    let word = target.connection.host.provider.change_word();
    let change = NewChange { repo: &target.path, source: branch, target: &target.branch, title, body: details };
    match state.hosts.create_change(&target.connection.host, &target.connection.cred, &change).await {
        Ok(c) => Opened { url: c.url, number: c.number, error: String::new(), found: c.existing },
        Err(err) => Opened { url: String::new(), number: String::new(), error: format!("가지는 올렸지만 {} 만들지 못했습니다: {}", object_word(word), err.message), found: false },
    }
}

/// 병합 요청을 만들고(또는 그 가지에 이미 열린 요청을 찾고) 그 결과를 올린 기록에 적는다. 실패하면 부분 실패(`partial`)로 알린다.
/// 만들지 못했어도 기록에 이미 적힌 요청 주소(그 사이 [PR만 다시 만들기] 등으로 만든 것)는 지우지 않는다. 기록에 남은 결과를 돌려준다
async fn open_change(state: &Shared, target: &RepoTarget, row: Uuid, branch: &str, title: &str, details: &str) -> AppResult<Opened> {
    let opened = request_change(state, target, branch, title, details).await;
    let saved = sqlx::query(
        "update design_submissions set \
         change_url = case when $2 = '' then change_url else $2 end, \
         change_number = case when $2 = '' then change_number else $3 end, \
         error = case when $2 = '' and change_url <> '' then error else $4 end \
         where id = $1 returning change_url, change_number, error",
    )
    .bind(row)
    .bind(&opened.url)
    .bind(&opened.number)
    .bind(&opened.error)
    .fetch_optional(&state.db)
    .await?;
    Ok(match saved {
        Some(saved) => Opened { url: saved.get("change_url"), number: saved.get("change_number"), error: saved.get("error"), found: opened.found },
        None => opened,
    })
}

/// 로컬 작업 공간에서 고친 설계 변경분(`design/`, 선택적 새 버전 `versions/<v>/`, 선택적 `data/responses/<세션>.json`)을
/// 서버에서 다시 검사한 뒤 가지에 커밋해 올리고 병합 요청(풀 리퀘스트)을 만든다.
/// - 검사는 실제로 커밋할 트리(원격 기준 가지의 맨 끝 + 제출 파일)로 한다
/// - 작업 공간을 받은 뒤(`baseCommit`) 원격에서 바뀐 파일이 제출 파일과 겹치면 막는다(동료의 변경을 되돌리지 않게)
/// - 같은 가지에 다시 올리면: 같은 내용이면 앞 결과를 돌려주고(병합 요청만 못 만들었으면 요청만 다시 만든다. 그 사이 가지가 지워졌으면 가지부터 다시 올린다),
///   가지 머리가 이 사람이 이 도구로 올린 커밋이면 새 내용으로 바꾼다(열린 병합 요청이 따라온다).
///   다른 사람이 이 도구로 올린 커밋이면 막는다(새 가지 이름을 권한다). 다만 그 커밋이 이미 기준 가지에 병합되었으면 빠질 변경이 없으니 새 내용으로 바꾸고 새 요청을 만든다.
///   남이 git 으로 올린 커밋이 있으면 막는다
/// - 가지 이름을 비우면 시각과 짧은 난수 조각으로 새 가지를 만든다(같은 초에 올려도 겹치지 않게)
/// - 같은 저장소에 함께 온 요청은 하나씩 한다(두 번 눌러도 가지와 요청이 한 벌)
pub async fn submit_design_work(state: &Shared, user: &AuthUser, ctx: &ProjectCtx, body: SubmitWorkPr) -> AppResult<WorkSubmission> {
    ctx.require(perm::DESIGN_WORK, "설계 작업 PR 올리기")?;
    // 받아 왔지만 아직 설계가 없는 저장소에도 첫 설계를 올릴 수 있다. 아직 받아 오지 못했으면 검토 화면과 같은 글로 알린다
    let design = ctx.design.as_ref().or(ctx.unready_design.as_ref()).ok_or_else(|| missing_design_repo(ctx))?;
    let repo_id = design.repo.ok_or_else(|| AppError::conflict(ONLY_GIT_DESIGN_PR))?;
    let title = one_line(&body.title, 200);
    if title.is_empty() {
        return Err(AppError::bad("병합 요청(PR) 제목이 필요합니다"));
    }
    if body.files.is_empty() {
        return Err(AppError::bad("올릴 변경 파일이 없습니다"));
    }
    let target = repo_target(state, repo_id).await?;
    let wanted = body.branch.trim();
    if !wanted.is_empty() && !valid_branch(wanted) {
        return Err(AppError::bad("가지 이름이 맞지 않습니다"));
    }
    if wanted == target.branch {
        return Err(AppError::bad("기준 가지에 직접 올릴 수 없습니다. 작업용 새 가지 이름을 쓰십시오"));
    }
    let version_id = body.version_id.trim();
    if !version_id.is_empty() {
        if !version::valid_id(version_id) || version_id == "work" {
            return Err(AppError::bad("버전 이름이 맞지 않습니다"));
        }
        if design.root.join("versions").join(version_id).exists() {
            return Err(AppError::conflict(format!("{version_id} 버전은 저장소에 이미 있습니다. 고정된 버전은 고칠 수 없습니다")));
        }
    }
    let session_id = body.session_id.trim();
    if !session_id.is_empty() && !version::valid_id(session_id) {
        return Err(AppError::bad("세션 이름이 맞지 않습니다"));
    }
    let base_commit = body.base_commit.trim().to_ascii_lowercase();
    if !base_commit.is_empty() && !valid_commit(&base_commit) {
        return Err(AppError::bad("기준 커밋 형식이 맞지 않습니다(16진수 7~64자)"));
    }

    // 경로 허용 범위 검사 및 base64 디코딩
    let mut decoded: Vec<PublishFile> = Vec::with_capacity(body.files.len());
    let mut has_design_change = false;
    let mut has_version_files = false;
    let mut response_json: Option<Vec<u8>> = None;
    for f in &body.files {
        if !safe_rel_path(&f.path) {
            return Err(AppError::bad(format!("허용하지 않는 파일 경로입니다: {}", f.path)));
        }
        let allowed = f.path.starts_with("design/")
            || f.path == "AGENTS.md"
            || f.path == "feedev.json"
            || (!version_id.is_empty() && f.path.starts_with(&format!("versions/{version_id}/")))
            || (!session_id.is_empty() && f.path == format!("data/responses/{session_id}.json"));
        if !allowed {
            return Err(AppError::bad(format!("설계 작업 PR에 넣을 수 없는 경로입니다: {}", f.path)));
        }
        let bytes = match &f.content_base64 {
            Some(b64) => Some(STANDARD.decode(b64.trim()).map_err(|_| AppError::bad(format!("파일 인코딩이 맞지 않습니다: {}", f.path)))?),
            None => None,
        };
        if f.path.starts_with("design/") {
            has_design_change = true;
        }
        if !version_id.is_empty() && f.path.starts_with(&format!("versions/{version_id}/")) {
            has_version_files = true;
        }
        if !session_id.is_empty() && f.path == format!("data/responses/{session_id}.json") {
            response_json = bytes.clone();
        }
        decoded.push((f.path.clone(), bytes));
    }
    let prefix = if target.subdir.is_empty() { String::new() } else { format!("{}/", target.subdir) };
    let prefixed: Vec<PublishFile> = decoded.iter().map(|(path, content)| (format!("{prefix}{path}"), content.clone())).collect();
    let content_hash = files_hash(&prefixed);
    let word = target.connection.host.provider.change_word();

    let mut details = body.description.trim().to_string();
    if details.is_empty() {
        details = format!("FEEDEV 설계 작업에서 올린 변경입니다.\n\n- 올린 사람: {}\n- 변경 파일: {}개", user.name, prefixed.len());
        if !session_id.is_empty() {
            details.push_str(&format!("\n- 반영 세션: {session_id}"));
        }
        if !version_id.is_empty() {
            details.push_str(&format!("\n- 새 버전: {version_id}"));
        }
    }

    let dir = state.repo_dir(ctx.id, repo_id);
    let remote = target.connection.remote(&target.path);
    // 함께 온 같은 요청(두 번 누름·다시 보냄)이 서로의 기록을 못 본 채 가지와 병합 요청을 두 벌 만들거나 앞 결과를 덮어쓰지 않게,
    // 같은 내용을 찾는 것부터 가지를 올리고 병합 요청을 만들어 적는 것까지 이 저장소의 잠금 안에서 한다
    let lock = state.repo_lock(repo_id);
    let _git = lock.lock().await;

    // 같은 내용을 이미 올렸다(가지 이름을 비웠으면 어느 가지든): 앞 결과를 돌려준다. 병합 요청만 못 만들었으면 요청만 다시 만든다.
    // 다만 그 사이 가지가 지워졌거나 남이 바꿨으면 요청을 만들 수 없으니 아래에서 가지부터 다시 올린다(또는 막는다)
    let earlier = if wanted.is_empty() { last_submission_of(&state.db, ctx.id, repo_id, &content_hash).await? } else { last_submission_on(&state.db, ctx.id, repo_id, wanted).await? };
    if let Some(prev) = earlier.filter(|p| p.content_hash == content_hash) {
        let found = if !prev.change_url.is_empty() {
            Some((Opened { url: prev.change_url.clone(), number: prev.change_number.clone(), error: String::new(), found: false }, "same"))
        } else if state.git.ls_remote(&remote, Some(&prev.branch)).await.map_err(git_failed)?.branch_commit.as_deref() == Some(prev.commit.as_str()) {
            // 요청만 다시 만든다. 그 사이 호스트에서 직접 만들었으면 그 요청을 찾아 적는다(같은 내용이라 '같음')
            let opened = open_change(state, &target, prev.id, &prev.branch, &title, &details).await?;
            let outcome = opened.outcome("same");
            Some((opened, outcome))
        } else {
            None
        };
        if let Some((opened, outcome)) = found {
            state.audit(Some(user.id), Some(ctx.id), "design.submit_pr", json!({ "branch": prev.branch, "commit": prev.commit, "changeUrl": opened.url, "outcome": outcome })).await;
            // 다른 사람이 올린 가지면 '같은 가지 이름으로 다시 올리라'고 하지 않는다(고쳐 올리면 그 사람의 가지라 막힌다)
            let next_step = if outcome == "same" && prev.submitted_by != Some(user.id) {
                others_same_step(&prev.branch, user_name_of(&state.db, prev.submitted_by).await?.as_deref(), &next_step_of("created", word, version_id, opened.found))
            } else {
                next_step_of(outcome, word, version_id, opened.found)
            };
            return Ok(WorkSubmission { next_step, branch: prev.branch, commit: prev.commit, change_url: opened.url, change_number: opened.number, error: opened.error, outcome: outcome.into() });
        }
    }

    let branch = if wanted.is_empty() { auto_work_branch() } else { wanted.to_string() };
    let (row, commit, previous, follows) = {
        let previous = last_submission_on(&state.db, ctx.id, repo_id, &branch).await?;
        let head = state.git.fetch_tip(&remote, &dir, &target.branch).await.map_err(git_failed)?;
        // 작업 공간을 받은 뒤 기준 가지가 바뀌었고, 바뀐 파일이 올릴 파일과 겹치면 막는다(동료가 먼저 병합한 변경을 되돌리지 않게)
        if !base_commit.is_empty() && !head.starts_with(&base_commit) {
            if !state.git.has_commit(&dir, &base_commit).await {
                return Err(AppError::conflict(format!(
                    "작업 공간을 받은 때의 기준 커밋({})을 저장소에서 찾지 못했습니다. 기준 가지의 이력이 바뀌었을 수 있습니다. 최신을 받아 합친 뒤 다시 올리십시오",
                    &base_commit[..base_commit.len().min(8)]
                )));
            }
            let changed = state.git.changed_between(&dir, &base_commit, &head).await.map_err(git_failed)?;
            let ours: std::collections::HashSet<&str> = prefixed.iter().map(|(path, _)| path.as_str()).collect();
            let overlap: Vec<&str> = changed.iter().map(String::as_str).filter(|path| ours.contains(path)).collect();
            if !overlap.is_empty() {
                let shown: Vec<&str> = overlap.iter().take(5).copied().collect();
                let more = if overlap.len() > shown.len() { format!(" 외 {}개", overlap.len() - shown.len()) } else { String::new() };
                return Err(AppError::conflict(format!(
                    "기준 가지({})가 작업 공간을 받은 뒤 바뀌었습니다: {}{more} 을(를) 다른 사람이 고쳤습니다. 최신을 받아 합친 뒤 다시 올리십시오",
                    target.branch,
                    shown.join(", ")
                )));
            }
        }
        if has_version_files && state.git.path_in(&dir, &head, &format!("{prefix}versions/{version_id}")).await.map_err(git_failed)? {
            return Err(AppError::conflict(format!("{version_id} 버전은 원격 저장소에 이미 있습니다. 고정된 버전은 덮어쓸 수 없습니다")));
        }

        // 실제로 커밋할 트리로 검사한다: 원격 맨 끝의 design/ 과 feedev.json 위에 제출한 변경을 얹는다
        let staging = state.cfg.data_dir.join("tmp").join(format!("submit-{}", Uuid::new_v4()));
        let exported = state.git.export_design(&dir, &head, &prefix, &staging).await.map_err(git_failed);
        let verify_res = exported.and_then(|()| {
            let staged_design = staging.join("design");
            for (rel, content) in &decoded {
                let dest = staging.join(rel);
                match content {
                    Some(bytes) => {
                        if let Some(parent) = dest.parent() {
                            std::fs::create_dir_all(parent)?;
                        }
                        std::fs::write(&dest, bytes)?;
                    }
                    None => {
                        let _ = std::fs::remove_file(&dest);
                    }
                }
            }
            if has_design_change {
                let report = check::check(&staged_design, check::Options { work: true });
                if !report.passed() {
                    let first: Vec<String> = report.errors.iter().take(5).cloned().collect();
                    return Err(AppError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("설계 검사를 통과하지 못해 PR을 올리지 않았습니다({}건): {}", report.errors.len(), first.join(" / "))));
                }
            }
            if has_version_files {
                let vdir = staging.join("versions").join(version_id);
                let mtext = std::fs::read_to_string(vdir.join("manifest.json")).map_err(|_| AppError::bad("새 버전에 manifest.json 이 없습니다"))?;
                let manifest: version::Manifest = serde_json::from_str(&mtext).map_err(|_| AppError::bad("새 버전의 manifest.json 형식이 맞지 않습니다"))?;
                if manifest.id != version_id {
                    return Err(AppError::bad("버전 이름과 manifest.json 의 id 가 다릅니다"));
                }
                let hash = version::tree_hash(&vdir)?;
                if hash != manifest.tree_hash {
                    return Err(AppError::bad("새 버전의 treeHash 가 파일 내용과 맞지 않습니다"));
                }
                // 버전 기록의 제목·메모는 고객 화면에 보이고, 적은 세션은 이 프로젝트에 있어야 한다(로컬에서 만든 버전도 같은 규칙)
                if let Some(problem) = version::text_problem(&check::CheckPolicy::load(&vdir), &manifest.title, &manifest.note) {
                    return Err(AppError::bad(format!("새 버전 {version_id}: {problem}")));
                }
                let review_sessions = state.review_dir(ctx.id).join("sessions");
                let unknown: Vec<String> = version::missing_sessions(&design.root, &manifest.sessions).into_iter().filter(|id| !review_sessions.join(format!("{id}.json")).is_file()).collect();
                if !unknown.is_empty() {
                    return Err(AppError::bad(format!("새 버전 {version_id} 에 적은 세션이 이 프로젝트에 없습니다: {}. 반영한 세션 번호를 [설계 검토]의 세션 목록에서 확인하십시오", unknown.join(", "))));
                }
                let vreport = check::check(&vdir, check::Options { work: true });
                if !vreport.passed() {
                    return Err(AppError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("새 버전 {version_id} 이(가) 검사를 통과하지 못했습니다({}건)", vreport.errors.len())));
                }
            }
            if let Some(bytes) = &response_json {
                let text = String::from_utf8_lossy(bytes);
                let parsed: feedev_core::Responses = serde_json::from_str(&text).map_err(|_| AppError::bad("처리 결과 JSON 형식이 맞지 않습니다"))?;
                if parsed.items.is_empty() {
                    return Err(AppError::bad("처리 결과에 항목이 하나 이상 있어야 합니다"));
                }
                let policy = check::CheckPolicy::load(&staged_design);
                if let Some(hit) = policy.leak_in(&parsed.plan) {
                    return Err(AppError::bad(format!("처리 결과 요약에 내부 표기 '{hit}' 가 있어 올릴 수 없습니다")));
                }
                for (cid, item) in &parsed.items {
                    let st = item.get("status").and_then(|v| v.as_str()).unwrap_or("").trim();
                    if !matches!(st, "반영" | "보류" | "범위 검토") {
                        return Err(AppError::bad(format!("{cid} 의 처리 구분이 맞지 않습니다")));
                    }
                    let note = item.get("note").and_then(|v| v.as_str()).unwrap_or("").trim();
                    if note.is_empty() {
                        return Err(AppError::bad(format!("{cid} 의 처리 결과 설명이 비어 있습니다")));
                    }
                    if let Some(hit) = policy.leak_in(note) {
                        return Err(AppError::bad(format!("{cid} 의 처리 결과에 내부 표기 '{hit}' 가 있어 올릴 수 없습니다")));
                    }
                }
                if let Some(hit) = policy.leak_in(&text) {
                    return Err(AppError::bad(format!("처리 결과에 내부 표기 '{hit}' 가 있어 올릴 수 없습니다")));
                }
            }
            Ok(())
        });
        let _ = std::fs::remove_dir_all(&staging);
        verify_res?;

        // 가지가 이미 있으면: 머리가 이 사람이 이 도구로 마지막으로 올린 커밋일 때만 새 내용으로 바꾼다.
        // 새 커밋은 앞 커밋 위가 아니라 기준 가지 위에 이번 파일만 얹어 짓는다. 그래서 다른 사람이 올린 가지를 바꾸면 그 사람의 변경이 빠진다
        let tip = state.git.ls_remote(&remote, Some(&branch)).await.map_err(git_failed)?.branch_commit;
        // 다른 사람이 이 도구로 올린 가지라도 그 커밋이 이미 기준 가지에 들어갔으면(병합됨) 새 내용으로 바꿔도 빠지는 변경이 없다(새 PR 을 만든다)
        let others_merged = match (&tip, &previous) {
            (Some(tip), Some(prev)) if *tip == prev.commit && prev.submitted_by != Some(user.id) => state.git.is_ancestor(&dir, &prev.commit, &head).await,
            _ => false,
        };
        let lease = match (tip, &previous) {
            (None, _) => None,
            (Some(tip), Some(prev)) if tip == prev.commit && (prev.submitted_by == Some(user.id) || others_merged) => Some(tip),
            (Some(tip), Some(prev)) if tip == prev.commit => {
                return Err(others_branch_conflict(&branch, user_name_of(&state.db, prev.submitted_by).await?.as_deref()));
            }
            (Some(_), _) => {
                return Err(AppError::conflict(format!(
                    "가지 {branch} 에는 이 도구가 올리지 않은 커밋이 있어 덮어쓰지 않았습니다. 새 가지 이름을 쓰거나, 그 가지의 변경을 먼저 합친 뒤 다시 올리십시오"
                )));
            }
        };
        let commit = match state.git.commit_on(&dir, &head, &prefixed, &format!("{title}\n\n{details}"), &user.name, &user.email).await {
            Err(GitError::NothingToPublish) => return Err(AppError::conflict(format!("기준 가지({})에 이미 같은 내용이 있습니다. 올릴 변경이 없습니다", target.branch))),
            other => other.map_err(git_failed)?,
        };
        state.git.push_branch(&remote, &dir, &commit, &branch, lease.as_deref()).await.map_err(git_failed)?;
        // 앞서 만든 병합 요청이 열려 있으면 새 커밋을 따라온다. 앞 커밋이 이미 기준 가지에 들어갔으면(병합됨) 새로 만든다
        let follows = match (&lease, &previous) {
            (Some(_), Some(prev)) if !prev.change_url.is_empty() => !state.git.is_ancestor(&dir, &prev.commit, &head).await,
            _ => false,
        };
        let row = Uuid::new_v4();
        sqlx::query("insert into design_submissions (id, project_id, repo_id, branch, commit_sha, content_hash, submitted_by) values ($1, $2, $3, $4, $5, $6, $7)")
            .bind(row)
            .bind(ctx.id)
            .bind(repo_id)
            .bind(&branch)
            .bind(&commit)
            .bind(&content_hash)
            .bind(user.id)
            .execute(&state.db)
            .await?;
        (row, commit, previous, follows)
    };

    let (opened, outcome) = match previous.filter(|_| follows) {
        Some(prev) => {
            sqlx::query("update design_submissions set change_url = $2, change_number = $3 where id = $1").bind(row).bind(&prev.change_url).bind(&prev.change_number).execute(&state.db).await?;
            (Opened { url: prev.change_url, number: prev.change_number, error: String::new(), found: false }, "updated")
        }
        None => {
            // 앞 기록에 요청이 없어도(부분 실패 뒤 호스트에서 직접 만듦 등) 그 가지에 열린 요청이 있으면 그 요청이 새 커밋을 따라온다('바꿈')
            let opened = open_change(state, &target, row, &branch, &title, &details).await?;
            let outcome = opened.outcome("updated");
            (opened, outcome)
        }
    };
    state.audit(Some(user.id), Some(ctx.id), "design.submit_pr", json!({ "branch": branch, "commit": commit, "changeUrl": opened.url, "files": prefixed.len(), "outcome": outcome })).await;
    Ok(WorkSubmission { next_step: next_step_of(outcome, word, version_id, opened.found), branch, commit, change_url: opened.url, change_number: opened.number, error: opened.error, outcome: outcome.into() })
}

/// 개발자가 로컬에서 직접 올린(push) 작업 가지에 대해 Git 호스트의 병합 요청(PR/MR)을 만든다
pub async fn create_design_pr(state: &Shared, user: &AuthUser, ctx: &ProjectCtx, body: CreateDesignPr) -> AppResult<WorkSubmission> {
    ctx.require(perm::DESIGN_WORK, "설계 작업 PR 만들기")?;
    let design = ctx.design.as_ref().or(ctx.unready_design.as_ref()).ok_or_else(|| missing_design_repo(ctx))?;
    let repo_id = design.repo.ok_or_else(|| AppError::conflict(ONLY_GIT_DESIGN_PR))?;
    let branch = body.branch.trim();
    if !valid_branch(branch) {
        return Err(AppError::bad("가지 이름이 맞지 않습니다"));
    }
    let title = one_line(&body.title, 200);
    if title.is_empty() {
        return Err(AppError::bad("병합 요청(PR) 제목이 필요합니다"));
    }
    let target = repo_target(state, repo_id).await?;
    if branch == target.branch {
        return Err(AppError::bad("기준 가지 자신으로는 병합 요청을 만들 수 없습니다"));
    }
    let description = if body.description.trim().is_empty() { format!("FEEDEV 로컬 작업 공간에서 올린 설계 변경입니다.\n\n- 요청자: {}", user.name) } else { body.description.trim().to_string() };
    let change = NewChange { repo: &target.path, source: branch, target: &target.branch, title: &title, body: &description };
    // 그 가지에 열린 요청이 이미 있으면(호스트에서 직접 만든 것 등) 그 요청을 돌려받는다
    let created = state.hosts.create_change(&target.connection.host, &target.connection.cred, &change).await?;
    // 이 도구가 올린 가지였으면 그 기록에 요청을 적는다(다시 올릴 때 요청을 또 만들지 않게)
    let last = last_submission_on(&state.db, ctx.id, repo_id, branch).await?;
    if let Some(last) = &last {
        sqlx::query("update design_submissions set change_url = $2, change_number = $3, error = '' where id = $1").bind(last.id).bind(&created.url).bind(&created.number).execute(&state.db).await?;
    }
    // 이미 열려 있던 요청을 찾았으면 '같음'(새로 만들지 않음)
    let outcome = if created.existing { "same" } else { "created" };
    state.audit(Some(user.id), Some(ctx.id), "design.create_pr", json!({ "branch": branch, "changeUrl": created.url, "outcome": outcome })).await;
    let word = target.connection.host.provider.change_word();
    Ok(WorkSubmission {
        branch: branch.to_string(),
        commit: last.map(|l| l.commit).unwrap_or_default(),
        change_url: created.url,
        change_number: created.number,
        error: String::new(),
        outcome: outcome.into(),
        next_step: next_step_of(outcome, word, "", created.existing),
    })
}

const ONLY_GIT_DESIGN_PR: &str = "설계 원본을 Git 저장소에서 받는 프로젝트에서만 PR을 만들 수 있습니다";

/// 설계 작업 PR 을 올릴 설계 원본 저장소가 아직 없을 때. Git 설계 저장소를 아직 받아 오지 못했으면 검토 화면(rv_of)과 같은 글로 알린다
fn missing_design_repo(ctx: &ProjectCtx) -> AppError {
    if ctx.design_source == "git" { crate::web::no_design_conflict(ctx) } else { AppError::conflict(ONLY_GIT_DESIGN_PR) }
}

// ---- 인프라 파일을 개발 코드 저장소에 PR 로 올리기 ------------------------------------------

/// 쓰임 '개발 코드' 저장소가 하나도 없을 때(인프라 PR 은 개발 코드 저장소에만 올린다)
pub const NO_CODE_REPO: &str = "인프라를 올릴 개발 코드 저장소가 없습니다. [저장소]에서 쓰임을 개발 코드로 연결하십시오";

const INFRA_COLUMNS: &str = "s.id, s.version, s.tree_hash, s.repo_name, s.branch, s.commit_sha, s.content_hash, s.change_url, s.change_number, s.error, s.submitted_at, coalesce(u.name, '') as submitted_by_name";

fn infra_submission_of(row: &PgRow) -> InfraSubmission {
    InfraSubmission {
        version: row.get("version"),
        tree_hash: row.get("tree_hash"),
        content_hash: row.get("content_hash"),
        repo_name: row.get("repo_name"),
        branch: row.get("branch"),
        commit: row.get("commit_sha"),
        change_url: row.get("change_url"),
        change_number: row.get("change_number"),
        error: row.get("error"),
        submitted_by: row.get("submitted_by_name"),
        submitted_at: row.get::<DateTime<Utc>, _>("submitted_at").to_rfc3339(),
    }
}

/// 이 프로젝트에서 인프라를 올린 기록. 최근 것이 먼저다
pub async fn infra_submissions(db: &PgPool, project: Uuid, limit: i64) -> AppResult<Vec<InfraSubmission>> {
    let sql = format!("select {INFRA_COLUMNS} from infra_submissions s left join users u on u.id = s.submitted_by where s.project_id = $1 order by s.submitted_at desc limit $2");
    Ok(sqlx::query(&sql).bind(project).bind(limit).fetch_all(db).await?.iter().map(infra_submission_of).collect())
}

/// 마지막으로 올린 인프라 PR
pub async fn latest_infra_submission(db: &PgPool, project: Uuid) -> AppResult<Option<InfraSubmission>> {
    Ok(infra_submissions(db, project, 1).await?.into_iter().next())
}

async fn infra_row(db: &PgPool, id: Uuid) -> AppResult<InfraSubmission> {
    let sql = format!("select {INFRA_COLUMNS} from infra_submissions s left join users u on u.id = s.submitted_by where s.id = $1");
    Ok(infra_submission_of(&sqlx::query(&sql).bind(id).fetch_one(db).await?))
}

/// 그 가지에 마지막으로 올린 인프라(같은 내용을 다시 올렸는지, 가지 머리가 이 도구가 올린 커밋인지 볼 때 쓴다)
async fn last_infra_on(db: &PgPool, project: Uuid, repo: Uuid, branch: &str) -> AppResult<Option<Submitted>> {
    let row = sqlx::query(&format!("select {SUBMISSION_COLUMNS} from infra_submissions where project_id = $1 and repo_id = $2 and branch = $3 order by submitted_at desc limit 1"))
        .bind(project)
        .bind(repo)
        .bind(branch)
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().map(submitted_of))
}

/// 이 저장소의 다른 가지에 같은 인프라 파일(내용 해시)을 마지막으로 올린 기록. 그 가지에 뒤에 다른 내용을 올렸으면 없는 것으로 본다.
/// 화면·문서만 바뀐 새 버전(`feedev/infra-v0.2`)이 앞 버전 가지(`feedev/infra-v0.1`)와 같은 파일을 만들 때 쓴다
async fn last_infra_of(db: &PgPool, project: Uuid, repo: Uuid, content_hash: &str, except_branch: &str) -> AppResult<Option<Submitted>> {
    let sql = format!("select {SUBMISSION_COLUMNS} from infra_submissions where project_id = $1 and repo_id = $2 and content_hash = $3 and branch <> $4 order by submitted_at desc limit 1");
    let Some(found) = sqlx::query(&sql).bind(project).bind(repo).bind(content_hash).bind(except_branch).fetch_optional(db).await?.as_ref().map(submitted_of) else { return Ok(None) };
    let latest = last_infra_on(db, project, repo, &found.branch).await?;
    Ok(latest.filter(|l| l.id == found.id))
}

/// 이 저장소에 같은 인프라 파일을 올리고 PR 까지 만든 가장 최근 기록(가지는 따지지 않는다). '이미 반영됨' 기록에 그 PR 을 적을 때 쓴다
async fn last_infra_change_of(db: &PgPool, project: Uuid, repo: Uuid, content_hash: &str) -> AppResult<Option<Submitted>> {
    let sql = format!("select {SUBMISSION_COLUMNS} from infra_submissions where project_id = $1 and repo_id = $2 and content_hash = $3 and change_url <> '' order by submitted_at desc limit 1");
    Ok(sqlx::query(&sql).bind(project).bind(repo).bind(content_hash).fetch_optional(db).await?.as_ref().map(submitted_of))
}

/// 인프라를 올린 기록 한 줄(가지·커밋·PR 이 이미 정해진 것)을 남기고 돌려준다. 같은 인프라 파일을 앞서 올린 결과를
/// 이번 기준 설계(버전·설계 해시)와 올린 사람으로 다시 적을 때 쓴다. 그래야 '마지막 PR' 이 이번 기준이 되어 준비 요약이 맞는다
#[allow(clippy::too_many_arguments)]
async fn record_infra(state: &Shared, ctx: &ProjectCtx, user: &AuthUser, repo_id: Uuid, repo_name: &str, upload: &InfraUpload, content_hash: &str, paths: &[&str], branch: &str, commit: &str, change: (&str, &str), error: &str) -> AppResult<InfraSubmission> {
    let row = Uuid::new_v4();
    sqlx::query(
        "insert into infra_submissions (id, project_id, repo_id, repo_name, version, tree_hash, content_hash, files, branch, commit_sha, change_url, change_number, error, submitted_by) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(row)
    .bind(ctx.id)
    .bind(repo_id)
    .bind(repo_name)
    .bind(&upload.version)
    .bind(&upload.tree_hash)
    .bind(content_hash)
    .bind(json!(paths))
    .bind(branch)
    .bind(commit)
    .bind(change.0)
    .bind(change.1)
    .bind(error)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    infra_row(&state.db, row).await
}

/// 같은 인프라 파일을 앞서 올린 기록(`id`)을 이번 결과로 돌려준다. 그 기록이 이 프로젝트의 마지막 기록이고 기준(버전)도 같으면 그대로 돌려주고,
/// 아니면 같은 가지·커밋·PR 을 이번 기준으로 한 줄 더 남겨 돌려준다. 그래야 준비 요약의 '마지막 PR' 이 이번 기준의 인프라 파일과 맞고,
/// 여러 번 눌러도 기록이 늘지 않는다
#[allow(clippy::too_many_arguments)]
async fn reuse_infra(state: &Shared, ctx: &ProjectCtx, user: &AuthUser, repo_id: Uuid, upload: &InfraUpload, content_hash: &str, paths: &[&str], id: Uuid) -> AppResult<InfraSubmission> {
    let earlier = infra_row(&state.db, id).await?;
    let latest: Option<Uuid> = sqlx::query_scalar("select id from infra_submissions where project_id = $1 order by submitted_at desc limit 1").bind(ctx.id).fetch_optional(&state.db).await?;
    if latest == Some(id) && earlier.version == upload.version {
        return Ok(earlier);
    }
    record_infra(state, ctx, user, repo_id, &earlier.repo_name, upload, content_hash, paths, &earlier.branch, &earlier.commit, (&earlier.change_url, &earlier.change_number), &earlier.error).await
}

/// 그 기록에서 올린 파일 경로(저장소 안의 경로). 앞서 올린 변경이 기준 가지에 들어갔는지 볼 때 쓴다
async fn infra_paths_of(db: &PgPool, id: Uuid) -> AppResult<Vec<String>> {
    let files: Value = sqlx::query_scalar::<_, Value>("select files from infra_submissions where id = $1").bind(id).fetch_one(db).await?;
    Ok(serde_json::from_value(files).unwrap_or_default())
}

/// 인프라 PR 을 올릴 수 있는 개발 코드 저장소(쓰임 '개발 코드', 동기화를 마친 것)가 있는지
pub async fn code_repo_ready(db: &PgPool, project: Uuid) -> AppResult<bool> {
    Ok(sqlx::query_scalar("select exists(select 1 from project_repos where project_id = $1 and role = 'code' and state = 'ready')").bind(project).fetch_one(db).await?)
}

/// 인프라를 올릴 개발 코드 저장소를 고른다. 고르지 않았으면 동기화를 마친 것 가운데 먼저 넣은 것(없으면 먼저 넣은 것).
/// 쓰임 '개발 코드' 저장소가 없으면 409, 동기화를 마치지 않았으면 409(무엇을 하면 되는지 알린다)
pub async fn pick_code_repo(db: &PgPool, project: Uuid, wanted: &str) -> AppResult<ProjectRepo> {
    let repo = if wanted.trim().is_empty() {
        let sql = format!(
            "select {REPO_COLUMNS} from project_repos r join git_connections c on c.id = r.connection_id join git_hosts h on h.id = c.host_id \
             where r.project_id = $1 and r.role = 'code' order by (r.state = 'ready') desc, r.created_at asc limit 1"
        );
        sqlx::query(&sql).bind(project).fetch_optional(db).await?.as_ref().map(repo_of).ok_or_else(|| AppError::conflict(NO_CODE_REPO))?
    } else {
        let id: Uuid = wanted.trim().parse().map_err(|_| AppError::bad("저장소 번호가 맞지 않습니다"))?;
        let repo = repo_by_id(db, project, id).await?;
        if repo.role != "code" {
            return Err(AppError::bad(format!("{} 저장소는 쓰임이 개발 코드가 아닙니다. 인프라는 개발 코드 저장소에만 올립니다", repo.path)));
        }
        repo
    };
    if repo.state == "syncing" {
        return Err(AppError::conflict(format!("개발 코드 저장소 {} 를 아직 받아 오지 못했습니다(지금 받아 오는 중). [저장소]에서 동기화가 끝난 뒤 다시 올리십시오", repo.path)));
    }
    if repo.state != "ready" {
        // 동기화가 실패했다: 까닭(저장소 줄에 남은 글)을 함께 알린다. 기다려도 풀리지 않으니 다시 동기화하라고 한다
        let reason: String = repo.error.trim().chars().take(200).collect();
        let reason = if reason.is_empty() { String::new() } else { format!(": {reason}") };
        return Err(AppError::conflict(format!("개발 코드 저장소 {} 를 아직 받아 오지 못했습니다(동기화 오류{reason}). [저장소]에서 까닭을 확인하고 다시 동기화한 뒤 올리십시오", repo.path)));
    }
    Ok(repo)
}

/// 인프라 PR 로 올릴 한 벌. 파일 경로는 저장소 안의 경로(저장소의 하위 폴더 앞)다
pub struct InfraUpload {
    /// 인프라를 만든 기준 설계(`work` 또는 버전 번호)
    pub version: String,
    /// 그 설계 폴더의 내용 해시(인프라 묶음의 treeHash)
    pub tree_hash: String,
    pub files: Vec<(String, Vec<u8>)>,
    /// 병합 요청 본문에 덧붙일 줄(감사 요약, 빠진 운영 의존성 등)
    pub notes: Vec<String>,
}

/// 올릴 인프라 파일들의 내용 해시(경로 순). 같은 내용을 다시 올렸는지 보고, 화면에 보인 묶음과 같은지 견줄 때 쓴다
pub fn infra_files_hash(files: &[(String, Vec<u8>)]) -> String {
    let publish: Vec<PublishFile> = files.iter().map(|(path, bytes)| (path.clone(), Some(bytes.clone()))).collect();
    files_hash(&publish)
}

fn infra_details(user: &AuthUser, upload: &InfraUpload, label: &str, changes: Option<&[(String, String)]>) -> String {
    let short: String = upload.tree_hash.chars().take(8).collect();
    let mut lines = vec![
        "FEEDEV [인프라 · 배포 준비]에서 올린 인프라 파일입니다.".to_string(),
        String::new(),
        format!("- 기준 설계: {label}{}", if short.is_empty() { String::new() } else { format!(" ({short})") }),
        format!("- 올린 사람: {}", user.name),
    ];
    match changes {
        Some(changes) => {
            let added = changes.iter().filter(|(k, _)| k == "A").count();
            let modified = changes.iter().filter(|(k, _)| k == "M").count();
            lines.push(format!("- 바뀐 파일 {}개(새로 만듦 {added} · 바뀜 {modified})", changes.len()));
            for (kind, path) in changes.iter().take(60) {
                let how = match kind.as_str() {
                    "A" => "새로 만듦",
                    "M" => "바뀜",
                    "D" => "지움",
                    _ => "바뀜",
                };
                lines.push(format!("  - `{path}` ({how})"));
            }
        }
        None => {
            lines.push(format!("- 파일 {}개", upload.files.len()));
            for (path, _) in upload.files.iter().take(60) {
                lines.push(format!("  - `{path}`"));
            }
        }
    }
    lines.extend(upload.notes.iter().map(|n| format!("- {n}")));
    lines.push(String::new());
    lines.push("병합하기 전에 terraform validate·plan 으로 확인하십시오. 운영 비밀값은 넣지 않았습니다(개발·시험용 자리 값만 있습니다).".into());
    lines.join("\n")
}

/// 인프라 파일 한 벌을 개발 코드 저장소의 `feedev/infra-<버전>` 가지로 올리고 병합 요청(PR)을 만든다. 설계 작업 PR 과 같은 규칙이다:
/// - 기준 가지 맨 끝 위에 커밋하고, 기준 가지에는 바로 올리지 않는다
/// - 같은 내용을 다시 올리면 앞 결과를 돌려준다. 병합 요청만 못 만들었으면(부분 실패) 요청만 다시 만든다(그 사이 가지가 지워졌으면 가지부터)
/// - 같은 인프라 파일(내용 해시)을 다른 버전으로 다시 올려도 막지 않는다(멱등): 앞서 올린 PR 이 열려 있거나 그 파일이 이미 기준 가지에
///   들어갔으면 그 결과를, 기준 가지에 이미 같은 파일이 있으면 '이미 반영됨' 기록(가지는 기준 가지, 커밋은 그 머리)을 이번 기준으로 남겨 돌려준다.
///   이 가지에 이 도구가 올린 PR 이 아직 있으면 다른 가지의 PR 로 돌리지 않고 이 가지를 새 내용으로 바꾼다
/// - 가지 머리가 이 도구가 마지막으로 올린 커밋이면 새 내용으로 바꾼다(열린 병합 요청이 따라온다. 앞 요청이 이미 병합됐으면 새로 만든다).
///   남이 올린 커밋이 있으면 막는다
/// - 같은 저장소에 함께 온 요청은 하나씩 한다(두 번 눌러도 가지와 요청이 한 벌)
pub async fn submit_infra(state: &Shared, user: &AuthUser, ctx: &ProjectCtx, repo: &ProjectRepo, upload: InfraUpload) -> AppResult<InfraSubmission> {
    let repo_id: Uuid = repo.id.parse().map_err(|_| AppError::bad("저장소 번호가 맞지 않습니다"))?;
    let target = repo_target(state, repo_id).await?;
    let branch = format!("feedev/infra-{}", upload.version);
    if !valid_branch(&branch) || upload.files.is_empty() {
        return Err(AppError::bad("올릴 인프라 파일이나 기준 버전 이름이 맞지 않습니다"));
    }
    let prefix = if target.subdir.is_empty() { String::new() } else { format!("{}/", target.subdir) };
    let prefixed: Vec<PublishFile> = upload.files.iter().map(|(path, bytes)| (format!("{prefix}{path}"), Some(bytes.clone()))).collect();
    // 올린 기록의 내용 해시는 준비 요약(`InfraReadiness.contentHash`)과 같은 함수·같은 파일로 센다(저장소 안 폴더 앞은 저장소마다 정해져 있어 빼고 센다)
    let content_hash = infra_files_hash(&upload.files);
    let paths: Vec<&str> = prefixed.iter().map(|(path, _)| path.as_str()).collect();
    let word = target.connection.host.provider.change_word();
    let label = if upload.version == "work" { "작업본".to_string() } else { upload.version.clone() };
    let short: String = upload.tree_hash.chars().take(8).collect();
    let title = one_line(&format!("인프라 파일: 설계 {label}{} 기준", if short.is_empty() { String::new() } else { format!("({short})") }), 200);
    // 부분 실패의 까닭 뒤에 다음 할 일을 붙인다(가지는 남아 있고, 다시 누르면 요청만 다시 만든다)
    let retry_hint = |error: String| {
        if error.is_empty() {
            error
        } else {
            format!("{}. [개발 코드 저장소에 PR로 올리기]를 다시 누르면 가지는 그대로 두고 {word}만 다시 만듭니다(호스트에서 직접 만들어도 됩니다)", error.trim_end_matches(['.', ' ']))
        }
    };

    let dir = state.repo_dir(ctx.id, repo_id);
    let remote = target.connection.remote(&target.path);
    // 같은 가지에 함께 올리는 요청(두 번 누름 등)이 서로의 기록을 못 본 채 가지와 병합 요청을 두 벌 만들지 않게,
    // 앞 기록을 보는 것부터 병합 요청을 만들어 적는 것까지 이 저장소의 잠금 안에서 한다
    let lock = state.repo_lock(repo_id);
    let _git = lock.lock().await;
    let previous = last_infra_on(&state.db, ctx.id, repo_id, &branch).await?;
    // 가지의 지금 머리(같은 내용인데 병합 요청이 없을 때 이미 물어봤으면 다시 묻지 않는다)
    let mut known_tip: Option<Option<String>> = None;
    // 같은 내용을 이미 이 가지에 올렸다: 앞 결과를 돌려준다. 병합 요청만 못 만들었으면 요청만 다시 만든다.
    // 다만 그 사이 가지가 지워졌거나 남이 바꿨으면 요청을 만들 수 없으니 아래에서 가지부터 다시 올린다(또는 막는다)
    if let Some(prev) = previous.as_ref().filter(|p| p.content_hash == content_hash) {
        let outcome = if !prev.change_url.is_empty() {
            Some("same")
        } else {
            let tip = state.git.ls_remote(&remote, Some(&branch)).await.map_err(git_failed)?.branch_commit;
            let still_there = tip.as_deref() == Some(prev.commit.as_str());
            known_tip = Some(tip);
            if still_there {
                // 요청만 다시 만든다. 그 사이 호스트에서 직접 만들었으면 그 요청을 찾아 적는다(같은 내용이라 '같음')
                let opened = request_change(state, &target, &prev.branch, &title, &infra_details(user, &upload, &label, None)).await;
                sqlx::query("update infra_submissions set change_url = $2, change_number = $3, error = $4 where id = $1").bind(prev.id).bind(&opened.url).bind(&opened.number).bind(retry_hint(opened.error.clone())).execute(&state.db).await?;
                Some(opened.outcome("same"))
            } else {
                None
            }
        };
        if let Some(outcome) = outcome {
            let saved = reuse_infra(state, ctx, user, repo_id, &upload, &content_hash, &paths, prev.id).await?;
            state.audit(Some(user.id), Some(ctx.id), "infra.submit_pr", json!({ "version": upload.version, "treeHash": upload.tree_hash, "repo": target.path, "branch": saved.branch, "commit": saved.commit, "changeUrl": saved.change_url, "outcome": outcome })).await;
            return Ok(saved);
        }
    }

    // 이 가지에 이 도구가 올린 PR 이 아직 있으면(가지 머리가 마지막으로 올린 커밋) 아래에서 그 가지를 새 내용으로 바꾼다(열린 PR 이 따라온다).
    // 이때 같은 파일의 다른 가지 PR 로 돌려주면, 이 가지의 PR 이 바꾸기 전 내용으로 열린 채 남는다(작업본을 되돌린 때 등)
    let own_live = match previous.as_ref().filter(|p| !p.change_url.is_empty()) {
        Some(prev) => {
            let tip = match known_tip.clone() {
                Some(tip) => tip,
                None => {
                    let tip = state.git.ls_remote(&remote, Some(&branch)).await.map_err(git_failed)?.branch_commit;
                    known_tip = Some(tip.clone());
                    tip
                }
            };
            tip.as_deref() == Some(prev.commit.as_str())
        }
        None => false,
    };
    // 같은 인프라 파일을 이 저장소의 다른 가지에 이미 올렸다(화면·문서만 바뀐 새 버전 등. 앞서 남긴 '이미 반영됨' 기록도 본다).
    // 그 PR 이 열려 있거나(가지 머리가 그대로) 그 파일이 이미 기준 가지에 들어갔으면 같은 파일의 가지·PR 을 또 만들지 않는다.
    // 그 결과를 이번 기준으로 적어 돌려준다(멱등)
    let mut fetched_head: Option<String> = None;
    let elsewhere = if own_live { None } else { last_infra_of(&state.db, ctx.id, repo_id, &content_hash, &branch).await? };
    if let Some(other) = elsewhere.filter(|o| !o.change_url.is_empty() || o.branch == target.branch) {
        let head = state.git.fetch_tip(&remote, &dir, &target.branch).await.map_err(git_failed)?;
        let merged = state.git.same_paths(&dir, &other.commit, &head, &infra_paths_of(&state.db, other.id).await?).await;
        let open = !merged && !other.change_url.is_empty() && state.git.ls_remote(&remote, Some(&other.branch)).await.map_err(git_failed)?.branch_commit.as_deref() == Some(other.commit.as_str());
        if merged || open {
            let saved = reuse_infra(state, ctx, user, repo_id, &upload, &content_hash, &paths, other.id).await?;
            state
                .audit(
                    Some(user.id),
                    Some(ctx.id),
                    "infra.submit_pr",
                    json!({ "version": upload.version, "treeHash": upload.tree_hash, "repo": target.path, "branch": saved.branch, "commit": saved.commit, "changeUrl": saved.change_url, "outcome": if merged { "already" } else { "same" } }),
                )
                .await;
            return Ok(saved);
        }
        fetched_head = Some(head);
    }

    let message = format!("{title}\n\n{}", infra_details(user, &upload, &label, None));
    let head = match fetched_head {
        Some(head) => head,
        None => state.git.fetch_tip(&remote, &dir, &target.branch).await.map_err(git_failed)?,
    };
    // 가지가 이미 있으면: 머리가 이 도구가 마지막으로 올린 커밋일 때만 새 내용으로 바꾼다
    let tip = match known_tip {
        Some(tip) => tip,
        None => state.git.ls_remote(&remote, Some(&branch)).await.map_err(git_failed)?.branch_commit,
    };
    let lease = match (tip, &previous) {
        (None, _) => None,
        (Some(tip), Some(prev)) if tip == prev.commit => Some(tip),
        (Some(_), _) => {
            return Err(AppError::conflict(format!(
                "가지 {branch} 에는 이 도구가 올리지 않은 커밋이 있어 덮어쓰지 않았습니다. 그 가지의 변경을 먼저 합치거나 지운 뒤 다시 올리십시오"
            )));
        }
    };
    let commit = match state.git.commit_on(&dir, &head, &prefixed, &message, &user.name, &user.email).await {
        Err(GitError::NothingToPublish) => {
            // 기준 가지에 이미 같은 인프라 파일이 있다(앞 PR 을 병합함 등). 막지 않고 '이미 반영됨' 기록을 남겨 돌려준다:
            // 가지는 기준 가지, 커밋은 그 머리, 오류는 없음. 같은 파일을 올려 PR 까지 만든 기록이 있으면 그 PR 을 함께 적는다
            let earlier = last_infra_change_of(&state.db, ctx.id, repo_id, &content_hash).await?;
            let (url, number) = earlier.map(|e| (e.change_url, e.change_number)).unwrap_or_default();
            // PR 이 없는 '이미 반영됨' 기록은 앱이 실패('가지만 올라감')로 읽지 않게 까닭을 함께 적는다(infra_page::reflected 가 이 글을 알아본다)
            let note = if url.is_empty() { format!("이미 반영됨: 기준 가지({})에 같은 인프라 파일이 있습니다. 올릴 변경이 없습니다", target.branch) } else { String::new() };
            let saved = record_infra(state, ctx, user, repo_id, &target.path, &upload, &content_hash, &paths, &target.branch, &head, (&url, &number), &note).await?;
            state.audit(Some(user.id), Some(ctx.id), "infra.submit_pr", json!({ "version": upload.version, "treeHash": upload.tree_hash, "repo": target.path, "branch": saved.branch, "commit": saved.commit, "changeUrl": saved.change_url, "outcome": "already" })).await;
            return Ok(saved);
        }
        other => other.map_err(git_failed)?,
    };
    let changes = state.git.changes_between(&dir, &head, &commit).await.unwrap_or_default();
    state.git.push_branch(&remote, &dir, &commit, &branch, lease.as_deref()).await.map_err(git_failed)?;
    // 앞서 만든 병합 요청이 열려 있으면 새 커밋을 따라온다. 앞 커밋이 이미 기준 가지에 들어갔으면(병합됨) 새로 만든다.
    // 개발 코드 저장소는 얕게 받아 두므로 [저장소]에서 다시 받은 뒤에는 이력(is_ancestor)만으로 병합을 모를 수 있다.
    // 그래서 앞서 올린 파일이 기준 가지에 그대로 들어 있는지도 본다(스쿼시 병합도 이것으로 안다)
    let follows = match (&lease, &previous) {
        (Some(_), Some(prev)) if !prev.change_url.is_empty() => {
            let merged = state.git.is_ancestor(&dir, &prev.commit, &head).await || state.git.same_paths(&dir, &prev.commit, &head, &infra_paths_of(&state.db, prev.id).await?).await;
            !merged
        }
        _ => false,
    };
    let row = Uuid::new_v4();
    sqlx::query(
        "insert into infra_submissions (id, project_id, repo_id, repo_name, version, tree_hash, content_hash, files, branch, commit_sha, submitted_by) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(row)
    .bind(ctx.id)
    .bind(repo_id)
    .bind(&target.path)
    .bind(&upload.version)
    .bind(&upload.tree_hash)
    .bind(&content_hash)
    .bind(json!(paths))
    .bind(&branch)
    .bind(&commit)
    .bind(user.id)
    .execute(&state.db)
    .await?;

    let (url, number, error, outcome) = match previous.filter(|_| follows) {
        Some(prev) => (prev.change_url, prev.change_number, String::new(), "updated"),
        None => {
            // 바뀐 파일을 읽지 못했으면 올린 파일 목록을 싣는다. 그 가지에 열린 요청이 이미 있으면(호스트에서 직접 만든 것 등) 그 요청이 새 커밋을 따라온다('바꿈')
            let listed = Some(changes.as_slice()).filter(|c| !c.is_empty());
            let opened = request_change(state, &target, &branch, &title, &infra_details(user, &upload, &label, listed)).await;
            let outcome = opened.outcome("updated");
            (opened.url, opened.number, retry_hint(opened.error), outcome)
        }
    };
    sqlx::query("update infra_submissions set change_url = $2, change_number = $3, error = $4 where id = $1").bind(row).bind(&url).bind(&number).bind(&error).execute(&state.db).await?;
    let saved = infra_row(&state.db, row).await?;
    state
        .audit(
            Some(user.id),
            Some(ctx.id),
            "infra.submit_pr",
            json!({ "version": upload.version, "treeHash": upload.tree_hash, "repo": target.path, "branch": branch, "commit": saved.commit, "changeUrl": saved.change_url, "files": prefixed.len(), "outcome": outcome }),
        )
        .await;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 인프라 PR 본문: 기준 설계(작업본은 '작업본'), 올린 사람, 바뀐 파일과 그 꼴, 덧붙인 줄, 병합 전 확인 안내
    #[test]
    fn infra_pr_body_tells_the_basis_files_and_what_to_check() {
        let user = AuthUser { id: Uuid::nil(), email: "dev@test.example".into(), name: "시험 개발자".into(), system_admin: false, token_hash: String::new() };
        let upload = InfraUpload { version: "work".into(), tree_hash: "1d3284f8aa".into(), files: vec![("Dockerfile".into(), b"FROM x".to_vec()), ("infra/terraform/main.tf".into(), b"x".to_vec())], notes: vec!["인프라 감사: 통과".into()] };
        let changed = [("M".to_string(), "Dockerfile".to_string()), ("A".to_string(), "infra/terraform/main.tf".to_string())];
        let body = infra_details(&user, &upload, "작업본", Some(&changed));
        for want in ["- 기준 설계: 작업본 (1d3284f8)", "- 올린 사람: 시험 개발자", "바뀐 파일 2개(새로 만듦 1 · 바뀜 1)", "  - `Dockerfile` (바뀜)", "  - `infra/terraform/main.tf` (새로 만듦)", "- 인프라 감사: 통과", "terraform validate"] {
            assert!(body.contains(want), "{want}\n{body}");
        }
        // 바뀐 꼴을 모르면 올린 파일 목록을 싣는다
        let plain = infra_details(&user, &upload, "작업본", None);
        assert!(plain.contains("- 파일 2개") && plain.contains("  - `Dockerfile`") && !plain.contains("(바뀜)"), "{plain}");
        assert_eq!(infra_files_hash(&upload.files), infra_files_hash(&[upload.files[1].clone(), upload.files[0].clone()]), "경로 차례와 상관없이 같은 해시");
        assert_ne!(infra_files_hash(&upload.files), infra_files_hash(&upload.files[..1]));
    }

    /// 다른 사람이 FEEDEV로 올린 가지는 덮어쓰지 않고 새 가지 이름을 권한다. 비워 둔 가지 이름은 같은 초에 올려도 겹치지 않는다
    #[test]
    fn someone_elses_branch_is_not_overwritten_and_auto_names_do_not_collide() {
        assert_eq!(next_branch_name("feedev/login-fix"), "feedev/login-fix-2");
        assert_eq!(next_branch_name("feedev/login-fix-2"), "feedev/login-fix-3");
        assert_eq!(next_branch_name("feedev/work-20261130-101500-a1b2c3"), "feedev/work-20261130-101500-a1b2c3-2", "끝 조각이 수가 아니면 -2 를 붙인다");
        assert_eq!(next_branch_name("feedev/work-20261130-101500"), "feedev/work-20261130-101501", "끝 조각이 수면 하나 올린다");
        let err = others_branch_conflict("feedev/login-fix", Some("김개발"));
        assert_eq!(err.status, StatusCode::CONFLICT);
        for want in ["feedev/login-fix", "다른 사람(김개발)이 FEEDEV로 올린 가지", "덮어쓰지 않았습니다", "새 가지 이름(예: feedev/login-fix-2)"] {
            assert!(err.message.contains(want), "{want}: {}", err.message);
        }
        assert!(others_branch_conflict("feedev/x", None).message.contains("다른 사람이 FEEDEV로"));
        // 다른 사람이 같은 가지에 같은 내용을 이미 올렸으면 '같은 가지 이름으로 다시 올리라'고 하지 않는다(고쳐 올리면 막히므로 새 가지 이름을 권한다)
        let after = next_step_of("created", "PR", "", false);
        let step = others_same_step("feedev/login-fix", Some("김개발"), &after);
        for want in ["같은 내용을 다른 사람(김개발)이 가지 feedev/login-fix 에 이미 올렸습니다", "새 가지 이름(예: feedev/login-fix-2)으로 올리십시오", &after] {
            assert!(step.contains(want), "{want}: {step}");
        }
        assert!(!step.contains("같은 가지 이름으로 다시"), "{step}");
        assert!(next_step_of("same", "PR", "", false).contains("같은 가지 이름으로 다시 올리십시오"), "본인 가지면 예전 글 그대로");
        let (a, b) = (auto_work_branch(), auto_work_branch());
        assert_ne!(a, b, "같은 초에 만든 이름도 다름");
        for name in [&a, &b] {
            assert!(valid_branch(name), "{name}");
            let tail = name.strip_prefix("feedev/work-").unwrap();
            let parts: Vec<&str> = tail.split('-').collect();
            assert!(parts.len() == 3 && parts[0].len() == 8 && parts[1].len() == 6 && parts[2].len() == 6 && parts[2].bytes().all(|c| c.is_ascii_hexdigit()), "{name}");
        }
    }

    /// 그 가지에 이미 열려 있던 요청(호스트에서 직접 만든 것 등)을 찾아 이었으면 새로 만들었다고 하지 않고 찾아 연결했다고 알린다
    #[test]
    fn an_open_request_found_on_the_branch_is_reported_as_found_not_made() {
        let opened = |url: &str, found: bool| Opened { url: url.into(), number: if url.is_empty() { String::new() } else { "7".into() }, error: String::new(), found };
        assert_eq!(opened("https://host/pr/7", true).outcome("same"), "same", "같은 내용을 다시 올렸는데 열린 요청을 찾음");
        assert_eq!(opened("https://host/pr/7", true).outcome("updated"), "updated", "새 내용을 올렸고 열린 요청이 새 커밋을 따라옴");
        assert_eq!(opened("https://host/pr/7", false).outcome("same"), "created", "새로 만듦");
        assert_eq!(opened("", false).outcome("updated"), "partial", "만들지도 찾지도 못함");
        let gitlab = Provider::GitLab.change_word();
        let github = Provider::GitHub.change_word();
        let same = next_step_of("same", gitlab, "", true);
        for want in ["호스트에 이미 열려 있는 병합 요청을 찾아 연결했습니다", "같은 가지 이름으로 다시 올리십시오"] {
            assert!(same.contains(want), "{want}: {same}");
        }
        assert!(!same.contains("같은 내용을 이미 올렸습니다"), "{same}");
        let updated = next_step_of("updated", github, "v-1", true);
        for want in ["호스트에 이미 열려 있는 풀 리퀘스트를 찾아 연결했습니다", "그 풀 리퀘스트에 새 내용이 반영되었습니다", "새 버전 v-1"] {
            assert!(updated.contains(want), "{want}: {updated}");
        }
        assert!(next_step_of("created", github, "", true).starts_with("호스트에 이미 열려 있는 풀 리퀘스트를 찾아 연결했습니다."));
        // 찾지 않았으면 예전 글 그대로
        assert!(next_step_of("same", gitlab, "", false).starts_with("같은 내용을 이미 올렸습니다"));
        assert!(next_step_of("updated", gitlab, "", false).starts_with("열린 병합 요청에 새 내용이 반영되었습니다"));
        for outcome in ["created", "same", "updated"] {
            assert!(!next_step_of(outcome, gitlab, "", false).contains("찾아 연결"), "{outcome}");
        }
    }

    /// 부분 실패 글의 조사는 호스트가 부르는 말의 받침을 따른다(GitHub·Bitbucket 은 '풀 리퀘스트를')
    #[test]
    fn partial_failure_text_uses_the_right_particle() {
        assert_eq!(object_word(Provider::GitLab.change_word()), "병합 요청을");
        assert_eq!(object_word(Provider::GitHub.change_word()), "풀 리퀘스트를");
        assert_eq!(object_word(Provider::Bitbucket.change_word()), "풀 리퀘스트를");
    }

    #[test]
    fn host_address_must_be_https_unless_it_is_this_computer() {
        assert_eq!(clean_url(" https://gitlab.example.com/ ", "x").unwrap(), "https://gitlab.example.com");
        assert_eq!(clean_url("https://example.com/gitlab", "x").unwrap(), "https://example.com/gitlab");
        assert_eq!(clean_url("http://127.0.0.1:4400/gl", "x").unwrap(), "http://127.0.0.1:4400/gl");
        for bad in ["http://gitlab.example.com", "http://169.254.169.254/latest", "ftp://x", "https://user@host", "https://host/?a=1", "https://host/a/../b", "https://", "host.example.com", "http://127.0.0.1.evil.example", "https://host/a b"] {
            assert!(clean_url(bad, "x").is_err(), "{bad}");
        }
    }
}
