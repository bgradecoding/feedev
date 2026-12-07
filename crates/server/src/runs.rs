//! 에이전트 실행 이력과 교차 모델 독립 리뷰 감사 기록.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use feedev_core::{AgentRun, CreateAgentRun, CreateDesignReview, DesignReviewRecord, FinishAgentRun, RunApproval, perm};
use serde_json::{Value, json};
use sqlx::{Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    state::{AuthUser, Shared, project_ctx},
};

const RUN_KINDS: &[&str] = &["feedback", "instruction", "fix", "review-fix", "code-task"];
const RUN_STATUSES: &[&str] = &["succeeded", "failed", "stopped"];
/// 끝나지 않은 실행이 이만큼(분) 소식이 없으면 응답에서 끊김(`interrupted`)으로 보인다.
/// 화면이 닫히거나 앱이 꺼져 끝을 알리지 못한 실행이 계속 '진행 중'으로 남지 않게. 기록 자체는 고치지 않는다.
/// 앱과 함께 지키는 한도라 코어(`feedev_core::RUN_STALE_MINUTES`)에 둔다
const STALE_MINUTES: i32 = feedev_core::RUN_STALE_MINUTES;
const SUMMARY_MAX: usize = feedev_core::RUN_SUMMARY_MAX;
const REVIEWER_KINDS: &[&str] = &["llm", "agent"];

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

const PROMPT_MAX: usize = 16_000;
const PROMPT_CUT: &str = "\n\n…(지시문이 길어 앞부분만 남겼습니다)";

/// 지시문은 앞 16,000자까지 남긴다. 잘랐으면 잘랐다고 끝에 적는다(이력에서 전체인 줄 알지 않게)
fn clip_prompt(prompt: &str) -> String {
    let trimmed = prompt.trim();
    if trimmed.chars().count() <= PROMPT_MAX {
        return trimmed.to_string();
    }
    let keep = PROMPT_MAX - PROMPT_CUT.chars().count();
    format!("{}{PROMPT_CUT}", trimmed.chars().take(keep).collect::<String>().trim_end())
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
        summary: r.get("summary"),
        approval: r.get::<Option<DateTime<Utc>>, _>("approved_at").map(|at| RunApproval {
            approved_by: r.get("approved_by"),
            approved_at: at.to_rfc3339(),
            provider: r.get("approval_provider"),
            external: r.get("approval_external"),
            text: r.get("approval_text"),
        }),
    }
}

/// 오래 소식이 없는 running 은 응답에서만 interrupted 로 바꿔 내보낸다
fn run_select() -> String {
    format!(
        "r.id, r.kind, r.session_id, r.agent_id, r.model, r.agent_session_id, r.branch, r.prompt, \
         case when r.status = 'running' and coalesce(r.updated_at, r.created_at) < now() - make_interval(mins => {STALE_MINUTES}) then 'interrupted' else r.status end as status, \
         r.exit_code, r.duration_ms, r.cost_usd, r.turns, r.check_passed, r.check_summary, r.changed_files, r.log_tail, coalesce(u.name, '') as user_name, r.created_at, r.finished_at, \
         r.summary, r.approved_by, r.approved_at, r.approval_provider, r.approval_external, r.approval_text"
    )
}

async fn run_by_id(state: &Shared, project: Uuid, id: Uuid) -> AppResult<AgentRun> {
    let sql = format!("select {} from agent_runs r left join users u on u.id = r.user_id where r.id = $1 and r.project_id = $2", run_select());
    let row = sqlx::query(&sql).bind(id).bind(project).fetch_optional(&state.db).await?.ok_or_else(|| AppError::not_found("없는 실행 기록입니다"))?;
    Ok(run_of(&row))
}

pub async fn list_runs(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<Vec<AgentRun>>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업 이력")?;
    let sql = format!("select {} from agent_runs r left join users u on u.id = r.user_id where r.project_id = $1 order by r.created_at desc limit 50", run_select());
    let rows = sqlx::query(&sql).bind(ctx.id).fetch_all(&state.db).await?;
    Ok(Json(rows.iter().map(run_of).collect()))
}

/// 실행 기록 하나(지시문, 로그 끝, 바뀐 파일, 검사 결과, 에이전트의 마지막 답, 승인)
pub async fn get_run(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>) -> AppResult<Json<AgentRun>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업 이력")?;
    Ok(Json(run_by_id(&state, ctx.id, id).await?))
}

/// 실행 전에 받은 승인: (승인한 때, 공급자, 밖으로 나가는지, 확인 창의 글). 승인한 사람은 보낸 이름이 아니라 로그인한 사람으로 적는다
fn approval_of(approval: Option<&RunApproval>) -> AppResult<Option<(DateTime<Utc>, String, bool, String)>> {
    let Some(a) = approval else { return Ok(None) };
    let at = match a.approved_at.trim() {
        "" => Utc::now(),
        text => DateTime::parse_from_rfc3339(text).map_err(|_| AppError::bad("승인한 때의 형식이 맞지 않습니다. 예: 2026-11-29T09:00:00Z"))?.with_timezone(&Utc),
    };
    Ok(Some((at, clip(&a.provider, 60), a.external, clip(&a.text, 2_000))))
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
    let prompt = clip_prompt(&body.prompt);
    if prompt.is_empty() {
        return Err(AppError::bad("지시문이 필요합니다"));
    }
    let approval = approval_of(body.approval.as_ref())?;
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into agent_runs (id, project_id, user_id, kind, session_id, agent_id, model, branch, prompt, updated_at, approved_by, approved_at, approval_provider, approval_external, approval_text) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, now(), $10, $11, $12, $13, $14)",
    )
    .bind(id)
    .bind(ctx.id)
    .bind(user.id)
    .bind(&body.kind)
    .bind(clip(&body.session_id, 64))
    .bind(&agent_id)
    .bind(clip(&body.model, 120))
    .bind(clip(&body.branch, 200))
    .bind(&prompt)
    .bind(if approval.is_some() { clip(&user.name, 60) } else { String::new() })
    .bind(approval.as_ref().map(|a| a.0))
    .bind(approval.as_ref().map(|a| a.1.clone()).unwrap_or_default())
    .bind(approval.as_ref().is_some_and(|a| a.2))
    .bind(approval.as_ref().map(|a| a.3.clone()).unwrap_or_default())
    .execute(&state.db)
    .await?;
    let approved = approval.as_ref().map(|a| json!({ "provider": a.1, "external": a.2 }));
    state.audit(Some(user.id), Some(ctx.id), "agent.run.start", json!({ "runId": id, "kind": body.kind, "agent": agent_id, "approval": approved })).await;
    Ok((StatusCode::CREATED, Json(run_by_id(&state, ctx.id, id).await?)))
}

pub async fn finish_run(State(state): State<Shared>, user: AuthUser, Path((slug, id)): Path<(String, Uuid)>, Json(body): Json<FinishAgentRun>) -> AppResult<Json<AgentRun>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "설계 작업 실행 기록")?;
    // 아직 도는 실행의 소식: 끝내지 않고 갱신한 때(와 로그 끝)만 남긴다. 이미 끝난 기록은 그대로 둔다
    if body.status == "running" {
        sqlx::query("update agent_runs set updated_at = now(), log_tail = case when $3 <> '' then $3 else log_tail end where id = $1 and project_id = $2 and status = 'running'")
            .bind(id)
            .bind(ctx.id)
            .bind(clip(&body.log_tail, 24_000))
            .execute(&state.db)
            .await?;
        return Ok(Json(run_by_id(&state, ctx.id, id).await?));
    }
    if !RUN_STATUSES.contains(&body.status.as_str()) {
        return Err(AppError::bad("완료 상태가 맞지 않습니다. succeeded, failed, stopped 가운데 하나입니다(도는 중이면 running)"));
    }
    let changed: Vec<String> = body.changed_files.iter().take(300).map(|f| clip(f, 240)).filter(|f| !f.is_empty()).collect();
    let done = sqlx::query(
        "update agent_runs set status = $3, exit_code = $4, duration_ms = $5, agent_session_id = case when $6 <> '' then $6 else agent_session_id end, \
         model = case when $7 <> '' then $7 else model end, cost_usd = $8, turns = $9, check_passed = $10, check_summary = $11, changed_files = $12, log_tail = $13, \
         summary = $14, finished_at = now(), updated_at = now() \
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
    .bind(clip(&body.summary, SUMMARY_MAX))
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("없는 실행 기록입니다"));
    }
    state.audit(Some(user.id), Some(ctx.id), "agent.run.finish", json!({ "runId": id, "status": body.status, "checkPassed": body.check_passed, "costUsd": body.cost_usd })).await;
    Ok(Json(run_by_id(&state, ctx.id, id).await?))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_prompts_say_they_were_cut() {
        assert_eq!(clip_prompt("  짧은 지시문  "), "짧은 지시문");
        let long = "가".repeat(PROMPT_MAX + 10);
        let kept = clip_prompt(&long);
        assert_eq!(kept.chars().count(), PROMPT_MAX);
        assert!(kept.ends_with("앞부분만 남겼습니다)"), "{}", &kept[kept.len() - 60..]);
        assert_eq!(clip_prompt(&"나".repeat(PROMPT_MAX)).chars().count(), PROMPT_MAX);
    }

    #[test]
    fn approval_time_must_be_rfc3339_and_defaults_to_now() {
        let base = RunApproval { provider: " anthropic ".into(), external: true, text: "외부 전송 승인".into(), ..Default::default() };
        let (at, provider, external, text) = approval_of(Some(&base)).unwrap().unwrap();
        assert!((Utc::now() - at).num_seconds().abs() < 5);
        assert_eq!((provider.as_str(), external, text.as_str()), ("anthropic", true, "외부 전송 승인"));
        let given = RunApproval { approved_at: "2026-11-29T09:00:00+09:00".into(), ..base.clone() };
        assert_eq!(approval_of(Some(&given)).unwrap().unwrap().0.to_rfc3339(), "2026-11-29T00:00:00+00:00");
        assert!(approval_of(Some(&RunApproval { approved_at: "어제".into(), ..base })).is_err());
        assert!(approval_of(None).unwrap().is_none());
    }
}
