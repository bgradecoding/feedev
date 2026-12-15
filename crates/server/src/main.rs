//! FEEDEV 서버. 계정·프로젝트·역할을 관리하고, 프로젝트마다 설계 검토를 내보낸다.
//! 데스크톱 앱(개발자, 관리자)과 브라우저(고객)가 같은 서버에 붙는다.

mod api;
mod aws_emulator;
mod backend_ade;
mod design;
mod error;
mod gitapi;
mod gitcmd;
mod githost;
mod pipeline;
mod review;
mod runs;
mod secrets;
mod state;
mod storage;
mod web;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{delete, get, patch, post, put},
};
use clap::{Parser, Subcommand};
use feedev_core::{CreateGitHost, CreateUser};
use sqlx::postgres::PgPoolOptions;

use crate::{
    gitcmd::Git,
    githost::HostClient,
    secrets::SecretBox,
    state::{AppState, Config},
    storage::Storage,
};

#[derive(Parser)]
#[command(name = "feedev-server", about = "FEEDEV 서버")]
struct Cli {
    /// PostgreSQL 주소
    #[arg(long, env = "DATABASE_URL", default_value = "postgres://localhost/feedev", global = true)]
    database_url: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 서버를 띄운다
    Serve {
        /// 듣는 주소. 기본은 이 컴퓨터에서만 접속된다
        #[arg(long, env = "FEEDEV_BIND", default_value = "127.0.0.1:4320")]
        bind: SocketAddr,
        /// 브라우저용 검토 화면 파일이 있는 폴더(저장소의 app/)
        #[arg(long, env = "FEEDEV_SHELL_DIR")]
        shell_dir: PathBuf,
        /// 자료실을 두는 곳: local 또는 s3
        #[arg(long, env = "FEEDEV_STORAGE", default_value = "local")]
        storage: String,
        /// 서버가 쓰는 폴더: 받아 온 저장소, 검토 기록, 자료실(local 일 때), 암호화 열쇠
        #[arg(long, env = "FEEDEV_DATA_DIR", default_value = ".feedev-data")]
        data_dir: PathBuf,
        /// Git 토큰을 암호화하는 열쇠(base64, 32바이트). 주지 않으면 자료 폴더의 secret.key 를 만들어 쓴다
        #[arg(long, env = "FEEDEV_SECRET_KEY", hide_env_values = true)]
        secret_key: Option<String>,
        #[arg(long, env = "FEEDEV_S3_BUCKET", default_value = "")]
        s3_bucket: String,
        #[arg(long, env = "FEEDEV_S3_PREFIX", default_value = "")]
        s3_prefix: String,
        /// LocalStack·MinIO 같은 로컬 S3의 주소. 비우면 AWS
        #[arg(long, env = "FEEDEV_S3_ENDPOINT")]
        s3_endpoint: Option<String>,
        /// https 뒤에 둘 때 켠다
        #[arg(long, env = "FEEDEV_COOKIE_SECURE")]
        cookie_secure: bool,
        /// 서버가 다른 컴퓨터에서도 접속되게 떠 있을 때(공유 서버)도 '로컬 백엔드 실호출'을 허용한다. 호출은 서버 컴퓨터의 127.0.0.1 로 간다
        #[arg(long, env = "FEEDEV_ALLOW_LIVE_BACKEND")]
        allow_live_backend: bool,
        /// DB가 없으면 만든다(데스크톱 앱이 이 컴퓨터에 서버를 띄울 때)
        #[arg(long)]
        create_db: bool,
        /// 서버를 띄운 프로그램이 끝나면 함께 끝난다(데스크톱 앱이 이 컴퓨터에 서버를 띄울 때)
        #[arg(long)]
        exit_with_parent: bool,
        /// 첫 관리자 계정을 앱에서 만들 수 있게 하는 표. 서버를 띄운 앱만 안다
        #[arg(long, env = "FEEDEV_SETUP_TOKEN", hide_env_values = true)]
        setup_token: Option<String>,
        /// 폴더 없이 만든 프로젝트에 자료 폴더 안의 설계 작업 폴더(<자료 폴더>/projects/<주소>)를 만들어 준다(데스크톱 앱이 이 컴퓨터에 서버를 띄울 때).
        /// 환경 변수는 1·true·yes·on 을 켜짐으로 읽는다
        #[arg(long, env = "FEEDEV_AUTO_PROJECT_FOLDERS", value_parser = clap::builder::BoolishValueParser::new())]
        auto_project_folders: bool,
    },
    /// 계정을 만든다. 비밀번호는 FEEDEV_PASSWORD 로 주거나, 주지 않으면 만들어서 한 번 보여 준다
    UserAdd {
        #[arg(long)]
        email: String,
        #[arg(long)]
        name: String,
        #[arg(long, env = "FEEDEV_PASSWORD", hide_env_values = true)]
        password: Option<String>,
        #[arg(long)]
        system_admin: bool,
    },
    /// 프로젝트를 등록한다
    ProjectAdd {
        #[arg(long)]
        slug: String,
        #[arg(long)]
        name: String,
        /// 설계 저장소 폴더(design/, versions/, data/ 가 있는 곳). 주지 않으면 앱의 [저장소]에서 Git 저장소를 연결한다
        #[arg(long)]
        root: Option<PathBuf>,
        #[arg(long, default_value = "")]
        description: String,
    },
    /// 직접 운영하는 Git 호스트를 넣는다(GitHub Enterprise, 사내 GitLab)
    GitHostAdd {
        /// github · gitlab · bitbucket
        #[arg(long)]
        provider: String,
        #[arg(long)]
        name: String,
        /// 예: https://gitlab.example.com
        #[arg(long)]
        base_url: String,
        /// 비우면 종류에 맞는 기본 자리를 쓴다
        #[arg(long, default_value = "")]
        api_url: String,
    },
    /// 서버 없이 폴더에 대고 쓰는 설계 도구: 검사, 버전 만들기, 되돌리기, 문서 내보내기
    Design {
        #[command(subcommand)]
        command: design::DesignCommand,
    },
    /// DB 없이 단독으로 띄우는 로컬 AWS 에뮬레이터(S3 · SQS · SNS · Secrets · SSM · KMS · Logs · Events · SES · DynamoDB · ECR · STS)
    AwsEmulator {
        #[arg(long, default_value = "127.0.0.1:4566")]
        bind: String,
        #[arg(long, default_value = ".feedev-data/aws-emulator")]
        data_dir: PathBuf,
    },
    /// 프로젝트에 구성원을 넣거나 역할을 바꾼다
    MemberAdd {
        #[arg(long)]
        project: String,
        #[arg(long)]
        email: String,
        /// admin · developer · customer
        #[arg(long)]
        role: String,
    },
}

/// DB가 없다는 답이면 그 이름으로 만든다. 다른 까닭으로 못 붙은 것은 그대로 둔다.
async fn create_database(url: &str) -> Result<()> {
    use sqlx::{ConnectOptions, postgres::PgConnectOptions};
    use std::str::FromStr;
    let options = PgConnectOptions::from_str(url).context("DATABASE_URL 형식이 맞지 않습니다")?;
    let name = options.get_database().unwrap_or("").to_string();
    // 이름을 SQL에 그대로 넣으므로 글자를 좁게 받는다
    if name.is_empty() || name.len() > 60 || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        bail!("DB 이름은 영문 소문자, 숫자, 밑줄만 씁니다: {name}");
    }
    let mut admin = options.database("postgres").connect().await.with_context(|| db_hint(url))?;
    sqlx::query(&format!("create database \"{name}\"")).execute(&mut admin).await.with_context(|| format!("DB {name} 을 만들지 못했습니다"))?;
    println!("DB를 만들었습니다: {name}");
    Ok(())
}

/// DB에 붙지 못했을 때 할 일. 데스크톱 앱이 이 줄을 그대로 보인다(DB 주소의 계정·비밀번호는 싣지 않는다)
fn db_hint(url: &str) -> String {
    use sqlx::postgres::PgConnectOptions;
    use std::str::FromStr;
    let place = PgConnectOptions::from_str(url).map(|o| format!("({}:{}/{})", o.get_host(), o.get_port(), o.get_database().unwrap_or(""))).unwrap_or_default();
    format!(
        "DB에 붙지 못했습니다{place}. PostgreSQL 이 떠 있는지 확인하십시오(예: brew services start postgresql@14). DB 주소는 데스크톱 앱에서는 FEEDEV_DATABASE_URL, 서버를 직접 띄울 때는 --database-url(또는 DATABASE_URL)로 정합니다"
    )
}

async fn connect(url: &str, create_db: bool) -> Result<sqlx::PgPool> {
    use sqlx::{ConnectOptions, Connection};
    use std::str::FromStr;
    let options = sqlx::postgres::PgConnectOptions::from_str(url).context("DB 주소 형식이 맞지 않습니다. FEEDEV_DATABASE_URL(또는 --database-url)을 postgres://localhost/feedev 꼴로 적으십시오")?;
    // 먼저 한 번만 붙어 본다. 풀은 붙지 못하면 30초 동안 거듭 붙어 보므로, PostgreSQL 이 꺼져 있을 때 그만큼 기다리게 된다
    match tokio::time::timeout(std::time::Duration::from_secs(10), options.connect()).await {
        Ok(Ok(conn)) => {
            let _ = conn.close().await;
        }
        // 3D000: 그런 DB가 없다
        Ok(Err(sqlx::Error::Database(err))) if err.code().as_deref() == Some("3D000") => {
            if !create_db {
                bail!("DB {} 이(가) 없습니다. createdb {0} 으로 만들거나 DB 주소(FEEDEV_DATABASE_URL 또는 --database-url)를 확인하십시오", options.get_database().unwrap_or(""));
            }
            create_database(url).await?;
        }
        Ok(Err(err)) => return Err(anyhow::Error::new(err).context(db_hint(url))),
        Err(_) => bail!("{}. 10초 안에 답이 없었습니다", db_hint(url)),
    }
    let db = PgPoolOptions::new().max_connections(10).connect(url).await.with_context(|| db_hint(url))?;
    sqlx::migrate!("./migrations").run(&db).await.context("DB 구조를 맞추지 못했습니다")?;
    // 기본 역할은 코드가 원본이다. 시작할 때마다 DB에 맞춘다
    for role in feedev_core::builtin_roles() {
        sqlx::query("insert into roles (id, name, description, permissions, builtin) values ($1, $2, $3, $4, true) on conflict (id) do update set name = excluded.name, description = excluded.description, permissions = excluded.permissions, builtin = true")
            .bind(&role.id)
            .bind(&role.name)
            .bind(&role.description)
            .bind(&role.permissions)
            .execute(&db)
            .await?;
    }
    gitapi::seed_hosts(&db).await?;
    Ok(db)
}

/// 분석 결과를 받는 길의 본문 한도. 데스크톱 앱이 큰 레거시를 이 컴퓨터에서 분석해 결과를 통째로 보낸다
const ANALYSIS_BODY_LIMIT: usize = 16 * 1024 * 1024;

/// 본문이 한도를 넘으면 영어 글(length limit exceeded)로 413 이 나간다. 분석 결과를 보내는 길에서는 할 일을 알리는 글로 바꾼다
async fn analysis_too_large(res: axum::response::Response) -> axum::response::Response {
    use axum::{http::StatusCode, response::IntoResponse};
    if res.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return error::AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "보낼 분석 결과가 너무 큽니다(최대 16MB). 하위 폴더로 나눠 분석하십시오.").into_response();
    }
    res
}

fn router(state: Arc<AppState>) -> Router {
    let review = Router::new()
        .route("/", get(web::shell))
        .route("/app/{*path}", get(web::shell_asset))
        .route("/v/{version}/{kind}/{*path}", get(web::version_file))
        .route("/api/state", get(web::state))
        .route("/api/versions/{version}/model", get(web::model))
        .route("/api/versions/{version}/prose", get(web::prose))
        .route("/api/versions/{version}/backend", get(backend_ade::version_backend))
        .route("/api/backend/contract", patch(backend_ade::patch_contract))
        .route("/api/backend/simulate", post(backend_ade::simulate_api))
        .route("/api/backend/equivalence", get(backend_ade::saved_comparisons).post(backend_ade::compare_api).delete(backend_ade::delete_comparisons))
        .route("/api/meeting-session", post(web::meeting_session))
        .route("/api/sessions", post(web::create_session))
        .route("/api/sessions/{id}", get(web::session))
        .route("/api/sessions/{id}/comments", post(web::add_comment))
        .route("/api/sessions/{id}/comments/{cid}", patch(web::update_comment).delete(web::delete_comment))
        .route("/api/sessions/{id}/publish", post(gitapi::publish))
        .route("/api/sessions/{id}/{action}", post(web::session_action));

    Router::new()
        .route("/", get(web::portal))
        .route("/portal.js", get(web::portal_js))
        .route("/portal.css", get(web::portal_css))
        .route("/auth/ticket/{ticket}", get(api::use_ticket))
        .route("/api/setup", get(api::setup_status).post(api::setup))
        .route("/api/auth/login", post(api::login))
        .route("/api/auth/logout", post(api::logout))
        .route("/api/auth/ticket", post(api::ticket))
        .route("/api/me", get(api::me))
        .route("/api/roles", get(api::roles))
        .route("/api/users", get(api::users).post(api::create_user))
        .route("/api/users/{id}", patch(api::update_user))
        .route("/api/projects", post(api::create_project))
        .route("/api/project-folders", get(api::project_folders))
        .route("/api/projects/{slug}", get(api::project).patch(api::update_project))
        .route("/api/projects/{slug}/members", get(api::members).post(api::set_member))
        .route("/api/projects/{slug}/members/{user_id}", delete(api::remove_member))
        .route("/api/projects/{slug}/inbox", get(web::inbox))
        .route("/api/projects/{slug}/design", get(design::status))
        .route("/api/projects/{slug}/design/init", post(design::init))
        .route("/api/projects/{slug}/design/check", post(design::run_check))
        .route("/api/projects/{slug}/design/figures", post(design::regenerate_figures))
        .route("/api/projects/{slug}/design/versions", post(design::snapshot))
        .route("/api/projects/{slug}/design/checkout", post(design::checkout))
        .route("/api/projects/{slug}/design/verify", get(design::verify))
        .route("/api/projects/{slug}/design/files", get(design::list_source_files))
        .route(
            "/api/projects/{slug}/design/file",
            get(design::read_source_file)
                .put(design::write_source_file)
                .layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route("/api/projects/{slug}/design/submit-pr", post(design::submit_pr).layer(DefaultBodyLimit::max(64 * 1024 * 1024)))
        .route("/api/projects/{slug}/design/pr", post(design::create_pr))
        .route("/api/projects/{slug}/runs", get(runs::list_runs).post(runs::create_run))
        .route("/api/projects/{slug}/runs/{id}", get(runs::get_run).patch(runs::finish_run))
        .route("/api/projects/{slug}/reviews", get(runs::list_reviews).post(runs::create_review).layer(DefaultBodyLimit::max(2 * 1024 * 1024)))
        .route("/api/projects/{slug}/analysis", get(pipeline::list_analysis).post(pipeline::run_analysis).layer(DefaultBodyLimit::max(ANALYSIS_BODY_LIMIT)).layer(middleware::map_response(analysis_too_large)))
        .route("/api/projects/{slug}/analysis/draft", post(pipeline::apply_draft))
        .route("/api/projects/{slug}/design/diff", get(pipeline::design_diff))
        .route("/api/projects/{slug}/tasks", get(pipeline::list_tasks).post(pipeline::generate_tasks))
        .route("/api/projects/{slug}/tasks/{id}", patch(pipeline::update_task))
        .route("/api/projects/{slug}/test-runs", get(pipeline::list_test_runs).post(pipeline::create_test_run))
        .route("/api/projects/{slug}/equivalence", get(backend_ade::equivalence_summary))
        .route("/api/projects/{slug}/trace", post(pipeline::run_trace))
        .route("/api/projects/{slug}/versions/{version}/model", get(pipeline::version_model))
        .route("/api/projects/{slug}/versions/{version}/spec", get(pipeline::version_spec))
        .route("/api/projects/{slug}/versions/{version}/infra", get(pipeline::version_infra))
        .route("/api/projects/{slug}/infra/local/status", get(pipeline::local_aws_status))
        .route("/api/projects/{slug}/infra/local/apply", post(pipeline::local_aws_apply))
        .route("/api/projects/{slug}/infra/local/destroy", post(pipeline::local_aws_destroy))
        .route("/api/projects/{slug}/infra/local/inspect", get(pipeline::local_aws_inspect))
        .route("/api/projects/{slug}/infra/local/test-event", post(pipeline::local_aws_test_event))
        .route("/api/projects/{slug}/infra/readiness", get(pipeline::infra_readiness))
        .route("/api/projects/{slug}/infra/pr", post(pipeline::submit_infra_pr))
        .route("/api/projects/{slug}/infra/submissions", get(pipeline::infra_submissions))
        .route("/api/projects/{slug}/versions/{version}/devenv", get(pipeline::version_devenv))
        .route("/api/projects/{slug}/versions/{version}/docs", get(design::export_docs))
        .route("/api/projects/{slug}/versions/{version}/docs/html", get(design::export_html))
        .route("/api/projects/{slug}/responses/{session}", put(design::write_responses))
        .route("/api/git/hosts", get(gitapi::hosts).post(gitapi::create_host))
        .route("/api/git/hosts/{id}", delete(gitapi::delete_host))
        .route("/api/projects/{slug}/git", get(gitapi::project_git))
        .route("/api/projects/{slug}/git/connections", post(gitapi::create_connection))
        .route("/api/projects/{slug}/git/connections/{id}", patch(gitapi::rotate_token).delete(gitapi::delete_connection))
        .route("/api/projects/{slug}/git/connections/{id}/repos", get(gitapi::connection_repos))
        .route("/api/projects/{slug}/git/repos", post(gitapi::add_repo))
        .route("/api/projects/{slug}/git/repos/{id}", delete(gitapi::remove_repo))
        .route("/api/projects/{slug}/git/repos/{id}/sync", post(gitapi::sync_repo))
        .route("/api/projects/{slug}/git/repos/{id}/tree", get(gitapi::repo_tree))
        .route("/api/projects/{slug}/git/repos/{id}/bundle", get(gitapi::repo_bundle))
        .route("/api/projects/{slug}/files", get(api::files).post(api::upload).layer(DefaultBodyLimit::max(api::MAX_UPLOAD)))
        .route("/api/projects/{slug}/files/{id}", get(api::download).delete(api::delete_file))
        .route("/p/{slug}/", get(web::shell))
        .nest("/p/{slug}", review)
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn(web::same_origin))
        .layer(middleware::from_fn(web::log_failures))
        .with_state(state)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_max_level(tracing::Level::WARN).init();
    let cli = Cli::parse();
    // 설계 도구와 로컬 AWS 에뮬레이터는 DB 없이 실행한다
    let command = match cli.command {
        Command::Design { command } => {
            if !design::run_cli(command)? {
                std::process::exit(1);
            }
            return Ok(());
        }
        Command::AwsEmulator { bind, data_dir } => {
            aws_emulator::serve_standalone(bind, data_dir).await?;
            return Ok(());
        }
        other => other,
    };
    let create_db = matches!(command, Command::Serve { create_db: true, .. });
    let db = connect(&cli.database_url, create_db).await?;

    match command {
        Command::Design { .. } | Command::AwsEmulator { .. } => unreachable!("위에서 끝났다"),
        Command::Serve { bind, shell_dir, storage, data_dir, secret_key, s3_bucket, s3_prefix, s3_endpoint, cookie_secure, allow_live_backend, create_db: _, exit_with_parent, setup_token, auto_project_folders } => {
            api::set_auto_project_folders(auto_project_folders);
            // 서버를 띄운 프로그램(데스크톱 앱)이 끝나면 따라 끝난다. 앱이 갑자기 죽어도 서버가 혼자 남지 않게
            #[cfg(unix)]
            if exit_with_parent {
                let parent = std::os::unix::process::parent_id();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        if std::os::unix::process::parent_id() != parent {
                            std::process::exit(0);
                        }
                    }
                });
            }
            #[cfg(not(unix))]
            let _ = exit_with_parent;
            if !shell_dir.join("index.html").is_file() {
                bail!("검토 화면 폴더에 index.html 이 없습니다: {}", shell_dir.display());
            }
            // 받아 온 저장소의 자리를 전체 경로로 다룬다(서버를 띄운 폴더가 바뀌어도 같은 곳을 가리키게)
            std::fs::create_dir_all(&data_dir).with_context(|| format!("자료 폴더를 만들지 못했습니다: {}", data_dir.display()))?;
            let data_dir = data_dir.canonicalize()?;
            let secrets = SecretBox::load(&data_dir, secret_key)?;
            let git = Git::new(&data_dir)?;
            gitapi::clear_stale_syncs(&db).await?;
            // 가리는 규칙이 넓어지기 전에 저장한 동작 비교 결과를 지금 규칙으로 다시 가려 써 둔다(한 번. 읽을 때도 가리므로 뜨는 것을 기다리게 하지 않는다)
            let rehide = db.clone();
            tokio::spawn(async move {
                match backend_ade::rehide_saved_secrets(&rehide).await {
                    Ok(0) => {}
                    Ok(count) => println!("동작 비교 결과 {count}건의 비밀값을 지금 규칙으로 다시 가렸습니다"),
                    Err(err) => println!("주의: 저장한 동작 비교 결과의 비밀값을 다시 가리지 못했습니다: {}", err.message),
                }
            });
            let storage = match storage.as_str() {
                "local" => Storage::local(data_dir.join("files"))?,
                "s3" => Storage::s3(s3_bucket, s3_prefix, s3_endpoint).await?,
                other => bail!("자료를 두는 곳은 local 또는 s3 입니다: {other}"),
            };
            println!("자료실: {}", storage.describe());
            let users: i64 = sqlx::query_scalar("select count(*) from users").fetch_one(&db).await?;
            if users == 0 {
                println!("계정이 없습니다. 먼저 시스템 관리자를 만드십시오: feedev-server user-add --email … --name … --system-admin");
            }
            let setup_token = setup_token.filter(|t| t.len() >= 20);
            let state = Arc::new(AppState::new(db, Config { shell_dir, cookie_secure, data_dir, setup_token, bind, allow_live_backend }, storage, secrets, git, HostClient::new()?));
            let listener = tokio::net::TcpListener::bind(bind).await.with_context(|| format!("{bind} 에서 들을 수 없습니다"))?;
            println!("FEEDEV 서버: http://{bind}");
            // git 이 있는지는 뒤에서 알아본다. 처음 부를 때 오래 걸리는 컴퓨터가 있어 서버가 뜨는 것을 기다리게 하지 않는다
            let probe = state.clone();
            tokio::spawn(async move {
                match probe.git.version().await {
                    Ok(version) => println!("git: {version}"),
                    Err(err) => println!("주의: {} Git 저장소 연결을 쓸 수 없습니다", err.message()),
                }
            });
            axum::serve(listener, router(state)).with_graceful_shutdown(async { tokio::signal::ctrl_c().await.ok(); }).await?;
        }
        Command::UserAdd { email, name, password, system_admin } => {
            let generated = password.is_none();
            let password = password.unwrap_or_else(|| state::new_token()[..20].to_string());
            // 만들어 보여 준 처음 비밀번호는 그 사람이 처음 로그인할 때 앱이 바꾸게 한다. FEEDEV_PASSWORD 로 정해 준 비밀번호는 그대로 쓴다
            let user = api::insert_user(&db, &CreateUser { email, name, password: password.clone(), system_admin }, generated).await.map_err(|e| anyhow::anyhow!(e.message))?;
            println!("계정을 만들었습니다: {} ({}){}", user.email, user.name, if system_admin { " · 시스템 관리자" } else { "" });
            if generated {
                println!("처음 비밀번호(지금 한 번만 보입니다): {password}");
                println!("처음 로그인하면 앱이 새 비밀번호로 바꾸게 합니다");
            }
        }
        Command::ProjectAdd { slug, name, root, description } => {
            if !state::valid_slug(&slug) {
                bail!("프로젝트 주소는 영문 소문자로 시작하고 소문자·숫자·붙임표만 씁니다");
            }
            let root = root.map(|r| r.canonicalize().with_context(|| format!("폴더가 없습니다: {}", r.display()))).transpose()?;
            if let Some(signal) = root.as_deref().and_then(feedev_core::design::code_folder_signal) {
                println!("주의: {}", api::code_folder_message(&signal));
            }
            sqlx::query("insert into projects (id, slug, name, description, root_path) values ($1, $2, $3, $4, $5)").bind(uuid::Uuid::new_v4()).bind(&slug).bind(&name).bind(&description).bind(root.as_ref().map(|r| r.to_string_lossy().into_owned())).execute(&db).await.context("프로젝트를 등록하지 못했습니다(주소가 이미 있는지 확인하십시오)")?;
            match root {
                Some(root) => println!("프로젝트를 등록했습니다: {slug} → {}", root.display()),
                None => println!("프로젝트를 등록했습니다: {slug} (설계 원본은 앱의 [저장소]에서 Git 저장소를 연결해 받습니다)"),
            }
        }
        Command::GitHostAdd { provider, name, base_url, api_url } => {
            let host = gitapi::insert_host(&db, &CreateGitHost { provider, name, base_url, api_url }).await.map_err(|e| anyhow::anyhow!(e.message))?;
            println!("Git 호스트를 넣었습니다: {} ({}) · API {}", host.name, host.base_url, host.api_url);
        }
        Command::MemberAdd { project, email, role } => {
            let done = sqlx::query("insert into memberships (project_id, user_id, role_id) select p.id, u.id, r.id from projects p, users u, roles r where p.slug = $1 and u.email = $2 and r.id = $3 on conflict (project_id, user_id) do update set role_id = excluded.role_id")
                .bind(&project)
                .bind(email.trim().to_lowercase())
                .bind(&role)
                .execute(&db)
                .await?;
            if done.rows_affected() == 0 {
                bail!("프로젝트, 계정, 역할 가운데 없는 것이 있습니다");
            }
            println!("{email} → {project} ({role})");
        }
    }
    Ok(())
}

