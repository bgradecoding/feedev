//! 에이전트 실행 이력과 교차 모델 독립 리뷰 감사 기록.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use feedev_core::{AgentRun, CreateAgentRun, CreateDesignReview, DesignReviewRecord, FinishAgentRun, perm};
use serde_json::{Value, json};
use sqlx::{Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    state::{AuthUser, Shared, project_ctx},
};

const RUN_KINDS: &[&str] = &["feedback", "instruction", "fix", "review-fix"];
const RUN_STATUSES: &[&str] = &["succeeded", "failed", "stopped"];
const REVIEWER_KINDS: &[&str] = &["llm", "agent"];

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

fn run_of(r: &PgRow) -> AgentRun {
    let changed_files: Vec<String> = serde_json::from_value(r.get::<Value, _>("changed_files")).unwrap_or_default();
    AgentRun {
        id: r.get::<Uuid, _>("id").to_string(),
        kind: r.get("kind"),
        session_id: r.get("session_id"),
        agent_id: r.get("agent_id"),
        model: r.get("model"),
        agent_session_id: r.get("agent_session_id"),
        branch: r.get("branch"),
        prompt: r.get("prompt"),
        status: r.get("status"),
        exit_code: r.get("exit_code"),
        duration_ms: r.get("duration_ms"),
        cost_usd: r.get("cost_usd"),
        turns: r.get("turns"),
        check_passed: r.get("check_passed"),
        check_summary: r.get("check_summary"),
        changed_files,
        log_tail: r.get("log_tail"),
        user_name: r.get("user_name"),
        created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
        finished_at: r.get::<Option<DateTime<Utc>>, _>("finished_at").map(|t| t.to_rfc3339()),
    }
}

const RUN_SELECT: &str = "r.id, r.kind, r.session_id, r.agent_id, r.model, r.agent_session_id, r.branch, r.prompt, r.status, r.exit_code, r.duration_ms, r.cost_usd, r.turns, r.check_passed, r.check_summary, r.changed_files, r.log_tail, coalesce(u.name, '') as user_name, r.created_at, r.finished_at";

pub async fn list_runs(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<AgentRun>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업 이력")?;
    let sql = format!("select {RUN_SELECT} from agent_runs r left join users u on u.id = r.user_id where r.project_id = $1 order by r.created_at desc limit 50");
    let rows = sqlx::query(&sql).bind(ctx.id).fetch_all(&state.db).await?;
    Ok(Json(rows.iter().map(run_of).collect()))
}

pub async fn create_run(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<CreateAgentRun>) -> AppResult<(StatusCode, Json<AgentRun>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업 실행 기록")?;
    if !RUN_KINDS.contains(&body.kind.as_str()) {
        return Err(AppError::bad("작업 종류가 맞지 않습니다"));
    }
    let agent_id = clip(&body.agent_id, 40);
    if agent_id.is_empty() {
        return Err(AppError::bad("에이전트 이름이 필요합니다"));
    }
    let prompt = clip(&body.prompt, 16_000);
    if prompt.is_empty() {
        return Err(AppError::bad("지시문이 필요합니다"));
    }
    let id = Uuid::new_v4();
    sqlx::query("insert into agent_runs (id, project_id, user_id, kind, session_id, agent_id, model, branch, prompt) values ($1, $2, $3, $4, $5, $6, $7, $8, $9)")
        .bind(id)
        .bind(ctx.id)
        .bind(user.id)
        .bind(&body.kind)
        .bind(clip(&body.session_id, 64))
        .bind(&agent_id)
        .bind(clip(&body.model, 120))
        .bind(clip(&body.branch, 200))
        .bind(&prompt)
        .execute(&state.db)
        .await?;
    state.audit(Some(user.id), Some(ctx.id), "agent.run.start", json!({ "runId": id, "kind": body.kind, "agent": agent_id })).await;
    let sql = format!("select {RUN_SELECT} from agent_runs r left join users u on u.id = r.user_id where r.id = $1");
    let row = sqlx::query(&sql).bind(id).fetch_one(&state.db).await?;
    Ok((StatusCode::CREATED, Json(run_of(&row))))
}

pub async fn finish_run(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>, Json(body): Json<FinishAgentRun>) -> AppResult<Json<AgentRun>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업 실행 기록")?;
    if !RUN_STATUSES.contains(&body.status.as_str()) {
        return Err(AppError::bad("완료 상태가 맞지 않습니다"));
    }
    let changed: Vec<String> = body.changed_files.iter().take(300).map(|f| clip(f, 240)).filter(|f| !f.is_empty()).collect();
    let done = sqlx::query(
        "update agent_runs set status = $3, exit_code = $4, duration_ms = $5, agent_session_id = case when $6 <> '' then $6 else agent_session_id end, \
         model = case when $7 <> '' then $7 else model end, cost_usd = $8, turns = $9, check_passed = $10, check_summary = $11, changed_files = $12, log_tail = $13, finished_at = now() \
         where id = $1 and project_id = $2",
    )
    .bind(id)
    .bind(ctx.id)
    .bind(&body.status)
    .bind(body.exit_code)
    .bind(body.duration_ms.max(0))
    .bind(clip(&body.agent_session_id, 120))
    .bind(clip(&body.model, 120))
    .bind(body.cost_usd)
    .bind(body.turns)
    .bind(body.check_passed)
    .bind(clip(&body.check_summary, 300))
    .bind(json!(changed))
    .bind(clip(&body.log_tail, 24_000))
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("없는 실행 기록입니다"));
    }
    state.audit(Some(user.id), Some(ctx.id), "agent.run.finish", json!({ "runId": id, "status": body.status, "checkPassed": body.check_passed, "costUsd": body.cost_usd })).await;
    let sql = format!("select {RUN_SELECT} from agent_runs r left join users u on u.id = r.user_id where r.id = $1");
    let row = sqlx::query(&sql).bind(id).fetch_one(&state.db).await?;
    Ok(Json(run_of(&row)))
}

// ---- 교차 모델 독립 리뷰 기록 --------------------------------------------------

fn review_of(r: &PgRow) -> DesignReviewRecord {
    DesignReviewRecord {
        id: r.get::<Uuid, _>("id").to_string(),
        reviewer_kind: r.get("reviewer_kind"),
        reviewer_label: r.get("reviewer_label"),
        model: r.get("model"),
        external: r.get("external"),
        approval_text: r.get("approval_text"),
        bundle_digest: r.get("bundle_digest"),
        file_count: r.get("file_count"),
        p0: r.get("p0"),
        p1: r.get("p1"),
        p2: r.get("p2"),
        p3: r.get("p3"),
        summary: r.get("summary"),
        findings: r.get("findings"),
        markdown: r.get("markdown"),
        user_name: r.get("user_name"),
        created_at: r.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
    }
}

const REVIEW_SELECT: &str = "d.id, d.reviewer_kind, d.reviewer_label, d.model, d.external, d.approval_text, d.bundle_digest, d.file_count, d.p0, d.p1, d.p2, d.p3, d.summary, d.findings, d.markdown, coalesce(u.name, '') as user_name, d.created_at";

pub async fn list_reviews(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<DesignReviewRecord>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "독립 리뷰 이력")?;
    let sql = format!("select {REVIEW_SELECT} from design_reviews d left join users u on u.id = d.user_id where d.project_id = $1 order by d.created_at desc limit 30");
    let rows = sqlx::query(&sql).bind(ctx.id).fetch_all(&state.db).await?;
    Ok(Json(rows.iter().map(review_of).collect()))
}

pub async fn create_review(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>, Json(body): Json<CreateDesignReview>) -> AppResult<(StatusCode, Json<DesignReviewRecord>)> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "독립 리뷰 저장")?;
    if !REVIEWER_KINDS.contains(&body.reviewer_kind.as_str()) {
        return Err(AppError::bad("리뷰어 종류가 맞지 않습니다"));
    }
    let label = clip(&body.reviewer_label, 100);
    if label.is_empty() {
        return Err(AppError::bad("리뷰어 이름이 필요합니다"));
    }
    let digest = clip(&body.bundle_digest, 64);
    if digest.len() < 16 {
        return Err(AppError::bad("묶음 지문(digest)이 필요합니다"));
    }
    let approval = clip(&body.approval_text, 400);
    if body.external && approval.is_empty() {
        return Err(AppError::bad("외부 모델 리뷰는 작업자 승인 기록이 필요합니다"));
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into design_reviews (id, project_id, user_id, reviewer_kind, reviewer_label, model, external, approval_text, bundle_digest, file_count, p0, p1, p2, p3, summary, findings, markdown) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
    )
    .bind(id)
    .bind(ctx.id)
    .bind(user.id)
    .bind(&body.reviewer_kind)
    .bind(&label)
    .bind(clip(&body.model, 120))
    .bind(body.external)
    .bind(&approval)
    .bind(&digest)
    .bind(body.file_count.max(0))
    .bind(body.p0.max(0))
    .bind(body.p1.max(0))
    .bind(body.p2.max(0))
    .bind(body.p3.max(0))
    .bind(clip(&body.summary, 600))
    .bind(&body.findings)
    .bind(clip(&body.markdown, 64_000))
    .execute(&state.db)
    .await?;
    state.audit(Some(user.id), Some(ctx.id), "design.review.create", json!({ "reviewId": id, "reviewer": label, "model": body.model, "external": body.external, "digest": digest, "p0": body.p0, "p1": body.p1 })).await;
    let sql = format!("select {REVIEW_SELECT} from design_reviews d left join users u on u.id = d.user_id where d.id = $1");
    let row = sqlx::query(&sql).bind(id).fetch_one(&state.db).await?;
    Ok((StatusCode::CREATED, Json(review_of(&row))))
}
