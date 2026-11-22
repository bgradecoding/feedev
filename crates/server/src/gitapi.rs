//! Git 호스트, 프로젝트의 Git 연결과 저장소, 확정한 피드백을 저장소에 올리기.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use feedev_core::{
    AddProjectRepo, CreateDesignPr, CreateGitConnection, CreateGitHost, GitConnection, GitHost, ProjectGit, ProjectRepo, Publication, REPO_ROLES, RemoteRepoSummary, RepoBundle, RepoBundleFile, RepoTreeEntry, RotateGitToken, SubmitWorkPr, WorkSubmission,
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
    state::{AuthUser, ProjectCtx, Shared, project_ctx},
    web::rv_of,
};

fn git_failed(err: GitError) -> AppError {
    let status = match err {
        GitError::Auth | GitError::NotFound | GitError::BranchNotFound | GitError::EmptyRepo => StatusCode::BAD_REQUEST,
        GitError::NothingToPublish => StatusCode::CONFLICT,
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

async fn run_sync(state: &Shared, id: Uuid) -> Result<HeadInfo, String> {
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
    state.git.checkout(&dir, &target.branch).await.map_err(|e| e.message())
}

/// 저장소를 뒤에서 받아 온다. 끝나면 상태를 적는다. 요청은 기다리지 않고 돌아가고, 앱이 상태를 다시 물어본다.
pub fn spawn_sync(state: Shared, id: Uuid) {
    tokio::spawn(async move {
        let done = match run_sync(&state, id).await {
            Ok(head) => {
                let at = DateTime::parse_from_rfc3339(&head.at).ok().map(|t| t.with_timezone(&Utc));
                sqlx::query("update project_repos set state = 'ready', error = '', head_commit = $2, head_subject = $3, head_at = $4, synced_at = now() where id = $1").bind(id).bind(&head.commit).bind(&head.subject).bind(at).execute(&state.db).await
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
            sqlx::query("update review_publications set error = $2 where id = $1").bind(row_id).bind(format!("가지는 올렸지만 {word}을 만들지 못했습니다: {}", err.message)).execute(&state.db).await?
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

fn copy_dir_plain(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = to.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_plain(&path, &target)?;
        } else if meta.is_file() {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// 로컬 작업 공간에서 고친 설계 변경분(`design/`, 선택적 새 버전 `versions/<v>/`, 선택적 `data/responses/<세션>.json`)을
/// 서버에서 다시 검사한 뒤 새 가지에 커밋해 올리고 병합 요청(풀 리퀘스트)을 만든다.
pub async fn submit_design_work(state: &Shared, user: &AuthUser, ctx: &ProjectCtx, body: SubmitWorkPr) -> AppResult<WorkSubmission> {
    ctx.require(perm::DESIGN_WORK, "설계 작업 PR 올리기")?;
    let design = ctx.design.as_ref().ok_or_else(|| AppError::conflict("설계 원본 저장소가 준비되지 않았습니다"))?;
    let repo_id = design.repo.ok_or_else(|| AppError::conflict("설계 원본을 Git 저장소에서 받는 프로젝트에서만 PR을 만들 수 있습니다"))?;
    let title = one_line(&body.title, 200);
    if title.is_empty() {
        return Err(AppError::bad("병합 요청(PR) 제목이 필요합니다"));
    }
    if body.files.is_empty() {
        return Err(AppError::bad("올릴 변경 파일이 없습니다"));
    }
    let target = repo_target(state, repo_id).await?;
    let branch = if body.branch.trim().is_empty() {
        format!("feedev/work-{}", Utc::now().format("%Y%m%d-%H%M%S"))
    } else {
        body.branch.trim().to_string()
    };
    if !valid_branch(&branch) {
        return Err(AppError::bad("가지 이름이 맞지 않습니다"));
    }
    if branch == target.branch {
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

    // 서버 측 재검증: 프로젝트 읽기 잠금 아래 임시 폴더에 현재 저장소의 design/ 및 루트 feedev.json 을 복사하고 제출된 변경을 얹어 검사 통과 여부를 확인한다
    let staging = state.cfg.data_dir.join("tmp").join(format!("submit-{}", Uuid::new_v4()));
    let verify_res = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        (|| -> AppResult<()> {
            let staged_design = staging.join("design");
            copy_dir_plain(&design.root.join("design"), &staged_design)?;
            let root_cfg = design.root.join("feedev.json");
            if root_cfg.is_file() {
                std::fs::create_dir_all(&staging)?;
                let _ = std::fs::copy(&root_cfg, staging.join("feedev.json"));
            }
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
        })()
    };
    let _ = std::fs::remove_dir_all(&staging);
    verify_res?;

    let prefix = if target.subdir.is_empty() { String::new() } else { format!("{}/", target.subdir) };
    let prefixed: Vec<PublishFile> = decoded.into_iter().map(|(path, content)| (format!("{prefix}{path}"), content)).collect();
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
    let published = {
        let lock = state.repo_lock(repo_id);
        let _git = lock.lock().await;
        if has_version_files {
            let remote = target.connection.remote(&target.path);
            let version_prefix = format!("{prefix}versions/{version_id}");
            if state.git.remote_path_exists(&remote, &dir, &target.branch, &version_prefix).await.map_err(git_failed)? {
                return Err(AppError::conflict(format!("{version_id} 버전은 원격 저장소에 이미 있습니다. 고정된 버전은 덮어쓸 수 없습니다")));
            }
        }
        state.git.publish(&target.connection.remote(&target.path), &dir, &target.branch, &branch, &prefixed, &format!("{title}\n\n{details}"), &user.name, &user.email).await
    }
    .map_err(git_failed)?;

    let change = NewChange { repo: &target.path, source: &branch, target: &target.branch, title: &title, body: &details };
    let (change_url, change_number, error) = match state.hosts.create_change(&target.connection.host, &target.connection.cred, &change).await {
        Ok(c) => (c.url, c.number, String::new()),
        Err(err) => (String::new(), String::new(), format!("가지는 올렸지만 {}을 만들지 못했습니다: {}", target.connection.host.provider.change_word(), err.message)),
    };
    state.audit(Some(user.id), Some(ctx.id), "design.submit_pr", json!({ "branch": branch, "commit": published.commit, "changeUrl": change_url, "files": prefixed.len() })).await;
    Ok(WorkSubmission { branch, commit: published.commit, change_url, change_number, error })
}

/// 개발자가 로컬에서 직접 올린(push) 작업 가지에 대해 Git 호스트의 병합 요청(PR/MR)을 만든다
pub async fn create_design_pr(state: &Shared, user: &AuthUser, ctx: &ProjectCtx, body: CreateDesignPr) -> AppResult<WorkSubmission> {
    ctx.require(perm::DESIGN_WORK, "설계 작업 PR 만들기")?;
    let repo_id = ctx.design.as_ref().and_then(|d| d.repo).ok_or_else(|| AppError::conflict("설계 원본을 Git 저장소에서 받는 프로젝트에서만 PR을 만들 수 있습니다"))?;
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
    let created = state.hosts.create_change(&target.connection.host, &target.connection.cred, &change).await?;
    state.audit(Some(user.id), Some(ctx.id), "design.create_pr", json!({ "branch": branch, "changeUrl": created.url })).await;
    Ok(WorkSubmission { branch: branch.to_string(), commit: String::new(), change_url: created.url, change_number: created.number, error: String::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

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
