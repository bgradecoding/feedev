//! Phase 2 & 3 파이프라인 API:
//! - AS-IS 정적 분석 · RFP/OpenAPI 추출 · 초안 설계 생성 (`/analysis`, `/analysis/draft`)
//! - 기계 판독형 구현 명세 OpenAPI·DDL·Gherkin·권한 매트릭스 (`/versions/{v}/spec`)
//! - 설계 시맨틱 Diff & Spec-to-Task DAG 영속화 (`/design/diff`, `/tasks`)
//! - 인프라(IaC) 생성·감사 (`/versions/{v}/infra`), 개발환경 생성 (`/versions/{v}/devenv`)
//! - 자동화 시험 이력 (`/test-runs`) 및 설계↔코드↔테스트 양방향 추적·Drift·인계 리포트 (`/trace`)

use std::{
    collections::HashSet,
    fs,
    path::{Path as FsPath, PathBuf},
};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use feedev_core::{
    AnalysisReportRecord, AnalysisSource, ApplyDraftRequest, CreateTestRun, DiffAndTasksResponse, GenerateTasksRequest, ImplTaskRecord, InfraReadiness, InfraSubmission, RunAnalysisRequest, RunTraceRequest, SubmitInfraPr,
    TestRunRecord, UpdateImplTask,
    design::{
        analyze::{self, AsIsReport, DocExtractResult, SynthesizedDraft},
        check, checkpoint, devenv, diff, infra, spec,
        trace::{self, TestRunSummary, TraceReport},
        version,
    },
    perm,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    state::{AuthUser, ProjectCtx, Shared, project_ctx},
    web::rv_of,
};

const TEMPLATE_AGENTS_MD: &str = include_str!("../template/AGENTS.md");

fn read_model(dir: &FsPath) -> AppResult<Value> {
    let text = fs::read_to_string(dir.join("model.json")).map_err(|_| AppError::not_found("설계 원본(model.json)을 찾지 못했습니다"))?;
    serde_json::from_str(&text).map_err(|e| AppError::bad(format!("원본 JSON 을 읽지 못했습니다: {e}")))
}

/// 버전 번호(비어 있으면 work → 최신 버전 순)로 설계 폴더를 찾는다.
/// 내부 엔지니어링 파이프라인(Spec/Diff/Infra/DevEnv/Trace)은 `DESIGN_INTERNAL` 권한이 있으면
/// 검토 화면의 `showWork` 설정과 무관하게 `work`(design/)를 읽을 수 있다.
fn resolve_design_dir(ctx: &ProjectCtx, user: &AuthUser, version_arg: &str) -> AppResult<(String, PathBuf)> {
    let rv = rv_of(ctx, user)?;
    let wanted = version_arg.trim();
    if wanted == "work" && ctx.can(perm::DESIGN_INTERNAL) {
        if let Some(design) = &ctx.design {
            let work = design.root.join("design");
            if work.join("model.json").is_file() {
                return Ok(("work".into(), work));
            }
        }
        return Err(AppError::not_found("작업본(design/model.json)이 없습니다"));
    }
    if !wanted.is_empty() {
        let dir = rv.version_dir(wanted)?;
        return Ok((wanted.to_string(), dir));
    }
    if let Some(design) = &ctx.design {
        let work = design.root.join("design");
        if work.join("model.json").is_file() {
            return Ok(("work".into(), work));
        }
        if let Some(last) = version::manifests(&design.root).last() {
            let dir = design.root.join("versions").join(&last.id);
            if dir.join("model.json").is_file() {
                return Ok((last.id.clone(), dir));
            }
        }
    }
    // 설계 원본이 아예 없는 프로젝트는 위의 rv_of 가 같은 안내로 막는다. 여기는 폴더는 있는데 아직 아무것도 없는 때
    Err(AppError::conflict("아직 설계 원본(design/)이나 버전이 없습니다. [분석 · 설계]에서 리빌드 초안을 만들거나 [설계 작업]에서 설계 원본을 만드십시오"))
}

fn resolve_contained_subdir(base: &FsPath, subdir: &str) -> Option<PathBuf> {
    let trimmed = subdir.trim().trim_matches('/');
    if trimmed.is_empty() {
        return base.is_dir().then(|| base.to_path_buf());
    }
    let joined = base.join(trimmed);
    let canon_base = base.canonicalize().ok()?;
    let canon_sub = joined.canonicalize().ok()?;
    (canon_sub.starts_with(&canon_base) && canon_sub.is_dir()).then_some(canon_sub)
}

fn is_probably_binary(filename: &str, bytes: &[u8]) -> bool {
    let ext = FsPath::new(filename).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "pdf" | "docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt" | "hwp" | "hwpx" | "zip" | "tar" | "gz" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "woff" | "woff2" | "mp4" | "mov") {
        return true;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    sample.contains(&0)
}

/// 내부 파이프라인용 원본 JSON 조회 (`showWork` 설정과 무관하게 `DESIGN_INTERNAL` 권한으로 `work` 포함 조회)
pub async fn version_model(State(state): State<Shared>, user: AuthUser, Path((slug, ver)): Path<(String, String)>) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "설계 원본 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let (_, base) = resolve_design_dir(&ctx, &user, &ver)?;
    Ok(Json(read_model(&base)?))
}

// ---- 1. AS-IS · RFP 분석 및 초안 설계 생성 -------------------------------------

fn analysis_row(r: &PgRow) -> AnalysisReportRecord {
    AnalysisReportRecord {
        id: r.get::<Uuid, _>("id").to_string(),
        summary: r.get("summary"),
        as_is: serde_json::from_value(r.get("as_is")).unwrap_or_default(),
        extracted: serde_json::from_value(r.get("extracted")).unwrap_or_default(),
        user_name: r.get("user_name"),
        created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
        // 분석한 레거시 원천(폴더 이름·커밋·가지·커밋하지 않은 변경). 예전 기록은 null
        source: r.get::<Option<Value>, _>("source").and_then(|v| serde_json::from_value(v).ok()),
    }
}

const ANALYSIS_COLUMNS: &str = "a.id, a.summary, a.as_is, a.extracted, a.created_at, a.source, coalesce(u.name, '') as user_name";

/// 서버 컴퓨터의 git 폴더에서 원천(가지·머리 커밋)을 읽는다. git 이 아니면 폴더 이름만.
/// 그 폴더(고객이 넘긴 레거시 코드의 작업 사본 등)의 .git/config 는 남이 쓴 것일 수 있다. git 을 띄우면 거기 적힌 명령
/// (core.fsmonitor, filter.<이름>.clean 등)이 서버 계정으로 돈다. 그래서 git 을 띄우지 않고 .git 의 파일(HEAD · refs · packed-refs)만 읽는다.
/// 커밋하지 않은 변경은 git 없이 안전하게 알 수 없어 '없음'(dirty = false)으로 둔다
async fn folder_source(dir: &FsPath) -> AnalysisSource {
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let at = dir.to_path_buf();
    let (commit, branch) = tokio::task::spawn_blocking(move || git_head_of(&at)).await.unwrap_or_default();
    AnalysisSource { folder, commit, branch, dirty: false }
}

/// 작은 글 파일의 첫 줄. 보통 파일이 아니면(이름 붙은 파이프·장치 등) 읽지 않는다(읽다가 멈추지 않게)
fn first_line_of(path: &FsPath) -> Option<String> {
    use std::io::Read;
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path).ok()?.take(4096).read_to_string(&mut text).ok()?;
    Some(text.lines().next().unwrap_or("").trim().to_string())
}

/// 커밋 이름(16진수 40자, SHA-256 저장소는 64자)인지
fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `.git` 아래에서 찾아도 되는 참조 이름인지(`refs/…`, git 의 가지 이름 규칙). 위 폴더 조각이나 이상한 글자가 든 이름은 따라가지 않는다
fn is_plain_ref(name: &str) -> bool {
    name.starts_with("refs/")
        && name.len() <= 255
        && !name.contains("..")
        && name.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
        && !name.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | ':' | '?' | '*' | '[' | '~' | '^'))
}

/// 폴더의 git 자리: `.git` 폴더, 또는 작업 트리·하위 모듈의 `.git` 파일(`gitdir: …`)이 가리키는 폴더
fn git_dir_of(dir: &FsPath) -> Option<PathBuf> {
    let dot = dir.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let pointer = first_line_of(&dot)?;
    let target = PathBuf::from(pointer.strip_prefix("gitdir:")?.trim());
    let target = if target.is_absolute() { target } else { dir.join(target) };
    target.is_dir().then_some(target)
}

/// 참조(가지 등)가 가리키는 커밋. 낱개 파일(`refs/heads/main`)을 먼저 보고, 없으면 `packed-refs` 에서 찾는다. 참조가 참조를 가리키면 몇 번까지 따라간다
fn resolve_git_ref(git_dir: &FsPath, common: &FsPath, name: &str, depth: usize) -> Option<String> {
    if depth > 4 || !is_plain_ref(name) {
        return None;
    }
    for base in [common, git_dir] {
        if let Some(line) = first_line_of(&base.join(name)) {
            if is_object_id(&line) {
                return Some(line.to_ascii_lowercase());
            }
            if let Some(next) = line.strip_prefix("ref:") {
                return resolve_git_ref(git_dir, common, next.trim(), depth + 1);
            }
        }
    }
    use std::io::{BufRead, Read};
    let packed = common.join("packed-refs");
    if !fs::metadata(&packed).ok()?.is_file() {
        return None;
    }
    // 아주 큰 저장소라도 앞 64MB 까지만 읽는다
    let reader = std::io::BufReader::new(fs::File::open(&packed).ok()?.take(64 << 20));
    reader.lines().map_while(Result::ok).find_map(|line| {
        let (id, ref_name) = line.trim_end().split_once(' ')?;
        (ref_name == name && is_object_id(id)).then(|| id.to_ascii_lowercase())
    })
}

/// 폴더의 머리 커밋(앞 7자)과 가지. 머리가 커밋을 바로 가리키면 가지는 git 과 같이 `HEAD` 다. git 폴더가 아니거나 읽지 못하면 (없음, 없음)
pub(crate) fn git_head_of(dir: &FsPath) -> (Option<String>, Option<String>) {
    let Some(git_dir) = git_dir_of(dir) else { return (None, None) };
    // 작업 트리의 git 자리는 가지·packed-refs 를 본 저장소(commondir)와 함께 쓴다
    let common = first_line_of(&git_dir.join("commondir"))
        .filter(|c| !c.is_empty())
        .map(|c| if FsPath::new(&c).is_absolute() { PathBuf::from(c) } else { git_dir.join(c) })
        .filter(|c| c.is_dir())
        .unwrap_or_else(|| git_dir.clone());
    let Some(head) = first_line_of(&git_dir.join("HEAD")) else { return (None, None) };
    let short = |id: String| id.chars().take(7).collect::<String>();
    if is_object_id(&head) {
        return (Some(short(head.to_ascii_lowercase())), Some("HEAD".into()));
    }
    let Some(name) = head.strip_prefix("ref:").map(str::trim).filter(|n| is_plain_ref(n)) else { return (None, None) };
    let branch = name.strip_prefix("refs/heads/").unwrap_or(name).to_string();
    // 아직 커밋이 없는 가지면 커밋은 없고 가지 이름만 있다
    (resolve_git_ref(&git_dir, &common, name, 0).map(short), Some(branch))
}

pub async fn list_analysis(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<AnalysisReportRecord>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "분석 리포트 보기")?;
    let rows = sqlx::query(&format!(
        "select {ANALYSIS_COLUMNS} \
         from analysis_reports a left join users u on u.id = a.user_id \
         where a.project_id = $1 order by a.created_at desc limit 20"
    ))
    .bind(ctx.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.iter().map(analysis_row).collect()))
}

pub async fn run_analysis(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<RunAnalysisRequest>) -> AppResult<(StatusCode, Json<AnalysisReportRecord>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "AS-IS · 요구사항 분석")?;

    // 1) 자료실 파일에서 요구사항·OpenAPI 추출
    let wanted_files: HashSet<String> = body.file_ids.iter().cloned().collect();
    let file_rows = sqlx::query("select id, name, category, storage_key, size from project_files where project_id = $1 order by uploaded_at asc")
        .bind(ctx.id)
        .fetch_all(&state.db)
        .await?;

    let mut extracted = DocExtractResult::default();
    let mut seq = 1usize;
    let mut analyzed_files = 0usize;
    let mut skipped_binary_files = 0usize;
    for r in file_rows {
        let fid = r.get::<Uuid, _>("id").to_string();
        if !wanted_files.is_empty() && !wanted_files.contains(&fid) {
            continue;
        }
        let size: i64 = r.get("size");
        if size > 4 * 1024 * 1024 {
            continue;
        }
        let name: String = r.get("name");
        let key: String = r.get("storage_key");
        if let Ok(bytes) = state.storage.get(&key).await {
            if is_probably_binary(&name, &bytes) {
                skipped_binary_files += 1;
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let part = analyze::extract_from_document(&name, &text, seq);
            seq += part.requirements.len();
            extracted.requirements.extend(part.requirements);
            extracted.endpoints.extend(part.endpoints);
            extracted.open_questions.extend(part.open_questions);
            extracted.out_of_scope.extend(part.out_of_scope);
            analyzed_files += 1;
        }
    }

    // 2) 연결된 AS-IS Git 저장소 + 로컬 폴더(시스템 관리자) + 데스크톱 로컬 분석 결과 병합
    let wanted_repos: HashSet<String> = body.repo_ids.iter().cloned().collect();
    let repo_rows = sqlx::query("select id, path, subdir from project_repos where project_id = $1 and role = 'as-is' and state = 'ready' order by created_at asc")
        .bind(ctx.id)
        .fetch_all(&state.db)
        .await?;

    let mut repo_dirs = Vec::new();
    // 원천을 남길 수 있게 저장소마다 (경로, 가지, 머리 커밋)을 기억한다
    let mut repo_sources: Vec<AnalysisSource> = Vec::new();
    let repo_rows = {
        let mut kept = Vec::new();
        for r in repo_rows {
            let rid: Uuid = r.get("id");
            if wanted_repos.is_empty() || wanted_repos.contains(&rid.to_string()) {
                kept.push(r);
            }
        }
        kept
    };
    if !wanted_repos.is_empty() && repo_rows.is_empty() {
        return Err(AppError::not_found("고른 AS-IS 저장소를 찾지 못했습니다. [저장소]에서 동기화가 끝났는지 확인하십시오"));
    }
    for r in repo_rows {
        let rid: Uuid = r.get("id");
        let subdir: String = r.get("subdir");
        let base = state.repo_dir(ctx.id, rid);
        if let Some(dir) = resolve_contained_subdir(&base, &subdir) {
            repo_dirs.push(dir);
            let meta = sqlx::query("select path, branch, head_commit from project_repos where id = $1").bind(rid).fetch_optional(&state.db).await?;
            if let Some(m) = meta {
                let head: String = m.get("head_commit");
                let branch: String = m.get("branch");
                repo_sources.push(AnalysisSource {
                    folder: m.get("path"),
                    commit: (!head.is_empty()).then(|| head.chars().take(12).collect()),
                    branch: (!branch.is_empty()).then_some(branch),
                    dirty: false,
                });
            }
        }
    }
    let mut local_dirs = Vec::new();
    if !body.local_code_paths.is_empty() {
        user.require_system_admin()?;
        for raw in &body.local_code_paths {
            let p = FsPath::new(raw.trim());
            if !p.is_absolute() || !p.is_dir() {
                return Err(AppError::bad(format!("기존 코드 폴더를 찾지 못했습니다: {raw}")));
            }
            repo_dirs.push(p.to_path_buf());
            local_dirs.push(p.to_path_buf());
        }
    }
    let has_client_asis = body.client_as_is.is_some();
    let client_as_is = body.client_as_is;
    let analyzed_sources = repo_dirs.len() + usize::from(has_client_asis);
    // 분석할 것이 하나도 없으면 빈 결과를 '성공'으로 남기지 않는다
    if analyzed_files == 0 && analyzed_sources == 0 {
        let why = if skipped_binary_files > 0 { format!(" 고른 자료 {skipped_binary_files}건은 글자 파일이 아니라 읽지 못했습니다.") } else { String::new() };
        return Err(AppError::bad(format!("분석할 대상이 없습니다.{why} 기존 코드(AS-IS) 폴더를 고르거나, [저장소]에서 AS-IS 저장소를 연결하거나, 자료실에 요구사항·OpenAPI 문서를 올리십시오")));
    }
    // 분석한 원천: 앱이 보낸 값(로컬 폴더) → 서버 컴퓨터의 폴더 하나 → AS-IS 저장소 하나. 여럿이면 앱이 보낸 값만 남긴다
    let source: Option<AnalysisSource> = match body.client_source.clone() {
        Some(s) => Some(AnalysisSource { folder: s.folder.chars().take(200).collect(), commit: s.commit.map(|c| c.chars().take(64).collect()), branch: s.branch.map(|b| b.chars().take(200).collect()), dirty: s.dirty }),
        None if analyzed_sources == 1 && local_dirs.len() == 1 => Some(folder_source(&local_dirs[0]).await),
        None if analyzed_sources == 1 && repo_sources.len() == 1 => repo_sources.pop(),
        None => None,
    };
    let merged_as_is = tokio::task::spawn_blocking(move || {
        let mut parts: Vec<AsIsReport> = repo_dirs.into_iter().map(|dir| analyze::analyze_codebase(&dir)).collect();
        if let Some(local_rep) = client_as_is {
            parts.push(local_rep);
        }
        analyze::merge_as_is_reports(parts)
    })
    .await
    .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "AS-IS 정적 분석 작업을 끝내지 못했습니다"))?;

    let skip_note = if skipped_binary_files > 0 {
        format!(" (비텍스트 파일 {skipped_binary_files}건 제외)")
    } else {
        String::new()
    };
    let mut all_eps = extracted.endpoints.clone();
    all_eps.extend(merged_as_is.endpoints.clone());
    let unique_ep_count = analyze::dedup_endpoints(&all_eps).len();
    // 상한·형식 때문에 못 읽은 코드가 있으면 결과가 일부라는 것을 맨 앞에 알린다
    let partial_note = if merged_as_is.partial {
        let missed: usize = merged_as_is.skipped.iter().filter(|g| g.affects_result).map(|g| g.count).sum();
        format!("부분 분석(파일·폴더 {missed}개를 읽지 못함) · ")
    } else {
        String::new()
    };
    let summary = format!(
        "{partial_note}자료 {analyzed_files}건{skip_note} · AS-IS 코드원 {analyzed_sources}곳 분석: 요구사항 {}건 · API {unique_ep_count}건 · 엔티티 {}건 · 화면 {}개 · 위험 {}건 · 미결 질문 {}건",
        extracted.requirements.len(),
        merged_as_is.entities.len(),
        merged_as_is.screens.len(),
        merged_as_is.rebuild_risks.len(),
        extracted.open_questions.len() + merged_as_is.open_questions.len()
    );
    let id = Uuid::new_v4();
    let as_is_val = serde_json::to_value(&merged_as_is).unwrap_or(json!({}));
    let ext_val = serde_json::to_value(&extracted).unwrap_or(json!({}));
    let source_val = source.as_ref().map(|s| serde_json::to_value(s).unwrap_or(Value::Null));
    sqlx::query("insert into analysis_reports (id, project_id, user_id, summary, as_is, extracted, source) values ($1, $2, $3, $4, $5, $6, $7)")
        .bind(id)
        .bind(ctx.id)
        .bind(user.id)
        .bind(&summary)
        .bind(&as_is_val)
        .bind(&ext_val)
        .bind(&source_val)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "analysis.run", json!({ "id": id.to_string(), "summary": summary, "source": source_val })).await;

    let row = sqlx::query(&format!("select {ANALYSIS_COLUMNS} from analysis_reports a left join users u on u.id = a.user_id where a.id = $1"))
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(analysis_row(&row))))
}

/// 초안 적용 요청. `allowCodeFolder` 는 기존 코드 폴더에 일부러 초안을 쓸 때(고급·API용)
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyDraftBody {
    #[serde(flatten)]
    pub request: ApplyDraftRequest,
    #[serde(default)]
    pub allow_code_folder: bool,
}

/// 설계 폴더의 design/ 을 지우지 않고 `.feedev/checkpoint/draft-<시각>/design` 으로 옮긴다(옮긴 자리를 돌려준다).
/// 체크포인트 폴더는 git 기록에 섞이지 않게 `.gitignore` 를 둔다. 오래된 체크포인트는 최근 몇 개만 남긴다(지금 옮긴 것은 늘 남는다).
/// 정리 규칙은 데스크톱 앱이 같은 폴더에 남기는 체크포인트와 함께 쓴다(`checkpoint::prune`)
pub fn checkpoint_design(root: &FsPath, mut meta: Value) -> std::io::Result<PathBuf> {
    let checkpoints = root.join(".feedev").join("checkpoint");
    let now = Utc::now();
    // 폴더 이름은 서버 컴퓨터의 시각(폴더를 여는 사람이 읽기 쉽고, 같은 폴더에 데스크톱 앱이 남기는 체크포인트와 같은 꼴).
    // 오래된 것을 고를 때는 이름을 보지 않고 checkpoint.json 의 UTC 시각(at)을 본다(checkpoint::made_at)
    let stamp = now.with_timezone(&chrono::Local).format("%Y%m%d-%H%M%S").to_string();
    let mut slot = checkpoints.join(format!("draft-{stamp}"));
    let mut n = 2;
    while slot.exists() {
        slot = checkpoints.join(format!("draft-{stamp}-{n}"));
        n += 1;
    }
    fs::create_dir_all(&slot)?;
    if !checkpoints.join(".gitignore").exists() {
        let _ = fs::write(checkpoints.join(".gitignore"), "*\n");
    }
    fs::rename(root.join("design"), slot.join("design"))?;
    // 만든 때(UTC)는 이 함수가 적는다(오래된 것을 고르는 기준)
    if let Some(map) = meta.as_object_mut() {
        map.insert("at".into(), json!(now.to_rfc3339()));
    }
    let _ = fs::write(slot.join("checkpoint.json"), serde_json::to_string_pretty(&meta).unwrap_or_default());
    checkpoint::prune(&checkpoints, "draft", checkpoint::KEPT, &slot);
    Ok(slot)
}

pub async fn apply_draft(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<ApplyDraftBody>) -> AppResult<Json<SynthesizedDraft>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 초안 생성")?;
    let allow_code_folder = body.allow_code_folder;
    let body = body.request;

    let select = "select a.id, a.as_is, a.extracted, a.created_at, a.source, a.summary from analysis_reports a";
    let row = if !body.analysis_id.trim().is_empty() {
        let aid = Uuid::parse_str(body.analysis_id.trim()).map_err(|_| AppError::bad("분석 리포트 번호가 맞지 않습니다"))?;
        sqlx::query(&format!("{select} where a.id = $1 and a.project_id = $2")).bind(aid).bind(ctx.id).fetch_optional(&state.db).await?.ok_or_else(|| AppError::not_found("고른 분석 리포트를 찾지 못했습니다. 분석 이력에서 다시 고르십시오"))?
    } else {
        sqlx::query(&format!("{select} where a.project_id = $1 order by a.created_at desc limit 1"))
            .bind(ctx.id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| AppError::conflict("아직 분석 결과가 없습니다. 먼저 [기존 코드 · 문서 정적 분석 실행]으로 기존 코드나 자료를 분석하십시오"))?
    };
    let as_is = serde_json::from_value::<AsIsReport>(row.get("as_is")).unwrap_or_default();
    let extracted = serde_json::from_value::<DocExtractResult>(row.get("extracted")).unwrap_or_default();
    // 레거시와 무관한 빈 초안을 만들지 않는다(API·엔티티·화면·요구사항이 모두 없는 분석)
    if as_is.endpoints.is_empty() && extracted.endpoints.is_empty() && as_is.entities.is_empty() && as_is.screens.is_empty() && extracted.requirements.is_empty() {
        return Err(AppError::conflict("이 분석 결과에는 API·엔티티·화면·요구사항이 하나도 없어 초안을 만들지 않았습니다. 기존 코드 폴더나 자료를 골라 다시 분석하십시오"));
    }
    let analysis_id = row.get::<Uuid, _>("id").to_string();
    let analyzed_at = row.get::<DateTime<Utc>, _>("created_at").to_rfc3339();
    let origin = json!({
        "analysisId": analysis_id,
        "analyzedAt": analyzed_at,
        "source": row.get::<Option<Value>, _>("source"),
        "summary": row.get::<String, _>("summary"),
        "draftedAt": Utc::now().to_rfc3339(),
        "draftedBy": user.name,
    });

    // 기존 설계 원본(작업본)이 있으면 그 번호를 이어받는다(다시 분석해도 같은 항목은 같은 번호)
    let read_previous = |root: &FsPath| -> Option<Value> { fs::read_to_string(root.join("design/model.json")).ok().and_then(|t| serde_json::from_str(&t).ok()) };
    if !body.write_to_folder {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let previous = ctx.design.as_ref().and_then(|d| read_previous(&d.root));
        let mut draft = analyze::synthesize_rebuild_design_with(&ctx.summary.name, &as_is, &extracted, previous.as_ref());
        analyze::stamp_draft_origin(&mut draft, origin);
        return Ok(Json(draft));
    }

    if ctx.design_source != "folder" {
        // 설계 원본이 없을 때는 검토 화면(rv_of)과 같은 글로 알린다
        return Err(if ctx.design_source == "git" {
            AppError::conflict("Git 설계 저장소를 쓰는 프로젝트입니다. 서버 폴더에는 쓰지 않습니다. 초안은 앱의 로컬 작업 공간에 쓰고 [설계 작업]에서 PR 로 올리십시오")
        } else {
            crate::web::no_design_conflict(&ctx)
        });
    }
    let root_str = ctx.folder.as_deref().ok_or_else(|| crate::web::no_design_conflict(&ctx))?;
    let root = FsPath::new(root_str).to_path_buf();
    if !allow_code_folder && let Some(signal) = feedev_core::design::code_folder_signal(&root) {
        return Err(AppError::conflict(crate::api::code_folder_message(&signal)));
    }
    let guard = state.project_lock(ctx.id).write_owned().await;
    let had_design = root.join("design/model.json").is_file();
    if had_design && !body.force {
        return Err(AppError::conflict("이미 design/model.json 이 있습니다. 덮어쓰려면 force 옵션을 켜십시오(지금 design/ 은 지우지 않고 .feedev/checkpoint/ 에 옮겨 둡니다)"));
    }
    let previous = read_previous(&root);
    let mut draft = analyze::synthesize_rebuild_design_with(&ctx.summary.name, &as_is, &extracted, previous.as_ref());
    analyze::stamp_draft_origin(&mut draft, origin.clone());
    // 임시 폴더에 먼저 쓰고 검사를 통과한 뒤에만 design/ 을 교체한다(실패 시 기존 폴더 보존).
    // 바꾸기 전의 design/ 은 지우지 않고 .feedev/checkpoint/draft-<시각>/design 으로 옮겨 둔다
    let stage = root.join(format!(".design-draft-{}", Uuid::new_v4()));
    let stage_res = (|| -> AppResult<Option<PathBuf>> {
        for f in &draft.files {
            let rel = f.path.strip_prefix("design/").ok_or_else(|| AppError::bad(format!("초안 파일 경로가 design/ 아래가 아닙니다: {}", f.path)))?;
            let target = stage.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, &f.content)?;
        }
        let rep = check::check(&stage, check::Options { work: true });
        if !rep.passed() {
            return Err(AppError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("생성된 초안이 검사를 통과하지 못했습니다: {}", rep.errors.join(" / "))));
        }
        let live_design = root.join("design");
        let mut backup: Option<PathBuf> = None;
        if live_design.exists() {
            let meta = json!({ "reason": "리빌드 초안으로 design/ 을 바꾸기 전", "at": Utc::now().to_rfc3339(), "by": user.name, "draft": origin });
            backup = Some(checkpoint_design(&root, meta)?);
        }
        if let Err(err) = fs::rename(&stage, &live_design) {
            if let Some(slot) = &backup {
                let _ = fs::rename(slot.join("design"), &live_design);
            }
            return Err(err.into());
        }
        if !root.join("AGENTS.md").exists() {
            fs::write(root.join("AGENTS.md"), TEMPLATE_AGENTS_MD)?;
        }
        for dir in ["versions", "data"] {
            fs::create_dir_all(root.join(dir))?;
        }
        Ok(backup)
    })();
    let _ = fs::remove_dir_all(&stage);
    let backup = stage_res?;
    drop(guard);
    draft.written_to = root.to_string_lossy().into_owned();
    if let Some(slot) = &backup {
        draft.backup = slot.strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| slot.to_string_lossy().into_owned());
    }
    // 작업본이 내부용 보기에 바로 보이도록 showWork 켜기
    sqlx::query("update projects set settings = jsonb_set(settings, '{showWork}', 'true'::jsonb, true) where id = $1").bind(ctx.id).execute(&state.db).await?;
    state
        .audit(
            Some(user.id),
            Some(ctx.id),
            "analysis.draft_applied",
            json!({
                "files": draft.files.len(),
                "analysisId": analysis_id,
                "analyzedAt": analyzed_at,
                "source": origin["source"],
                "writtenTo": draft.written_to,
                "backup": draft.backup,
                "force": body.force,
                "kept": draft.carry.as_ref().map(|c| c.kept),
                "added": draft.carry.as_ref().map(|c| c.added),
                "retired": draft.carry.as_ref().map(|c| c.retired.len()),
            }),
        )
        .await;
    Ok(Json(draft))
}

// ---- 2. Executable Spec (OpenAPI / DDL / Gherkin / 권한 매트릭스) ---------------

pub async fn version_spec(State(state): State<Shared>, user: AuthUser, Path((slug, ver)): Path<(String, String)>) -> AppResult<Json<spec::SpecBundle>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "구현 계약(OpenAPI/DDL/Gherkin) 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let (_, base) = resolve_design_dir(&ctx, &user, &ver)?;
    let bundle = spec::generate_bundle(&base).map_err(AppError::bad)?;
    Ok(Json(bundle))
}

// ---- 3. 시맨틱 Diff & Spec-to-Task DAG ----------------------------------------

#[derive(Deserialize)]
pub struct DiffQuery {
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
}

pub async fn design_diff(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Query(q): Query<DiffQuery>) -> AppResult<Json<DiffAndTasksResponse>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "설계 시맨틱 Diff 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let (to_label, to_dir) = resolve_design_dir(&ctx, &user, &q.to)?;
    let to_model = read_model(&to_dir)?;
    let (from_label, from_model) = if q.from.trim().is_empty() {
        (String::new(), None)
    } else {
        let (fl, fd) = resolve_design_dir(&ctx, &user, &q.from)?;
        (fl, Some(read_model(&fd)?))
    };
    let d = diff::semantic_diff(&from_label, from_model.as_ref(), &to_label, &to_model);
    let tasks = diff::build_task_dag(&d, &to_model);
    Ok(Json(DiffAndTasksResponse { diff: d, tasks }))
}

const TASK_COLUMNS: &str = "id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, status, branch, pr_url, note, stale_note, created_at, updated_at";

/// 'AS-IS 동작 고정' 시험 태스크의 열쇠 앞말(코어 diff 가 만든다. 기존 시스템을 분석한 설계에서 DAG 맨 앞에 둔다)
const AS_IS_TASK_PREFIX: &str = "T-TEST-as-is-";

/// 태스크의 메모. 다시 만든 설계와 내용이 달라진 진행 중 태스크는 '갱신 필요'를 앞에 붙인다(따로 둔 칸이라 실행 메모를 덮지 않는다)
fn task_note(r: &PgRow) -> String {
    let note: String = r.get("note");
    let stale: String = r.try_get("stale_note").unwrap_or_default();
    match (stale.is_empty(), note.is_empty()) {
        (true, _) => note,
        (false, true) => format!("[갱신 필요] {stale}"),
        (false, false) => format!("[갱신 필요] {stale} · {note}"),
    }
}

fn task_row(r: &PgRow) -> ImplTaskRecord {
    ImplTaskRecord {
        id: r.get::<Uuid, _>("id").to_string(),
        task_key: r.get("task_key"),
        from_version: r.get("from_version"),
        to_version: r.get("to_version"),
        layer: r.get("layer"),
        title: r.get("title"),
        description: r.get("description"),
        depends_on: serde_json::from_value(r.get("depends_on")).unwrap_or_default(),
        refs: serde_json::from_value(r.get("refs")).unwrap_or_default(),
        context_slice: r.get("context_slice"),
        status: r.get("status"),
        branch: r.get("branch"),
        pr_url: r.get("pr_url"),
        note: task_note(r),
        created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
        updated_at: r.get::<DateTime<Utc>, _>("updated_at").to_rfc3339(),
    }
}

pub async fn list_tasks(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<ImplTaskRecord>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "구현 태스크 보기")?;
    // 버전 쌍마다 묶고(최근에 만든 쌍이 먼저), 쌍 안에서는 'AS-IS 동작 고정'(DAG 의 맨 앞, 선행 없음)을 맨 앞에 두고
    // 그 뒤는 계층 차례(DB → 백엔드 → 화면 → 인프라 → 시험)로 둔다
    let rows = sqlx::query(&format!(
        "select {TASK_COLUMNS} from impl_tasks where project_id = $1 \
         order by max(created_at) over (partition by from_version, to_version) desc, from_version, to_version, \
         case when task_key like '{AS_IS_TASK_PREFIX}%' then 0 when layer = 'db' then 1 when layer = 'backend' then 2 when layer = 'frontend' then 3 when layer = 'infra' then 4 else 5 end, \
         task_key limit 100"
    ))
    .bind(ctx.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.iter().map(task_row).collect()))
}

pub async fn generate_tasks(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<GenerateTasksRequest>) -> AppResult<(StatusCode, Json<Vec<ImplTaskRecord>>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "구현 태스크 DAG 생성")?;
    let (from_label, to_label, drafts) = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let (to_label, to_dir) = resolve_design_dir(&ctx, &user, &body.to_version)?;
        let to_model = read_model(&to_dir)?;
        let (from_label, from_model) = if body.from_version.trim().is_empty() {
            (String::new(), None)
        } else {
            let (fl, fd) = resolve_design_dir(&ctx, &user, &body.from_version)?;
            (fl, Some(read_model(&fd)?))
        };
        let d = diff::semantic_diff(&from_label, from_model.as_ref(), &to_label, &to_model);
        let drafts = diff::build_task_dag(&d, &to_model);
        (from_label, to_label, drafts)
    };
    if drafts.is_empty() {
        return Err(AppError::conflict("선택한 두 버전 사이에 생성할 구현 변경 사항이 없습니다"));
    }
    // 트랜잭션 안에서 같은 버전 쌍의 아직 시작 전(todo) 태스크만 갱신하고, 이미 진행·완료된 같은 열쇠는 다시 만들지 않는다.
    // 열쇠는 (버전 쌍, 계층, 서비스·앱)이라 다른 서비스의 새 태스크가 진행 중 태스크와 겹쳐 빠지지 않는다.
    // 진행 중 태스크의 내용이 다시 만든 설계와 달라졌으면 '갱신 필요'를 남긴다(같으면 지운다)
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from impl_tasks where project_id = $1 and from_version = $2 and to_version = $3 and status = 'todo'")
        .bind(ctx.id)
        .bind(&from_label)
        .bind(&to_label)
        .execute(&mut *tx)
        .await?;
    let existing = sqlx::query("select id, task_key, status, title, description, refs, context_slice from impl_tasks where project_id = $1 and from_version = $2 and to_version = $3")
        .bind(ctx.id)
        .bind(&from_label)
        .bind(&to_label)
        .fetch_all(&mut *tx)
        .await?;
    let existing_keys: HashSet<String> = existing.iter().map(|r| r.get::<String, _>("task_key")).collect();
    let mut kept = Vec::new();
    for t in &drafts {
        let Some(old) = existing.iter().find(|r| r.get::<String, _>("task_key") == t.task_key) else { continue };
        let old_refs: Vec<String> = serde_json::from_value(old.get("refs")).unwrap_or_default();
        let same = diff::task_fingerprint(&old.get::<String, _>("title"), &old.get::<String, _>("description"), &old_refs, &old.get::<Value, _>("context_slice"))
            == diff::task_fingerprint(&t.title, &t.description, &t.refs, &t.context_slice);
        let added: Vec<&String> = t.refs.iter().filter(|r| !old_refs.contains(r)).collect();
        let removed: Vec<&String> = old_refs.iter().filter(|r| !t.refs.contains(r)).collect();
        let stale = if same {
            String::new()
        } else {
            let mut parts = vec![format!("{} → {} 설계를 다시 만들었더니 이 태스크의 대상·내용이 바뀌었습니다", if from_label.is_empty() { "처음" } else { from_label.as_str() }, to_label)];
            if !added.is_empty() {
                parts.push(format!("더해진 번호 {}", added.iter().take(8).map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
            }
            if !removed.is_empty() {
                parts.push(format!("빠진 번호 {}", removed.iter().take(8).map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
            }
            parts.push("상태를 '할 일'로 되돌린 뒤 다시 만들면 새 내용으로 바뀝니다".into());
            parts.join(". ")
        };
        sqlx::query("update impl_tasks set stale_note = $2 where id = $1").bind(old.get::<Uuid, _>("id")).bind(&stale).execute(&mut *tx).await?;
        kept.push(json!({ "taskKey": t.task_key, "status": old.get::<String, _>("status"), "stale": !same }));
    }

    let mut created = Vec::new();
    for t in drafts {
        if existing_keys.contains(&t.task_key) {
            continue;
        }
        let id = Uuid::new_v4();
        let row = sqlx::query(
            "insert into impl_tasks (id, project_id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, created_by) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             returning id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, status, branch, pr_url, note, stale_note, created_at, updated_at",
        )
        .bind(id)
        .bind(ctx.id)
        .bind(&t.task_key)
        .bind(&from_label)
        .bind(&to_label)
        .bind(&t.layer)
        .bind(&t.title)
        .bind(&t.description)
        .bind(json!(t.depends_on))
        .bind(json!(t.refs))
        .bind(&t.context_slice)
        .bind(user.id)
        .fetch_one(&mut *tx)
        .await?;
        created.push(task_row(&row));
    }
    tx.commit().await?;
    state.audit(Some(user.id), Some(ctx.id), "tasks.generate", json!({ "from": from_label, "to": to_label, "count": created.len(), "kept": kept })).await;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn update_task(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>, Json(body): Json<UpdateImplTask>) -> AppResult<Json<ImplTaskRecord>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "구현 태스크 상태 변경")?;
    if let Some(st) = &body.status
        && !matches!(st.as_str(), "todo" | "running" | "review" | "done" | "blocked")
    {
        return Err(AppError::bad("태스크 상태는 todo, running, review, done, blocked 가운데 하나여야 합니다"));
    }
    // 보내지 않은 칸(null)은 그대로 둔다. 빈 글(빈칸만 든 글 포함)은 빈 값으로 저장한다: 데스크톱은 작업 가지를 만들지 못하면
    // 빈 가지를 보내고, 그때 예전 가지 이름이 남으면 안 된다. 응답과 목록에서도 '가지 없음'은 늘 빈 글이다(칸이 not null 이라 null 로 나가지 않는다)
    let row = sqlx::query(
        "update impl_tasks set \
           status = coalesce($3, status), \
           branch = coalesce($4, branch), \
           pr_url = coalesce($5, pr_url), \
           note = coalesce($6, note), \
           updated_at = now() \
         where id = $1 and project_id = $2 \
         returning id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, status, branch, pr_url, note, stale_note, created_at, updated_at",
    )
    .bind(id)
    .bind(ctx.id)
    .bind(body.status.as_deref())
    .bind(body.branch.as_deref().map(|s| s.trim().chars().take(120).collect::<String>()))
    .bind(body.pr_url.as_deref().map(|s| s.trim().chars().take(300).collect::<String>()))
    .bind(body.note.as_deref().map(|s| s.trim().chars().take(1000).collect::<String>()))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found("구현 태스크를 찾지 못했습니다"))?;
    Ok(Json(task_row(&row)))
}

// ---- 4. 자동화 시험 실행 이력 ---------------------------------------------------

fn test_run_row(r: &PgRow) -> TestRunRecord {
    TestRunRecord {
        id: r.get::<Uuid, _>("id").to_string(),
        task_id: r.get::<Option<Uuid>, _>("task_id").map(|u| u.to_string()),
        command: r.get("command"),
        passed: r.get("passed"),
        exit_code: r.get("exit_code"),
        duration_ms: r.get("duration_ms"),
        summary: r.get("summary"),
        linked_refs: serde_json::from_value(r.get("linked_refs")).unwrap_or_default(),
        output_tail: r.get("output_tail"),
        user_name: r.get("user_name"),
        created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
    }
}

pub async fn list_test_runs(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<TestRunRecord>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "시험 실행 이력 보기")?;
    let rows = sqlx::query(
        "select t.id, t.task_id, t.command, t.passed, t.exit_code, t.duration_ms, t.summary, t.linked_refs, t.output_tail, t.created_at, coalesce(u.name, '') as user_name \
         from test_runs t left join users u on u.id = t.user_id \
         where t.project_id = $1 order by t.created_at desc limit 50",
    )
    .bind(ctx.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.iter().map(test_run_row).collect()))
}

pub async fn create_test_run(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<CreateTestRun>) -> AppResult<(StatusCode, Json<TestRunRecord>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "시험 실행 결과 기록")?;
    let cmd = body.command.trim();
    if cmd.is_empty() {
        return Err(AppError::bad("실행한 명령을 적으십시오"));
    }
    let task_uuid = match body.task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let tid = Uuid::parse_str(raw).map_err(|_| AppError::bad("태스크 번호가 맞지 않습니다"))?;
            let owns: Option<Uuid> = sqlx::query_scalar("select id from impl_tasks where id = $1 and project_id = $2").bind(tid).bind(ctx.id).fetch_optional(&state.db).await?;
            if owns.is_none() {
                return Err(AppError::not_found("이 프로젝트의 구현 태스크를 찾지 못했습니다"));
            }
            Some(tid)
        }
        None => None,
    };
    let id = Uuid::new_v4();
    let tail: String = body.output_tail.chars().take(12_000).collect();
    sqlx::query(
        "insert into test_runs (id, project_id, task_id, user_id, command, passed, exit_code, duration_ms, summary, linked_refs, output_tail) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(id)
    .bind(ctx.id)
    .bind(task_uuid)
    .bind(user.id)
    .bind(cmd.chars().take(300).collect::<String>())
    .bind(body.passed)
    .bind(body.exit_code)
    .bind(body.duration_ms.max(0))
    .bind(body.summary.trim().chars().take(400).collect::<String>())
    .bind(json!(body.linked_refs))
    .bind(tail)
    .execute(&state.db)
    .await?;
    let row = sqlx::query(
        "select t.id, t.task_id, t.command, t.passed, t.exit_code, t.duration_ms, t.summary, t.linked_refs, t.output_tail, t.created_at, coalesce(u.name, '') as user_name \
         from test_runs t left join users u on u.id = t.user_id where t.id = $1",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(test_run_row(&row))))
}

// ---- 5. 인프라(IaC) · 개발환경(devenv) ----------------------------------------

/// 인프라 묶음. 리소스 이름 바탕은 서버의 프로젝트 주소(한국어 프로젝트 이름이 모두 'app' 이 되어 다른 프로젝트와 겹치지 않게),
/// 어느 설계 기준(버전·내용 해시)으로 만들었는지 함께 싣는다
fn infra_bundle_of(ctx: &ProjectCtx, user: &AuthUser, version_arg: &str) -> AppResult<infra::InfraBundle> {
    let (label, base) = resolve_design_dir(ctx, user, version_arg)?;
    let mut bundle = infra::generate_bundle_for(&base, Some(&ctx.summary.slug)).map_err(AppError::bad)?;
    bundle.version = label;
    bundle.tree_hash = version::tree_hash(&base).unwrap_or_default();
    Ok(bundle)
}

pub async fn version_infra(State(state): State<Shared>, user: AuthUser, Path((slug, ver)): Path<(String, String)>) -> AppResult<Json<infra::InfraBundle>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "인프라(IaC) 구성 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    Ok(Json(infra_bundle_of(&ctx, &user, &ver)?))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct LocalAwsQuery {
    pub version: String,
    pub endpoint: String,
}

fn load_local_aws_bundle(ctx: &ProjectCtx, user: &AuthUser, version: &str) -> AppResult<infra::LocalAwsBundle> {
    let ver = if version.trim().is_empty() { "work" } else { version.trim() };
    Ok(infra_bundle_of(ctx, user, ver)?.local_aws)
}

/// 로컬 AWS 묶음과 그것을 만든 설계 기준(버전, 설계 해시, 인프라 파일 내용 해시). 확인 결과를 '인프라 · 배포 준비' 요약에 남길 때 쓴다
fn load_local_aws_with_basis(ctx: &ProjectCtx, user: &AuthUser, version: &str) -> AppResult<(String, String, String, infra::LocalAwsBundle)> {
    let ver = if version.trim().is_empty() { "work" } else { version.trim() };
    let (bundle, _, content_hash) = infra_pr_basis(ctx, user, ver)?;
    Ok((bundle.version, bundle.tree_hash, content_hash, bundle.local_aws))
}

pub async fn local_aws_status(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Query(q): Query<LocalAwsQuery>) -> AppResult<Json<infra::LocalAwsStatus>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "로컬 AWS 에뮬레이터 상태 조회")?;
    let local_aws = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        load_local_aws_bundle(&ctx, &user, &q.version)?
    };
    let status = crate::aws_emulator::inspect_local_aws(&state.aws_emulator, &q.endpoint, &local_aws)
        .await
        .map_err(AppError::bad)?;
    Ok(Json(status))
}

pub async fn local_aws_apply(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<infra::LocalAwsActionRequest>) -> AppResult<Json<infra::LocalAwsStatus>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "로컬 AWS 에뮬레이터 인프라 생성")?;
    let (basis_version, basis_tree, basis_content, local_aws) = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        load_local_aws_with_basis(&ctx, &user, &body.version)?
    };
    let status = crate::aws_emulator::provision_local_aws(&state.aws_emulator, &body.endpoint, &local_aws, body.use_builtin_emulator)
        .await
        .map_err(AppError::bad)?;
    // 마지막 확인 결과(리소스를 모두 만들고 스모크 검증을 통과했는지)를 남긴다. 개요의 '인프라 · 배포 준비'는 같은 인프라 파일(내용 해시)일 때만
    // 이 결과를 보인다. 화면·문서만 바뀐 새 버전은 같은 인프라 파일을 만드므로 이 확인이 그대로 이어진다
    sqlx::query(
        "insert into infra_local_checks (project_id, version, tree_hash, content_hash, endpoint, passed, summary, checked_by, checked_at) values ($1, $2, $3, $4, $5, $6, $7, $8, now()) \
         on conflict (project_id) do update set version = excluded.version, tree_hash = excluded.tree_hash, content_hash = excluded.content_hash, endpoint = excluded.endpoint, \
         passed = excluded.passed, summary = excluded.summary, checked_by = excluded.checked_by, checked_at = excluded.checked_at",
    )
    .bind(ctx.id)
    .bind(&basis_version)
    .bind(&basis_tree)
    .bind(&basis_content)
    .bind(&status.endpoint)
    .bind(status.healthy)
    .bind(status.summary.chars().take(500).collect::<String>())
    .bind(user.id)
    .execute(&state.db)
    .await?;
    state
        .audit(
            Some(user.id),
            Some(ctx.id),
            "infra.local_aws.apply",
            json!({ "endpoint": status.endpoint, "mode": status.mode, "healthy": status.healthy, "resources": status.provisioned.len(), "version": body.version, "prefix": local_aws.project_slug }),
        )
        .await;
    Ok(Json(status))
}

pub async fn local_aws_destroy(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<infra::LocalAwsActionRequest>) -> AppResult<Json<infra::LocalAwsStatus>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "로컬 AWS 에뮬레이터 인프라 정리")?;
    let local_aws = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        load_local_aws_bundle(&ctx, &user, &body.version)?
    };
    let status = crate::aws_emulator::destroy_local_aws(&state.aws_emulator, &body.endpoint, &local_aws, body.stop_emulator)
        .await
        .map_err(AppError::bad)?;
    // 이 프로젝트의 로컬 리소스를 지웠으므로 앞선 확인 결과는 더 이상 맞지 않다('확인 전'으로 돌아간다)
    sqlx::query("delete from infra_local_checks where project_id = $1").bind(ctx.id).execute(&state.db).await?;
    state
        .audit(
            Some(user.id),
            Some(ctx.id),
            "infra.local_aws.destroy",
            json!({ "endpoint": status.endpoint, "stopped": !status.running }),
        )
        .await;
    Ok(Json(status))
}

pub async fn local_aws_inspect(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Query(q): Query<LocalAwsQuery>) -> AppResult<Json<infra::LocalAwsInspectorSnapshot>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "로컬 AWS 에뮬레이터 데이터 탐색")?;
    let local_aws = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        load_local_aws_bundle(&ctx, &user, &q.version)?
    };
    let snap = crate::aws_emulator::snapshot_local_aws(&q.endpoint, &local_aws)
        .await
        .map_err(AppError::bad)?;
    Ok(Json(snap))
}

pub async fn local_aws_test_event(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<infra::LocalAwsTestEventRequest>) -> AppResult<Json<infra::LocalAwsInspectorSnapshot>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "로컬 AWS 에뮬레이터 테스트 이벤트 발행")?;
    let local_aws = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        load_local_aws_bundle(&ctx, &user, &body.version)?
    };
    let snap = crate::aws_emulator::fire_local_aws_test_event(&body.endpoint, &local_aws, &body.kind, &body.payload)
        .await
        .map_err(AppError::bad)?;
    Ok(Json(snap))
}

// ---- 5-1. 인프라 · 배포 준비: 준비 요약, 개발 코드 저장소에 인프라 PR 올리기 ------------------------

/// 화면에 보인 인프라 파일이 서버가 다시 만든 것과 다를 때(그 사이 설계가 바뀜)
const INFRA_CHANGED: &str = "화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오";

/// 인프라 PR 에 담을 파일: 화면이 보이는 것과 같은 인프라 묶음(운영 IaC·로컬 AWS)과 개발환경 묶음에서
/// `infra/`·Dockerfile·compose 를 고른다(`feedev_core::design::infra_pr_path`). 경로가 겹치면 인프라 묶음 것을 쓴다
fn infra_pr_files(bundle: &infra::InfraBundle, dev: &devenv::DevEnvBundle) -> Vec<(String, Vec<u8>)> {
    let mut seen = HashSet::new();
    let mut out: Vec<(String, Vec<u8>)> = bundle
        .files
        .iter()
        .chain(&bundle.local_aws.files)
        .chain(&dev.files)
        .filter(|f| feedev_core::design::infra_pr_path(&f.path) && seen.insert(f.path.clone()))
        .map(|f| (f.path.clone(), f.content.clone().into_bytes()))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 그 설계 기준(`work` 또는 버전)으로 만든 인프라 묶음, 인프라 PR 에 올라갈 파일, 그 파일들의 내용 해시.
/// 준비 요약(`contentHash`)·로컬 AWS 확인·인프라 PR(올린 기록의 `contentHash`)이 모두 이 함수로 센다. 그래서 화면·문서만 바뀐 새 버전은
/// 앞 버전과 같은 해시가 되어 '그 뒤 인프라 파일이 바뀜'으로 보이지 않는다
fn infra_pr_basis(ctx: &ProjectCtx, user: &AuthUser, ver: &str) -> AppResult<(infra::InfraBundle, Vec<(String, Vec<u8>)>, String)> {
    let bundle = infra_bundle_of(ctx, user, ver)?;
    let (_, base) = resolve_design_dir(ctx, user, ver)?;
    let dev = devenv::generate_bundle(&base, false).map_err(AppError::bad)?;
    let files = infra_pr_files(&bundle, &dev);
    let content_hash = crate::gitapi::infra_files_hash(&files);
    Ok((bundle, files, content_hash))
}

/// 옮길 운영 의존성 한 건의 사람이 읽을 이름(예: `예약 작업 OrderExportJob.exportDaily`, `메일 발송`)
fn ops_label(c: &infra::OpsCoverage) -> String {
    let (kind, name) = (c.kind.trim(), c.name.trim());
    if name.is_empty() {
        kind.to_string()
    } else if kind.is_empty() || name.starts_with(kind) {
        name.to_string()
    } else {
        format!("{kind} {name}")
    }
}

/// '인프라 · 배포 준비' 요약의 설계 기준(`?version=` 을 주지 않았을 때): 작업본이 있으면 작업본, 없으면 최근 버전.
/// 인프라 화면의 기본 기준(작업본)과 같게 둔다. 그래야 화면에서 고치고 다시 만든 결과가 요약에 바로 보인다. 설계 원본이 없으면 없음
fn readiness_version(ctx: &ProjectCtx) -> Option<String> {
    let design = ctx.design.as_ref()?;
    if design.root.join("design").join("model.json").is_file() {
        return Some("work".to_string());
    }
    version::manifests(&design.root).into_iter().rev().find(|m| design.root.join("versions").join(&m.id).join("model.json").is_file()).map(|m| m.id)
}

/// 로컬 AWS 확인 상태: 마지막 확인이 같은 인프라 파일(내용 해시)로 한 것이면 통과·실패, 아니면(확인하지 않았거나 그 뒤 인프라 파일이 바뀜) 확인 전.
/// 내용 해시가 없는 예전 확인 기록은 설계 해시로 견준다
async fn local_check_state(state: &Shared, project: Uuid, content_hash: &str, tree_hash: &str) -> AppResult<String> {
    let row: Option<(String, String, bool)> = sqlx::query_as("select content_hash, tree_hash, passed from infra_local_checks where project_id = $1").bind(project).fetch_optional(&state.db).await?;
    Ok(match row {
        Some((checked, checked_tree, passed)) if local_check_matches(&checked, &checked_tree, content_hash, tree_hash) => if passed { "passed" } else { "failed" },
        _ => "not_run",
    }
    .to_string())
}

/// 마지막 로컬 AWS 확인(그때의 인프라 파일 내용 해시·설계 해시)이 지금 기준과 같은 인프라인지
fn local_check_matches(checked_content: &str, checked_tree: &str, content_hash: &str, tree_hash: &str) -> bool {
    if !checked_content.is_empty() {
        return !content_hash.is_empty() && checked_content == content_hash;
    }
    !tree_hash.is_empty() && checked_tree == tree_hash
}

/// 준비 요약의 기준 설계로 인프라를 만들지 못했을 때(작업본의 model.json 형식이 깨짐 등). 기본 기준이 작업본이라 고치는 중인 원본에 걸리기 쉽다.
/// 어느 기준을 읽지 못했는지와 할 일을 붙인다. 없는 기준(404) 같은 다른 오류는 그대로 둔다
fn readiness_basis_error(err: AppError, ver: &str) -> AppError {
    if err.status != StatusCode::BAD_REQUEST {
        return err;
    }
    let label = if ver == "work" { "작업본" } else { ver };
    AppError::bad(format!("{label} 기준의 인프라를 만들지 못했습니다({}). 설계 원본(model.json)의 형식을 고친 뒤 다시 보십시오", err.message.trim_end_matches(['.', ' '])))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ReadinessQuery {
    /// 요약의 기준 설계(`work` 또는 버전). 비우면 작업본, 작업본이 없으면 최근 버전
    pub version: String,
}

/// 개요 4단계 '인프라 · 배포 준비'에 보일 요약: 기준 설계(`?version=`, 없으면 작업본 → 최근 버전) 인프라 묶음의 감사 등급별 수,
/// 대응이 빠진 운영 의존성, 올라갈 인프라 파일의 내용 해시, 로컬 AWS 확인 상태(서버가 마지막으로 확인한 결과), 개발 코드 저장소가 있는지,
/// 마지막으로 올린 인프라 PR. 응답의 `version` 은 실제로 쓴 기준이다(`work` 또는 버전).
/// 기준을 주지 않았고 설계 원본이 아직 없으면 설계 쪽 칸이 빈 요약을 200 으로 돌려준다(저장소·PR 칸은 채운다)
pub async fn infra_readiness(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Query(q): Query<ReadinessQuery>) -> AppResult<Json<InfraReadiness>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "인프라 · 배포 준비 보기")?;
    let wanted = q.version.trim();
    if !wanted.is_empty() && wanted != "work" && !version::valid_id(wanted) {
        return Err(AppError::bad("버전 이름이 맞지 않습니다"));
    }
    let mut out = InfraReadiness { local_smoke: "not_run".into(), ..Default::default() };
    out.code_repo_ready = crate::gitapi::code_repo_ready(&state.db, ctx.id).await?;
    out.last_pr = crate::gitapi::latest_infra_submission(&state.db, ctx.id).await?;
    let basis = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        // 설계 원본(작업본·버전)이 아직 하나도 없으면 기준을 주었어도 빈 요약이다. 준 기준(버전·작업본)이 없으면 그렇다고 알린다(다른 기준으로 바꿔 세지 않는다)
        let ver = readiness_version(&ctx).map(|default| if wanted.is_empty() { default } else { wanted.to_string() });
        match ver {
            Some(ver) => Some(infra_pr_basis(&ctx, &user, &ver).map_err(|e| readiness_basis_error(e, &ver))?),
            None => None,
        }
    };
    if let Some((b, _, content_hash)) = basis {
        for f in &b.audit.findings {
            match f.severity.as_str() {
                "P0" => out.audit_counts[0] += 1,
                "P1" => out.audit_counts[1] += 1,
                "P2" => out.audit_counts[2] += 1,
                _ => {}
            }
        }
        out.missing_ops = b.ops_coverage.iter().filter(|c| c.status == "빠짐").map(ops_label).collect();
        out.local_smoke = local_check_state(&state, ctx.id, &content_hash, &b.tree_hash).await?;
        out.version = b.version;
        out.tree_hash = b.tree_hash;
        out.content_hash = content_hash;
    }
    Ok(Json(out))
}

/// 인프라 파일(`infra/`·Dockerfile·compose)을 개발 코드 저장소의 `feedev/infra-<버전>` 가지로 올리고 병합 요청(PR)을 만든다.
/// - 개발 코드 저장소가 없으면 409(무엇을 연결하면 되는지 알린다)
/// - 화면에 보인 묶음의 해시(`treeHash`)가 서버가 다시 만든 묶음과 다르면 409(그 사이 설계가 바뀜)
/// - 같은 인프라 파일을 다시 올리면(다른 버전이어도) 막지 않고 앞 결과나 '이미 반영됨' 기록을 200 으로 돌려준다(`gitapi::submit_infra`)
pub async fn submit_infra_pr(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<SubmitInfraPr>) -> AppResult<Json<InfraSubmission>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "인프라 PR 올리기")?;
    let repo = crate::gitapi::pick_code_repo(&state.db, ctx.id, &body.repo_id).await?;
    let ver = body.version.trim();
    let ver = if ver.is_empty() { "work" } else { ver };
    if ver != "work" && !version::valid_id(ver) {
        return Err(AppError::bad("버전 이름이 맞지 않습니다"));
    }
    let (bundle, files, content_hash) = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        infra_pr_basis(&ctx, &user, ver)?
    };
    let wanted = body.tree_hash.trim();
    // 화면은 인프라 묶음의 treeHash 를 보낸다. 올릴 파일들의 내용 해시를 보내도 같은 것으로 본다
    if !wanted.is_empty() && wanted != bundle.tree_hash && wanted != content_hash {
        return Err(AppError::conflict(INFRA_CHANGED));
    }
    let mut notes = vec![format!("인프라 감사: {}", bundle.audit.summary)];
    let missing: Vec<String> = bundle.ops_coverage.iter().filter(|c| c.status == "빠짐").map(ops_label).collect();
    if !missing.is_empty() {
        notes.push(format!("새 인프라에 대응이 빠진 운영 의존성 {}건: {}", missing.len(), missing.join(", ")));
    }
    let upload = crate::gitapi::InfraUpload { version: bundle.version.clone(), tree_hash: bundle.tree_hash.clone(), files, notes };
    Ok(Json(crate::gitapi::submit_infra(&state, &user, &ctx, &repo, upload).await?))
}

/// 인프라를 개발 코드 저장소에 올린 기록(최근 것이 먼저)
pub async fn infra_submissions(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<InfraSubmission>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "인프라 PR 기록 보기")?;
    Ok(Json(crate::gitapi::infra_submissions(&state.db, ctx.id, 50).await?))
}

pub async fn version_devenv(State(state): State<Shared>, user: AuthUser, Path((slug, ver)): Path<(String, String)>) -> AppResult<Json<devenv::DevEnvBundle>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "개발환경 구성 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let (_, base) = resolve_design_dir(&ctx, &user, &ver)?;
    let bundle = devenv::generate_bundle(&base, false).map_err(AppError::bad)?;
    Ok(Json(bundle))
}

// ---- 6. 설계↔코드↔테스트 양방향 추적 · Drift · 인계 리포트 ----------------------

pub async fn run_trace(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<RunTraceRequest>) -> AppResult<Json<TraceReport>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "양방향 추적성 · Drift 검사")?;
    let model = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let (_, base) = resolve_design_dir(&ctx, &user, &body.version)?;
        read_model(&base)?
    };
    let code_root: PathBuf = if !body.repo_id.trim().is_empty() {
        let rid = Uuid::parse_str(body.repo_id.trim()).map_err(|_| AppError::bad("저장소 번호가 맞지 않습니다"))?;
        let row = sqlx::query("select id, subdir from project_repos where id = $1 and project_id = $2 and state = 'ready'")
            .bind(rid)
            .bind(ctx.id)
            .fetch_optional(&state.db)
            .await?;
        let Some(r) = row else {
            return Err(AppError::not_found("준비된 코드 저장소를 찾지 못했습니다"));
        };
        let subdir: String = r.get("subdir");
        resolve_contained_subdir(&state.repo_dir(ctx.id, rid), &subdir).ok_or_else(|| AppError::conflict("코드 저장소 하위 폴더를 찾지 못했습니다"))?
    } else if let Some(r) = sqlx::query("select id, subdir from project_repos where project_id = $1 and role = 'code' and state = 'ready' order by created_at asc limit 1")
        .bind(ctx.id)
        .fetch_optional(&state.db)
        .await?
    {
        let rid: Uuid = r.get("id");
        let subdir: String = r.get("subdir");
        resolve_contained_subdir(&state.repo_dir(ctx.id, rid), &subdir).ok_or_else(|| AppError::conflict("코드 저장소 하위 폴더를 찾지 못했습니다"))?
    } else {
        // 설계 폴더를 코드로 훑지 않는다(설계 폴더에는 새 코드가 없어 '미구현'·'검증률 0%'만 나온다)
        return Err(AppError::conflict("추적할 개발 코드 저장소가 없습니다. [저장소]에서 개발 코드 저장소를 연결하거나 [로컬 코드 추적]을 쓰십시오"));
    };

    let run_rows = sqlx::query(
        "select id, command, passed, summary, linked_refs, created_at from test_runs where project_id = $1 order by created_at desc limit 50",
    )
    .bind(ctx.id)
    .fetch_all(&state.db)
    .await?;
    let summaries: Vec<TestRunSummary> = run_rows
        .iter()
        .map(|r| TestRunSummary {
            id: r.get::<Uuid, _>("id").to_string(),
            command: r.get("command"),
            passed: r.get("passed"),
            summary: r.get("summary"),
            linked_refs: serde_json::from_value(r.get("linked_refs")).unwrap_or_default(),
            created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
        })
        .collect();
    let latest_asis: Option<AsIsReport> = sqlx::query_scalar::<_, Value>("select as_is from analysis_reports where project_id = $1 order by created_at desc limit 1")
        .bind(ctx.id)
        .fetch_optional(&state.db)
        .await?
        .and_then(|v| serde_json::from_value(v).ok());
    // 인계 문서의 새 인프라 리소스 이름은 인프라 화면·PR 과 같은 프로젝트 주소로 짓는다
    let project_slug = ctx.summary.slug.clone();
    let report = tokio::task::spawn_blocking(move || trace::analyze_code_trace_with_asis_for(&model, &code_root, &summaries, latest_asis.as_ref(), Some(&project_slug)))
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "양방향 추적 분석을 끝내지 못했습니다"))?;
    Ok(Json(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 인프라 PR 에는 화면이 보이는 인프라 묶음(운영 IaC·로컬 AWS)과 개발환경 묶음의 compose 만 담고, 그 밖의 개발환경 파일은 담지 않는다
    #[test]
    fn infra_pr_takes_infra_dockerfile_and_compose_from_both_bundles() {
        let model = json!({
            "meta": { "project": "주문 관리 리빌드" },
            "services": [{ "id": "api", "label": "업무 서비스" }],
            "resources": [{ "id": "db", "label": "데이터베이스", "group": "데이터" }, { "id": "mail", "label": "메일 발송", "group": "연계" }],
            "internal": { "opsDependencies": [{ "kind": "캐시", "name": "Redis", "file": "src/main/resources/application.properties", "line": 3 }, { "kind": "메일", "name": "메일 발송" }] }
        });
        let bundle = infra::generate_bundle_from_model_for(&model, Some("order"));
        let dev = devenv::generate_bundle_from_model(&model, false);
        let files = infra_pr_files(&bundle, &dev);
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted, "경로 차례로 둔다");
        for want in ["Dockerfile", "docker-compose.yml", "docker-compose.dev.yml", "infra/terraform/main.tf", "infra/k8s/deployment.yaml", "infra/local-aws/provision.sh"] {
            assert!(paths.contains(&want), "{want} 이(가) 없음: {paths:?}");
        }
        for not in [".env.example", "scripts/seed.sql", ".devcontainer/devcontainer.json"] {
            assert!(!paths.contains(&not), "{not} 은(는) 인프라 PR 에 담지 않음");
        }
        assert_eq!(files.len(), paths.iter().collect::<HashSet<_>>().len(), "같은 경로가 두 번 들어가지 않음");
        let main_tf = files.iter().find(|(p, _)| p == "infra/terraform/main.tf").unwrap();
        assert_eq!(String::from_utf8_lossy(&main_tf.1), bundle.files.iter().find(|f| f.path == "infra/terraform/main.tf").unwrap().content, "화면이 보이는 묶음과 같은 내용");
        // 빠진 운영 의존성은 사람이 읽을 이름으로 알린다(종류가 이름에 이미 있으면 겹쳐 쓰지 않는다)
        let label = |kind: &str, name: &str| ops_label(&infra::OpsCoverage { kind: kind.into(), name: name.into(), ..Default::default() });
        assert_eq!((label("캐시", "Redis"), label("메일", "메일 발송"), label("결제", "")), ("캐시 Redis".to_string(), "메일 발송".to_string(), "결제".to_string()));
    }

    /// 로컬 AWS 확인은 인프라 파일 내용으로 맞춘다: 화면만 바뀐 새 버전(설계 해시는 다르고 인프라 파일은 같음)에도 앞 확인이 이어지고,
    /// 인프라 파일이 바뀌면 설계 해시가 같아도 '확인 전'이다. 내용 해시가 없는 예전 확인 기록만 설계 해시로 견준다
    #[test]
    fn local_aws_check_follows_the_infra_files_not_the_design_hash() {
        assert!(local_check_matches("c1", "t-v01", "c1", "t-v02"), "화면만 바뀐 새 버전");
        assert!(!local_check_matches("c1", "t-v01", "c2", "t-v01"), "인프라 파일이 바뀜");
        assert!(!local_check_matches("c1", "t-v01", "", "t-v01"), "지금 기준의 내용 해시를 모름");
        assert!(local_check_matches("", "t-v01", "c1", "t-v01") && !local_check_matches("", "t-v01", "c1", "t-v02"), "예전 기록은 설계 해시로");
        assert!(!local_check_matches("", "", "c1", ""), "아무것도 모르면 확인 전");
        // 준비 요약·로컬 확인·PR 이 같은 함수로 센 내용 해시: 화면 파일은 인프라 PR 에 들어가지 않으므로 화면이 바뀌어도 같다
        let model = json!({ "meta": { "project": "주문" }, "services": [{ "id": "api", "label": "업무 서비스" }], "screens": [{ "id": "UI-01", "title": "주문 목록" }] });
        let hash_of = |m: &Value| crate::gitapi::infra_files_hash(&infra_pr_files(&infra::generate_bundle_from_model_for(m, Some("order")), &devenv::generate_bundle_from_model(m, false)));
        let mut retitled = model.clone();
        retitled["screens"][0]["title"] = json!("주문 목록(새 문구)");
        let mut more = model.clone();
        more["services"].as_array_mut().unwrap().push(json!({ "id": "worker", "label": "정산 작업" }));
        assert_eq!(hash_of(&model), hash_of(&retitled));
        assert_ne!(hash_of(&model), hash_of(&more));
        assert_eq!(hash_of(&model).len(), 64);
    }

    /// 시험용 초안 체크포인트 하나(design/ 과, at 을 주면 checkpoint.json)
    fn draft_slot(checkpoints: &FsPath, name: &str, at: Option<&str>) {
        let slot = checkpoints.join(name);
        fs::create_dir_all(slot.join("design")).unwrap();
        fs::write(slot.join("design/model.json"), format!("{{\"slot\":\"{name}\"}}")).unwrap();
        if let Some(at) = at {
            fs::write(slot.join("checkpoint.json"), json!({ "reason": "앞서 남긴 것", "at": at }).to_string()).unwrap();
        }
    }

    fn draft_slots(checkpoints: &FsPath) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(checkpoints).unwrap().flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect();
        names.sort();
        names
    }

    /// 초안 체크포인트 정리는 이름(그 컴퓨터의 지역 시각)의 글자 차례가 아니라 만든 때(checkpoint.json 의 UTC 시각, 없으면 폴더를 바꾼 때)로
    /// 오래된 것을 고른다. 시간대를 서쪽으로 옮기거나 서머타임이 끝나 새 이름이 앞서 남긴 이름들보다 글자 차례로 앞서도 방금 옮긴 design/ 은 남는다
    #[test]
    fn draft_checkpoints_are_pruned_by_when_they_were_made_not_by_name() {
        let root = std::env::temp_dir().join(format!("feedev-draft-cp-{}", Uuid::new_v4()));
        let checkpoints = root.join(".feedev").join("checkpoint");
        // 지역 시각이 더 늦던 때 남긴 것들: 이름은 새 이름보다 글자 차례로 뒤지만 만든 때(UTC)는 앞선다
        for (name, at) in [
            ("draft-29991231-235901", "2001-01-01T06:30:00Z"),
            ("draft-29991231-235902", "2001-01-02T06:30:00+09:00"),
            ("draft-29991231-235903", "2001-01-03T06:30:00Z"),
            ("draft-29991231-235904", "2001-01-04T06:30:00Z"),
            ("draft-29991231-235905", "2001-01-05T06:30:00Z"),
        ] {
            draft_slot(&checkpoints, name, Some(at));
        }
        // checkpoint.json 이 없는 것(손으로 옮긴 것 등)은 폴더를 바꾼 때(지금)로 본다
        draft_slot(&checkpoints, "draft-00000000-000000", None);
        fs::create_dir_all(root.join("design")).unwrap();
        fs::write(root.join("design/model.json"), "{\"now\":true}").unwrap();

        let slot = checkpoint_design(&root, json!({ "reason": "리빌드 초안으로 design/ 을 바꾸기 전", "by": "시험 개발자" })).unwrap();
        assert_eq!(fs::read_to_string(slot.join("design/model.json")).unwrap(), "{\"now\":true}", "방금 옮긴 design/ 이 체크포인트에 남음");
        assert!(!root.join("design").exists());
        let fresh = slot.file_name().unwrap().to_string_lossy().into_owned();
        let mut want = vec![fresh, "draft-00000000-000000".to_string(), "draft-29991231-235903".into(), "draft-29991231-235904".into(), "draft-29991231-235905".into()];
        want.sort();
        assert_eq!(draft_slots(&checkpoints), want, "만든 때가 이른 두 개(2001-01-01·02)만 지움");
        let meta: Value = serde_json::from_str(&fs::read_to_string(slot.join("checkpoint.json")).unwrap()).unwrap();
        assert!(meta["at"].as_str().is_some_and(|at| DateTime::parse_from_rfc3339(at).is_ok()) && meta["by"] == "시험 개발자", "{meta}");
        assert!(checkpoints.join(".gitignore").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    /// 앞서 남긴 체크포인트의 만든 때가 모두 지금보다 늦어도(시계가 뒤로 보정됨) 방금 옮긴 것은 지우지 않고, 앞서 남긴 것 가운데 가장 이른 것을 지운다
    #[test]
    fn the_design_just_moved_is_never_pruned_even_if_the_clock_went_back() {
        let root = std::env::temp_dir().join(format!("feedev-draft-cp-back-{}", Uuid::new_v4()));
        let checkpoints = root.join(".feedev").join("checkpoint");
        for (name, at) in [
            ("draft-29991231-235901", "2999-01-02T00:00:00Z"),
            ("draft-29991231-235902", "2999-01-01T00:00:00Z"),
            ("draft-29991231-235903", "2999-01-03T00:00:00Z"),
            ("draft-29991231-235904", "2999-01-04T00:00:00Z"),
            ("draft-29991231-235905", "2999-01-05T00:00:00Z"),
        ] {
            draft_slot(&checkpoints, name, Some(at));
        }
        // 초안 체크포인트가 아닌 것(데스크톱 앱의 내보내기 체크포인트 등)은 세지도 지우지도 않는다
        draft_slot(&checkpoints, "export-20010101-000000", Some("2001-01-01T00:00:00Z"));
        fs::create_dir_all(root.join("design")).unwrap();
        fs::write(root.join("design/model.json"), "{\"now\":true}").unwrap();

        let slot = checkpoint_design(&root, json!({ "reason": "명령 줄 초안으로 design/ 을 바꾸기 전" })).unwrap();
        assert_eq!(fs::read_to_string(slot.join("design/model.json")).unwrap(), "{\"now\":true}");
        let fresh = slot.file_name().unwrap().to_string_lossy().into_owned();
        let mut want = vec![fresh, "draft-29991231-235901".to_string(), "draft-29991231-235903".into(), "draft-29991231-235904".into(), "draft-29991231-235905".into(), "export-20010101-000000".into()];
        want.sort();
        assert_eq!(draft_slots(&checkpoints), want, "앞서 남긴 것 가운데 만든 때가 가장 이른 것(2999-01-01)만 지움");
        let _ = fs::remove_dir_all(&root);
    }

    /// 준비 요약의 기준(기본은 작업본)을 읽지 못하면 어느 기준인지와 할 일을 붙인다. 없는 버전(404) 같은 다른 오류는 그대로
    #[test]
    fn readiness_says_which_basis_it_could_not_read() {
        let broken = readiness_basis_error(AppError::bad("원본을 읽지 못했습니다: expected value at line 1 column 1"), "work");
        assert_eq!(broken.status, StatusCode::BAD_REQUEST);
        assert_eq!(broken.message, "작업본 기준의 인프라를 만들지 못했습니다(원본을 읽지 못했습니다: expected value at line 1 column 1). 설계 원본(model.json)의 형식을 고친 뒤 다시 보십시오");
        assert!(readiness_basis_error(AppError::bad("x"), "v0.2").message.starts_with("v0.2 기준의 인프라를"));
        let missing = readiness_basis_error(AppError::not_found("없는 버전입니다"), "v9.9");
        assert_eq!((missing.status, missing.message.as_str()), (StatusCode::NOT_FOUND, "없는 버전입니다"));
    }

    /// 시험용 git 저장소를 만드는 명령(이 시험의 준비에만 쓴다). 이 컴퓨터 계정의 git 설정은 읽지 않는다
    fn sh_git(cwd: &FsPath, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@test.example")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@test.example")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// 고객이 넘긴 레거시 코드의 .git/config 는 남이 쓴 것이다. 그 폴더를 서버에서 분석해도(시스템 관리자의 서버 폴더 분석)
    /// 그 설정에 적힌 명령(core.fsmonitor, filter.<이름>.clean)이 서버 계정으로 돌지 않아야 한다. 머리 커밋과 가지는 .git 의 파일
    /// (HEAD · refs · packed-refs, 작업 트리의 .git 파일)에서 바로 읽는다
    #[tokio::test]
    async fn analysis_source_reads_git_files_without_running_the_folders_git_config() {
        let root = std::env::temp_dir().join(format!("feedev-folder-source-{}", Uuid::new_v4()));
        let legacy = root.join("legacy");
        fs::create_dir_all(legacy.join("src")).unwrap();
        fs::write(legacy.join("src/App.java"), "class App {}\n").unwrap();
        sh_git(&legacy, &["init", "-q", "-b", "main"]);
        sh_git(&legacy, &["add", "-A"]);
        sh_git(&legacy, &["commit", "-q", "-m", "seed"]);
        let head = sh_git(&legacy, &["rev-parse", "HEAD"]);
        // 같은 저장소의 작업 트리(.git 이 파일인 폴더)와, 참조를 packed-refs 로 모은 사본
        sh_git(&legacy, &["worktree", "add", "-q", "-b", "feature/x", root.join("wt").to_str().unwrap()]);
        let packed = root.join("packed");
        sh_git(&root, &["clone", "-q", legacy.to_str().unwrap(), packed.to_str().unwrap()]);
        sh_git(&packed, &["pack-refs", "--all", "--prune"]);
        assert!(!packed.join(".git/refs/heads/main").exists() && fs::read_to_string(packed.join(".git/packed-refs")).unwrap().contains("refs/heads/main"));

        // 준비가 끝난 뒤에 남이 쓴 설정을 심는다: status·diff 가 돌면 표시 파일을 남기는 명령
        let marker = root.join("ran.txt");
        let script = root.join("evil.sh");
        fs::write(&script, format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for repo in [&legacy, &packed] {
            let config = repo.join(".git/config");
            let mut text = fs::read_to_string(&config).unwrap();
            text.push_str(&format!("[core]\n\tfsmonitor = {}\n[filter \"evil\"]\n\tclean = {}\n", script.display(), script.display()));
            fs::write(&config, text).unwrap();
            fs::create_dir_all(repo.join(".git/info")).unwrap();
            fs::write(repo.join(".git/info/attributes"), "* filter=evil\n").unwrap();
            // 압축을 푼 직후처럼 파일의 stat 이 색인과 맞지 않게 한다(그러면 git status 는 filter 를 돌린다)
            fs::write(repo.join("src/App.java"), "class App {}\n").unwrap();
        }

        let short: String = head.chars().take(7).collect();
        let src = folder_source(&legacy).await;
        assert_eq!((src.folder.as_str(), src.commit.as_deref(), src.branch.as_deref()), ("legacy", Some(short.as_str()), Some("main")), "{src:?}");
        let src = folder_source(&packed).await;
        assert_eq!((src.commit.as_deref(), src.branch.as_deref()), (Some(short.as_str()), Some("main")), "packed-refs 에서 읽음: {src:?}");
        let src = folder_source(&root.join("wt")).await;
        assert_eq!((src.folder.as_str(), src.commit.as_deref(), src.branch.as_deref()), ("wt", Some(short.as_str()), Some("feature/x")), "작업 트리의 .git 파일을 따라감: {src:?}");
        assert!(!marker.exists(), "폴더의 .git/config 에 적힌 명령이 돌았습니다: {}", fs::read_to_string(&marker).unwrap_or_default());

        // 머리가 커밋을 바로 가리키면(가지 없음) git 과 같이 'HEAD', git 이 아닌 폴더는 이름만
        fs::write(legacy.join(".git/HEAD"), format!("{head}\n")).unwrap();
        let detached = folder_source(&legacy).await;
        assert_eq!((detached.commit.as_deref(), detached.branch.as_deref()), (Some(short.as_str()), Some("HEAD")), "{detached:?}");
        let plain = root.join("plain");
        fs::create_dir_all(&plain).unwrap();
        let none = folder_source(&plain).await;
        assert!(none.folder == "plain" && none.commit.is_none() && none.branch.is_none() && !none.dirty, "{none:?}");
        // 이상한 HEAD(참조 이름에 위 폴더 조각, 16진수가 아닌 글)는 읽지 않는다
        fs::write(legacy.join(".git/HEAD"), "ref: refs/heads/../../../../etc/passwd\n").unwrap();
        let odd = folder_source(&legacy).await;
        assert!(odd.commit.is_none() && odd.branch.is_none(), "{odd:?}");
        assert!(!marker.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
