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
    AnalysisReportRecord, ApplyDraftRequest, CreateTestRun, DiffAndTasksResponse, GenerateTasksRequest, ImplTaskRecord, RunAnalysisRequest, RunTraceRequest, TestRunRecord, UpdateImplTask,
    design::{
        analyze::{self, AsIsReport, DocExtractResult, SynthesizedDraft},
        check, devenv, diff, infra, spec,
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
    Err(AppError::conflict("읽을 수 있는 설계 원본이나 버전이 아직 없습니다"))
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
    }
}

pub async fn list_analysis(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<AnalysisReportRecord>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "분석 리포트 보기")?;
    let rows = sqlx::query(
        "select a.id, a.summary, a.as_is, a.extracted, a.created_at, coalesce(u.name, '') as user_name \
         from analysis_reports a left join users u on u.id = a.user_id \
         where a.project_id = $1 order by a.created_at desc limit 20",
    )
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
    for r in repo_rows {
        let rid: Uuid = r.get("id");
        if !wanted_repos.is_empty() && !wanted_repos.contains(&rid.to_string()) {
            continue;
        }
        let subdir: String = r.get("subdir");
        let base = state.repo_dir(ctx.id, rid);
        if let Some(dir) = resolve_contained_subdir(&base, &subdir) {
            repo_dirs.push(dir);
        }
    }
    if !body.local_code_paths.is_empty() {
        user.require_system_admin()?;
        for raw in &body.local_code_paths {
            let p = FsPath::new(raw.trim());
            if !p.is_absolute() || !p.is_dir() {
                return Err(AppError::bad(format!("기존 코드 폴더를 찾지 못했습니다: {raw}")));
            }
            repo_dirs.push(p.to_path_buf());
        }
    }
    let has_client_asis = body.client_as_is.is_some();
    let client_as_is = body.client_as_is;
    let analyzed_sources = repo_dirs.len() + usize::from(has_client_asis);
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
    let summary = format!(
        "자료 {analyzed_files}건{skip_note} · AS-IS 코드원 {analyzed_sources}곳 분석: 요구사항 {}건 · API {unique_ep_count}건 · 엔티티 {}건 · 화면 {}개 · 위험 {}건 · 미결 질문 {}건",
        extracted.requirements.len(),
        merged_as_is.entities.len(),
        merged_as_is.screens.len(),
        merged_as_is.rebuild_risks.len(),
        extracted.open_questions.len()
    );
    let id = Uuid::new_v4();
    let as_is_val = serde_json::to_value(&merged_as_is).unwrap_or(json!({}));
    let ext_val = serde_json::to_value(&extracted).unwrap_or(json!({}));
    sqlx::query("insert into analysis_reports (id, project_id, user_id, summary, as_is, extracted) values ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(ctx.id)
        .bind(user.id)
        .bind(&summary)
        .bind(&as_is_val)
        .bind(&ext_val)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "analysis.run", json!({ "id": id.to_string(), "summary": summary })).await;

    let row = sqlx::query(
        "select a.id, a.summary, a.as_is, a.extracted, a.created_at, coalesce(u.name, '') as user_name \
         from analysis_reports a left join users u on u.id = a.user_id where a.id = $1",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(analysis_row(&row))))
}

pub async fn apply_draft(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<ApplyDraftRequest>) -> AppResult<Json<SynthesizedDraft>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 초안 생성")?;

    let row = if !body.analysis_id.trim().is_empty() {
        let aid = Uuid::parse_str(body.analysis_id.trim()).map_err(|_| AppError::bad("분석 리포트 번호가 맞지 않습니다"))?;
        sqlx::query("select as_is, extracted from analysis_reports where id = $1 and project_id = $2").bind(aid).bind(ctx.id).fetch_optional(&state.db).await?
    } else {
        sqlx::query("select as_is, extracted from analysis_reports where project_id = $1 order by created_at desc limit 1").bind(ctx.id).fetch_optional(&state.db).await?
    };

    let (as_is, extracted) = match row {
        Some(r) => (
            serde_json::from_value::<AsIsReport>(r.get("as_is")).unwrap_or_default(),
            serde_json::from_value::<DocExtractResult>(r.get("extracted")).unwrap_or_default(),
        ),
        None => (AsIsReport::default(), DocExtractResult::default()),
    };
    let draft = analyze::synthesize_rebuild_design(&ctx.summary.name, &as_is, &extracted);

    if body.write_to_folder {
        if ctx.design_source != "folder" {
            return Err(AppError::conflict("폴더 프로젝트에서만 서버 폴더에 직접 초안을 쓸 수 있습니다. Git 프로젝트는 앱의 로컬 작업 공간에 쓰십시오"));
        }
        let root_str = ctx.folder.as_deref().ok_or_else(|| AppError::conflict("프로젝트에 설계 폴더가 지정되지 않았습니다"))?;
        let root = FsPath::new(root_str);
        let guard = state.project_lock(ctx.id).write_owned().await;
        if root.join("design/model.json").is_file() && !body.force {
            return Err(AppError::conflict("이미 design/model.json 이 있습니다. 덮어쓰려면 force 옵션을 켜십시오"));
        }
        // 임시 폴더에 먼저 쓰고 검사를 통과한 뒤에만 design/ 을 교체한다(실패 시 기존 폴더 보존)
        let stage = root.join(format!(".design-draft-{}", Uuid::new_v4()));
        let stage_res = (|| -> AppResult<()> {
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
            let backup = root.join(format!(".design-prev-{}", Uuid::new_v4()));
            let had_live = live_design.exists();
            if had_live {
                fs::rename(&live_design, &backup)?;
            }
            if let Err(err) = fs::rename(&stage, &live_design) {
                if had_live {
                    let _ = fs::rename(&backup, &live_design);
                }
                return Err(err.into());
            }
            if had_live {
                let _ = fs::remove_dir_all(&backup);
            }
            if !root.join("AGENTS.md").exists() {
                fs::write(root.join("AGENTS.md"), TEMPLATE_AGENTS_MD)?;
            }
            for dir in ["versions", "data"] {
                fs::create_dir_all(root.join(dir))?;
            }
            Ok(())
        })();
        let _ = fs::remove_dir_all(&stage);
        drop(guard);
        stage_res?;
        // 작업본이 내부용 보기에 바로 보이도록 showWork 켜기
        sqlx::query("update projects set settings = jsonb_set(settings, '{showWork}', 'true'::jsonb, true) where id = $1").bind(ctx.id).execute(&state.db).await?;
        state.audit(Some(user.id), Some(ctx.id), "analysis.draft_applied", json!({ "files": draft.files.len() })).await;
    }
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
        note: r.get("note"),
        created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
        updated_at: r.get::<DateTime<Utc>, _>("updated_at").to_rfc3339(),
    }
}

pub async fn list_tasks(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<ImplTaskRecord>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "구현 태스크 보기")?;
    let rows = sqlx::query(
        "select id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, status, branch, pr_url, note, created_at, updated_at \
         from impl_tasks where project_id = $1 order by created_at desc, task_key asc limit 100",
    )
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
    // 트랜잭션 안에서 같은 버전 쌍의 아직 시작 전(todo) 태스크만 갱신하고, 이미 진행·완료된 키는 중복 생성하지 않는다
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from impl_tasks where project_id = $1 and from_version = $2 and to_version = $3 and status = 'todo'")
        .bind(ctx.id)
        .bind(&from_label)
        .bind(&to_label)
        .execute(&mut *tx)
        .await?;
    let existing_keys: HashSet<String> = sqlx::query_scalar("select task_key from impl_tasks where project_id = $1 and from_version = $2 and to_version = $3")
        .bind(ctx.id)
        .bind(&from_label)
        .bind(&to_label)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();

    let mut created = Vec::new();
    for t in drafts {
        if existing_keys.contains(&t.task_key) {
            continue;
        }
        let id = Uuid::new_v4();
        let row = sqlx::query(
            "insert into impl_tasks (id, project_id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, created_by) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             returning id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, status, branch, pr_url, note, created_at, updated_at",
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
    state.audit(Some(user.id), Some(ctx.id), "tasks.generate", json!({ "from": from_label, "to": to_label, "count": created.len() })).await;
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
    let row = sqlx::query(
        "update impl_tasks set \
           status = coalesce($3, status), \
           branch = coalesce($4, branch), \
           pr_url = coalesce($5, pr_url), \
           note = coalesce($6, note), \
           updated_at = now() \
         where id = $1 and project_id = $2 \
         returning id, task_key, from_version, to_version, layer, title, description, depends_on, refs, context_slice, status, branch, pr_url, note, created_at, updated_at",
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

pub async fn version_infra(State(state): State<Shared>, user: AuthUser, Path((slug, ver)): Path<(String, String)>) -> AppResult<Json<infra::InfraBundle>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "인프라(IaC) 구성 보기")?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let (_, base) = resolve_design_dir(&ctx, &user, &ver)?;
    let bundle = infra::generate_bundle(&base).map_err(AppError::bad)?;
    Ok(Json(bundle))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct LocalAwsQuery {
    pub version: String,
    pub endpoint: String,
}

fn load_local_aws_bundle(ctx: &ProjectCtx, user: &AuthUser, version: &str) -> AppResult<infra::LocalAwsBundle> {
    let ver = if version.trim().is_empty() { "work" } else { version.trim() };
    let (_, base) = resolve_design_dir(ctx, user, ver)?;
    let bundle = infra::generate_bundle(&base).map_err(AppError::bad)?;
    Ok(bundle.local_aws)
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
    let local_aws = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        load_local_aws_bundle(&ctx, &user, &body.version)?
    };
    let status = crate::aws_emulator::provision_local_aws(&state.aws_emulator, &body.endpoint, &local_aws, body.use_builtin_emulator)
        .await
        .map_err(AppError::bad)?;
    state
        .audit(
            Some(user.id),
            Some(ctx.id),
            "infra.local_aws.apply",
            json!({ "endpoint": status.endpoint, "mode": status.mode, "healthy": status.healthy, "resources": status.provisioned.len() }),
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
    } else if let Some(folder) = &ctx.folder {
        PathBuf::from(folder)
    } else {
        return Err(AppError::conflict("추적할 코드 저장소가 없습니다. [저장소]에서 개발 코드 저장소를 연결하거나 데스크톱 앱에서 로컬 코드 폴더를 지정하십시오"));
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
    let report = tokio::task::spawn_blocking(move || trace::analyze_code_trace_with_asis(&model, &code_root, &summaries, latest_asis.as_ref()))
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "양방향 추적 분석을 끝내지 못했습니다"))?;
    Ok(Json(report))
}
