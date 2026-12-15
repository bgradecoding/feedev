//! 설계 작업. 확정된 피드백을 받아 설계를 고치고, 검증·독립 리뷰를 거친 뒤 새 버전이나 PR 로 남기고, 코멘트별 처리 결과를 적는 곳이다.
//!
//!   1. 작업본: 지금 상태(폴더 · Git 로컬 작업 공간), 검사, 구성도 다시 만들기, 헤드리스 브라우저 검증, Diff · 체크포인트 롤백
//!   2. 에이전트에게 맡기기: 확정된 피드백 세션 반영 또는 직접 지시. 자료실·AS-IS 저장소 컨텍스트 스테이징, 실행 이력(DB) 기록
//!   3. 교차 모델 독립 리뷰: 전송 전 민감정보 스캔 · SHA-256 지문 · 명시적 승인 · 격리 읽기 전용 CLI 또는 LLM API 리뷰 · 1-click 수정
//!   4. 버전 · 문서 내보내기: 새 버전 만들기, 되돌리기, Markdown 및 단일 파일 HTML(--shots) 내보내기
//!   5. 처리 결과: 코멘트마다 반영 · 보류 · 범위 검토와 그 글. 고객에게 그대로 보인다
//!   6. Git 저장소 PR 올리기(Git 프로젝트): 서버 재검사 후 새 가지 푸시 및 PR/MR 생성
//!   7. 실행 · 리뷰 이력: DB 에 저장된 최근 실행과 독립 리뷰 감사 이력

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use feedev_core::{
    AgentRun, AnalysisReportRecord, CheckResult, CreateAgentRun, CreateDesignPr, CreateDesignReview, DesignReviewRecord, DesignStatus, FigureReport, FileEntry, FinishAgentRun, InboxItem, ProjectDetail,
    ProjectRepo, RESPONSE_STATUSES, Responses, RunApproval, SubmitWorkPr, WorkSubmission,
    design::{
        browser::{self, BrowserVerifyReport},
        check, figures, html,
        review_gate::{self, BundleFile, ReviewResult, SendCheckReport},
        version::{self, NewVersion},
    },
    perm,
    review::Session,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    agents::{self, AgentDef, Detected, Outgoing, WorkEvent, WorkHandle},
    analysis_page::OpenMenu,
    app::{LOCAL_AGENTS_LABEL, LOCAL_LLM_LABEL},
    client::{self, Api},
    local_settings::{self, AgentSessionMark, SecretStore, WorkSubmissionMark},
    model_picker::{ModelPicker, ModelPickerEvent},
    ui::{self, accent_chip, chip, error_banner, field, note},
    workspace::{self, ChangeKind, CheckpointMeta, ContextSelection, LocalChanges, ProtectedChange, ReviewTarget, WorkspaceDiff},
};

const MAX_LOG: usize = 600;
/// 에이전트 한 번의 작업에 주는 기본 시간(이 컴퓨터 설정의 실행 정책 기본값과 같다). 실제 시간은 그 설정(`ExecutionPolicy::effective_timeout_mins`)을 따르고, 넘으면 멈춘다
const WORK_TIMEOUT: Duration = Duration::from_secs(40 * 60);
/// 서버가 소식 없는 실행을 '끊김'으로 보이기까지의 시간(서버 runs.rs 의 STALE_MINUTES)
const SERVER_STALE: Duration = Duration::from_secs(15 * 60);
/// 도는 실행의 소식을 서버에 보내는 간격. 실행이 15분보다 길 수 있어(WORK_TIMEOUT) 그보다 자주 보낸다
const PROGRESS_EVERY: Duration = Duration::from_secs(3 * 60);
// 소식 한두 번을 놓쳐도 끊김으로 보이지 않게 한다
const _: () = assert!(PROGRESS_EVERY.as_secs() * 4 <= SERVER_STALE.as_secs() && WORK_TIMEOUT.as_secs() > SERVER_STALE.as_secs());
/// 버전 검사가 떨어졌을 때 로컬·서버가 같은 말로 시작한다(core version::Error::Check, server version_error)
const CHECK_FAILED: &str = "검사를 통과하지 못해";
/// 버전 카드의 칸 안내. 고객이 받는 검토 상태에서는 버전 메모가 빠진다(서버 review.rs)
const VERSION_TITLE_HINT: &str = "고객 공개";
const VERSION_NOTE_HINT: &str = "고객 비공개 · 버전 기록에 보관";
/// 에이전트가 처리 결과의 초안을 써 두는 자리(프로젝트 폴더 기준). 버전에는 들어가지 않는다
const DRAFT_DIR: &str = ".feedev";

fn draft_file(session: &str) -> String {
    format!("{DRAFT_DIR}/responses-{session}.json")
}

const PREAMBLE: &str = "이 폴더는 FEEDEV 프로젝트의 설계 원본이다. 먼저 AGENTS.md 를 읽고 그 규칙을 지켜라.";
const CLOSING: &str = "지킬 것\n- design/ 안의 화면과 원본(model.json)을 함께 고친다. versions/ 와 data/ 는 고치지 않는다.\n- 새 버전은 만들지 않는다. 사람이 화면을 확인한 뒤 만든다.\n- 검사는 이 작업이 끝난 뒤 앱이 돌린다. 오류가 나오면 다시 알려 주겠다.\n- 마지막에 한 일과 확인하지 못한 것을 짧게 적는다.";

/// 확정된 피드백 세션을 반영하라는 지시문
pub fn feedback_prompt(session: &str) -> String {
    format!(
        "{PREAMBLE}\n\n할 일: 확정된 피드백 세션 {session} 를 설계에 반영한다.\n\
         1. data/inbox/{session}.md 와 data/inbox/{session}.json 을 읽는다.\n\
         2. 코멘트마다 반영 · 보류 · 범위 검토 가운데 하나로 정한다. 계약 범위 밖의 요구는 고치지 않고 범위 검토로 답한다.\n\
         3. AGENTS.md 3절의 규칙대로 고친다. 이 피드백으로 생기거나 바뀐 항목에는 basis(session, comment, label)를 적는다.\n\
         4. 코멘트별 처리 결과의 초안을 {draft} 에 쓴다. 고객에게 그대로 보이는 글이므로 내부 표기(작업 방식, 도구 이름) 없이 쓴다. 모양:\n\
         {{\"plan\":\"<한 줄 요약>\",\"items\":{{\"C-001\":{{\"status\":\"반영\",\"note\":\"<무엇을 어떻게 바꿨는지, 또는 하지 않은 까닭>\",\"refs\":[\"<바뀐 항목 번호>\"]}}}}}}\n   \
         status 는 반영, 보류, 범위 검토 가운데 하나다. 고객에게 공유된 코멘트(internal 이 아닌 것)를 빠짐없이 적는다. internal:true 코멘트(내부 메모)는 처리 결과에 적지 않는다(고객에게 보이면 안 된다).\n\n{CLOSING}",
        draft = draft_file(session)
    )
}

/// 사용자가 적은 일을 시키는 지시문
pub fn instruction_prompt(text: &str) -> String {
    format!("{PREAMBLE}\n\n할 일:\n{}\n\n{CLOSING}", text.trim())
}

/// 검사에서 나온 오류를 고치라는 지시문
pub fn fix_prompt(errors: &[String]) -> String {
    let shown: Vec<String> = errors.iter().take(60).map(|e| format!("- {e}")).collect();
    let more = if errors.len() > shown.len() { format!("\n(그 밖에 {}건)", errors.len() - shown.len()) } else { String::new() };
    format!("{PREAMBLE}\n\n할 일: 방금 한 작업을 검사했더니 오류가 {}건 나왔다. design/ 을 고쳐 오류를 없앤다. 검사를 통과시키려고 빈 말로 채우지 말고 규칙대로 고친다.\n{}{more}\n\n{CLOSING}", errors.len(), shown.join("\n"))
}

/// 헤드리스 브라우저 검증 오류를 고치라는 지시문
pub fn browser_fix_prompt(report: &BrowserVerifyReport) -> String {
    let mut lines = Vec::new();
    for r in report.results.iter().filter(|r| !r.passed) {
        let mut issues = Vec::new();
        issues.extend(r.console_errors.iter().map(|e| format!("콘솔 오류: {e}")));
        issues.extend(r.state_errors.iter().map(|e| format!("상태 오류: {e}")));
        issues.extend(r.layout_issues.iter().map(|e| format!("레이아웃: {e}")));
        lines.push(format!("- {} ({}): {}", r.screen_id, r.width, issues.join(" / ")));
    }
    format!("{PREAMBLE}\n\n할 일: 헤드리스 브라우저 화면 검증에서 오류가 {}건 나왔다. design/screens/ 와 design/assets/ 를 고쳐 콘솔 오류와 상태·레이아웃 오류를 없앤다.\n{}\n\n{CLOSING}", lines.len(), lines.join("\n"))
}

/// 에이전트가 써 둔 처리 결과 초안을 읽는다. 없거나 모양이 틀리면 없는 것으로 본다(초안일 뿐이다)
pub fn read_draft(folder: &Path, session: &str) -> Option<Responses> {
    if !version::valid_id(session) {
        return None;
    }
    let text = std::fs::read_to_string(folder.join(draft_file(session))).ok()?;
    serde_json::from_str(&text).ok()
}

struct ResponseRow {
    id: String,
    place: String,
    text: String,
    status: usize,
    note: Entity<TextareaState>,
    refs: Vec<String>,
    /// 내부 메모(고객에게 안 보임). 처리 결과를 꼭 적지 않아도 된다
    internal: bool,
}

struct Running {
    handle: WorkHandle,
    agent_id: &'static str,
    agent_label: &'static str,
    run_id: Option<String>,
    session_id: Option<String>,
    model: Option<String>,
    cost_usd: Option<f64>,
    turns: Option<i32>,
    folder: PathBuf,
    started: Instant,
    /// 이 실행 직전에 남긴 체크포인트
    checkpoint_id: String,
    /// 에이전트가 마지막에 남긴 답
    final_text: Option<String>,
}

/// 외부 모델로 보내기 전에 확인을 기다리는 실행
struct PendingStart {
    kind: &'static str,
    session: Option<String>,
    prompt: String,
    outgoing: Outgoing,
    /// 검사하고 확인 창에 보인 입력(에이전트 · 보낼 곳 · 작업 폴더 · 참고 자료 · 이어 갈 대화). 승인하면 이것으로 돌린다
    inputs: StartInputs,
    /// 보낼 맥락의 요약(화면에 보이고, 승인하면 실행 기록에 남는다)
    context: Vec<String>,
    /// 보내기 전 민감정보 검사(설계 묶음, 피드백 반영이면 그 세션의 확정본, 함께 넘기는 분석 요약·AS-IS 사본·자료실·AS-IS 저장소 사본). 차단 항목이 있으면 보내지 않는다
    scan: Option<SendCheckReport>,
    /// 검사가 내용을 보지 못한 파일(압축 문서 · 그림 등). 있으면 '다시 묻지 않기'로 승인했어도 이 창을 띄운다
    unscanned: Vec<String>,
    /// 검사를 하지 못했으면 그 까닭(예: 확정본이나 자료실 파일을 받지 못함). 확인 창에 보인다
    scan_error: Option<String>,
}

/// [실행]을 누른 그때의 입력. 보내기 전 검사를 하고 확인 창에 보인 그대로 돌린다(확인 창을 띄운 사이에 화면이나 설정이 바뀌어도).
/// [보내고 실행] 때 지금 값과 견주어 다르면 보내지 않고 바뀐 값으로 다시 검사한다
#[derive(Clone, Debug)]
struct StartInputs {
    agent_id: &'static str,
    /// 확인한 보낼 곳의 열쇠(에이전트 · 연결과 그 주소 · 모델)
    outgoing_key: String,
    folder: PathBuf,
    /// 넘길 참고 자료(분석 요약과 AS-IS 원본 사본 · 자료실 · AS-IS 저장소)
    selection: ContextSelection,
    /// 이어 갈 이전 Claude 대화(이 컴퓨터에서 이 폴더로 끝낸 것)
    resume: Option<String>,
    /// 보내기 전 검사가 본 설계 묶음(AGENTS.md · design/)의 지문. 돌리기 직전에 다시 재어 다르면 보내지 않는다(검사한 뒤 바뀐 설계가 검사 없이 나가지 않게).
    /// 화면 값이 아니라 검사 결과라서 `what_changed` 는 견주지 않는다. 검사하지 않는 실행(이 컴퓨터 안의 모델)은 없다
    checked_design: Option<String>,
    /// 보내기 전 검사가 본 파일들의 내용 지문(파일마다 sha256). 실행 준비가 작업 폴더에 둔 것(설계 묶음 · 확정본 · 참고 자료)이 모두 이 안에 있을 때만 돌린다.
    /// 검사와 실행 준비는 확정본 · 자료실 파일 · AS-IS 저장소를 서버에서 따로 받으므로, 그 사이 바뀐 내용이 검사 없이 나가지 않게 한다. `what_changed` 는 견주지 않는다
    checked_contents: Option<BTreeSet<String>>,
}

/// 설계 묶음(AGENTS.md · design/)만의 지문. 보내기 전 검사에 넣은 파일 가운데 설계 묶음을 골라 잰다(`review_gate::collect_bundle` 이 모으는 것과 같다)
fn design_digest(files: &[BundleFile]) -> String {
    let design: Vec<BundleFile> = files.iter().filter(|f| f.path == "AGENTS.md" || f.path.starts_with("design/")).cloned().collect();
    review_gate::bundle_digest(&design)
}

/// 돌리기 직전(뒤쪽 줄기): 검사한 뒤 설계 파일이 바뀌지 않았는지. 바뀌었으면 보내지 않는다
fn design_unchanged(folder: &Path, checked: Option<&str>) -> Result<(), String> {
    let Some(checked) = checked else { return Ok(()) };
    let now = review_gate::collect_bundle(folder).map(|files| design_digest(&files)).unwrap_or_default();
    if now == checked {
        Ok(())
    } else {
        Err("보내기 전 검사를 한 뒤 설계 파일이 바뀌어 보내지 않았습니다(검사하지 않은 내용이 외부 모델로 나가지 않게). [실행]을 다시 누르면 바뀐 내용으로 검사합니다".into())
    }
}

/// 실행 준비가 맥락 폴더에 두는 목차. 고른 자료의 이름 · 크기로 앱이 만드는 목록이라 내용 견주기에서 뺀다
const STAGED_INDEX: &str = ".feedev/context/INDEX.md";

/// 파일 내용의 지문(보내기 전 검사 결과 `SendCheckReport.files[].sha256` 과 같은 꼴)
fn content_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// 보내기 전 검사가 본 파일들의 내용 지문
fn checked_contents_of(scan: &SendCheckReport) -> BTreeSet<String> {
    scan.files.iter().map(|f| f.sha256.clone()).collect()
}

/// 실행 준비가 작업 폴더에 둔 것(설계 묶음 · 확정본 · 참고 자료)이 모두 보내기 전 검사가 본 내용인지. 체크포인트를 남기기 전에 본다.
/// 검사와 실행 준비는 확정본 · 자료실 파일 · AS-IS 저장소를 서버에서 따로 받고 AS-IS 원본도 따로 읽는다. 그 사이 바뀐 것(다시 공유한 확정본, 동기화로 바뀐 저장소 등)은 검사하지 않은 내용이라 보내지 않는다
fn staged_as_checked(folder: &Path, session: Option<&str>, checked: &BTreeSet<String>) -> Result<(), String> {
    let mut files = review_gate::collect_bundle(folder)?;
    files.extend(workspace::staged_scan_files(folder, session));
    let unchecked: Vec<String> = files.into_iter().filter(|f| f.path != STAGED_INDEX && !checked.contains(&content_hash(&f.bytes))).map(|f| f.path).collect();
    if unchecked.is_empty() {
        return Ok(());
    }
    let shown: Vec<&str> = unchecked.iter().take(3).map(|p| p.strip_prefix(".feedev/context/").unwrap_or(p)).collect();
    let more = if unchecked.len() > 3 { format!(" 외 {}개", unchecked.len() - 3) } else { String::new() };
    Err(format!(
        "보내기 전 검사를 한 뒤 넘길 파일이 바뀌어 보내지 않았습니다({}{more}). 그 사이 확정본 · 참고 자료(자료실 · AS-IS 저장소 · AS-IS 폴더)나 설계 파일이 바뀌었습니다. [실행]을 다시 누르면 바뀐 내용으로 검사합니다",
        shown.join(", ")
    ))
}

/// 넘길 참고 자료의 지문: 분석 요약 글 · 분석에 쓴 AS-IS 폴더 · 사본으로 넣을 파일, 고른 자료실 파일, 고른 AS-IS 저장소(받아 둔 커밋까지)
fn selection_fingerprint(sel: &ContextSelection) -> String {
    let mut hash = Sha256::new();
    for f in &sel.files {
        hash.update(format!("file\0{}\0{}\0{}\0{}\n", f.id, f.name, f.size, f.uploaded_at));
    }
    for r in &sel.repos {
        hash.update(format!("repo\0{}\0{}\0{}\0{}\0{}\n", r.id, r.path, r.branch, r.subdir, r.head_commit));
    }
    if let Some(a) = &sel.analysis {
        hash.update(b"analysis\0");
        hash.update(a.markdown.as_bytes());
        hash.update(format!("\0{}\0{}\n", a.as_is_folder.as_ref().map(|p| p.display().to_string()).unwrap_or_default(), a.sources.join("\0")));
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 확인한 입력과 지금 입력 사이에 바뀐 것(없으면 없다)
fn what_changed(confirmed: &StartInputs, now: &StartInputs) -> Option<String> {
    let mut changed = Vec::new();
    if confirmed.agent_id != now.agent_id {
        changed.push("에이전트");
    }
    if confirmed.outgoing_key != now.outgoing_key {
        changed.push("보낼 곳(연결 · 주소 · 모델)");
    }
    if confirmed.folder != now.folder {
        changed.push("작업 폴더");
    }
    if selection_fingerprint(&confirmed.selection) != selection_fingerprint(&now.selection) {
        changed.push("참고 자료");
    }
    if confirmed.resume != now.resume {
        changed.push("이어 갈 대화");
    }
    (!changed.is_empty()).then(|| changed.join(" · "))
}

/// 검사·확인한 뒤 바뀐 것이 있어 다시 검사할 때의 알림
fn recheck_notice(changed: &str) -> String {
    format!("보내기 전 검사·확인 뒤 바뀐 것이 있어 보내지 않았습니다({changed}). 바뀐 값으로 다시 검사합니다.")
}

/// 돌리기 직전: 확인한 작업 폴더와 보낼 곳 그대로인지([구현 · 추적]의 구현 실행과 같은 기준). 다르면 돌리지 않는다
fn still_as_confirmed(inputs: &StartInputs, folder_now: Option<&Path>, outgoing_key_now: &str) -> Result<(), String> {
    if folder_now != Some(inputs.folder.as_path()) || !inputs.folder.is_dir() {
        return Err("누른 뒤 설계 작업 폴더가 바뀌었거나 없어져 실행하지 않았습니다. 지금 폴더를 확인하고 다시 누르십시오".into());
    }
    if outgoing_key_now != inputs.outgoing_key {
        return Err("누른 뒤 에이전트·모델·연결 설정이 바뀌어 실행하지 않았습니다. 다시 눌러 새 설정으로 확인하십시오".into());
    }
    Ok(())
}

/// 보내기 전 검사가 끝난 뒤 할 일
#[derive(Debug, PartialEq)]
enum AfterScan {
    /// 검사하는 동안 바뀐 것이 있다: 검사한 것과 다르게 보내지 않고 바뀐 값으로 다시 검사한다
    Recheck(String),
    /// 앞서 '다시 묻지 않기'로 승인한 보낼 곳이고 걸린 것이 없다: 묻지 않고 돌린다
    Go,
    /// 확인 창을 띄운다
    Ask,
}

fn after_scan(changed: Option<String>, remembered: bool, scan: Option<&SendCheckReport>, unscanned: &[String]) -> AfterScan {
    match changed {
        Some(changed) => AfterScan::Recheck(changed),
        None if skip_confirmation(remembered, scan, unscanned) => AfterScan::Go,
        None => AfterScan::Ask,
    }
}

/// 확인 창에서 [보내고 실행]을 눌렀을 때 할 일
#[derive(Debug, PartialEq)]
enum ConfirmStep {
    /// 밖의 도구로 돌리는 일이 있어 시작하지 않는다(확인 창은 그대로 둔다)
    ExternalPending,
    /// 민감정보 검사에서 막힌 것이 있어 보내지 않는다(확인 창은 그대로 둔다)
    Blocked,
    /// 확인 창을 띄운 뒤 바뀐 것이 있다: 확인한 것과 다르게 보내지 않고 바뀐 값으로 다시 검사해 묻는다
    Recheck(String),
    /// 확인한 그대로 보낸다
    Send,
}

/// `now` 는 지금 화면과 설정의 입력(작업 폴더나 에이전트가 없어졌으면 없다)
fn confirm_step(p: &PendingStart, now: Option<&StartInputs>, external_running: bool) -> ConfirmStep {
    if external_running {
        return ConfirmStep::ExternalPending;
    }
    if p.scan.as_ref().is_some_and(|s| s.blocked) {
        return ConfirmStep::Blocked;
    }
    match now {
        None => ConfirmStep::Recheck("작업 폴더 · 에이전트".into()),
        Some(now) => what_changed(&p.inputs, now).map_or(ConfirmStep::Send, ConfirmStep::Recheck),
    }
}

/// 글로 읽어 검사할 수 없는 파일인지: 압축 문서 · 그림 · 묶음 파일(서버 분석의 `is_probably_binary` 와 같은 확장자)이거나 앞부분에 NUL 이 있다.
/// 민감정보 검사는 글자만 본다. PDF 의 압축 스트림, zip 인 docx · xlsx, hwp 의 압축 스트림 안의 개인정보는 보지 못한다
fn unscannable(path: &str, bytes: &[u8]) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "pdf" | "docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt" | "hwp" | "hwpx" | "zip" | "tar" | "gz" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "woff" | "woff2" | "mp4" | "mov") {
        return true;
    }
    bytes[..bytes.len().min(4096)].contains(&0)
}

/// 보내기 전 검사가 내용을 보지 못한 파일(보낼 자리의 경로). 있으면 확인 창에 이름과 함께 보이고, '다시 묻지 않기'로 승인했어도 묻는다
fn unscanned_files(files: &[BundleFile]) -> Vec<String> {
    files.iter().filter(|f| unscannable(&f.path, &f.bytes)).map(|f| f.path.clone()).collect()
}

/// 검사하지 못한 파일 한 줄(확인 창 · 실행 기록의 승인 글 · [지시문 복사] 알림)
fn unscanned_line(unscanned: &[String]) -> String {
    let shown: Vec<&str> = unscanned.iter().take(3).map(|p| p.strip_prefix(".feedev/context/").unwrap_or(p)).collect();
    let more = if unscanned.len() > 3 { format!(" 외 {}개", unscanned.len() - 3) } else { String::new() };
    format!("검사하지 못한 파일 {}개(압축 문서 · 그림처럼 글로 읽을 수 없는 파일: {}{more})", unscanned.len(), shown.join(", "))
}

/// 막힌 값이 확정본(고객 코멘트)에서 나왔으면 고칠 곳을 알린다. 확정본은 공유한 코멘트로 서버가 만들므로 코멘트를 고쳐 다시 공유해야 바뀐다.
/// 처리 결과를 저장한 세션은 공유를 취소할 수 없다(서버가 '새 세션을 열거나 세션을 폐기하십시오'로 막는다). 확정·공유·취소·폐기는 검토·확정 담당자가 한다
fn blocked_hint(scan: &SendCheckReport, has_response: bool) -> &'static str {
    if !scan.blocks.iter().any(|b| b.file.starts_with("data/inbox/")) {
        ""
    } else if has_response {
        " 확정본(고객 코멘트)에서 걸린 값은 코멘트를 고쳐야 바뀌는데, 이 세션은 처리 결과가 있어 공유를 취소할 수 없습니다. [설계 검토]에서 이 세션을 폐기하고 고친 코멘트로 새 세션을 열어 확정·공유하십시오(검토·확정 담당자가 합니다)."
    } else {
        " 확정본(고객 코멘트)에서 걸린 값은 [설계 검토]에서 그 세션의 공유를 취소하고 코멘트를 고친 뒤 다시 확정·공유해야 바뀝니다(검토·확정 담당자가 합니다)."
    }
}

/// 보내기 전 검사를 하지 못했을 때 확인 창에 보일 줄(까닭이 있으면 함께)
fn scan_failed_line(err: Option<&str>) -> String {
    match err.map(str::trim).filter(|e| !e.is_empty()) {
        Some(err) => format!("민감정보 검사를 하지 못했습니다({err}). 보내는 내용을 직접 확인하십시오."),
        None => "민감정보 검사를 하지 못했습니다. 보내는 내용을 직접 확인하십시오.".into(),
    }
}

/// 맡기는 동안 넘길 것을 바꾸지 못하게 한 까닭. 확인 창이 떠 있으면 거기서 그만둘 수 있다
fn locked_note(pending: bool) -> &'static str {
    if pending {
        "확인 창이 떠 있는 동안에는 에이전트 · 참고 자료 · 할 일을 바꿀 수 없습니다(창에 보인 그대로 보냅니다). 바꾸려면 확인 창에서 [그만두기]를 누르십시오."
    } else {
        "보내기 전 검사와 실행 준비가 끝날 때까지 에이전트 · 참고 자료 · 할 일을 바꿀 수 없습니다."
    }
}

/// 밖의 도구로 돌리는 일이 있어 새로 맡기지 않을 때의 안내
const EXTERNAL_PENDING: &str = "밖의 도구로 돌리는 일이 있습니다. 먼저 [밖에서 끝냈음]이나 [그만두기]를 누르십시오";
/// 작업 폴더가 없을 때의 안내
const NO_WORK_FOLDER: &str = "이 컴퓨터에 설계 작업 폴더가 없습니다. Git 프로젝트라면 위에서 [서버에서 작업본 내려받기] 또는 [로컬 폴더 고르기]를 누르십시오";
/// 에이전트가 일하는 동안 [처리 결과 저장]을 끈 까닭
const RESPONSES_WHILE_RUNNING: &str = "에이전트가 작업 폴더에서 일하는 동안에는 처리 결과를 저장하지 않습니다. 작업이 끝난 뒤 저장하십시오";

fn no_agent_message() -> String {
    format!("작업을 맡길 에이전트가 없습니다. 왼쪽 아래 [사용자 이름 · 설정] → [{LOCAL_AGENTS_LABEL}]에서 확인하십시오")
}

/// [지시문 복사]로 밖의 도구에서 돌리는 실행. [밖에서 끝냈음]을 누르면 검사·Diff·실행 기록을 잇는다
struct ExternalRun {
    kind: &'static str,
    run_id: Option<String>,
    checkpoint_id: String,
    folder: PathBuf,
    started: Instant,
}

/// 앱 위쪽 띠에 보일, 설계 작업 화면이 맡은 실행. 앱이 이 화면을 붙들어 두므로 다른 메뉴에 가 있어도 실행이 이어진다
#[derive(Clone, Debug, PartialEq)]
pub enum RunBand {
    /// 에이전트가 설계 작업 폴더에서 일하는 중(에이전트 이름, 경과 분)
    Agent { agent: String, minutes: u64 },
    /// [지시문 복사]로 밖의 도구가 일하는 중(경과 분)
    External { minutes: u64 },
    /// 다른 메뉴에 가 있는 동안 실행이 끝났다(돌아와 결과와 검사를 볼 것)
    Finished,
    /// 맡기기 전 준비 중(보내기 전 검사 · 체크포인트 · 참고 자료 · 실행 기록). 끝나면 에이전트가 바로 일을 시작한다
    Preparing { agent: String },
    /// 외부 모델로 보내기 전 확인 창이 [보기]에서 답을 기다린다(답하기 전에는 시작하지 않는다)
    Confirm { agent: String },
}

impl RunBand {
    /// 띠의 글. [보기]·[멈추기] 단추는 앱이 옆에 둔다
    pub fn text(&self) -> String {
        match self {
            Self::Agent { agent, minutes } => format!("설계 작업 중 · {agent} · 경과 {minutes}분"),
            Self::External { minutes } => format!("설계 작업 중 · 밖의 도구 · 경과 {minutes}분 · 끝나면 [보기]에서 [밖에서 끝냈음]을 누르십시오"),
            Self::Finished => "설계 작업이 끝났습니다 · [보기]에서 결과와 검사를 확인하십시오".into(),
            Self::Preparing { agent } => format!("설계 작업 준비 중 · {agent} · 준비가 끝나면 바로 시작합니다"),
            Self::Confirm { agent } => format!("설계 작업 · {agent} · 외부 모델로 보내기 전 확인을 기다립니다 · [보기]에서 확인하십시오"),
        }
    }

    /// [멈추기]를 둘지(이 앱이 띄운 에이전트만 멈출 수 있다)
    pub fn can_stop(&self) -> bool {
        matches!(self, Self::Agent { .. })
    }
}

/// 실행 기록의 상태를 한국어로
pub fn run_status_label(status: &str) -> &'static str {
    match status {
        "running" => "진행 중",
        "done" | "succeeded" => "끝남",
        "failed" => "실패",
        "stopped" => "멈춤",
        "interrupted" => "끊김",
        _ => "알 수 없음",
    }
}

/// 실행 기록의 종류를 한국어로
pub fn run_kind_label(kind: &str) -> &'static str {
    match kind {
        "feedback" => "피드백 반영",
        "instruction" => "직접 지시",
        "fix" => "오류 고치기",
        "review-fix" => "리뷰 지적 수정",
        "code-task" => "구현",
        _ => "작업",
    }
}

/// 실행 중 안내: 다른 메뉴로 옮겨도 실행이 이어진다(앱 위쪽 띠에 보인다). 프로젝트를 나가거나 로그아웃할 때만 멈춘다
pub const RUNNING_ELSEWHERE_NOTE: &str = "다른 메뉴로 옮겨도 작업은 이어집니다. 프로젝트를 나가거나 로그아웃하면 중지 여부를 묻습니다.";

/// 에이전트가 끝난 뒤 하는 일. 이 컴퓨터 설정의 실행 정책이 '끝난 뒤 자동 검사'를 끄면 검사는 [검사]로 한다(`finish_record`)
fn after_run_text(auto_check: bool) -> &'static str {
    if auto_check { "끝나면 검사와 실행 이력을 기록합니다." } else { "자동 검사가 꺼져 있습니다. 완료 후 [검사]를 실행해 주세요." }
}

/// 밖의 도구로 돌리는 동안의 안내. [밖에서 끝냈음]도 같은 실행 정책을 따른다(`external_done`)
fn external_done_text(auto_check: bool) -> &'static str {
    if auto_check { "끝나면 [밖에서 끝냈음]을 누르십시오. 검사를 돌리고, 바뀐 파일과 실행 기록을 남깁니다." } else { "끝나면 [밖에서 끝냈음]을 누르십시오. 바뀐 파일과 실행 기록을 남깁니다(끝난 뒤 자동 검사를 꺼 두었으니 [검사] 버튼으로 정합성을 확인하십시오)." }
}

/// 밖의 도구로 돌리던 중 프로젝트를 나가거나 로그아웃했을 때 실행 기록에 남기는 글
const EXTERNAL_LEFT_SUMMARY: &str = "밖의 도구로 돌리던 중 프로젝트를 나감(검사하지 않음)";
/// 실행 기록을 만든 뒤 에이전트를 띄우기 전에 화면이 닫혔을 때(프로젝트를 나가거나 로그아웃함) 실행 기록에 남기는 글
const UNSTARTED_SUMMARY: &str = "실행을 준비하는 동안 프로젝트를 나가 시작하지 않음";

/// 실행 기록을 '멈춤'으로 마친다(뒤쪽 줄기에서 부른다)
fn finish_stopped(api: &Api, slug: &str, run_id: &str, why: &str) {
    let _ = api.finish_run(slug, run_id, &FinishAgentRun { status: "stopped".into(), check_summary: why.into(), ..Default::default() });
}

/// 실행 준비를 마치며 서버에 만든 실행 기록. 그 사이 화면이 닫혀(프로젝트를 나가거나 로그아웃함) 에이전트를 띄우지 못하면
/// 준비 결과와 함께 버려지면서 그 기록을 '멈춤'으로 마친다(기록이 '진행 중'으로 남아 15분 뒤 '끊김'으로 보이지 않게)
struct RecordedRun {
    api: Api,
    slug: String,
    id: Option<String>,
}

impl RecordedRun {
    /// 에이전트를 띄웠다: 기록 번호를 꺼낸다(그 뒤로는 그 실행이 기록을 마친다)
    fn take(mut self) -> Option<String> {
        self.id.take()
    }
}

impl Drop for RecordedRun {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let (api, slug) = (self.api.clone(), std::mem::take(&mut self.slug));
        std::thread::spawn(move || finish_stopped(&api, &slug, &id, UNSTARTED_SUMMARY));
    }
}

/// 서버에 남는 지시문의 길이. 넘으면 잘렸다고 보인다
const PROMPT_RECORD_LIMIT: usize = 16_000;
/// 밖의 도구로 돌린 실행을 기록할 때의 에이전트 이름
const MANUAL_AGENT: &str = "manual";
/// 밖의 도구로 돌릴 때 위쪽 띠와 확인에 보이는 이름
const MANUAL_AGENT_LABEL: &str = "밖의 도구";

/// [설계 검토]에서 '다음: 설계 작업에서 맡기기'를 눌러 넘어올 때 미리 고를 세션(프로젝트 주소, 세션 번호)
static NEXT_TASK: Mutex<Option<(String, String)>> = Mutex::new(None);

/// 다음에 여는 [설계 작업]이 그 세션을 할 일로 미리 고르게 한다
pub fn hand_over_session(slug: &str, session: &str) {
    if let Ok(mut next) = NEXT_TASK.lock() {
        *next = Some((slug.to_string(), session.to_string()));
    }
}

fn take_handed_session(slug: &str) -> Option<String> {
    let mut next = NEXT_TASK.lock().ok()?;
    match next.take() {
        Some((s, session)) if s == slug => Some(session),
        other => {
            *next = other;
            None
        }
    }
}

/// 로그 끝: 서버가 받는 길이(24,000자) 안에서 최근 줄을 남긴다
fn log_tail(log: &[String]) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut size = 0usize;
    for line in log.iter().rev().take(400) {
        size += line.chars().count() + 1;
        if size > 20_000 {
            break;
        }
        out.push(line);
    }
    out.reverse();
    out.join("\n")
}

/// 에이전트가 따로 답을 주지 않을 때(일반 도구) 마지막 답 대신 쓰는 로그 끝 몇 줄
fn fallback_answer(log: &[String]) -> String {
    log.iter().rev().filter(|l| !l.trim().is_empty() && !l.starts_with("$ ") && !l.starts_with("폴더: ")).take(8).collect::<Vec<_>>().into_iter().rev().cloned().collect::<Vec<_>>().join("\n")
}

/// 이전 대화 이어가기 스위치의 글: 언제, 어느 컴퓨터의 대화인지
fn resume_label(mark: &AgentSessionMark) -> String {
    let when = chrono::DateTime::parse_from_rfc3339(&mark.at).map(|t| t.with_timezone(&chrono::Local).format("%-m. %-d. %H:%M").to_string()).unwrap_or_default();
    let short = abbrev(&mark.session_id, 8);
    format!("이전 Claude 대화 이어가기 ({when}에 이 컴퓨터에서 끝낸 대화 · {short})")
}

/// 외부 모델로 나가는 실행을 어떻게 승인했는지
#[derive(Clone, Copy, Debug, PartialEq)]
enum ApprovedHow {
    /// 실행 전 확인 창에서 [보내고 실행]
    Confirmed,
    /// 확인 창에서 '이 세션 동안 다시 묻지 않기'를 켜고 [보내고 실행]
    ConfirmedAndRemembered,
    /// 이번 앱 실행에서 앞서 '다시 묻지 않기'로 승인한 보낼 곳이라 다시 묻지 않음
    Remembered,
}

/// 보내기 전 민감정보 검사 결과 한 줄(확인 창과 실행 기록의 승인 글에 쓴다). 검사가 내용을 보지 못한 파일이 있으면 함께 적는다
fn scan_text(scan: Option<&SendCheckReport>, unscanned: &[String]) -> String {
    let checked = match scan {
        Some(s) if s.blocked => format!("민감정보 검사: 차단 {}건", s.blocks.len()),
        Some(s) => format!("민감정보 검사: 설계·참고 파일 {}개 · 차단 없음 · 참고 {}건", s.files.len(), s.warnings.len()),
        None => return "민감정보 검사를 하지 못함(보내는 내용을 직접 확인)".to_string(),
    };
    if unscanned.is_empty() { checked } else { format!("{checked} · {}", unscanned_line(unscanned)) }
}

/// 실행 기록(`CreateAgentRun.approval`)에 남길 승인. [구현 · 추적]의 구현 실행과 같은 글 모양(`agents::run_approval`: 에이전트 · 모델 · 공급자 · 권한 · 폴더 · 보낸 맥락)을 쓴다.
/// 승인한 사람은 서버가 로그인한 사람으로 적는다. 보낸 맥락의 맨 앞에 민감정보 검사 결과와(확인 창에서 골랐으면) '이 세션 동안 다시 묻지 않기'를 둔다.
/// 서버가 받는 길이(2,000자)를 넘어 맥락 끝이 잘려도 이 둘은 남는다. 이 컴퓨터 밖으로 나가지 않는 실행은 남기지 않는다(밖의 도구로 돌리는 [지시문 복사]도 남기지 않는다)
fn run_approval(o: &Outgoing, folder: &Path, context: &[String], scan: Option<&SendCheckReport>, unscanned: &[String], how: ApprovedHow) -> Option<RunApproval> {
    let earlier = how == ApprovedHow::Remembered;
    let mut lines = vec![scan_text(scan, unscanned)];
    if how == ApprovedHow::ConfirmedAndRemembered {
        lines.push("이 세션 동안 다시 묻지 않기를 고름".into());
    }
    lines.extend(context.iter().cloned());
    // 서버가 받는 길이에 들게 맥락 끝을 먼저 줄이고 '…'로 줄였다고 적는다(맥락 뒤에 붙는 승인 방식 글이 잘리지 않게). 틀(에이전트 · 모델 · …)의 길이는 맥락 없이 재 본다
    let frame = agents::run_approval(o, folder, &[], earlier)?.text.chars().count();
    let context = clip_marked(&lines.join(" · "), APPROVAL_TEXT_LIMIT.saturating_sub(frame));
    agents::run_approval(o, folder, &[context], earlier)
}

/// 보내기 전 민감정보 검사에 함께 넣을 참고 자료. 실행 준비(`workspace::stage_context`)가 작업 폴더의 `.feedev/context/` 에 두어 에이전트에게 넘기는 것과 같다:
/// 고른 분석의 요약과 AS-IS 원본 사본, 고른 자료실 파일, 고른 AS-IS 저장소 사본. 설계 묶음만 보면 이것들이 검사 없이 외부 모델로 나간다.
/// 뒤쪽 실행기에서 부른다(`download`·`bundle` 은 서버에서 자료실 파일과 저장소 사본을 받는다)
fn context_scan_files(sel: &ContextSelection, download: impl Fn(&FileEntry) -> Result<Vec<u8>, String>, bundle: impl Fn(&ProjectRepo) -> Result<feedev_core::RepoBundle, String>) -> Result<Vec<BundleFile>, String> {
    let mut files: Vec<BundleFile> = sel.analysis.as_ref().map(|a| a.scan_files()).unwrap_or_default();
    for f in &sel.files {
        let bytes = download(f).map_err(|err| format!("자료실 파일 {} 을(를) 검사하려고 받지 못했습니다: {err}", f.name))?;
        files.push(BundleFile { path: format!(".feedev/context/files/{}", f.name), bytes });
    }
    for r in &sel.repos {
        let bundle = bundle(r).map_err(|err| format!("AS-IS 저장소 {} 를 검사하려고 받지 못했습니다: {err}", r.path))?;
        for bf in &bundle.files {
            if let Ok(bytes) = STANDARD.decode(bf.content_base64.trim()) {
                files.push(BundleFile { path: format!(".feedev/context/repos/{}/{}", r.path, bf.path), bytes });
            }
        }
    }
    Ok(files)
}

/// 보내기 전 검사에 넣을 것: 설계 묶음, 피드백 반영이면 그 세션의 확정본(에이전트가 맨 먼저 읽는 고객 코멘트 · 작성자), 함께 넘기는 참고 자료.
/// 실행 준비(`workspace::prepare_run`)가 작업 폴더에 두어 에이전트에게 넘기는 것과 같다. 뒤쪽 실행기에서 부른다
fn outgoing_files(api: &Api, slug: &str, folder: &Path, session: Option<&str>, sel: &ContextSelection) -> Result<Vec<BundleFile>, String> {
    let mut files = review_gate::collect_bundle(folder)?;
    if let Some(sid) = session {
        files.extend(workspace::confirmed_scan_files(api, slug, sid, folder)?);
    }
    files.extend(context_scan_files(sel, |f| api.download(slug, &f.id), |r| api.repo_bundle(slug, &r.id))?);
    Ok(files)
}

/// [지시문 복사] 뒤의 알림: 작업 폴더에 둔 설계 묶음 · 확정본 · 참고 자료를 [실행]과 같은 기준으로 검사해, 막힐 값이나 검사하지 못한 파일이 있으면 그 글.
/// 밖의 도구도 대개 외부 모델로 보낸다(구현 화면의 [지시문 복사]와 같은 꼴로 알린다). `has_response` 는 그 세션에 처리 결과가 있는지(고칠 곳 안내가 달라진다)
fn staged_warning(folder: &Path, session: Option<&str>, has_response: bool) -> Option<String> {
    let mut files = match review_gate::collect_bundle(folder) {
        Ok(files) => files,
        Err(err) => return Some(format!("보내기 전 민감정보 검사를 하지 못했습니다({err}). 그 도구가 외부 모델로 보내기 전에 넘기는 파일을 직접 확인하십시오.")),
    };
    files.extend(workspace::staged_scan_files(folder, session));
    copy_warning(&review_gate::scan_outgoing(&files), &unscanned_files(&files), has_response)
}

/// [지시문 복사] 뒤의 경고 글. 걸린 것이 없으면 없다
fn copy_warning(scan: &SendCheckReport, unscanned: &[String], has_response: bool) -> Option<String> {
    let mut parts = Vec::new();
    if scan.blocked {
        let shown: Vec<String> = scan.blocks.iter().take(3).map(|b| format!("{}:{} {}", b.file, b.line, b.reason)).collect();
        parts.push(format!(
            "민감정보 검사: 차단 {}건 — {}. 그 도구가 외부 모델로 보내기 전에 그 값을 예시 값으로 바꾸거나 그 참고 자료를 빼고 다시 복사하십시오.{}",
            scan.blocks.len(),
            shown.join(" / "),
            blocked_hint(scan, has_response)
        ));
    }
    if !unscanned.is_empty() {
        parts.push(format!("{}. 그 도구가 이 파일을 읽어 외부 모델로 보낼 수 있으니 내용을 직접 확인하십시오.", unscanned_line(unscanned)));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// 서버가 실행 기록에 남기는 승인 글의 길이(서버 runs.rs `approval_of` 의 2,000자)
const APPROVAL_TEXT_LIMIT: usize = 2_000;
/// 서버가 실행 기록에 남기는 바뀐 파일 수(서버 runs.rs `finish_run` 의 300개). 넘는 것은 보내지 않는다(본문 한도 안에 들게)
const CHANGED_FILES_LIMIT: usize = 300;

/// `max` 글자를 넘으면 끝을 줄이고 '…'로 줄였다고 알린다(서버가 말없이 자르지 않게 먼저 줄인다)
fn clip_marked(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 실행 기록에 실을 지시문. 서버는 앞 16,000자만 남기고 잘랐다고 적는다. 서버의 본문 한도(256KB)에 걸려 기록과 승인이 통째로 빠지지 않게,
/// 서버가 자른 표시를 붙일 만큼만 더 남기고 앞에서 줄여 보낸다(에이전트에게는 지시문 전체를 보낸다)
fn record_prompt(prompt: &str) -> String {
    prompt.chars().take(PROMPT_RECORD_LIMIT + 1_000).collect()
}

/// 실행 기록을 남기지 못했을 때 로그에 남길 글(실행은 이어 간다)
fn record_failed_line(err: &str, approved: bool) -> String {
    let what = if approved { "이 실행과 실행 전 승인" } else { "이 실행" };
    format!("실행 기록을 남기지 못했습니다({err}). 작업은 이어 가지만 [실행 · 독립 리뷰 이력]에 {what}이 남지 않습니다.")
}

/// 앞서 '다시 묻지 않기'로 승인한 보낼 곳이면 확인 창 없이 돌린다. 그래도 민감정보 검사는 하며, 막힌 것이 있거나 검사하지 못했거나
/// 내용을 보지 못한 파일(압축 문서 · 그림 등)이 있으면 확인 창을 띄운다
fn skip_confirmation(remembered: bool, scan: Option<&SendCheckReport>, unscanned: &[String]) -> bool {
    remembered && scan.is_some_and(|s| !s.blocked) && unscanned.is_empty()
}

/// 서버가 결과(`outcome`)를 알리지 않으면(예전 서버) PR 주소가 있는지로 가린다
fn submission_outcome<'a>(outcome: &'a str, change_url: &str) -> &'a str {
    match outcome.trim() {
        "" if change_url.is_empty() => "partial",
        "" => "created",
        other => other,
    }
}

/// 서버가 알린 다음 할 일(`next_step`)을 보일 글로 다듬는다(끝 마침표만 맞추고 글은 그대로). 새로 만든 PR(`created`)이면 할 일만 오므로
/// '다음:'을 붙이고, 나머지(`updated` · `same` · `partial`)는 결과를 먼저 말하는 글이라 그대로 둔다. 서버가 알리지 않았으면 빈 글
fn next_step_text(outcome: &str, step: &str) -> String {
    let step = step.trim().trim_end_matches('.').trim_end();
    match (step.is_empty(), outcome) {
        (true, _) => String::new(),
        (false, "created") => format!("다음: {step}."),
        (false, _) => format!("{step}."),
    }
}

/// Git 저장소에 올린 결과의 알림 글과, 오류 색으로 보일지(가지만 올라가고 PR 을 만들지 못한 `partial`).
/// 서버가 알린 결과와 다음 할 일(`next_step`)을 그대로 쓴다. 서버의 글이 이미 말하는 것(같은 내용 · 열린 PR 에 반영)은 앞에서 되풀이하지 않는다
fn submission_notice(sub: &WorkSubmission) -> (String, bool) {
    let outcome = submission_outcome(&sub.outcome, &sub.change_url);
    let pr = if sub.change_number.is_empty() { "PR".to_string() } else { format!("PR #{}", sub.change_number) };
    let head = match outcome {
        "partial" => format!("가지 {} 에는 올렸지만 PR 은 만들지 못했습니다: {}.", sub.branch, if sub.error.trim().is_empty() { "까닭을 받지 못했습니다" } else { sub.error.trim() }),
        "same" => format!("앞서 올린 결과입니다(가지 {} · {pr}: {}).", sub.branch, sub.change_url),
        "updated" => format!("가지 {} 의 내용을 새로 바꿨습니다({pr}: {}).", sub.branch, sub.change_url),
        _ => format!("가지 {} 에 올리고 {pr}도 만들었습니다: {}.", sub.branch, sub.change_url),
    };
    let step = next_step_text(outcome, &sub.next_step);
    let next = match (step.is_empty(), outcome) {
        (true, "partial") => " 아래 [PR만 다시 만들기]로 같은 가지에 PR 만 다시 만드십시오.".to_string(),
        (true, _) => " 다음: 호스트에서 리뷰·병합된 뒤 [동기화]를 누르면 새 버전이 [설계 검토]에 보입니다.".to_string(),
        (false, "partial") => format!(" {step} 아래 [PR만 다시 만들기]로 바로 다시 만들 수도 있습니다."),
        (false, _) => format!(" {step}"),
    };
    (format!("{head}{next}"), outcome == "partial")
}

/// PR 카드에 보일 다음 할 일 한 줄. 서버가 알린 글(`next_step_text`)을 쓰고, 예전 기록(서버가 알리지 않음)은 앱의 안내를 쓴다.
/// 가지만 올라간 때(서버가 알리지 않았으면)는 [PR만 다시 만들기] 줄이 그 일을 대신하므로 비운다
fn submission_next_line(outcome: &str, next_step: &str, change_url: &str) -> String {
    let step = next_step_text(outcome, next_step);
    if !step.is_empty() {
        return step;
    }
    if outcome == "partial" || change_url.is_empty() {
        return String::new();
    }
    "다음: 호스트에서 리뷰·병합된 뒤 위 [작업본 · 검증]의 [동기화]를 누르면 새 버전이 [설계 검토]에 보입니다.".into()
}

/// 처리 결과로 보낼 한 줄(코멘트 하나)의 값
struct ResponseValue<'a> {
    id: &'a str,
    internal: bool,
    status: usize,
    note: String,
    refs: &'a [String],
}

/// 처리 결과 항목을 만든다. 글이 빈 내부 메모 줄은 넣지 않는다(고객에게 보이지 않아 적지 않아도 된다).
/// 고객에게 보이는 줄은 글이 있어야 한다(서버 PUT 과 Git 저장소로 올리는 길 모두 빈 글을 막는다)
fn response_items(rows: &[ResponseValue], version: &str) -> Result<serde_json::Map<String, Value>, String> {
    let mut items = serde_json::Map::new();
    for row in rows {
        let note = row.note.trim();
        if note.is_empty() {
            if row.internal {
                continue;
            }
            return Err(format!("{}: 처리 결과의 글을 적으십시오(고객에게 보이는 코멘트입니다)", row.id));
        }
        let status = RESPONSE_STATUSES.get(row.status).copied().unwrap_or(RESPONSE_STATUSES[0]);
        let mut item = json!({ "status": status, "note": note });
        if status == "반영" && !version.is_empty() {
            item["version"] = json!(version);
        }
        if !row.refs.is_empty() {
            item["refs"] = json!(row.refs);
        }
        items.insert(row.id.to_string(), item);
    }
    Ok(items)
}

/// 처리 결과의 내부 메모 묶음 안내. 서버에 바로 저장하면 내부 메모의 글은 적지 않아도 되고 내부 표기 검사도 받지 않는다.
/// Git 저장소로 올리는 처리 결과(로컬 작업 공간)는 파일 전체가 검사를 받으므로, 적은 내부 메모의 글도 내부 표기 없이 써야 한다(server gitapi)
fn internal_responses_hint(git_pr_path: bool) -> &'static str {
    if git_pr_path {
        "내부 메모는 고객에게 보이지 않으므로 처리 결과를 적지 않아도 됩니다(비워 두면 처리 결과에 넣지 않습니다). 다만 Git 저장소로 올리는 처리 결과는 파일 전체가 검사를 받으므로, 글을 적으면 도구 이름·작업 방식 같은 내부 표기를 쓰지 마십시오."
    } else {
        "내부 메모는 고객에게 보이지 않으므로 처리 결과를 적지 않아도 됩니다(비워 두면 처리 결과에 넣지 않습니다). 적으면 내부용 보기에서만 보입니다."
    }
}

/// 버전 카드의 안내: 무엇이 고객 화면에 보이는지. 고객이 받는 검토 상태에는 버전의 이름·설명만 있고 메모는 빠진다(서버 review.rs).
/// 메모도 버전 기록(versions/<버전>/manifest.json)에 남고 같은 내부 표기 검사를 받는다(core version.rs)
fn version_visibility(customer_versions_unset: bool) -> String {
    let rule = "이름·설명·메모에 도구 이름, 작업 방식, PR 번호를 넣지 마세요.";
    if customer_versions_unset {
        format!("새 버전은 고객에게 즉시 공개됩니다. 공개 범위는 [프로젝트 설정]에서 변경하세요. {rule}")
    } else {
        rule.to_string()
    }
}

/// 버전에 적은 세션 가운데 이 프로젝트의 세션 목록에 없는 것
fn unknown_sessions(asked: &[String], known: &[&str]) -> Vec<String> {
    asked.iter().filter(|id| !known.contains(&id.as_str())).cloned().collect()
}

/// 앞 `n` 글자(커밋 · 지문 · 대화 번호를 줄여 보일 때). 글자 경계에서 자른다(설정 파일·서버에서 온 값이 ASCII 가 아니어도 멈추지 않게)
fn abbrev(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or(text, |(i, _)| &text[..i])
}

/// Git 설계 저장소를 서버가 아직 쓸 수 있게 받지 못했을 때의 안내(설계 검토 · 설계 작업 화면이 같은 말을 쓴다)
pub fn design_repo_unready_hint() -> String {
    format!("설계 원본 저장소가 아직 준비되지 않았습니다(받아 오는 중이거나 design/·versions/가 없음). [{}]에서 동기화 상태와 경고를 확인하십시오.", crate::app::menu_label("repos"))
}

/// 메뉴로 가는 단추의 글. 왼쪽 메뉴와 같은 이름에, 끝소리에 맞춰 '로'·'으로'를 붙인다(예: 분석 · 설계로, 설계 작업으로)
pub fn go_label(menu: &str) -> String {
    let label = crate::app::menu_label(menu);
    let particle = match label.chars().last() {
        Some(c @ '가'..='힣') => match (c as u32 - 0xAC00) % 28 {
            // 받침이 없거나 ㄹ 이면 '로'
            0 | 8 => "로",
            _ => "으로",
        },
        _ => "로",
    };
    format!("{label}{particle}")
}

#[derive(Clone)]
enum ReviewerChoice {
    Llm { id: String, label: String, model: String, preset: String, external: bool },
    Cli { agent_id: &'static str, label: String, external: bool },
}

impl ReviewerChoice {
    fn key(&self) -> String {
        match self {
            Self::Llm { id, .. } => format!("llm:{id}"),
            Self::Cli { agent_id, .. } => format!("cli:{agent_id}"),
        }
    }
    fn display(&self) -> String {
        match self {
            Self::Llm { label, model, external, .. } => format!("{label} ({model} · {})", if *external { "외부" } else { "로컬" }),
            Self::Cli { label, external, .. } => format!("{label} (읽기 전용 · {})", if *external { "외부" } else { "로컬" }),
        }
    }
    fn is_external(&self) -> bool {
        match self {
            Self::Llm { external, .. } | Self::Cli { external, .. } => *external,
        }
    }
    fn same_family_as(&self, writer_agent: Option<&str>) -> bool {
        let Some(writer) = writer_agent else { return false };
        match (writer, self) {
            ("claude", Self::Cli { agent_id: "claude", .. }) => true,
            ("claude", Self::Llm { preset, .. }) if preset == "anthropic" || preset == "anthropic-compatible" => true,
            ("codex", Self::Cli { agent_id: "codex", .. }) => true,
            ("codex", Self::Llm { preset, .. }) if preset == "openai" => true,
            ("gemini", Self::Llm { preset, .. }) if preset == "gemini" => true,
            _ => false,
        }
    }
}

pub struct WorkView {
    api: Api,
    slug: String,
    permissions: Vec<String>,
    /// 이 프로젝트에서 열 수 있는 메뉴(안내의 이동 단추를 그 메뉴가 있을 때만 둔다)
    menus: Vec<String>,
    /// 로그인한 사람이 시스템 관리자인지(이 컴퓨터 서버면 설계 폴더를 정할 수 있다). 앱 틀이 알려 준다
    system_admin: bool,
    status: Option<DesignStatus>,
    /// Git 프로젝트 또는 원격 서버일 때 이 컴퓨터에 둔 설계 작업 폴더
    local_workspace: Option<PathBuf>,
    local_status: Option<version::Status>,
    check: Option<CheckResult>,
    figure_report: Option<FigureReport>,
    browser_report: Option<BrowserVerifyReport>,
    diff: WorkspaceDiff,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
    // 버전
    v_id: Entity<InputState>,
    v_title: Entity<InputState>,
    v_based: Entity<InputState>,
    v_sessions: Entity<InputState>,
    v_note: Entity<InputState>,
    ask_checkout: Option<String>,
    // 에이전트 + 모델 선택기 + 컨텍스트
    model_picker: Entity<ModelPicker>,
    _picker_sub: Subscription,
    found: Vec<(&'static str, Detected)>,
    scanned: bool,
    agent: Option<&'static str>,
    resume_session: bool,
    /// 이 컴퓨터에서 끝낸 이전 Claude 대화(이어가기 후보). 서버의 다른 사람 실행은 고르지 않는다
    last_agent_session: Option<AgentSessionMark>,
    inbox: Vec<InboxItem>,
    files: Vec<FileEntry>,
    selected_files: BTreeSet<String>,
    /// 참고 자료, 독립 리뷰, 이전 버전과 이력의 펼침 상태
    expanded: BTreeSet<&'static str>,
    asis_repos: Vec<ProjectRepo>,
    selected_repos: BTreeSet<String>,
    /// 최근 분석 결과로 만든 에이전트 맥락(analysis.md)과, 분석에 쓴 이 컴퓨터의 AS-IS 폴더
    analysis_ctx: Option<workspace::AnalysisContext>,
    as_is_folder: Option<PathBuf>,
    use_analysis: bool,
    task_session: Option<String>,
    instruction: Entity<TextareaState>,
    show_prompt: bool,
    running: Option<Running>,
    log: Vec<String>,
    finished: Option<String>,
    /// 마지막 실행에서 에이전트가 남긴 답(한 일 · 확인하지 못한 것)
    finished_answer: Option<String>,
    /// 외부 모델로 보내기 전 확인
    pending_start: Option<PendingStart>,
    remember_outgoing: bool,
    /// [지시문 복사] 뒤 밖의 도구로 돌리는 중
    external: Option<ExternalRun>,
    /// 맡기려고 준비하는 중인 것(에이전트 이름 또는 '밖의 도구'): 보내기 전 검사 → 실행 준비 → 실행 기록. 그동안에도 앱이 이 화면을 붙들어 둔다
    starting: Option<String>,
    /// 도는 실행(에이전트 · 밖의 도구)의 소식을 몇 분마다 서버에 보내는 일. 실행이 끝나면 버린다(버리면 멈춘다)
    progress: Option<Task<()>>,
    /// 프로젝트를 나가거나 로그아웃하려고 멈추는 중(다시 묻지 않는다)
    leaving: bool,
    // 체크포인트 · 되돌리기
    checkpoints: Vec<CheckpointMeta>,
    diff_against: Option<String>,
    ask_rollback: Option<String>,
    expanded_diff: BTreeSet<String>,
    /// 서버 작업본으로 바꾸기 전 확인(사라질 로컬 변경)
    ask_pull: Option<LocalChanges>,
    /// 작업 공간을 받은 때의 기준 커밋(.feedev/base-manifest.json)
    base_commit: Option<String>,
    // 독립 리뷰
    reviewers: Vec<ReviewerChoice>,
    reviewer_key: Option<String>,
    review_model: Entity<InputState>,
    /// 그릴 때 쓰는 이 컴퓨터 설정(받아 둔 모델 목록 · 실행 정책). 에이전트 · 리뷰어를 찾을 때 읽어 둔다(그리는 중에는 파일을 읽지 않는다)
    local_snapshot: local_settings::LocalSettings,
    review_bundle: Option<Vec<BundleFile>>,
    review_scan: Option<SendCheckReport>,
    review_approval: Entity<InputState>,
    review_busy: bool,
    review_result: Option<(ReviewResult, String)>,
    // 처리 결과
    resp_session: Option<Session>,
    resp_rows: Vec<ResponseRow>,
    resp_plan: Entity<InputState>,
    resp_version: Entity<InputState>,
    // 버전: 고객에게 보일 버전을 정하지 않았는지(관리 권한이 있을 때만 안다)
    customer_versions_unset: Option<bool>,
    // 내보내기
    export_internal: bool,
    export_shots: bool,
    // Git 작업 PR
    pr_branch: Entity<InputState>,
    pr_title: Entity<InputState>,
    pr_desc: Entity<InputState>,
    pr_version: Entity<InputState>,
    pr_session: Entity<InputState>,
    last_submission: Option<WorkSubmissionMark>,
    // DB 영속화 이력
    runs: Vec<AgentRun>,
    expanded_run: Option<String>,
    reviews: Vec<DesignReviewRecord>,
}

impl EventEmitter<OpenMenu> for WorkView {}
impl EventEmitter<crate::review::OpenSourceModal> for WorkView {}

impl WorkView {
    /// `system_admin`: 로그인한 사람이 시스템 관리자인지(앱 틀이 가진 내 정보로 알려 준다. 화면이 따로 묻지 않는다)
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = local_settings::load();
        let saved_ws = settings.workspace_for(&api.server, &project.summary.slug);
        let last_agent_session = settings.agent_session_for(&api.server, &project.summary.slug).cloned();
        let last_submission = settings.work_submission_for(&api.server, &project.summary.slug).cloned();
        let as_is_folder = settings.as_is_workspace_for(&api.server, &project.summary.slug).filter(|p| p.is_dir());
        let customer_versions_unset = project.settings.as_ref().map(|s| s.customer_versions.is_empty());
        let handed = take_handed_session(&project.summary.slug);
        let menus = project.menu.iter().filter(|m| m.stage == "ready").map(|m| m.id.clone()).collect();
        // 작업을 맡길 에이전트 · 모델 · 추론 강도는 인라인 모델 선택기에서 고른다(작업 명령이 있는 에이전트만)
        let model_picker = cx.new(|cx| ModelPicker::new(true, window, cx));
        let _picker_sub = cx.subscribe_in(&model_picker, window, |this, picker, _: &ModelPickerEvent, window, cx| {
            let next_agent = picker.read(cx).selected_agent();
            let agent_changed = this.agent != next_agent;
            this.agent = next_agent;
            if agent_changed {
                // 작성 에이전트를 바꾸면, 그와 같은 계열의 리뷰어를 고른 채였을 때 다른 계열로 바꾼다(실행 정책의 '교차 계열 리뷰어 우선')
                let prefer_cross = local_settings::load().policy.prefer_cross_family_reviewer;
                if prefer_cross
                    && let Some(cur) = this.selected_reviewer()
                    && cur.same_family_as(this.agent)
                    && let Some(alt) = this.reviewers.iter().find(|r| !r.same_family_as(this.agent)).cloned()
                {
                    this.select_reviewer(&alt, window, cx);
                }
            }
            cx.notify();
        });
        let mut this = Self {
            api,
            slug: project.summary.slug,
            permissions: project.permissions,
            menus,
            system_admin,
            status: None,
            local_workspace: saved_ws,
            local_status: None,
            check: None,
            figure_report: None,
            browser_report: None,
            diff: WorkspaceDiff::default(),
            error: None,
            notice: None,
            busy: false,
            v_id: cx.new(|cx| InputState::new(window, cx).placeholder("예: v0.2")),
            v_title: cx.new(|cx| InputState::new(window, cx).placeholder("예: 1차 협의 반영")),
            v_based: cx.new(|cx| InputState::new(window, cx).placeholder("기준 버전(없으면 비움)")),
            v_sessions: cx.new(|cx| InputState::new(window, cx).placeholder("여러 세션은 쉼표로 구분")),
            v_note: cx.new(|cx| InputState::new(window, cx).placeholder("선택 사항")),
            ask_checkout: None,
            model_picker,
            _picker_sub,
            found: Vec::new(),
            scanned: false,
            agent: None,
            resume_session: false,
            last_agent_session,
            inbox: Vec::new(),
            files: Vec::new(),
            selected_files: BTreeSet::new(),
            expanded: BTreeSet::new(),
            asis_repos: Vec::new(),
            selected_repos: BTreeSet::new(),
            analysis_ctx: None,
            as_is_folder,
            use_analysis: true,
            task_session: handed,
            instruction: cx.new(|cx| TextareaState::new(window, cx).rows(5).placeholder("예: 자료실의 요구사항에 맞춰 로그인 화면과 회원가입 흐름을 설계해 줘.")),
            show_prompt: false,
            running: None,
            log: Vec::new(),
            finished: None,
            finished_answer: None,
            pending_start: None,
            remember_outgoing: false,
            external: None,
            starting: None,
            progress: None,
            leaving: false,
            checkpoints: Vec::new(),
            diff_against: None,
            ask_rollback: None,
            expanded_diff: BTreeSet::new(),
            ask_pull: None,
            base_commit: None,
            reviewers: Vec::new(),
            reviewer_key: None,
            review_model: cx.new(|cx| InputState::new(window, cx).placeholder("리뷰에 사용할 모델 ID")),
            local_snapshot: settings.clone(),
            review_bundle: None,
            review_scan: None,
            review_approval: cx.new(|cx| InputState::new(window, cx).placeholder("예: 김담당: 외부 모델 전송 승인")),
            review_busy: false,
            review_result: None,
            resp_session: None,
            resp_rows: Vec::new(),
            resp_plan: cx.new(|cx| InputState::new(window, cx).placeholder("작업 요약. 예: 코멘트 3건 반영, 1건 범위 검토")),
            resp_version: cx.new(|cx| InputState::new(window, cx).placeholder("결과 버전. 예: v0.2")),
            customer_versions_unset,
            export_internal: false,
            export_shots: false,
            pr_branch: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 feedev/work-<시각> 자동 생성")),
            pr_title: cx.new(|cx| InputState::new(window, cx).placeholder("예: 1차 협의 피드백 반영 및 v0.2 생성")),
            pr_desc: cx.new(|cx| InputState::new(window, cx).placeholder("PR 설명 메모(선택)")),
            pr_version: cx.new(|cx| InputState::new(window, cx).placeholder("함께 올릴 새 버전(선택, 예: v0.2)")),
            pr_session: cx.new(|cx| InputState::new(window, cx).placeholder("함께 올릴 처리 결과 세션(선택)")),
            last_submission,
            runs: Vec::new(),
            expanded_run: None,
            reviews: Vec::new(),
        };
        this.refresh(window, cx);
        this.scan(window, cx);
        #[cfg(debug_assertions)]
        this.dev_script(window, cx);
        this
    }

    /// 즐겨찾기(★) 모델을 다음 것으로 바꾼다(모델 선택기의 [순환]과 같다). 앱 틀의 단축키(⌥M)에 이을 자리다(아직 잇지 않음)
    #[allow(dead_code)]
    pub fn cycle_favorite_model(&mut self, cx: &mut Context<Self>) {
        self.model_picker.update(cx, |mp, cx| {
            let _ = mp.cycle_favorite(cx);
        });
    }

    /// 이 컴퓨터의 에이전트 · 모델 설정을 다시 읽고 에이전트 · 리뷰어를 다시 찾는다(붙들어 둔 화면으로 돌아올 때)
    pub fn reload_local_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model_picker.update(cx, |mp, cx| mp.reload_settings(cx));
        self.scan(window, cx);
    }

    fn can(&self, permission: &str) -> bool {
        feedev_core::has(&self.permissions, permission)
    }
    fn fail(&mut self, err: String) {
        #[cfg(debug_assertions)]
        eprintln!("[dev] 설계 작업 오류: {err}");
        self.busy = false;
        self.review_busy = false;
        self.notice = None;
        self.error = Some(err);
    }
    fn done(&mut self, notice: impl Into<String>) {
        let notice = notice.into();
        #[cfg(debug_assertions)]
        eprintln!("[dev] 설계 작업: {notice}");
        self.busy = false;
        self.review_busy = false;
        self.error = None;
        self.notice = Some(notice);
    }

    /// 서버 컴퓨터의 폴더를 이 컴퓨터에서 직접 다루는 모드인지
    fn server_folder_mode(&self) -> bool {
        self.api.is_local() && self.status.as_ref().is_some_and(|s| s.source == "folder" && s.can_work && s.folder.as_deref().is_some_and(|f| Path::new(f).is_dir()))
    }

    /// 에이전트·로컬 검증·독립 리뷰가 일할 이 컴퓨터의 폴더(서버 로컬 폴더 우선, 아니면 Git/원격용 로컬 작업 공간)
    fn active_folder(&self) -> Option<PathBuf> {
        if self.server_folder_mode() {
            return self.status.as_ref()?.folder.as_ref().map(PathBuf::from);
        }
        self.local_workspace.clone().filter(|p| p.is_dir())
    }

    /// 서버 폴더가 아니라 로컬 작업 공간(Git 프로젝트 등)에서 직접 작업 중인지
    fn local_workspace_mode(&self) -> bool {
        !self.server_folder_mode() && self.active_folder().is_some()
    }

    fn effective_has_design(&self, status: &DesignStatus) -> bool {
        if self.local_workspace_mode() {
            self.local_status.as_ref().is_some_and(|s| s.has_design)
        } else {
            status.has_design
        }
    }

    fn effective_same_as(&self, status: &DesignStatus) -> Option<String> {
        if self.local_workspace_mode() {
            self.local_status.as_ref().and_then(|s| s.same_as.clone())
        } else {
            status.same_as.clone()
        }
    }

    fn effective_versions(&self, status: &DesignStatus) -> Vec<version::Manifest> {
        if !self.local_workspace_mode() {
            return status.versions.clone();
        }
        let mut by_id: std::collections::BTreeMap<String, version::Manifest> = std::collections::BTreeMap::new();
        for m in &status.versions {
            by_id.insert(m.id.clone(), m.clone());
        }
        if let Some(local) = &self.local_status {
            for m in &local.versions {
                by_id.insert(m.id.clone(), m.clone());
            }
        }
        let mut merged: Vec<version::Manifest> = by_id.into_values().collect();
        merged.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
        merged
    }

    fn refresh_local_state(&mut self) {
        // 설계 폴더 내용이 바뀌었을 수 있으므로 이전 전송 판정 묶음 캐시를 비운다
        self.review_bundle = None;
        self.review_scan = None;
        if let Some(folder) = self.active_folder() {
            self.checkpoints = workspace::list_checkpoints(&folder);
            if self.diff_against.as_ref().is_some_and(|id| !self.checkpoints.iter().any(|c| &c.id == id)) {
                self.diff_against = None;
            }
            self.diff = workspace::compute_diff_against(&folder, self.diff_against.as_deref());
            self.local_status = version::status(&folder).ok();
            self.base_commit = workspace::load_base_manifest(&folder).map(|m| m.head_commit).filter(|c| !c.is_empty());
        } else {
            self.checkpoints.clear();
            self.diff = WorkspaceDiff::default();
            self.local_status = None;
            self.base_commit = None;
        }
    }

    /// 에이전트에게 넘길 참고 자료로 고른 것
    fn context_selection(&self) -> ContextSelection {
        let analysis = self.analysis_ctx.clone().filter(|_| self.use_analysis);
        ContextSelection {
            files: self.files.iter().filter(|f| self.selected_files.contains(&f.id)).cloned().collect(),
            repos: self.asis_repos.iter().filter(|r| self.selected_repos.contains(&r.id)).cloned().collect(),
            analysis,
        }
    }

    /// 이어 갈 이전 Claude 대화: 스위치를 켰고, 이 컴퓨터에서 이 폴더로 끝낸 대화가 있을 때만
    fn resume_target(&self, agent_id: &str, folder: &Path) -> Option<String> {
        (self.resume_session && agent_id == "claude").then(|| self.last_agent_session.as_ref().filter(|m| Path::new(&m.folder) == folder).map(|m| m.session_id.clone())).flatten()
    }

    /// 지금 화면과 설정으로 돌릴 입력과 그 에이전트 · 보낼 곳. 에이전트와 그 설정은 모델 선택기에서 고른 것(이 작업에만 바꾼 모델 · 연결 · 추론 강도 포함)이다.
    /// 작업 폴더나 에이전트(실행 파일)가 없으면 까닭
    fn inputs_now(&self, cx: &App) -> Result<(StartInputs, &'static AgentDef, Outgoing), String> {
        let folder = self.active_folder().ok_or_else(|| NO_WORK_FOLDER.to_string())?;
        let picker = self.model_picker.read(cx);
        if picker.selected_agent().is_none() {
            return Err(no_agent_message());
        }
        let chosen = picker.resolve_for_run()?;
        let def = chosen.agent_def;
        let outgoing = agents::outgoing(def, &chosen.settings, chosen.connection.as_ref(), false);
        let resume = self.resume_target(def.id, &folder);
        Ok((StartInputs { agent_id: def.id, outgoing_key: outgoing.key.clone(), folder, selection: self.context_selection(), resume, checked_design: None, checked_contents: None }, def, outgoing))
    }

    /// 그 세션에 처리 결과가 있는지(서버의 확정된 피드백 목록 기준). 있으면 공유를 취소할 수 없어 확정본을 고치는 길이 다르다
    fn session_has_response(&self, session: Option<&str>) -> bool {
        session.is_some_and(|sid| self.inbox.iter().any(|i| i.session_id == sid && i.has_response))
    }

    /// 검사·확인한 입력과 견주어 지금 바뀐 것(없으면 없다)
    fn changed_since(&self, confirmed: &StartInputs, cx: &App) -> Option<String> {
        match self.inputs_now(cx) {
            Ok((now, _, _)) => what_changed(confirmed, &now),
            Err(_) => Some("작업 폴더 · 에이전트".into()),
        }
    }

    /// 맡기려고 준비하거나(검사 · 실행 준비) 확인 창이 답을 기다리는 중인지. 그동안에는 넘길 것(에이전트 · 참고 자료 · 할 일 · 폴더)을 바꾸지 못하게 한다
    fn confirming(&self) -> bool {
        self.starting.is_some() || self.pending_start.is_some()
    }

    /// 프로젝트를 나가거나 로그아웃하기 전에 물을 말. 맡은 실행(에이전트 · 밖의 도구)이 없으면 없다.
    /// 프로젝트 안의 다른 메뉴로 옮기는 것은 묻지 않는다(앱이 이 화면을 붙들어 두어 실행이 이어진다)
    pub fn leave_warning(&self) -> Option<String> {
        if self.leaving {
            return None;
        }
        if let Some(run) = &self.running {
            let mins = run.started.elapsed().as_secs() / 60;
            return Some(format!("{} 이(가) 설계 작업 폴더에서 일하는 중입니다({mins}분째). 프로젝트를 나가거나 로그아웃하면 이 작업이 멈춥니다.", run.agent_label));
        }
        if let Some(ext) = &self.external {
            let mins = ext.started.elapsed().as_secs() / 60;
            return Some(format!("밖의 도구로 돌리는 설계 작업이 있습니다({mins}분째). 프로젝트를 나가거나 로그아웃하면 [밖에서 끝냈음]으로 검사·Diff를 이을 수 없고 실행 기록은 '멈춤'으로 남습니다."));
        }
        self.starting.as_ref().map(|agent| format!("{agent} 에게 맡길 준비를 하는 중입니다. 프로젝트를 나가거나 로그아웃하면 이 작업은 시작하지 않습니다."))
    }

    /// 프로젝트를 나가거나 로그아웃하려고 멈춘다. 실행 기록은 화면이 닫힐 때 '멈춤'으로 남긴다
    pub fn stop_for_leaving(&mut self, cx: &mut Context<Self>) {
        self.leaving = true;
        if let Some(run) = &self.running {
            run.handle.stop();
            self.log.push("프로젝트를 나가려고 멈추는 중…".into());
        }
        cx.notify();
    }

    /// 프로젝트를 나가거나 로그아웃할 때: 맡은 실행(에이전트 · 밖의 도구)을 멈추고, 실행 기록을 '멈춤'으로 마칠 일을 꺼낸다(뒤쪽 줄기에서 돌린다).
    /// 로그아웃은 이 일을 마친 뒤에 서버에서 로그아웃해야 기록을 마칠 수 있다(로그인이 먼저 닫히면 기록이 '진행 중'으로 남는다).
    /// 꺼낸 뒤에는 이 화면이 버려져도 다시 보내지 않는다. 맡은 실행이 없으면 없다
    pub fn take_leave_job(&mut self) -> Option<Box<dyn FnOnce() + Send>> {
        // 소식 보내기도 멈춘다(마친 기록에 진행 소식을 보내지 않게)
        self.progress = None;
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let Some(run) = self.running.take() else {
            // 밖의 도구로 돌리던 기록도 '진행 중'으로 남기지 않는다(이 화면이 사라지면 [밖에서 끝냈음]으로 이을 수 없다)
            let run_id = self.external.take().and_then(|ext| ext.run_id)?;
            return Some(Box::new(move || finish_stopped(&api, &slug, &run_id, EXTERNAL_LEFT_SUMMARY)));
        };
        run.handle.stop();
        if run.agent_id == "claude"
            && let Some(sid) = &run.session_id
        {
            let mark = AgentSessionMark { agent: run.agent_id.to_string(), session_id: sid.clone(), at: Utc::now().to_rfc3339(), folder: run.folder.to_string_lossy().into_owned() };
            let mut settings = local_settings::load();
            settings.set_agent_session(&self.api.server, &self.slug, Some(mark));
            let _ = local_settings::save(&settings);
        }
        let tail = log_tail(&self.log);
        Some(Box::new(move || {
            // 멈추라는 말을 들은 도구가 끝날 틈을 조금 준다
            std::thread::sleep(Duration::from_millis(300));
            workspace::mark_after_run(&run.folder, &run.checkpoint_id);
            let diff = workspace::compute_diff_against(&run.folder, Some(&run.checkpoint_id));
            if let Some(run_id) = &run.run_id {
                let _ = api.finish_run(
                    &slug,
                    run_id,
                    &FinishAgentRun {
                        status: "stopped".into(),
                        exit_code: None,
                        duration_ms: run.started.elapsed().as_millis() as i64,
                        agent_session_id: run.session_id.clone().unwrap_or_default(),
                        model: run.model.clone().unwrap_or_default(),
                        cost_usd: run.cost_usd,
                        turns: run.turns,
                        check_passed: None,
                        check_summary: "프로젝트를 나가 멈춤(검사하지 않음)".into(),
                        changed_files: diff.changes.iter().take(CHANGED_FILES_LIMIT).map(|c| c.path.clone()).collect(),
                        log_tail: tail,
                        summary: client::run_summary(run.final_text.as_deref().unwrap_or("")),
                    },
                );
            }
        }))
    }

    /// 앱 위쪽 띠에 보일 실행. 맡은 실행이 없고 끝난 결과도 없으면 없다
    pub fn run_band(&self) -> Option<RunBand> {
        if let Some(run) = &self.running {
            return Some(RunBand::Agent { agent: run.agent_label.to_string(), minutes: run.started.elapsed().as_secs() / 60 });
        }
        if let Some(ext) = &self.external {
            return Some(RunBand::External { minutes: ext.started.elapsed().as_secs() / 60 });
        }
        if let Some(agent) = &self.starting {
            return Some(RunBand::Preparing { agent: agent.clone() });
        }
        if let Some(p) = &self.pending_start {
            return Some(RunBand::Confirm { agent: p.outgoing.agent.clone() });
        }
        self.finished.as_ref().map(|_| RunBand::Finished)
    }

    /// 앱이 이 화면을 붙들어 두어야 하는지: 에이전트가 일하거나 밖의 도구로 돌리는 중이거나, 맡기려고 준비하거나 보내기 전 확인을 기다리는 중이다
    /// (화면을 버리면 도는 작업은 멈추고, 준비 중인 작업은 시작하지 않는다)
    pub fn keeps_running(&self) -> bool {
        self.running.is_some() || self.external.is_some() || self.starting.is_some() || self.pending_start.is_some()
    }

    /// 앱 위쪽 띠의 [멈추기]: 에이전트를 멈춘다(실행 기록은 '멈춤'으로 남는다)
    pub fn stop_run(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
    }

    /// 앱이 붙들어 둔 이 화면으로 돌아왔다: [설계 검토]에서 넘긴 세션이 있으면(실행 중이 아닐 때) 할 일로 고르고, 현황을 다시 받는다
    pub fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = take_handed_session(&self.slug) {
            if !self.keeps_running() {
                self.task_session = Some(session);
            } else {
                // 맡긴 작업을 바꾸지 않는다. 끝난 뒤 그 세션을 고르게 알린다
                self.notice = Some(format!("{session} 세션을 넘겨받았지만 지금 맡긴 작업이 아직 끝나지 않았습니다. 끝난 뒤 아래 '할 일'에서 {session} 을(를) 고르십시오."));
            }
        }
        self.refresh(window, cx);
        // 다른 메뉴(이 컴퓨터의 연결 설정 등)에 다녀오는 사이 바뀐 에이전트 · 모델 설정을 다시 읽는다(도는 실행은 시작할 때의 설정 그대로 돈다)
        self.reload_local_settings(window, cx);
    }

    // ---- 불러오기 -----------------------------------------------------------

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let can_files = self.can(perm::FILES_READ);
        let can_repos = self.can(perm::REPO_VIEW);
        ui::run_in(
            window,
            cx,
            move || {
                let status = api.design_status(&slug)?;
                let inbox = api.inbox(&slug).unwrap_or_default();
                let files = if can_files { api.files(&slug).unwrap_or_default() } else { Vec::new() };
                let asis_repos = if can_repos {
                    api.project_git(&slug).map(|g| g.repos.into_iter().filter(|r| r.role == "as-is" && r.state == "ready").collect()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                let runs = api.runs(&slug).unwrap_or_default();
                let reviews = api.reviews(&slug).unwrap_or_default();
                // 최근 분석 결과(에이전트 맥락으로 넘긴다). 권한이 없거나 아직 없으면 넘기지 않는다
                let analysis = api.list_analysis(&slug).ok().and_then(|mut list| if list.is_empty() { None } else { Some(list.remove(0)) });
                Ok((status, inbox, files, asis_repos, runs, reviews, analysis))
            },
            |this, res, window, cx| match res {
                Ok((status, inbox, files, asis_repos, runs, reviews, analysis)) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[dev] 설계 작업 상태: {} · 작업 가능 {} · 작업본 {} · 같은 버전 {:?} · 버전 {}개 · 만들 수 있음 {} · 확정된 피드백 {}건", status.source, status.can_work, status.has_design, status.same_as, status.versions.len(), status.can_init, inbox.len());
                    if this.v_based.read(cx).value().is_empty()
                        && let Some(last) = status.versions.last()
                    {
                        let id = last.id.clone();
                        this.v_based.update(cx, |state, cx| state.set_value(id, window, cx));
                    }
                    this.analysis_ctx = analysis.as_ref().map(|r: &AnalysisReportRecord| workspace::analysis_context(r, this.as_is_folder.as_deref()));
                    this.status = Some(status);
                    this.inbox = inbox;
                    this.files = files;
                    this.asis_repos = asis_repos;
                    this.runs = runs;
                    this.reviews = reviews;
                    this.refresh_local_state();
                }
                Err(err) => this.fail(err),
            },
        );
    }

    /// 작업을 맡길 수 있는 에이전트(6종)와 독립 리뷰어(LLM 연결 + 읽기 전용 CLI)를 찾는다
    fn scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ui::run_in(
            window,
            cx,
            || {
                let settings = local_settings::load();
                let dirs = agents::search_dirs();
                let found: Vec<(&'static str, Detected)> = agents::AGENTS.iter().filter(|def| !def.work_args.is_empty()).map(|def| (def.id, agents::detect(def, &settings.agent(def.id), &dirs))).collect();
                Ok((found, settings))
            },
            |this, res, window, cx| {
                if let Ok((found, settings)) = res {
                    let usable = |id: &str| found.iter().any(|(a, d)| *a == id && d.path.is_some() && d.problem.is_empty());
                    this.agent = this
                        .model_picker
                        .read(cx)
                        .selected_agent()
                        .filter(|id| usable(id))
                        .or_else(|| found.iter().map(|(id, _)| *id).find(|id| *id == settings.default_agent && usable(id)))
                        .or_else(|| found.iter().map(|(id, _)| *id).find(|id| usable(id)));

                    let mut reviewers = Vec::new();
                    for c in &settings.llm {
                        let fallback_model = if !c.model.trim().is_empty() {
                            c.model.trim().to_string()
                        } else if let Some(first_cached) = settings.cached_models.get(&c.id).and_then(|v| v.first()) {
                            first_cached.id.clone()
                        } else if let Some(first_known) = feedev_core::llm::known_models_for(&c.preset).first() {
                            first_known.id.to_string()
                        } else {
                            String::new()
                        };
                        if !fallback_model.is_empty() {
                            reviewers.push(ReviewerChoice::Llm {
                                id: c.id.clone(),
                                label: c.label.clone(),
                                model: fallback_model,
                                preset: c.preset.clone(),
                                external: !c.is_local(),
                            });
                        }
                    }
                    for def in agents::AGENTS.iter().filter(|d| !d.review_args.is_empty()) {
                        if usable(def.id) {
                            let agent_cfg = settings.agent(def.id);
                            let external = settings.connection(&agent_cfg.llm).map(|c| !c.is_local()).unwrap_or(true);
                            reviewers.push(ReviewerChoice::Cli { agent_id: def.id, label: def.label.into(), external });
                        }
                    }
                    this.reviewers = reviewers;
                    this.found = found;
                    if this.reviewer_key.is_none() || this.selected_reviewer().is_none() {
                        let initial = if settings.policy.prefer_cross_family_reviewer {
                            this.reviewers.iter().find(|r| !r.same_family_as(this.agent)).or_else(|| this.reviewers.first()).cloned()
                        } else {
                            this.reviewers.first().cloned()
                        };
                        if let Some(choice) = initial {
                            this.select_reviewer(&choice, window, cx);
                        }
                    }
                    this.local_snapshot = settings;
                }
                this.scanned = true;
            },
        );
    }

    fn select_reviewer(&mut self, choice: &ReviewerChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.reviewer_key = Some(choice.key());
        if let ReviewerChoice::Llm { model, .. } = choice {
            let m = model.clone();
            self.review_model.update(cx, |s, cx| s.set_value(m, window, cx));
        }
        cx.notify();
    }

    // ---- 로컬 작업 공간 (Git 프로젝트 / 원격 서버) ------------------------------

    fn pick_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.keeps_running() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("로컬 설계 작업 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                // 폴더를 고르는 사이에 맡긴 작업(검사 · 확인 창 · 실행)이 생겼으면 그 작업의 폴더를 바꾸지 않는다
                if this.keeps_running() {
                    this.fail("맡긴 작업이 끝나기 전에는 작업 폴더를 바꾸지 않습니다. 끝나거나 그만둔 뒤 다시 고르십시오".into());
                    return cx.notify();
                }
                let mut settings = local_settings::load();
                settings.set_workspace(&this.api.server, &this.slug, Some(path.to_string_lossy().into_owned()));
                if let Err(err) = local_settings::save(&settings) {
                    return this.fail(err);
                }
                this.local_workspace = Some(path.clone());
                this.refresh_local_state();
                this.done(format!("로컬 작업 공간을 연결했습니다: {}", path.display()));
                cx.notify();
            });
        })
        .detach();
    }

    /// 서버 저장소의 작업본을 이 컴퓨터의 작업 공간에 받는다. 이미 작업 공간이 있고 받은 뒤 바꾼 파일이 있으면 먼저 묻는다
    fn pull_workspace_from_server(&mut self, cx: &mut Context<Self>) {
        // 맡긴 작업(검사 · 확인 창 · 실행 · 밖의 도구)이 그 폴더의 파일을 읽고 고치는 동안에는 바꾸지 않는다
        if self.busy || self.keeps_running() {
            return;
        }
        if let Some(dest) = self.local_workspace.clone().filter(|p| p.join("design").is_dir()) {
            let changes = workspace::local_changes(&dest);
            if !changes.changed.is_empty() {
                self.ask_pull = Some(changes);
                self.error = None;
                return cx.notify();
            }
        }
        self.pull_now(false, cx);
    }

    /// 실제로 받는다. `backup` 이면 바꾼 파일을 `.feedev/backup-<시각>/` 에 먼저 둔다
    fn pull_now(&mut self, backup: bool, cx: &mut Context<Self>) {
        if self.keeps_running() {
            return self.fail("맡긴 작업이 끝나기 전에는 작업 공간을 바꾸지 않습니다. 끝나거나 그만둔 뒤 다시 누르십시오".into());
        }
        let pending = self.ask_pull.take();
        let Some(repo) = self.status.as_ref().and_then(|s| s.design_repo.clone()) else {
            return self.fail("연결된 설계 Git 저장소가 없습니다".into());
        };
        if repo.state != "ready" {
            return self.fail("설계 저장소가 아직 준비되지 않았습니다. [동기화]를 누르거나 [저장소]에서 먼저 동기화하십시오".into());
        }
        let dest = self.local_workspace.clone().unwrap_or_else(|| workspace::default_workspace_dir(&self.slug));
        let (api, slug, server) = (self.api.clone(), self.slug.clone(), self.api.server.to_string());
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let saved = match (&pending, backup) {
                    (Some(changes), true) => Some(workspace::backup_local_changes(&dest, changes)?),
                    _ => None,
                };
                let bundle = api.repo_bundle(&slug, &repo.id)?;
                let (dir, count) = workspace::materialize_from_bundle(&bundle, &dest)?;
                let mut settings = local_settings::load();
                settings.set_workspace(&server, &slug, Some(dir.to_string_lossy().into_owned()));
                local_settings::save(&settings)?;
                Ok((dir, count, bundle.head_commit, bundle.skipped, saved))
            },
            |this, res, _| match res {
                Ok((dir, count, head, skipped, saved)) => {
                    this.local_workspace = Some(dir.clone());
                    this.check = None;
                    this.browser_report = None;
                    this.figure_report = None;
                    this.refresh_local_state();
                    let short = abbrev(&head, 8);
                    let skip_note = if skipped > 0 { format!(" (용량 제한으로 {skipped}개 생략)") } else { String::new() };
                    let saved_note = saved.map(|p| format!(" 바꿨던 파일은 {} 에 두었습니다.", p.display())).unwrap_or_default();
                    this.done(format!("서버 저장소({short})에서 파일 {count}개를 로컬 작업 공간에 받았습니다{skip_note}: {}.{saved_note}", dir.display()));
                }
                Err(err) => this.fail(err),
            },
        );
    }

    /// 서버가 원격 설계 저장소의 최신을 받게 한다(병합된 PR 이 [설계 검토]에 보이게 하고, 원격이 앞서 있는지 알아본다)
    fn sync_design_repo(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.status.as_ref().and_then(|s| s.design_repo.clone()) else {
            return self.fail("연결된 설계 Git 저장소가 없습니다".into());
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.sync_repo(&slug, &repo.id).and_then(|r| api.design_status(&slug).map(|s| (r, s))), |this, res, _| match res {
            Ok((repo, status)) => {
                this.status = Some(status);
                this.refresh_local_state();
                let short = abbrev(&repo.head_commit, 8);
                let ahead = this.remote_ahead().map(|(base, _)| format!(" 작업 공간을 받은 때({base})보다 앞서 있습니다. PR 을 올리기 전에 겹치는 변경이 없는지 확인하십시오.")).unwrap_or_default();
                this.done(format!("설계 저장소를 동기화했습니다({} @ {short}).{ahead}", repo.branch));
            }
            Err(err) => this.fail(err),
        });
    }

    /// 서버가 받아 둔 기준 가지가 이 작업 공간을 받은 때보다 앞서 있으면 (받은 때, 지금) 커밋
    fn remote_ahead(&self) -> Option<(String, String)> {
        if !self.local_workspace_mode() {
            return None;
        }
        let base = self.base_commit.as_ref()?;
        let head = self.status.as_ref()?.design_repo.as_ref()?.head_commit.clone();
        (!head.is_empty() && &head != base).then(|| (abbrev(base, 8).to_string(), abbrev(&head, 8).to_string()))
    }

    // ---- 작업본 · 검사 · 그림 · 브라우저 검증 · 롤백 ----------------------------

    fn init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        ui::run_in(window, cx, move || api.design_init(&slug), |this, res, window, cx| match res {
            Ok(_) => {
                this.done("설계 원본을 만들었습니다. 예시 화면 하나와 쓰는 규칙(AGENTS.md)이 들어 있습니다. [설계 검토]에서 작업본으로 볼 수 있습니다.");
                this.refresh(window, cx);
            }
            Err(err) => this.fail(err),
        });
    }

    fn run_check(&mut self, cx: &mut Context<Self>) {
        self.check_now(false, cx);
    }

    /// 검사를 돌린다. `keep_error` 이면 앞의 오류 띠(예: 버전을 만들지 못한 까닭)를 지우지 않는다
    fn check_now(&mut self, keep_error: bool, cx: &mut Context<Self>) {
        self.busy = true;
        if !keep_error {
            self.error = None;
        }
        if self.local_workspace_mode() {
            let Some(folder) = self.active_folder() else {
                return self.fail("로컬 작업 공간을 먼저 준비하십시오".into());
            };
            ui::run(
                cx,
                move || {
                    let report = check::check(&folder.join("design"), check::Options { work: true });
                    Ok(CheckResult { passed: report.passed(), summary: report.summary(), errors: report.errors })
                },
                |this, res, _| match res {
                    Ok(result) => {
                        this.busy = false;
                        this.check = Some(result);
                        this.refresh_local_state();
                    }
                    Err(err) => this.fail(err),
                },
            );
            return;
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.design_check(&slug), |this, res, _| match res {
            Ok(result) => {
                this.busy = false;
                this.check = Some(result);
            }
            Err(err) => this.fail(err),
        });
    }

    fn regenerate_figures(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        if self.local_workspace_mode() {
            let Some(folder) = self.active_folder() else {
                return self.fail("로컬 작업 공간을 먼저 준비하십시오".into());
            };
            ui::run(cx, move || figures::sync(&folder.join("design"), false), |this, res, _| match res {
                Ok(report) => {
                    let n = report.generated.len();
                    this.figure_report = Some(report);
                    this.refresh_local_state();
                    this.done(format!("모델 기반 구성도 SVG {n}개를 다시 만들었습니다."));
                }
                Err(err) => this.fail(err),
            });
            return;
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.design_figures(&slug), |this, res, _| match res {
            Ok(report) => {
                let n = report.generated.len();
                this.figure_report = Some(report);
                this.done(format!("모델 기반 구성도 SVG {n}개를 다시 만들었습니다."));
            }
            Err(err) => this.fail(err),
        });
    }

    fn verify_browser(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.active_folder() else {
            return self.fail("헤드리스 브라우저 검증은 이 컴퓨터에 설계 폴더가 있어야 실행할 수 있습니다".into());
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || browser::verify_screens(&folder.join("design")), |this, res, _| match res {
            Ok(report) => {
                this.busy = false;
                this.browser_report = Some(report);
            }
            Err(err) => this.fail(err),
        });
    }

    /// 고른 체크포인트로 design/ 을 되돌린다(확인을 받은 뒤에 부른다)
    fn rollback(&mut self, id: String, cx: &mut Context<Self>) {
        self.ask_rollback = None;
        let Some(folder) = self.active_folder() else {
            return self.fail("되돌릴 로컬 작업 폴더가 없습니다".into());
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || workspace::rollback_checkpoint(&folder, Some(&id)), |this, res, cx| match res {
            Ok(cp) => {
                this.check = None;
                this.browser_report = None;
                this.refresh_local_state();
                let when = checkpoint_time(&cp);
                this.done(format!("{when} 체크포인트({})로 design/ 을 되돌렸습니다.", cp.label));
                this.reload_status(cx);
            }
            Err(err) => this.fail(err),
        });
    }

    /// 에이전트가 고치면 안 되는 파일(버전·세션 기록·AGENTS.md) 하나를 실행 전으로 되돌린다
    fn restore_protected(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let (Some(folder), Some(id)) = (self.active_folder(), self.diff.checkpoint.as_ref().map(|c| c.id.clone())) else { return };
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                for p in &paths {
                    workspace::restore_protected(&folder, &id, p)?;
                }
                Ok(paths.len())
            },
            |this, res, _| match res {
                Ok(n) => {
                    this.refresh_local_state();
                    this.done(format!("에이전트가 바꾼 보호 파일 {n}개를 실행 전으로 되돌렸습니다."));
                }
                Err(err) => {
                    this.refresh_local_state();
                    this.fail(err)
                }
            },
        );
    }

    // ---- 버전 ---------------------------------------------------------------

    fn snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let based = value(&self.v_based);
        let body = NewVersion {
            id: value(&self.v_id),
            title: value(&self.v_title),
            based_on: (!based.is_empty()).then_some(based),
            sessions: value(&self.v_sessions).split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
            note: value(&self.v_note),
        };
        self.make_version(body, window, cx);
    }

    fn make_version(&mut self, body: NewVersion, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        if self.local_workspace_mode() {
            let Some(folder) = self.active_folder() else {
                return self.fail("로컬 작업 공간이 없습니다".into());
            };
            let (api, slug) = (self.api.clone(), self.slug.clone());
            ui::run_in(
                window,
                cx,
                move || {
                    // 적은 세션이 이 프로젝트의 세션 목록에 있는지 먼저 본다. 작업 공간에는 세션 기록이 없어 코어가 보지 못하고,
                    // 서버는 PR 을 올릴 때에야 막는다(서버 폴더 프로젝트는 서버가 버전을 만들 때 같은 말로 막는다). 목록을 받지 못하면 서버에 맡긴다
                    if !body.sessions.is_empty()
                        && let Ok(state) = api.review_state(&slug)
                    {
                        let known: Vec<&str> = state.sessions.iter().map(|s| s.id.as_str()).collect();
                        let missing = unknown_sessions(&body.sessions, &known);
                        if !missing.is_empty() {
                            return Err(format!("이 프로젝트에 없는 세션입니다: {}. 반영한 세션 번호를 [설계 검토]의 세션 목록에서 확인하십시오", missing.join(", ")));
                        }
                    }
                    let now = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
                    version::snapshot(&folder, &body, &now).map_err(|e| e.to_string())
                },
                |this, res, window, cx| match res {
                    Ok(manifest) => {
                        let id = manifest.id.clone();
                        this.done(format!("로컬 작업 공간에 버전 {id} 을 만들었습니다. 아래 [Git 저장소에 올리기]에서 PR 로 제출하십시오."));
                        for input in [&this.v_id, &this.v_title, &this.v_sessions, &this.v_note] {
                            input.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                        this.v_based.update(cx, |state, cx| state.set_value(id.clone(), window, cx));
                        this.resp_version.update(cx, |state, cx| state.set_value(id.clone(), window, cx));
                        this.pr_version.update(cx, |state, cx| state.set_value(id, window, cx));
                        this.check = None;
                        this.refresh_local_state();
                    }
                    Err(err) => this.version_failed(err, cx),
                },
            );
            return;
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run_in(window, cx, move || api.design_snapshot(&slug, &body), |this, res, window, cx| match res {
            Ok(manifest) => {
                this.done(format!("버전 {} 을 만들었습니다. 이제 [설계 검토]에서 이 버전으로 피드백 세션을 열 수 있습니다.", manifest.id));
                for input in [&this.v_id, &this.v_title, &this.v_sessions, &this.v_note] {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                let id = manifest.id.clone();
                this.v_based.update(cx, |state, cx| state.set_value(id.clone(), window, cx));
                this.resp_version.update(cx, |state, cx| state.set_value(id, window, cx));
                this.check = None;
                this.refresh(window, cx);
            }
            Err(err) => this.version_failed(err, cx),
        });
    }

    /// 버전을 만들지 못했다: 까닭을 오류 띠에 남긴다. 검사가 떨어진 때만 검사를 다시 돌려 무엇이 틀렸는지 보인다
    /// (제목·메모의 내부 표기, 같은 내용, 없는 세션 같은 까닭은 검사 결과에 나오지 않으므로 띠를 지우지 않는다)
    fn version_failed(&mut self, err: String, cx: &mut Context<Self>) {
        let check_failed = err.starts_with(CHECK_FAILED);
        self.fail(err);
        if check_failed {
            self.check_now(true, cx);
        }
    }

    fn checkout(&mut self, id: String, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.ask_checkout = None;
        if self.local_workspace_mode() {
            let Some(folder) = self.active_folder() else {
                return self.fail("로컬 작업 공간이 없습니다".into());
            };
            ui::run_in(window, cx, move || version::checkout(&folder, &id, force).map(|()| id).map_err(|e| e.to_string()), |this, res, _, _| match res {
                Ok(id) => {
                    this.check = None;
                    this.refresh_local_state();
                    this.done(format!("로컬 작업본을 {id} 의 내용으로 되돌렸습니다."));
                }
                Err(err) => this.fail(err),
            });
            return;
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run_in(window, cx, move || api.design_checkout(&slug, &id, force).map(|status| (status, id)), |this, res, _, _| match res {
            Ok((status, id)) => {
                this.done(format!("작업본을 {id} 의 내용으로 되돌렸습니다."));
                this.status = Some(status);
                this.check = None;
            }
            Err(err) => this.fail(err),
        });
    }

    // ---- 에이전트에게 맡기기 ---------------------------------------------------

    fn prompt(&self, cx: &App) -> Result<String, String> {
        match &self.task_session {
            Some(session) => Ok(feedback_prompt(session)),
            None => {
                let text = self.instruction.read(cx).value().trim().to_string();
                if text.is_empty() { Err("에이전트에게 시킬 일을 적으십시오".into()) } else { Ok(instruction_prompt(&text)) }
            }
        }
    }

    /// 실행을 맡긴다. 외부 모델로 나가면 먼저 확인 창을 띄운다(이번 앱 실행 동안 다시 묻지 않기를 고를 수 있다).
    /// 누른 그때의 입력(`StartInputs`)을 붙들어 두고, 검사하고 확인한 그대로 돌린다
    fn request_start(&mut self, kind: &'static str, session_for_run: Option<String>, prompt: String, cx: &mut Context<Self>) {
        if self.running.is_some() || self.busy || self.confirming() {
            return;
        }
        if self.external.is_some() {
            return self.fail(EXTERNAL_PENDING.into());
        }
        let (inputs, def, outgoing) = match self.inputs_now(cx) {
            Ok(now) => now,
            Err(err) => return self.fail(err),
        };
        if let Some(other) = agents::folder_busy(&inputs.folder) {
            return self.fail(format!("이 폴더에서 이미 {other} 이(가) 일하고 있습니다. 그 작업이 끝나거나 멈춘 뒤 다시 실행하십시오"));
        }
        if !outgoing.external {
            // 이 컴퓨터 안의 모델로만 일한다: 묻지 않고, 승인도 남기지 않는다
            return self.start(kind, session_for_run, prompt, None, inputs, cx);
        }
        // 확인 창에 보일(그리고 승인하면 실행 기록에 남길) 맥락 요약
        let mut context = vec![format!("할 일: {}{}", run_kind_label(kind), session_for_run.as_ref().map(|s| format!(" {s}")).unwrap_or_default()), format!("지시문 {}자 · 작업 폴더의 파일을 에이전트가 읽고 고칩니다", prompt.chars().count())];
        context.extend(Self::handed_items(session_for_run.as_deref(), &inputs.selection));
        if inputs.resume.is_some() {
            context.push("이전 Claude 대화를 이어 갑니다(그 대화의 내용도 함께 쓰입니다)".into());
        }
        // 이번 앱 실행에서 '다시 묻지 않기'로 승인한 보낼 곳이어도 보내기 전 민감정보 검사는 한다(구현 화면과 같은 기준).
        // 설계 묶음만이 아니라 실행 준비가 함께 넘기는 확정본(피드백 반영)과 참고 자료(분석 요약 · AS-IS 원본 사본 · 자료실 · AS-IS 저장소 사본)도 본다
        let remembered = agents::outgoing_approved(&outgoing.key);
        self.busy = true;
        self.error = None;
        // 검사하는 동안 다른 메뉴로 옮겨도 앱이 이 화면을 붙들어 둔다(검사가 끝나면 시작하거나 확인 창을 띄운다)
        self.starting = Some(def.label.to_string());
        let (api, slug, sel, scan_dir, session) = (self.api.clone(), self.slug.clone(), inputs.selection.clone(), inputs.folder.clone(), session_for_run.clone());
        ui::run(
            cx,
            move || {
                let files = outgoing_files(&api, &slug, &scan_dir, session.as_deref(), &sel)?;
                Ok((review_gate::scan_outgoing(&files), unscanned_files(&files), design_digest(&files)))
            },
            move |this, res, cx| {
                this.busy = false;
                this.starting = None;
                let (scan, unscanned, checked_design, scan_error) = match res {
                    Ok((scan, unscanned, digest)) => (Some(scan), unscanned, Some(digest), None),
                    // 검사하지 못한 까닭은 확인 창에 보인다(예: 확정본이나 자료실 파일을 받지 못함)
                    Err(err) => (None, Vec::new(), None, Some(err)),
                };
                // 돌리기 직전에 검사한 설계 묶음 그대로인지 다시 재고, 실행 준비가 둔 것이 모두 검사한 내용인지 견준다
                let checked_contents = scan.as_ref().map(checked_contents_of);
                let inputs = StartInputs { checked_design, checked_contents, ..inputs };
                match after_scan(this.changed_since(&inputs, cx), remembered, scan.as_ref(), &unscanned) {
                    // 검사하는 동안 에이전트 · 설정 · 폴더 · 참고 자료가 바뀌었다: 검사한 것과 다르게 보내지 않고 바뀐 값으로 다시 검사한다
                    AfterScan::Recheck(changed) => {
                        this.notice = Some(recheck_notice(&changed));
                        this.request_start(kind, session_for_run, prompt, cx);
                    }
                    // 묻지 않고 돌리지만, 앞서 받은 승인과 이번 검사 결과를 이 실행의 기록에도 남긴다
                    AfterScan::Go => {
                        let approval = run_approval(&outgoing, &inputs.folder, &context, scan.as_ref(), &unscanned, ApprovedHow::Remembered);
                        this.start(kind, session_for_run, prompt, approval, inputs, cx);
                    }
                    // 처음 보내는 곳이거나, 검사에서 막힌 것이 있거나, 검사하지 못했거나 내용을 보지 못한 파일이 있으면 확인 창을 띄운다
                    AfterScan::Ask => {
                        this.remember_outgoing = false;
                        this.pending_start = Some(PendingStart { kind, session: session_for_run, prompt, outgoing, inputs, context, scan, unscanned, scan_error });
                    }
                }
            },
        );
    }

    /// 확인 창에서 [보내고 실행]. 확인 창에 보인 그대로(검사한 에이전트 · 보낼 곳 · 폴더 · 참고 자료) 돌리고, 승인(누가 · 언제 · 어디로 · 무엇을)을 실행 기록에 남긴다.
    /// 확인 창을 띄운 뒤 그 값이 바뀌었으면 보내지 않고 바뀐 값으로 다시 검사해 묻는다
    fn confirm_start(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() || self.busy || self.starting.is_some() {
            return;
        }
        let Some(p) = self.pending_start.take() else { return };
        let now = self.inputs_now(cx).ok().map(|(now, _, _)| now);
        match confirm_step(&p, now.as_ref(), self.external.is_some()) {
            ConfirmStep::ExternalPending => {
                self.pending_start = Some(p);
                self.fail(EXTERNAL_PENDING.into());
            }
            ConfirmStep::Blocked => {
                let has_response = self.session_has_response(p.session.as_deref());
                let hint = p.scan.as_ref().map(|scan| blocked_hint(scan, has_response)).unwrap_or_default();
                self.pending_start = Some(p);
                self.fail(format!("민감정보 검사에서 차단된 항목이 있어 외부 모델로 보내지 않았습니다. 그 값을 예시 값으로 바꾼 뒤 다시 실행하십시오.{hint}"));
            }
            ConfirmStep::Recheck(changed) => {
                self.notice = Some(recheck_notice(&changed));
                self.request_start(p.kind, p.session, p.prompt, cx);
            }
            ConfirmStep::Send => {
                if self.remember_outgoing {
                    agents::approve_outgoing(&p.outgoing.key);
                }
                let how = if self.remember_outgoing { ApprovedHow::ConfirmedAndRemembered } else { ApprovedHow::Confirmed };
                let approval = run_approval(&p.outgoing, &p.inputs.folder, &p.context, p.scan.as_ref(), &p.unscanned, how);
                self.start(p.kind, p.session, p.prompt, approval, p.inputs, cx);
            }
        }
    }

    /// 실행 전에 함께 넘기는 것(확인 창 · [지시문 보기]에 보인다). 확정된 피드백을 반영하면 그 세션의 확정본도 작업 폴더에 맞춘다(`workspace::prepare_run`)
    fn handed_items(session: Option<&str>, sel: &ContextSelection) -> Vec<String> {
        let mut items: Vec<String> = session.map(|s| format!("확정본 data/inbox/{s}.md · .json(실행 전에 서버의 확정본으로 맞춤)")).into_iter().collect();
        items.extend(workspace::context_plan(sel).items);
        items
    }

    /// 도는 실행의 소식을 몇 분마다 서버에 보낸다(서버는 15분 넘게 소식이 없는 실행을 '끊김'으로 보인다).
    /// 그 실행이 끝나거나 이 화면이 사라지면(`progress` 를 버리면) 멈춘다
    fn keep_run_alive(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.progress = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY).await;
                let Ok(Some((api, slug, tail))) = this.update(cx, |this, _| this.progress_of(&run_id)) else { break };
                let id = run_id.clone();
                let _ = cx.background_executor().spawn(async move { api.run_progress(&slug, &id, &tail) }).await;
            }
        }));
    }

    /// 그 실행이 아직 이 화면에서 도는 중이면 보낼 소식(서버, 프로젝트, 로그 끝). 밖의 도구로 돌리는 중이면 이 앱이 출력을 보지 못하므로 로그 끝은 비운다
    fn progress_of(&self, run_id: &str) -> Option<(Api, String, String)> {
        let tail = if self.running.as_ref().is_some_and(|r| r.run_id.as_deref() == Some(run_id)) {
            log_tail(&self.log)
        } else if self.external.as_ref().is_some_and(|e| e.run_id.as_deref() == Some(run_id)) {
            String::new()
        } else {
            return None;
        };
        Some((self.api.clone(), self.slug.clone(), tail))
    }

    /// 에이전트를 띄운다. 입력은 [실행]을 누른 그때의 것(`inputs`: 검사하고 확인한 에이전트 · 보낼 곳 · 폴더 · 참고 자료 · 이어 갈 대화)을 쓴다
    fn start(&mut self, kind: &'static str, session_for_run: Option<String>, prompt: String, approval: Option<RunApproval>, inputs: StartInputs, cx: &mut Context<Self>) {
        if self.running.is_some() || self.busy {
            return;
        }
        // 밖의 도구로 돌리던 일을 말없이 버리지 않는다(버리면 그 실행 기록이 '진행 중'으로 남는다)
        if self.external.is_some() {
            return self.fail(EXTERNAL_PENDING.into());
        }
        // 모델 선택기에서 고른 에이전트 · 실행 파일 · 설정(이 작업에만 바꾼 모델 · 연결 · 추론 강도 포함) · 연결
        let resolved = match self.model_picker.read(cx).resolve_for_run() {
            Ok(r) => r,
            Err(err) => return self.fail(err),
        };
        let (def, program, agent_settings, connection, model_hint) = (resolved.agent_def, resolved.program, resolved.settings, resolved.connection, resolved.display_model);
        // 검사하고 확인한 작업 폴더와 보낼 곳(에이전트 · 연결 · 모델) 그대로일 때만 돌린다
        if let Err(err) = still_as_confirmed(&inputs, self.active_folder().as_deref(), &agents::outgoing(def, &agent_settings, connection.as_ref(), false).key) {
            return self.fail(err);
        }
        // 이 컴퓨터 설정의 실행 정책: 한 번 실행의 제한 시간(체크포인트는 늘 남긴다: 보호 파일 지키기 · Diff · 되돌리기의 기준이다)
        let timeout_dur = Duration::from_secs(local_settings::load().policy.effective_timeout_mins() * 60);
        let StartInputs { folder, selection: sel, resume, checked_design, checked_contents, .. } = inputs;
        // 같은 폴더에서 두 번 돌지 않게 폴더를 맡는다(에이전트가 실제로 끝날 때 놓는다)
        let claim = match agents::claim_folder(&folder, def.label) {
            Ok(claim) => claim,
            Err(err) => return self.fail(err),
        };
        let key = match &connection {
            Some(conn) => match local_settings::key_for(&SecretStore::current(), conn) {
                Ok((key, _)) => key,
                Err(err) => return self.fail(err),
            },
            None => String::new(),
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let branch = self.pr_branch.read(cx).value().trim().to_string();
        let label = format!("{} · {}{}", def.label, run_kind_label(kind), session_for_run.as_ref().map(|s| format!(" {s}")).unwrap_or_default());
        let approved = approval.is_some();

        self.busy = true;
        self.error = None;
        self.notice = None;
        self.finished = None;
        self.finished_answer = None;
        self.check = None;
        self.show_prompt = false;
        // 준비하는 동안 다른 메뉴로 옮겨도 앱이 이 화면을 붙들어 둔다(준비가 끝나면 에이전트를 띄운다)
        self.starting = Some(def.label.to_string());

        // 뒤에서 실행 준비(체크포인트 → 확정본 동기화 → 참고 자료 스테이징)와 DB 실행 기록을 마친 뒤 에이전트를 띄운다
        ui::run(
            cx,
            move || {
                // 보내기 전 검사를 한 뒤 설계 파일이 바뀌었으면(되돌리기 · 다른 편집기 등) 검사하지 않은 내용을 보내지 않는다
                design_unchanged(&folder, checked_design.as_deref())?;
                // 확정본 · 참고 자료를 둔 뒤 체크포인트를 남기기 전에, 둔 것이 모두 검사한 내용인지 본다(검사와 준비 사이에 서버의 확정본 · 자료실 · 저장소나 AS-IS 폴더가 바뀌었으면 보내지 않는다)
                let check_session = session_for_run.clone();
                let prepared = workspace::prepare_run_checked(&api, &slug, &folder, session_for_run.as_deref(), &prompt, &label, &sel, move |folder| match &checked_contents {
                    Some(checked) => staged_as_checked(folder, check_session.as_deref(), checked),
                    None => Ok(()),
                })?;
                let plan = agents::plan_work(def, &agent_settings, &prepared.prompt, connection.as_ref().map(|c| (c, key.as_str())), resume.as_deref())?;
                // 실행 기록(과 실행 전 승인)을 남긴다. 남기지 못해도 작업은 이어 가되, 그 사실을 로그에 남긴다
                let record = api.create_run(
                    &slug,
                    &CreateAgentRun {
                        kind: kind.to_string(),
                        session_id: session_for_run.unwrap_or_default(),
                        agent_id: def.id.to_string(),
                        model: model_hint,
                        branch,
                        prompt: record_prompt(&prepared.prompt),
                        approval,
                    },
                );
                let (run_id, record_error) = match record {
                    Ok(run) => (Some(run.id), None),
                    Err(err) => (None, Some(err)),
                };
                // 이 결과를 받지 못하고 버려지면(그 사이 프로젝트를 나감) 만든 기록을 '멈춤'으로 마친다
                let recorded = RecordedRun { api: api.clone(), slug: slug.clone(), id: run_id };
                Ok((def, program, plan, folder, recorded, record_error, prepared, claim))
            },
            move |this, res, cx| match res {
                Ok((def, program, plan, folder, recorded, record_error, prepared, claim)) => {
                    let run_id = recorded.take();
                    this.busy = false;
                    this.starting = None;
                    let cut = if prepared.prompt.chars().count() > PROMPT_RECORD_LIMIT { format!(" · 지시문이 {PROMPT_RECORD_LIMIT}자를 넘어 실행 기록에는 앞부분만 남습니다") } else { String::new() };
                    this.log = vec![format!("$ {}", plan.display), format!("폴더: {}", folder.display()), format!("체크포인트: {}{cut}", prepared.checkpoint.label)];
                    if let Some(err) = &record_error {
                        this.log.push(record_failed_line(err, approved));
                    }
                    let (rx, handle) = agents::start_work(program, plan, folder.clone(), agents::search_dirs(), timeout_dur, agents::event_parser(def.id), Some(claim));
                    if let Some(id) = run_id.clone() {
                        this.keep_run_alive(id, cx);
                    }
                    this.running = Some(Running {
                        handle,
                        agent_id: def.id,
                        agent_label: def.label,
                        run_id,
                        session_id: None,
                        model: None,
                        cost_usd: None,
                        turns: None,
                        folder,
                        started: Instant::now(),
                        checkpoint_id: prepared.checkpoint.id,
                        final_text: None,
                    });
                    this.refresh_local_state();
                    cx.spawn(async move |this, cx| {
                        while let Ok(event) = rx.recv().await {
                            if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                Err(err) => {
                    this.starting = None;
                    this.fail(err)
                }
            },
        );
    }

    /// 이 컴퓨터에서 끝낸 Claude 대화를 이어가기 후보로 남긴다(프로젝트별, 이 컴퓨터에만)
    fn remember_agent_session(&mut self, agent_id: &str, session_id: Option<&String>, folder: &Path) {
        let Some(sid) = session_id.filter(|_| agent_id == "claude") else { return };
        let mark = AgentSessionMark { agent: agent_id.to_string(), session_id: sid.clone(), at: Utc::now().to_rfc3339(), folder: folder.to_string_lossy().into_owned() };
        let mut settings = local_settings::load();
        settings.set_agent_session(&self.api.server, &self.slug, Some(mark.clone()));
        let _ = local_settings::save(&settings);
        self.last_agent_session = Some(mark);
    }

    fn on_event(&mut self, event: WorkEvent, cx: &mut Context<Self>) {
        match event {
            WorkEvent::Line(line) => {
                self.log.push(line);
                if self.log.len() > MAX_LOG {
                    let cut = self.log.len() - MAX_LOG;
                    self.log.drain(..cut);
                }
            }
            WorkEvent::Meta { session_id, model, cost_usd, turns } => {
                if let Some(run) = &mut self.running {
                    if session_id.is_some() {
                        run.session_id = session_id;
                    }
                    if model.is_some() {
                        run.model = model;
                    }
                    if cost_usd.is_some() {
                        run.cost_usd = cost_usd;
                    }
                    if turns.is_some() {
                        run.turns = turns;
                    }
                }
            }
            WorkEvent::Final(text) => {
                if let Some(run) = &mut self.running {
                    run.final_text = Some(text);
                }
            }
            WorkEvent::Done { ok, code, millis, stopped } => {
                let Some(run) = self.running.take() else { return };
                // 끝났으니 도는 중 소식은 그만 보낸다(끝은 아래 finish_record 가 알린다)
                self.progress = None;
                self.remember_agent_session(run.agent_id, run.session_id.as_ref(), &run.folder);
                // 이 컴퓨터 설정의 실행 정책: 끝난 뒤 정합성 검사를 바로 돌릴지
                let auto_check = local_settings::load().policy.auto_check_after_work;
                let seconds = millis as f64 / 1000.0;
                let how = match (ok, stopped, code) {
                    (true, _, _) if auto_check => format!("{} 의 작업이 끝났습니다({seconds:.0}초). 검사를 돌립니다.", run.agent_label),
                    (true, _, _) => format!("{} 의 작업이 끝났습니다({seconds:.0}초). [검사] 버튼으로 정합성을 확인하십시오.", run.agent_label),
                    (false, true, _) => format!("{} 의 작업을 멈췄습니다({seconds:.0}초). 고치던 파일이 남아 있을 수 있습니다. 아래 Diff 를 확인하고 필요하면 체크포인트로 되돌리십시오.", run.agent_label),
                    (false, false, Some(code)) => format!("{} 이(가) 오류로 끝났습니다(종료 코드 {code}, {seconds:.0}초). 위의 출력을 확인하십시오.", run.agent_label),
                    (false, false, None) => format!("{} 을(를) 실행하지 못했습니다.", run.agent_label),
                };
                self.finished = Some(how);
                let answer = run.final_text.clone().unwrap_or_else(|| if ok { fallback_answer(&self.log) } else { String::new() });
                self.finished_answer = (!answer.trim().is_empty()).then(|| answer.clone());
                let tail = log_tail(&self.log);
                let status_str = if stopped { "stopped" } else if ok { "succeeded" } else { "failed" };
                self.finish_record(run.run_id.clone(), run.folder.clone(), run.checkpoint_id.clone(), status_str, code, millis as i64, (run.session_id, run.model, run.cost_usd, run.turns), tail, answer, auto_check, cx);
            }
        }
        cx.notify();
    }

    /// 실행이 끝난 뒤: 끝난 때를 체크포인트에 남기고(보호 파일 · 버전 변조 검사), 검사를 돌리고(`auto_check`: 실행 정책이 끄면 돌리지 않는다), 실행 기록을 마친다
    #[allow(clippy::too_many_arguments)]
    fn finish_record(&mut self, run_id: Option<String>, folder: PathBuf, checkpoint_id: String, status_str: &'static str, code: Option<i32>, millis: i64, meta: (Option<String>, Option<String>, Option<f64>, Option<i32>), tail: String, answer: String, auto_check: bool, cx: &mut Context<Self>) {
        let (api, slug, local_mode) = (self.api.clone(), self.slug.clone(), self.local_workspace_mode());
        let (session_id, model, cost_usd, turns) = meta;
        self.busy = true;
        ui::run(
            cx,
            move || {
                let touched = workspace::mark_after_run(&folder, &checkpoint_id);
                let tampered = version::verify(&folder).unwrap_or_default();
                let diff = workspace::compute_diff_against(&folder, Some(&checkpoint_id));
                let mut changed_files: Vec<String> = diff.changes.iter().map(|c| c.path.clone()).collect();
                changed_files.extend(touched.iter().map(|t| t.path.clone()));
                let check_res = if !auto_check {
                    None
                } else if local_mode {
                    let rep = check::check(&folder.join("design"), check::Options { work: true });
                    Some(Ok(CheckResult { passed: rep.passed(), summary: rep.summary(), errors: rep.errors }))
                } else {
                    Some(api.design_check(&slug))
                };
                let (check_passed, mut check_summary) = match &check_res {
                    Some(Ok(c)) => (Some(c.passed), c.summary.clone()),
                    _ => (None, String::new()),
                };
                if !touched.is_empty() || !tampered.is_empty() {
                    let protected = format!("보호 파일 변경 {}건", touched.len().max(tampered.len()));
                    check_summary = if check_summary.is_empty() { protected } else { format!("{check_summary} · {protected}") };
                }
                if let Some(run_id) = &run_id {
                    let _ = api.finish_run(
                        &slug,
                        run_id,
                        &FinishAgentRun {
                            status: status_str.into(),
                            exit_code: code,
                            duration_ms: millis,
                            agent_session_id: session_id.unwrap_or_default(),
                            model: model.unwrap_or_default(),
                            cost_usd,
                            turns,
                            check_passed,
                            check_summary,
                            changed_files: changed_files.into_iter().take(CHANGED_FILES_LIMIT).collect(),
                            log_tail: tail,
                            // 에이전트가 마지막에 남긴 답(한 일 · 확인하지 못한 것). 실행 기록을 펼치면 보인다
                            summary: client::run_summary(&answer),
                        },
                    );
                }
                let runs = api.runs(&slug).unwrap_or_default();
                Ok((check_res.and_then(Result::ok), runs, touched, tampered))
            },
            |this, res, cx| {
                this.busy = false;
                if let Ok((check_res, runs, touched, tampered)) = res {
                    this.check = check_res;
                    this.runs = runs;
                    if !touched.is_empty() || !tampered.is_empty() {
                        let mut what: Vec<String> = touched.iter().take(5).map(|t| t.path.clone()).collect();
                        what.extend(tampered.iter().map(|v| format!("버전 {v}")));
                        this.error = Some(format!(
                            "에이전트가 고치면 안 되는 파일을 바꿨습니다: {}. 아래 [작업본 · 검증]의 붉은 칸에서 실행 전으로 되돌리십시오(버전과 세션 기록은 고치지 않습니다).",
                            what.join(", ")
                        ));
                    }
                }
                this.diff_against = None;
                this.refresh_local_state();
                this.reload_status(cx);
            },
        );
    }

    fn reload_status(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.design_status(&slug), |this, res, _| {
            if let Ok(status) = res {
                this.status = Some(status);
            }
            this.refresh_local_state();
        });
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &self.running {
            run.handle.stop();
            self.log.push("멈추는 중…".into());
            cx.notify();
        }
    }

    /// [지시문 복사]: [실행]과 같은 준비(체크포인트 · 확정본 동기화 · 참고 자료)를 마친 뒤 최종 지시문을 복사한다.
    /// 밖의 도구로 돌린 결과도 [밖에서 끝냈음]으로 검사 · Diff · 실행 기록에 잡힌다
    fn copy_prompt(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.running.is_some() || self.confirming() {
            return;
        }
        if self.external.is_some() {
            return self.fail(EXTERNAL_PENDING.into());
        }
        let prompt = match self.prompt(cx) {
            Ok(p) => p,
            Err(err) => return self.fail(err),
        };
        let Some(folder) = self.active_folder() else {
            cx.write_to_clipboard(ClipboardItem::new_string(prompt));
            return self.done("지시문을 복사했습니다. 이 컴퓨터에 작업 폴더가 없어 체크포인트와 참고 자료는 준비하지 못했습니다.");
        };
        if let Some(other) = agents::folder_busy(&folder) {
            return self.fail(format!("이 폴더에서 이미 {other} 이(가) 일하고 있습니다. 끝나거나 멈춘 뒤 다시 하십시오"));
        }
        let kind: &'static str = if self.task_session.is_some() { "feedback" } else { "instruction" };
        let session = self.task_session.clone();
        let has_response = self.session_has_response(session.as_deref());
        let sel = self.context_selection();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        // 준비하는 동안 다른 메뉴로 옮겨도 앱이 이 화면을 붙들어 둔다(준비가 끝나면 지시문을 복사한다)
        self.starting = Some(MANUAL_AGENT_LABEL.into());
        ui::run(
            cx,
            move || {
                let prepared = workspace::prepare_run(&api, &slug, &folder, session.as_deref(), &prompt, "밖의 도구 · 지시문 복사", &sel)?;
                // 밖의 도구도 대개 외부 모델로 보낸다: 둔 확정본 · 참고 자료와 설계 묶음을 [실행]과 같은 기준으로 검사한다(복사는 하되 걸리면 알린다)
                let warning = staged_warning(&folder, session.as_deref(), has_response);
                let record = api.create_run(
                    &slug,
                    &CreateAgentRun { kind: kind.into(), session_id: session.unwrap_or_default(), agent_id: MANUAL_AGENT.into(), model: String::new(), branch: String::new(), prompt: record_prompt(&prepared.prompt), approval: None },
                );
                let (run_id, record_error) = match record {
                    Ok(run) => (Some(run.id), None),
                    Err(err) => (None, Some(err)),
                };
                // 이 결과를 받지 못하고 버려지면(그 사이 프로젝트를 나감) 만든 기록을 '멈춤'으로 마친다
                let recorded = RecordedRun { api: api.clone(), slug: slug.clone(), id: run_id };
                Ok((prepared, recorded, record_error, folder, warning))
            },
            move |this, res, cx| match res {
                Ok((prepared, recorded, record_error, folder, warning)) => {
                    let run_id = recorded.take();
                    this.starting = None;
                    cx.write_to_clipboard(ClipboardItem::new_string(prepared.prompt));
                    // 밖의 도구로 돌리는 동안에도 기록이 '끊김'으로 보이지 않게 소식을 보낸다([밖에서 끝냈음]·[그만두기]·프로젝트를 나가면 멈춘다)
                    if let Some(id) = run_id.clone() {
                        this.keep_run_alive(id, cx);
                    }
                    this.external = Some(ExternalRun { kind, run_id, checkpoint_id: prepared.checkpoint.id, folder, started: Instant::now() });
                    this.refresh_local_state();
                    let unrecorded = record_error.map(|err| format!(" {}", record_failed_line(&err, false))).unwrap_or_default();
                    let done = format!("지시문을 복사하고 참고 자료를 준비했습니다. 이 폴더에서 외부 도구로 작업한 뒤 [밖에서 끝냈음]을 누르세요.{unrecorded}");
                    match warning {
                        // 복사는 했지만, 둔 파일에 걸리는 값이나 검사하지 못한 파일이 있으면 오류 띠로 먼저 알린다
                        Some(warning) => this.fail(format!("{done} 다만 {warning}")),
                        None => this.done(done),
                    }
                }
                Err(err) => {
                    this.starting = None;
                    this.fail(err)
                }
            },
        );
    }

    /// 밖의 도구로 돌린 일이 끝났다: 검사 · Diff · 실행 기록을 잇는다
    fn external_done(&mut self, cx: &mut Context<Self>) {
        let Some(ext) = self.external.take() else { return };
        self.progress = None;
        let auto_check = local_settings::load().policy.auto_check_after_work;
        self.finished = Some(if auto_check {
            format!("밖의 도구로 한 {}을(를) 마쳤습니다. 검사를 돌립니다.", run_kind_label(ext.kind))
        } else {
            format!("밖의 도구로 한 {}을(를) 마쳤습니다. [검사] 버튼으로 정합성을 확인하십시오.", run_kind_label(ext.kind))
        });
        self.finished_answer = None;
        let millis = ext.started.elapsed().as_millis() as i64;
        self.finish_record(ext.run_id, ext.folder, ext.checkpoint_id, "succeeded", None, millis, (None, None, None, None), "밖의 도구로 실행했습니다(지시문 복사). 이 앱은 그 출력을 보지 못했습니다.".into(), String::new(), auto_check, cx);
        cx.notify();
    }

    /// 밖의 도구로 돌리기를 그만둔다(실행 기록은 '멈춤'으로 남긴다)
    fn external_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(ext) = self.external.take() else { return };
        self.progress = None;
        if let Some(run_id) = ext.run_id {
            let (api, slug) = (self.api.clone(), self.slug.clone());
            ui::run(
                cx,
                move || {
                    let _ = api.finish_run(&slug, &run_id, &FinishAgentRun { status: "stopped".into(), check_summary: "밖의 도구로 돌리기를 그만둠".into(), ..Default::default() });
                    api.runs(&slug)
                },
                |this, res, _| {
                    if let Ok(runs) = res {
                        this.runs = runs;
                    }
                },
            );
        }
        cx.notify();
    }

    // ---- 교차 모델 독립 리뷰 ----------------------------------------------------

    fn selected_reviewer(&self) -> Option<&ReviewerChoice> {
        let key = self.reviewer_key.as_ref()?;
        self.reviewers.iter().find(|r| &r.key() == key)
    }

    fn scan_for_review(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.active_folder() else {
            return self.fail("리뷰할 로컬 설계 폴더가 없습니다".into());
        };
        self.review_busy = true;
        self.error = None;
        self.review_result = None;
        ui::run(
            cx,
            move || {
                let files = review_gate::collect_bundle(&folder)?;
                let scan = review_gate::scan_outgoing(&files);
                Ok((files, scan))
            },
            |this, res, _| {
                this.review_busy = false;
                match res {
                    Ok((files, scan)) => {
                        this.review_bundle = Some(files);
                        this.review_scan = Some(scan);
                    }
                    Err(err) => this.fail(err),
                }
            },
        );
    }

    fn execute_review(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.selected_reviewer().cloned() else {
            return self.fail("독립 리뷰어를 먼저 고르십시오".into());
        };
        let (Some(files), Some(scan)) = (self.review_bundle.clone(), self.review_scan.clone()) else {
            return self.fail("먼저 [전송 판정 실행]을 눌러 민감정보 검사와 묶음 지문을 확인하십시오".into());
        };
        if scan.blocked {
            return self.fail("전송 판정에서 차단된 항목이 있어 리뷰를 보낼 수 없습니다. 해당 값을 예시 값으로 바꾼 뒤 다시 판정하십시오".into());
        }
        let settings = local_settings::load();
        let approval = self.review_approval.read(cx).value().trim().to_string();
        let needs_approval = choice.is_external() || settings.policy.strict_local_review_approval;
        if needs_approval && approval.is_empty() {
            return self.fail("독립 리뷰 승인이 필요한 정책입니다. 승인자·승인 내용을 적으십시오".into());
        }
        let override_model = self.review_model.read(cx).value().trim().to_string();
        let target = match choice {
            ReviewerChoice::Llm { id, model: fallback_model, .. } => {
                let Some(mut conn) = settings.connection(&id).cloned() else {
                    return self.fail("선택한 LLM 연결을 찾지 못했습니다".into());
                };
                conn.model = if !override_model.is_empty() { override_model } else { fallback_model };
                let key = match local_settings::key_for(&SecretStore::current(), &conn) {
                    Ok((k, _)) => k,
                    Err(err) => return self.fail(err),
                };
                ReviewTarget::Llm { conn, key }
            }
            ReviewerChoice::Cli { agent_id, .. } => {
                let Some(program) = self.found.iter().find(|(id, _)| *id == agent_id).and_then(|(_, d)| d.path.clone()) else {
                    return self.fail("선택한 리뷰 에이전트의 실행 파일을 찾지 못했습니다".into());
                };
                let agent_cfg = settings.agent(agent_id);
                let conn = match settings.connection(&agent_cfg.llm).cloned() {
                    Some(c) => match local_settings::key_for(&SecretStore::current(), &c) {
                        Ok((k, _)) => Some((c, k)),
                        Err(err) => return self.fail(err),
                    },
                    None => None,
                };
                ReviewTarget::Cli { agent_id, program, settings: agent_cfg, conn }
            }
        };

        let digest = scan.digest.clone();
        let file_count = scan.files.len() as i32;
        let folder = self.active_folder();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let is_ext = target.is_external();
        let reviewer_label_hint = match &target {
            ReviewTarget::Llm { conn, .. } => conn.label.clone(),
            ReviewTarget::Cli { agent_id, .. } => agents::agent(agent_id).map(|d| d.label.to_string()).unwrap_or_else(|| agent_id.to_string()),
        };
        let reviewer_kind_hint = match &target {
            ReviewTarget::Llm { .. } => "llm".to_string(),
            ReviewTarget::Cli { .. } => "agent".to_string(),
        };
        self.review_busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                if let Some(dir) = &folder {
                    let fresh = review_gate::collect_bundle(dir)?;
                    if review_gate::bundle_digest(&fresh) != digest {
                        return Err("전송 판정 이후 설계 파일이 변경되었습니다. 다시 [1. 전송 판정 실행]을 누르십시오".into());
                    }
                }
                let exec = match workspace::run_independent_review(target, &files, &digest, &approval) {
                    Ok(exec) => exec,
                    Err(err) => {
                        let _ = api.create_review(
                            &slug,
                            &CreateDesignReview {
                                reviewer_kind: reviewer_kind_hint,
                                reviewer_label: reviewer_label_hint,
                                model: String::new(),
                                external: is_ext,
                                approval_text: approval,
                                bundle_digest: digest,
                                file_count,
                                p0: 0,
                                p1: 0,
                                p2: 0,
                                p3: 0,
                                summary: format!("실행 실패: {}", err.chars().take(240).collect::<String>()),
                                findings: json!([]),
                                markdown: String::new(),
                            },
                        );
                        return Err(err);
                    }
                };
                let findings_val = serde_json::to_value(&exec.result.findings).unwrap_or(json!([]));
                let audit_warn = api
                    .create_review(
                        &slug,
                        &CreateDesignReview {
                            reviewer_kind: exec.reviewer_kind.clone(),
                            reviewer_label: exec.reviewer_label.clone(),
                            model: exec.model.clone(),
                            external: exec.external,
                            approval_text: approval,
                            bundle_digest: digest,
                            file_count,
                            p0: exec.result.count("P0") as i32,
                            p1: exec.result.count("P1") as i32,
                            p2: exec.result.count("P2") as i32,
                            p3: exec.result.count("P3") as i32,
                            summary: exec.result.summary.clone(),
                            findings: findings_val,
                            markdown: exec.markdown.clone(),
                        },
                    )
                    .err();
                let reviews = api.reviews(&slug).unwrap_or_default();
                Ok((exec, reviews, audit_warn))
            },
            |this, res, _| match res {
                Ok((exec, reviews, audit_warn)) => {
                    this.review_busy = false;
                    let mut summary = format!(
                        "독립 리뷰 완료 ({} · {}): P0 {} · P1 {} · P2 {} · P3 {}",
                        exec.reviewer_label,
                        exec.model,
                        exec.result.count("P0"),
                        exec.result.count("P1"),
                        exec.result.count("P2"),
                        exec.result.count("P3")
                    );
                    if let Some(w) = audit_warn {
                        summary.push_str(&format!(" (주의: 서버 감사 기록 저장 실패: {w})"));
                    }
                    this.review_result = Some((exec.result, exec.markdown));
                    this.reviews = reviews;
                    this.done(summary);
                }
                Err(err) => {
                    this.review_busy = false;
                    this.fail(err);
                }
            },
        );
    }

    // ---- 처리 결과 -----------------------------------------------------------

    fn open_responses(&mut self, session: String, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let folder = self.active_folder();
        ui::run_in(window, cx, move || api.session(&slug, &session), move |this, res, window, cx| match res {
            Ok(session) => {
                let saved: Option<Responses> = session.responses.clone().and_then(|v| serde_json::from_value(v).ok());
                let local_saved: Option<Responses> = folder
                    .as_deref()
                    .and_then(|f| std::fs::read_to_string(f.join("data/responses").join(format!("{}.json", session.id))).ok())
                    .and_then(|t| serde_json::from_str(&t).ok());
                let draft = folder.as_deref().and_then(|f| read_draft(f, &session.id));
                let from_draft = local_saved.is_none() && saved.is_none() && draft.is_some();
                let source = local_saved.or(saved).or(draft).unwrap_or_default();
                this.resp_rows = session
                    .comments
                    .iter()
                    .filter(|c| c.include)
                    .map(|c| {
                        let item = source.items.get(&c.id);
                        let get = |key: &str| item.and_then(|i| i.get(key)).and_then(Value::as_str).unwrap_or("").to_string();
                        let status = RESPONSE_STATUSES.iter().position(|s| *s == get("status")).unwrap_or(0);
                        let text = get("note");
                        let refs: Vec<String> = item.and_then(|i| i.get("refs")).and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
                        let place = [c.target.id.as_str(), c.target.label.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                        let hint = if c.internal { "내부 메모라 고객에게 보이지 않습니다. 적지 않아도 됩니다" } else { "무엇을 어떻게 바꿨는지, 또는 하지 않은 까닭. 고객에게 그대로 보입니다" };
                        ResponseRow { id: c.id.clone(), place, text: c.text.clone(), status, refs, internal: c.internal, note: cx.new(|cx| TextareaState::new(window, cx).rows(2).placeholder(hint).default_value(text)) }
                    })
                    .collect();
                // 고객에게 보이는 코멘트를 먼저, 내부 메모는 뒤에 따로 묶는다
                this.resp_rows.sort_by_key(|r| r.internal);
                let plan = source.plan.clone();
                this.resp_plan.update(cx, |state, cx| state.set_value(plan, window, cx));
                if !source.result_version.is_empty() {
                    let version = source.result_version.clone();
                    this.resp_version.update(cx, |state, cx| state.set_value(version, window, cx));
                }
                this.notice = from_draft.then(|| "에이전트가 쓴 초안으로 채웠습니다. 고객에게 그대로 보이는 글이니 읽고 고친 뒤 저장하십시오.".to_string());
                this.error = None;
                this.resp_session = Some(session);
            }
            Err(err) => this.fail(err),
        });
    }

    /// 에이전트(또는 밖의 도구)가 작업 폴더에서 일하는 중인지. 그동안에는 처리 결과를 저장하지 않는다(그 폴더의 data/responses 를 쓰는 일이 실행과 겹치지 않게)
    fn agent_working(&self) -> bool {
        self.running.is_some() || self.external.is_some() || self.starting.is_some()
    }

    pub fn is_agent_working(&self) -> bool {
        self.agent_working()
    }

    /// 사이드 소스 모달에서 작업본 파일을 저장한 뒤 작업본 상태와 Diff 를 새로 읽는다.
    pub fn reload_after_source_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh(window, cx);
    }

    /// [설계 작업] 탭에서 상단 [영역 코드] 단추로 열 때 최근 바뀐 설계 항목이나 바뀐 화면으로 초점을 잡는다.
    pub fn default_source_context(&self) -> crate::source_modal::SourceContext {
        let changed_item = self
            .diff
            .model_items
            .iter()
            .find(|e| e.change != "removed")
            .map(|e| e.id.clone());
        let changed_path = self
            .diff
            .changes
            .iter()
            .find(|c| {
                c.kind != ChangeKind::Deleted
                    && (c.path.starts_with("design/screens/") || c.path.starts_with("design/docs/"))
            })
            .map(|c| c.path.clone());
        let backend_mode = changed_item.as_deref().is_some_and(|id| {
            id.starts_with("IF-") || id.starts_with("ENT-") || id.starts_with("ACT-")
        });
        crate::source_modal::SourceContext {
            version: "work".into(),
            target_id: changed_item,
            preferred_path: changed_path,
            backend_mode,
            agent_busy: self.agent_working(),
            ..Default::default()
        }
    }

    fn emit_open_source_ctx(&self, mut ctx: crate::source_modal::SourceContext, cx: &mut Context<Self>) {
        ctx.version = "work".into();
        ctx.agent_busy = self.agent_working();
        cx.emit(crate::review::OpenSourceModal(ctx));
    }

    fn emit_open_source(&self, preferred_path: Option<String>, cx: &mut Context<Self>) {
        let ctx = match preferred_path {
            Some(path) => crate::source_modal::SourceContext {
                version: "work".into(),
                preferred_path: Some(path),
                agent_busy: self.agent_working(),
                ..Default::default()
            },
            None => self.default_source_context(),
        };
        cx.emit(crate::review::OpenSourceModal(ctx));
    }

    fn save_responses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_working() {
            return self.fail(RESPONSES_WHILE_RUNNING.into());
        }
        let Some(session) = self.resp_session.as_ref().map(|s| s.id.clone()) else { return };
        let version = self.resp_version.read(cx).value().trim().to_string();
        let values: Vec<ResponseValue> = self.resp_rows.iter().map(|row| ResponseValue { id: &row.id, internal: row.internal, status: row.status, note: row.note.read(cx).value().to_string(), refs: &row.refs }).collect();
        // 글이 빈 내부 메모 줄은 넣지 않는다. 고객에게 보이는 줄은 글이 있어야 한다(서버·로컬 검사와 같은 규칙을 먼저 본다)
        let items = match response_items(&values, &version) {
            Ok(items) => items,
            Err(err) => return self.fail(err),
        };
        let body = Responses { session_id: session.clone(), plan: self.resp_plan.read(cx).value().trim().to_string(), result_version: version, responded_at: String::new(), items };
        self.busy = true;
        if self.local_workspace_mode() {
            let Some(folder) = self.active_folder() else {
                return self.fail("로컬 작업 공간이 없습니다".into());
            };
            ui::run_in(window, cx, move || workspace::write_local_responses(&folder, &session, &body).map(|()| session), |this, res, window, cx| match res {
                Ok(session) => {
                    this.pr_session.update(cx, |state, cx| state.set_value(session.clone(), window, cx));
                    this.done(format!("{session} 의 처리 결과를 로컬 작업 공간(data/responses/{session}.json)에 저장했습니다. 아래 PR 올리기에 포함할 수 있습니다."));
                }
                Err(err) => this.fail(err),
            });
            return;
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.write_responses(&slug, &session, &body).map(|_| session), |this, res, cx| match res {
            Ok(session) => {
                this.done(format!("{session} 의 처리 결과를 저장했습니다. [설계 검토]에서 그 세션의 코멘트 아래에 보입니다."));
                let (api, slug) = (this.api.clone(), this.slug.clone());
                ui::run(cx, move || api.inbox(&slug), |this, res, _| {
                    if let Ok(inbox) = res {
                        this.inbox = inbox;
                    }
                });
            }
            Err(err) => this.fail(err),
        });
    }

    // ---- Git 저장소 PR 올리기 ---------------------------------------------------

    fn submit_pr(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.active_folder() else {
            return self.fail("올릴 로컬 작업 공간이 없습니다".into());
        };
        let title = self.pr_title.read(cx).value().trim().to_string();
        if title.is_empty() {
            return self.fail("PR 제목을 적으십시오".into());
        }
        let branch = self.pr_branch.read(cx).value().trim().to_string();
        let description = self.pr_desc.read(cx).value().trim().to_string();
        let version_id = self.pr_version.read(cx).value().trim().to_string();
        let session_id = self.pr_session.read(cx).value().trim().to_string();
        // 작업 공간을 받은 때의 기준 커밋. 서버는 그 뒤 원격에서 바뀐 파일이 제출 파일과 겹치면 막는다
        let base_commit = self.base_commit.clone().unwrap_or_default();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let files = workspace::collect_submission_files(&folder, &version_id, &session_id)?;
                let sub = api.submit_work_pr(&slug, &SubmitWorkPr { branch, title: title.clone(), description: description.clone(), session_id, version_id, base_commit, files })?;
                Ok((sub, title, description))
            },
            |this, res, _| match res {
                Ok((sub, title, description)) => this.record_submission(sub, title, description),
                Err(err) => this.fail(err),
            },
        );
    }

    /// 올린 결과를 남기고 알린다. 서버가 알린 결과(created · updated · same 은 성공, partial 은 오류 색)와 다음 할 일을 그대로 보인다.
    /// 가지는 올렸는데 PR 만 실패했으면 [PR만 다시 만들기]를 둔다
    fn record_submission(&mut self, sub: WorkSubmission, title: String, description: String) {
        let previous_commit = self.last_submission.as_ref().filter(|m| m.branch == sub.branch).map(|m| m.commit.clone()).unwrap_or_default();
        let mark = WorkSubmissionMark {
            commit: if sub.commit.is_empty() { previous_commit } else { sub.commit.clone() },
            branch: sub.branch.clone(),
            title,
            description,
            change_url: sub.change_url.clone(),
            change_number: sub.change_number.clone(),
            error: sub.error.clone(),
            at: Utc::now().to_rfc3339(),
            outcome: submission_outcome(&sub.outcome, &sub.change_url).to_string(),
            next_step: sub.next_step.trim().to_string(),
        };
        let mut settings = local_settings::load();
        settings.set_work_submission(&self.api.server, &self.slug, Some(mark.clone()));
        let _ = local_settings::save(&settings);
        self.last_submission = Some(mark);
        let (text, partial) = submission_notice(&sub);
        if partial { self.fail(text) } else { self.done(text) }
    }

    /// 이미 올린 가지에 PR 만 다시 만든다(호스트 오류 등으로 PR 만 실패했을 때)
    fn retry_pr(&mut self, cx: &mut Context<Self>) {
        let Some(mark) = self.last_submission.clone() else { return };
        let typed = self.pr_title.read(cx).value().trim().to_string();
        let title = if typed.is_empty() { mark.title.clone() } else { typed };
        if title.is_empty() {
            return self.fail("PR 제목을 적으십시오".into());
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = CreateDesignPr { branch: mark.branch.clone(), title: title.clone(), description: mark.description.clone() };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.create_design_pr(&slug, &body).map(|sub| (sub, title)), move |this, res, _| match res {
            Ok((sub, title)) => this.record_submission(sub, title, mark.description.clone()),
            Err(err) => this.fail(format!("PR 을 다시 만들지 못했습니다: {err}")),
        });
    }

    // ---- 문서 내보내기 (Markdown + 단일 파일 HTML) ------------------------------

    fn export(&mut self, version: String, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("이 폴더에 내보내기".into()) });
        let (api, slug, internal, local_root) = (self.api.clone(), self.slug.clone(), self.export_internal, self.active_folder());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                this.busy = true;
                ui::run(
                    cx,
                    move || {
                        if let Some(root) = local_root {
                            let base = if version == "work" { root.join("design") } else { root.join("versions").join(&version) };
                            if base.join("model.json").is_file() {
                                let exported = feedev_core::design::export::markdown(&base, internal)?;
                                feedev_core::design::export::write_to(&base, &exported, &folder).map_err(|e| format!("문서를 쓰지 못했습니다: {e}"))?;
                                return Ok(format!("문서 {}개(그림 {}개)를 {} 에 내보냈습니다(로컬 작업 공간)", exported.files.len(), exported.figures.len(), folder.display()));
                            }
                        }
                        write_export(&api, &slug, &version, internal, &folder)
                    },
                    |this, res, _| match res {
                        Ok(text) => this.done(text),
                        Err(err) => this.fail(err),
                    },
                );
            });
        })
        .detach();
    }

    fn export_html(&mut self, version: String, window: &mut Window, cx: &mut Context<Self>) {
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let suffix = if self.export_internal { "-internal" } else { "" };
        let suggested = format!("{}-{version}{suffix}.html", self.slug);
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        let (api, slug, internal, with_shots, local_root) = (self.api.clone(), self.slug.clone(), self.export_internal, self.export_shots, self.active_folder());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(out_path))) = picked.await else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                this.busy = true;
                ui::run(
                    cx,
                    move || {
                        let html_text = if let Some(root) = local_root {
                            let base = if version == "work" { root.join("design") } else { root.join("versions").join(&version) };
                            if base.join("model.json").is_file() {
                                let label = if version == "work" { "작업본" } else { version.as_str() };
                                let date = Utc::now().format("%Y-%m-%d").to_string();
                                let shots = if with_shots { Some(browser::capture_shots(&base)?) } else { None };
                                html::render_folder(&base, label, &date, internal, shots.as_ref())?
                            } else {
                                api.export_docs_html(&slug, &version, internal)?
                            }
                        } else {
                            api.export_docs_html(&slug, &version, internal)?
                        };
                        std::fs::write(&out_path, html_text).map_err(|e| format!("HTML 파일을 저장하지 못했습니다: {e}"))?;
                        Ok(format!(
                            "{version} 의 읽기용 HTML 을 저장했습니다{}: {}",
                            if internal { "(내부용 — 밖으로 내보내지 않는다)" } else { "" },
                            out_path.display()
                        ))
                    },
                    |this, res, _| match res {
                        Ok(text) => this.done(text),
                        Err(err) => this.fail(err),
                    },
                );
            });
        })
        .detach();
    }

    // ---- 개발 중 확인용(배포용 빌드에는 들어가지 않는다) ----------------------------

    #[cfg(debug_assertions)]
    fn dev_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 처음 연 설계 작업 화면에서만 한 번 돈다(다른 메뉴에 갔다 와도 되풀이하지 않는다)
        static RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(script) = std::env::var("FEEDEV_DEV_WORK") else { return };
        if RAN.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let steps: Vec<String> = script.split(";;").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        cx.spawn_in(window, async move |this, cx| {
            for step in steps {
                // '!' 로 시작하는 일은 에이전트가 끝나기를 기다리지 않는다(도는 중에 할 일)
                let (wait, step) = match step.strip_prefix('!') {
                    Some(rest) => (false, rest.to_string()),
                    None => (true, step),
                };
                // 'sleep:<초>' 는 그만큼 기다리기만 한다
                if let Some(secs) = step.strip_prefix("sleep:").and_then(|n| n.parse::<u64>().ok()) {
                    cx.background_executor().timer(Duration::from_secs(secs)).await;
                    continue;
                }
                for _ in 0..600 {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    if !wait || this.update(cx, |this, _| this.status.is_some() && !this.busy && this.running.is_none() && this.scanned).unwrap_or(true) {
                        break;
                    }
                }
                if this.update_in(cx, |this, window, cx| this.dev_step(&step, window, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(700)).await;
            }
        })
        .detach();
    }

    /// 개발 중 확인용: 지금 상태를 한 줄씩 찍는다
    #[cfg(debug_assertions)]
    fn dev_dump(&self, cx: &App) {
        let sel = self.context_selection();
        let plan = workspace::context_plan(&sel);
        eprintln!("[dev] 상태 · 할 일 {:?} · 분석 {:?} · AS-IS 폴더 {:?} · 기준 커밋 {:?}", self.task_session, self.analysis_ctx.as_ref().map(|a| a.brief.clone()), self.as_is_folder, self.base_commit);
        eprintln!("[dev] 넘길 것: {:?}", plan.items);
        if let Some(a) = &plan.appendix {
            eprintln!("[dev] 덧붙임: {}", a.trim().replace('\n', " ⏎ "));
        }
        eprintln!("[dev] 이어가기 후보: {:?} · 지시문 미리보기 {}자", self.last_agent_session.as_ref().map(resume_label), self.prompt(cx).map(|p| p.chars().count() + plan.appendix.as_ref().map(|a| a.chars().count()).unwrap_or(0)).unwrap_or(0));
        eprintln!("[dev] 시스템 관리자 {} · 소식 보내는 중 {} · 띠 {:?}", self.system_admin, self.progress.is_some(), self.run_band());
        if let Some(p) = &self.pending_start {
            eprintln!(
                "[dev] 확인 창: 에이전트 {} · 모델 {} · 공급자 {} · 외부 {} · 권한 {} · 폴더 {} · 맥락 {:?} · 검사 차단 {:?} · 검사하지 못한 파일 {:?} · 바뀐 것 {:?}",
                p.outgoing.agent,
                p.outgoing.model,
                p.outgoing.provider,
                p.outgoing.external,
                p.outgoing.permissions,
                p.inputs.folder.display(),
                p.context,
                p.scan.as_ref().map(|s| s.blocked),
                p.unscanned,
                self.changed_since(&p.inputs, cx)
            );
        }
        if let Some(s) = &self.last_submission {
            eprintln!("[dev] 마지막 PR: 가지 {} · 결과 {:?} · 다음 {:?}", s.branch, s.outcome, s.next_step);
        }
        if let Some(run) = &self.running {
            eprintln!("[dev] 일하는 중: {} · 떠나기 전 물음: {:?}", run.agent_label, self.leave_warning());
        }
        let d = &self.diff;
        eprintln!(
            "[dev] 체크포인트 {}개 · 견준 것 {:?} · 바뀐 파일 {:?} · 항목 {:?} · 보호 파일 {:?} · 실행 뒤 사람이 고친 것 {:?}",
            self.checkpoints.len(),
            d.checkpoint.as_ref().map(|c| c.label.clone()),
            d.changes.iter().map(|c| format!("{} {}", c.kind.label(), c.path)).collect::<Vec<_>>(),
            d.model_items.iter().map(|e| format!("{} {} {}", e.change, e.id, e.summary)).collect::<Vec<_>>(),
            d.protected.iter().map(|p| format!("{} {}", p.kind.label(), p.path)).collect::<Vec<_>>(),
            d.edited_after
        );
        if let Some(how) = &self.finished {
            eprintln!("[dev] 끝: {how} · 남긴 말 {:?}", self.finished_answer);
        }
        for r in self.runs.iter().take(5) {
            eprintln!(
                "[dev] 실행 기록: {} · {} · {} · 검사 {:?} {} · 바뀐 파일 {:?} · 남긴 말 {:?} · 승인 {:?}",
                run_status_label(&r.status),
                run_kind_label(&r.kind),
                r.agent_id,
                r.check_passed,
                r.check_summary,
                r.changed_files,
                r.summary,
                r.approval.as_ref().map(|a| (a.approved_by.as_str(), a.provider.as_str(), a.external))
            );
        }
        for row in &self.resp_rows {
            eprintln!("[dev] 처리 결과 줄: {} · 내부 {} · 글 {:?}", row.id, row.internal, row.note.read(cx).value());
        }
        if let Some(e) = &self.error {
            eprintln!("[dev] 오류 띠: {e}");
        }
        if let Some(n) = &self.notice {
            eprintln!("[dev] 알림 띠: {n}");
        }
    }

    #[cfg(debug_assertions)]
    fn dev_step(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (name, arg) = step.split_once(':').unwrap_or((step, ""));
        eprintln!("[dev] ▶ 설계 작업: {step}");
        match name {
            "init" => self.init(window, cx),
            "check" => self.run_check(cx),
            "snapshot" => {
                let (id, title) = arg.split_once('|').unwrap_or((arg, "시험 버전"));
                let based = self.status.as_ref().and_then(|s| s.versions.last()).map(|v| v.id.clone());
                self.make_version(NewVersion { id: id.into(), title: title.into(), based_on: based, sessions: vec![], note: String::new() }, window, cx);
            }
            "checkout" => self.checkout(arg.to_string(), true, window, cx),
            // 확인 창을 거치지 않는 확인용 실행(승인을 남기지 않는다). 확인 창까지 보려면 request · confirm 을 쓴다
            "agent" => match self.inputs_now(cx) {
                Ok((inputs, _, _)) => self.start("instruction", None, instruction_prompt(arg), None, inputs, cx),
                Err(err) => self.fail(err),
            },
            "feedback" => {
                self.task_session = Some(arg.to_string());
                match self.inputs_now(cx) {
                    Ok((inputs, _, _)) => self.start("feedback", Some(arg.to_string()), feedback_prompt(arg), None, inputs, cx),
                    Err(err) => self.fail(err),
                }
            }
            "responses" => self.open_responses(arg.to_string(), window, cx),
            "save-responses" => self.save_responses(window, cx),
            "dump" => self.dev_dump(cx),
            // 외부 모델 확인 창을 거쳐 피드백 반영을 맡긴다
            "request" => {
                self.task_session = Some(arg.to_string());
                self.request_start("feedback", Some(arg.to_string()), feedback_prompt(arg), cx);
            }
            "confirm" => self.confirm_start(cx),
            // 도는 실행의 소식을 지금 한 번 보낸다(3분을 기다리지 않고 서버 기록의 갱신을 확인할 때)
            "progress" => {
                let id = self.running.as_ref().and_then(|r| r.run_id.clone()).or_else(|| self.external.as_ref().and_then(|e| e.run_id.clone()));
                if let Some(id) = id
                    && let Some((api, slug, tail)) = self.progress_of(&id)
                {
                    ui::run(cx, move || api.run_progress(&slug, &id, &tail), |_, res: Result<AgentRun, String>, _| eprintln!("[dev] 도는 중 소식: {:?}", res.map(|r| (r.status, r.log_tail.lines().count()))));
                }
            }
            "copy" => self.copy_prompt(cx),
            "external-done" => self.external_done(cx),
            "restore-protected" => {
                let all: Vec<String> = self.diff.protected.iter().map(|p| p.path.clone()).collect();
                self.restore_protected(all, cx);
            }
            "rollback" => {
                if let Some(id) = self.diff.checkpoint.as_ref().map(|c| c.id.clone()) {
                    self.rollback(id, cx);
                }
            }
            "hold" => {
                if let Ok(path) = std::env::var("FEEDEV_DEV_HOLD") {
                    let _ = std::fs::write(path, "hold");
                }
            }
            // 다른 메뉴로 간다(앱이 묻는 창에서 [멈추고 이동]을 고른 것과 같다)
            "leave" => {
                eprintln!("[dev] 떠나기 전 물음: {:?}", self.leave_warning());
                self.stop_for_leaving(cx);
                cx.emit(OpenMenu(if arg.is_empty() { "review" } else { "overview" }));
            }
            _ => eprintln!("[dev] 모르는 일: {step}"),
        }
        cx.notify();
    }
}

/// 서버에서 문서를 받아 폴더에 쓴다. 이름은 서버가 만든 것(`02-요구사항-정의서.md`, `figures/…svg`)만 받는다
fn write_export(api: &Api, slug: &str, version: &str, internal: bool, folder: &Path) -> Result<String, String> {
    let exported = api.export_docs(slug, version, internal)?;
    let safe = |name: &str| !name.is_empty() && !name.starts_with('/') && !name.contains('\\') && name.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    let mut written = 0;
    for key in ["files", "figures"] {
        for item in exported.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
            let (Some(name), Some(text)) = (item.get("name").and_then(Value::as_str), item.get("text").and_then(Value::as_str)) else { continue };
            if !safe(name) {
                return Err(format!("받은 파일 이름이 맞지 않습니다: {name}"));
            }
            let target = folder.join(name);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|_| "내보낼 폴더를 만들지 못했습니다".to_string())?;
            }
            std::fs::write(&target, text).map_err(|_| format!("파일을 쓰지 못했습니다: {name}"))?;
            written += 1;
        }
    }
    Ok(format!("{version} 의 문서 {written}개를 내보냈습니다{}: {}", if internal { "(내부용 — 밖으로 내보내지 않는다)" } else { "" }, folder.display()))
}

// ---- 그리기 -----------------------------------------------------------------

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

impl WorkView {
    fn disclosure(&self, key: &'static str, label: impl Into<SharedString>, cx: &mut Context<Self>) -> Button {
        ui::disclosure(key, label, self.expanded.contains(key), cx, |view| &mut view.expanded)
    }

    fn design_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().warning;
        let mut b = card("작업본 · 검증", cx);

        if let Some(folder) = &status.folder {
            b = b.child(div().text_sm().text_color(muted).child(format!("{} · {folder}", if self.server_folder_mode() { "설계 작업 폴더" } else { "서버 폴더" })));
        }
        if let Some(repo) = &status.design_repo {
            let short = abbrev(&repo.head_commit, 8);
            b = b.child(div().text_sm().text_color(muted).child(format!("설계 Git 저장소: {} ({} @ {short}) · 상태 {}", repo.path, repo.branch, repo.state)));
        }
        if let Some(ws) = &self.local_workspace
            && !self.server_folder_mode()
        {
            let base = self.base_commit.as_ref().map(|c| format!(" · 받은 때의 기준 커밋 {}", abbrev(c, 8))).unwrap_or_default();
            b = b.child(div().text_sm().text_color(muted).child(format!("로컬 작업 공간: {}{base}", ws.display())));
        }

        // Git 프로젝트 또는 원격 서버일 때는 로컬 작업 공간 내려받기/고르기 제공
        if !self.server_folder_mode() {
            let mut ws_row = ui::row().flex_wrap();
            let has_local = self.local_workspace.as_ref().is_some_and(|p| p.join("design").is_dir());
            if status.design_repo.as_ref().is_some_and(|r| r.state == "ready") {
                // 이미 작업 공간이 있으면 '받기'가 아니라 '바꾸기'다(주 단추로 두지 않는다). 맡긴 작업이 그 폴더를 쓰는 동안(검사 · 확인 창 · 실행 · 밖의 도구)에는 바꾸지 않는다
                let pull = Button::new("ws-pull").small().label(if has_local { "서버 작업본으로 바꾸기" } else { "서버에서 작업본 내려받기" }).disabled(self.busy || self.keeps_running()).on_click(cx.listener(|this, _, _, cx| this.pull_workspace_from_server(cx)));
                ws_row = ws_row.child(if has_local { pull } else { pull.primary() });
            }
            if status.design_repo.is_some() && self.can(perm::REPO_SYNC) {
                ws_row = ws_row.child(Button::new("ws-sync").small().ghost().icon(IconName::RefreshCw).label("동기화").tooltip("서버가 원격 저장소의 최신을 받습니다(병합된 PR 반영, 원격이 앞서 있는지 확인)").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.sync_design_repo(cx))));
            }
            ws_row = ws_row.child(Button::new("ws-pick").small().ghost().icon(IconName::FolderOpen).label("로컬 폴더 고르기").disabled(self.busy || self.keeps_running()).on_click(cx.listener(|this, _, window, cx| this.pick_workspace(window, cx))));
            b = b.child(ws_row);
            if let Some(changes) = &self.ask_pull {
                b = b.child(self.pull_confirm(changes, cx));
            }
            if let Some((base, head)) = self.remote_ahead() {
                b = b.child(div().text_sm().text_color(warning).child(format!(
                    "서버 저장소의 기준 가지가 이 작업 공간을 받은 때보다 앞서 있습니다(받은 때 {base} → 지금 {head}). 다른 사람이 먼저 병합한 변경이 있을 수 있습니다. 같은 파일을 고쳤다면 PR 이 막힙니다. [서버 작업본으로 바꾸기]로 최신을 받으면 바꾼 파일은 백업으로 남습니다."
                )));
            }
            if self.active_folder().is_none() {
                let repo_ready = status.design_repo.as_ref().is_some_and(|r| r.state == "ready");
                let why = if status.source == "git" && !repo_ready {
                    // 서버가 설계 저장소를 아직 받지 못했다: [서버에서 작업본 내려받기]가 없으므로 [저장소]에서 확인하게 한다(설계 검토 빈 화면과 같은 안내)
                    let failed = status.design_repo.as_ref().map(|r| r.error.trim()).filter(|e| !e.is_empty()).map(|e| format!(" 마지막 오류: {e}")).unwrap_or_default();
                    b = b.child(note(format!("{} 이미 클론한 로컬 폴더가 있으면 [로컬 폴더 고르기]로 고를 수 있습니다.{failed}", design_repo_unready_hint()), cx));
                    if self.menus.iter().any(|m| m == "repos") {
                        b = b.child(ui::row().child(Button::new("to-repos").small().primary().label(go_label("repos")).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("repos"))))));
                    }
                    return b;
                } else if status.source == "git" {
                    "서버에서 작업본을 받거나 복제한 Git 폴더를 선택해 주세요."
                } else if status.source == "folder" {
                    "검증과 에이전트 실행에 사용할 로컬 설계 폴더를 선택해 주세요."
                } else {
                    // 설계 원본이 없다: 화면마다 같은 처방(설계 폴더는 이 컴퓨터 서버의 시스템 관리자가 [분석 · 설계]에서 정한다)
                    let hint = crate::app::missing_design_hint(self.api.is_local() && self.system_admin);
                    b = b.child(note(hint, cx));
                    if self.menus.iter().any(|m| m == "analysis") {
                        b = b.child(ui::row().child(Button::new("to-analysis").small().primary().label(go_label("analysis")).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("analysis"))))));
                    }
                    return b;
                };
                b = b.child(note(why, cx));
                return b;
            }
        }

        let has_design = self.effective_has_design(status);
        if !has_design {
            b = b.child(note("이 폴더에는 아직 설계 원본(design/model.json)이 없습니다.", cx));
            if status.can_init && self.server_folder_mode() {
                // 기존 코드를 분석한 리빌드 프로젝트는 [분석 · 설계]의 초안을 먼저 권한다(예시 한 벌을 리빌드 초안으로 여기지 않게 [설계 원본 만들기]는 보조로 둔다)
                let analysed = self.analysis_ctx.is_some() && self.menus.iter().any(|m| m == "analysis");
                let init = Button::new("init").label("설계 원본 만들기").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.init(window, cx)));
                b = b.child(note("설계 원본 만들기는 작성 규칙(AGENTS.md)과 예시 화면 하나를 생성합니다.", cx));
                b = if analysed {
                    b.child(note(format!("기존 코드를 분석했습니다. [{}]에서 분석 결과로 초안을 저장해 주세요.", crate::app::menu_label("analysis")), cx)).child(
                        ui::row().child(Button::new("init-to-analysis").primary().label(go_label("analysis")).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("analysis"))))).child(init.ghost()),
                    )
                } else {
                    b.child(ui::row().child(init.primary()))
                };
            }
            return b;
        }

        let same_as = self.effective_same_as(status);
        let versions = self.effective_versions(status);
        let state = match &same_as {
            Some(v) => format!("{v} 이후 변경 없음"),
            None if versions.is_empty() => "첫 버전 생성 전".into(),
            None => "버전으로 저장하지 않은 변경 있음".into(),
        };
        b = b.child(div().text_sm().child(state));
        if self.server_folder_mode() && !status.show_work {
            b = b.child(note("작업본은 검토에서 숨겨져 있습니다. 프로젝트 설정에서 내부용으로 표시할 수 있습니다.", cx));
        }

        // 자주 쓰는 검사와 부가 작업을 구분한다. 메뉴가 열린 뒤 실행 상태가 바뀐 경우에도 조건을 다시 확인한다.
        let mut toolbar = ui::row().flex_wrap()
            .child(Button::new("check").small().icon(IconName::CircleCheck).label("검사").tooltip("작업본 정합성 검사")
                .disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.run_check(cx))))
            .child(Button::new("work-open-source").small().ghost().icon(IconName::FileText).label("영역 코드").tooltip("화면·설계 그래프 단위로 연결된 코드 영역만 뽑아 탐색하고 부분 병합합니다")
                .on_click(cx.listener(|this, _, _, cx| this.emit_open_source(None, cx))));
        let figures_disabled = self.busy || self.keeps_running();
        if self.active_folder().is_some() {
            let view = cx.weak_entity();
            let export_disabled = self.busy || self.running.is_some();
            toolbar = toolbar
                .child(Button::new("verify-browser").small().ghost().icon(IconName::Globe).label("브라우저 검증").tooltip("Chrome에서 화면 상태와 레이아웃 확인")
                    .disabled(export_disabled).on_click(cx.listener(|this, _, _, cx| this.verify_browser(cx))))
                .child(Button::new("work-tools").small().ghost().icon(IconName::Ellipsis).tooltip("그림 다시 만들기 · 작업본 HTML 내보내기")
                    .accessibility_label("작업본 도구 더 보기").dropdown_menu(move |menu, _, _| {
                        let figures = view.clone();
                        let export = view.clone();
                        menu.item(PopupMenuItem::new("그림 다시 만들기").icon(IconName::RefreshCw).disabled(figures_disabled).on_click(move |_, _, cx| {
                            let _ = figures.update(cx, |this, cx| {
                                if !this.busy && !this.keeps_running() { this.regenerate_figures(cx); }
                            });
                        })).item(PopupMenuItem::new("작업본 HTML 내보내기").icon(IconName::FileText).disabled(export_disabled).on_click(move |_, window, cx| {
                            let _ = export.update(cx, |this, cx| {
                                if !this.busy && this.running.is_none() { this.export_html("work".into(), window, cx); }
                            });
                        }))
                    }));
        } else {
            toolbar = toolbar.child(Button::new("gen-figures").small().ghost().icon(IconName::RefreshCw).label("그림 다시 만들기")
                .disabled(figures_disabled).on_click(cx.listener(|this, _, _, cx| this.regenerate_figures(cx))));
        }
        b = b.child(toolbar);

        // 정적 검사 결과
        if let Some(check) = &self.check {
            b = b.child(div().text_sm().font_semibold().text_color(if check.passed { cx.theme().success } else { cx.theme().danger }).child(check.summary.clone()));
            if !check.errors.is_empty() {
                let mut list = v_flex().gap_1();
                for (ix, e) in check.errors.iter().take(80).enumerate() {
                    let mut row = h_flex()
                        .gap_2()
                        .items_start()
                        .child(div().flex_1().min_w_0().text_xs().child(format!("· {e}")));
                    if let Some(err_ctx) =
                        crate::source_modal::SourceContext::from_check_error(e, self.agent_working())
                    {
                        row = row.child(
                            Button::new(("check-err-src", ix))
                                .xsmall()
                                .ghost()
                                .label("영역 고치기")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.emit_open_source_ctx(err_ctx.clone(), cx);
                                })),
                        );
                    }
                    list = list.child(row);
                }
                if check.errors.len() > 80 {
                    list = list.child(div().text_xs().text_color(muted).child(format!("그 밖에 {}건", check.errors.len() - 80)));
                }
                b = b.child(div().id("check-errors").max_h(px(220.)).overflow_y_scroll().child(list));
                if self.active_folder().is_some() && self.agent.is_some() {
                    let errors = check.errors.clone();
                    b = b.child(ui::row().child(Button::new("fix").small().label("에이전트에게 수정 맡기기").disabled(self.keeps_running() || self.busy).on_click(cx.listener(move |this, _, _, cx| this.request_start("fix", None, fix_prompt(&errors), cx)))));
                }
            }
        }

        // 구성도 생성 결과
        if let Some(rep) = &self.figure_report {
            b = b.child(note(format!("구성도 SVG {}개 생성: {}", rep.generated.len(), rep.generated.join(", ")), cx));
        }

        // 헤드리스 브라우저 검증 결과
        if let Some(br) = &self.browser_report {
            b = b.child(div().text_sm().font_semibold().text_color(if br.passed { cx.theme().success } else { cx.theme().danger }).child(br.summary.clone()));
            let failed_rows: Vec<Div> = br
                .results
                .iter()
                .filter(|r| !r.passed || !r.warnings.is_empty())
                .take(40)
                .map(|r| {
                    let mut parts = Vec::new();
                    parts.extend(r.console_errors.iter().map(|e| format!("콘솔: {e}")));
                    parts.extend(r.state_errors.iter().map(|e| format!("상태: {e}")));
                    parts.extend(r.layout_issues.iter().map(|e| format!("레이아웃: {e}")));
                    parts.extend(r.warnings.iter().map(|w| format!("경고: {w}")));
                    div().text_xs().text_color(if r.passed { muted } else { cx.theme().danger }).child(format!("· {} ({}) — {}", r.screen_id, r.width, parts.join(" · ")))
                })
                .collect();
            if !failed_rows.is_empty() {
                b = b.child(div().id("browser-errors").max_h(px(200.)).overflow_y_scroll().child(v_flex().gap_1().children(failed_rows)));
            }
            if !br.passed && br.chrome_found && self.active_folder().is_some() && self.agent.is_some() {
                let prompt = browser_fix_prompt(br);
                b = b.child(ui::row().child(Button::new("fix-browser").small().label("브라우저 오류 수정 맡기기").disabled(self.keeps_running() || self.busy).on_click(cx.listener(move |this, _, _, cx| this.request_start("fix", None, prompt.clone(), cx)))));
            }
        }

        // 체크포인트 Diff · 지켜야 하는 파일 · 되돌리기
        b.children(self.diff_box(cx))
    }

    /// 서버 작업본으로 바꾸기 전 확인: 사라질 로컬 변경을 보이고 백업한 뒤 받을지 묻는다
    fn pull_confirm(&self, changes: &LocalChanges, cx: &mut Context<Self>) -> Div {
        let danger = cx.theme().danger;
        let head = pull_confirm_head(changes);
        let mut list = v_flex().gap_1();
        for p in changes.changed.iter().take(8) {
            list = list.child(div().text_xs().child(format!("· {p}")));
        }
        if changes.changed.len() > 8 {
            list = list.child(div().text_xs().child(format!("· 그 밖에 {}개", changes.changed.len() - 8)));
        }
        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(4.))
            .border_1()
            .border_color(danger)
            .child(div().text_sm().font_semibold().text_color(danger).child(head))
            .child(list)
            .child(note("바꾼 파일은 .feedev/backup-<시각>/ 에 그대로 두고 받습니다. 받은 뒤 필요한 것을 다시 옮겨 오십시오.", cx))
            .child(
                ui::row()
                    .child(Button::new("pull-backup").small().primary().label(".feedev/backup-<시각>/에 두고 받기").disabled(self.busy || self.keeps_running()).on_click(cx.listener(|this, _, _, cx| this.pull_now(true, cx))))
                    .child(Button::new("pull-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                        this.ask_pull = None;
                        cx.notify();
                    }))),
            )
    }

    /// 체크포인트 이후 바뀐 것: 지켜야 하는 파일 변경(붉게), 설계 항목 단위 변경, 파일별 차이, 되돌리기
    fn diff_box(&self, cx: &mut Context<Self>) -> Option<Div> {
        let d = &self.diff;
        let cp = d.checkpoint.as_ref().filter(|_| d.has_checkpoint)?;
        if d.changes.is_empty() && d.protected.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let mut bx = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(if d.protected.is_empty() { border } else { danger });
        let counts = format!("추가 {} · 수정 {} · 삭제 {}", d.count(ChangeKind::Added), d.count(ChangeKind::Modified), d.count(ChangeKind::Deleted));
        bx = bx.child(
            h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(div().text_sm().font_semibold().child(format!("{} 체크포인트 이후 바뀐 파일 {}개({counts})", checkpoint_time(cp), d.changes.len())))
                .child(Button::new("rollback-cp").xsmall().ghost().label("이 체크포인트로 되돌리기").disabled(self.busy || self.keeps_running()).on_click({
                    let id = cp.id.clone();
                    cx.listener(move |this, _, _, cx| {
                        this.ask_rollback = Some(id.clone());
                        cx.notify();
                    })
                })),
        );
        bx = bx.child(div().text_xs().text_color(muted).child(format!("체크포인트: {}", if cp.label.is_empty() { "이름 없음" } else { cp.label.as_str() })));
        // 견줄 체크포인트 고르기(최근 다섯 개)
        if self.checkpoints.len() > 1 {
            let mut row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("견줄 체크포인트"));
            for (ix, c) in self.checkpoints.iter().enumerate() {
                let id = c.id.clone();
                row = row.child(Button::new(("cp-pick", ix)).xsmall().label(checkpoint_time(c)).selected(cp.id == c.id).on_click(cx.listener(move |this, _, _, cx| {
                    this.diff_against = Some(id.clone());
                    this.ask_rollback = None;
                    this.refresh_local_state();
                    cx.notify();
                })));
            }
            bx = bx.child(row);
        }
        // 지켜야 하는 파일(버전 · 세션 기록 · AGENTS.md)이 바뀌었으면 붉게 알리고 그 파일만 되돌리게 한다
        if !d.protected.is_empty() {
            bx = bx.child(div().text_sm().font_semibold().text_color(danger).child(format!("에이전트가 고치면 안 되는 파일 {}개가 바뀌었습니다(versions/ · data/ · AGENTS.md)", d.protected.len())));
            for (ix, pc) in d.protected.iter().enumerate().take(20) {
                let path = pc.path.clone();
                bx = bx.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(chip(pc.kind.label(), cx))
                        .child(div().text_xs().text_color(danger).child(pc.path.clone()))
                        .child(Button::new(("restore-protected", ix)).xsmall().ghost().label("실행 전으로 되돌리기").disabled(self.busy || self.keeps_running()).on_click(cx.listener(move |this, _, _, cx| this.restore_protected(vec![path.clone()], cx)))),
                );
            }
            let all: Vec<String> = d.protected.iter().map(|p: &ProtectedChange| p.path.clone()).collect();
            bx = bx.child(ui::row().child(Button::new("restore-protected-all").xsmall().label("모두 실행 전으로 되돌리기").disabled(self.busy || self.keeps_running()).on_click(cx.listener(move |this, _, _, cx| this.restore_protected(all.clone(), cx)))));
        }
        // 설계 항목(model.json) 단위 변경 — 항목 알약을 누르면 해당 설계 계약·화면 영역 렌즈로 바로 이동
        if !d.model_items.is_empty() {
            let mut item_row = h_flex()
                .gap_1()
                .flex_wrap()
                .items_center()
                .child(div().text_xs().text_color(muted).child(format!("설계 항목 {}개 바뀜:", d.model_items.len())));
            for (ix, e) in d.model_items.iter().take(12).enumerate() {
                let kind_lbl = match e.change.as_str() {
                    "added" => "추가",
                    "removed" => "삭제",
                    _ => "변경",
                };
                let label = format!("{kind_lbl} {} {}", e.id, e.summary).trim().to_string();
                if e.change == "removed" {
                    item_row = item_row.child(chip(label, cx));
                } else {
                    let item_id = e.id.clone();
                    let backend_mode = item_id.starts_with("IF-")
                        || item_id.starts_with("ENT-")
                        || item_id.starts_with("ACT-");
                    item_row = item_row.child(
                        Button::new(("diff-model-item", ix))
                            .xsmall()
                            .ghost()
                            .label(label)
                            .tooltip("이 설계 항목과 연결된 코드 영역 열기")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.emit_open_source_ctx(
                                    crate::source_modal::SourceContext {
                                        target_id: Some(item_id.clone()),
                                        backend_mode,
                                        ..Default::default()
                                    },
                                    cx,
                                );
                            })),
                    );
                }
            }
            if d.model_items.len() > 12 {
                item_row = item_row.child(div().text_xs().text_color(muted).child(format!("외 {}개", d.model_items.len() - 12)));
            }
            bx = bx.child(item_row);
        }
        // 되돌리기 확인: 사라질 것을 먼저 보인다
        if self.ask_rollback.as_deref() == Some(cp.id.as_str()) {
            let mut text = format!("{} 체크포인트로 되돌리면 지금의 변경이 사라집니다: 파일 {}개({counts})", checkpoint_time(cp), d.changes.len());
            if !d.model_items.is_empty() {
                text.push_str(&format!(" · 설계 항목 {}개", d.model_items.len()));
            }
            text.push_str(". 되돌릴 수 없습니다.");
            let mut confirm = v_flex().gap_2().p_2().rounded(px(4.)).border_1().border_color(danger).child(div().text_sm().text_color(danger).child(text));
            if !d.edited_after.is_empty() {
                confirm = confirm.child(div().text_xs().text_color(danger).child(format!("에이전트가 끝난 뒤 직접 고친 파일 {}개도 함께 사라집니다: {}", d.edited_after.len(), d.edited_after.iter().take(5).cloned().collect::<Vec<_>>().join(", "))));
            }
            let id = cp.id.clone();
            confirm = confirm.child(
                ui::row()
                    .child(Button::new("rollback-ok").small().primary().label("변경을 버리고 되돌리기").disabled(self.busy || self.keeps_running()).on_click(cx.listener(move |this, _, _, cx| this.rollback(id.clone(), cx))))
                    .child(Button::new("rollback-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                        this.ask_rollback = None;
                        cx.notify();
                    }))),
            );
            bx = bx.child(confirm);
        }
        // 파일별 차이(줄 번호가 아니라 내용으로 견준 것). [전체 보기]로 펼친다
        for (ix, ch) in d.changes.iter().take(20).enumerate() {
            let open = self.expanded_diff.contains(&ch.path);
            let path = ch.path.clone();
            let path_for_src = ch.path.clone();
            let can_open_src = ch.kind != ChangeKind::Deleted
                && feedev_core::design::source::is_text_source_path(&ch.path);
            let mut row = v_flex().gap_1().child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(chip(ch.kind.label(), cx))
                    .child(div().text_xs().font_semibold().child(ch.path.clone()))
                    .children((!ch.full.is_empty()).then(|| {
                        Button::new(("diff-full", ix)).xsmall().ghost().label(if open { "접기" } else { "전체 보기" }).on_click(cx.listener(move |this, _, _, cx| {
                            if !this.expanded_diff.remove(&path) {
                                this.expanded_diff.insert(path.clone());
                            }
                            cx.notify();
                        }))
                    }))
                    .children(can_open_src.then(|| {
                        Button::new(("diff-src", ix))
                            .xsmall()
                            .ghost()
                            .label("영역 보기")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.emit_open_source(Some(path_for_src.clone()), cx);
                            }))
                    })),
            );
            let body = if open { &ch.full } else { &ch.preview };
            if !body.is_empty() {
                let lines = v_flex().pl_3().children(body.lines().map(|l| {
                    let color = if l.starts_with("+ ") { cx.theme().success } else if l.starts_with("- ") { cx.theme().danger } else { muted };
                    div().text_xs().text_color(color).child(l.to_string())
                }));
                row = row.child(if open { div().id(("diff-body", ix)).max_h(px(360.)).overflow_y_scroll().child(lines).into_any_element() } else { lines.into_any_element() });
            }
            bx = bx.child(row);
        }
        if d.changes.len() > 20 {
            bx = bx.child(note(format!("그 밖에 {}개 파일 변경됨", d.changes.len() - 20), cx));
        }
        Some(bx)
    }

    /// 두 곳에서 같은 세션 목록을 쓰되, 지시할 세션과 처리 결과를 쓸 세션은 따로 고른다.
    fn session_picker(&self, items: &[&InboxItem], for_task: bool, locked: bool, cx: &mut Context<Self>) -> Div {
        let view = cx.weak_entity();
        let active = if for_task { self.task_session.clone() } else { self.resp_session.as_ref().map(|s| s.id.clone()) };
        let name = if for_task { "피드백 반영" } else { "세션 선택" };
        let label = active.as_ref().map_or_else(|| name.to_string(), |id| format!("{name} · {id}"));
        let options = items.iter().map(|item| {
            let status = if item.has_response { "처리 결과 있음" } else { "미처리" };
            (item.session_id.clone(), format!("{} · {status} · {}", item.session_id, item.title))
        }).collect::<Vec<_>>();
        let pending = items.iter().filter(|item| !item.has_response).count();
        let button = Button::new(if for_task { "task-session" } else { "response-session" }).small().icon(IconName::ChevronsUpDown)
            .label(label).selected(active.is_some()).disabled(locked || options.is_empty());
        ui::row().flex_wrap().child(button.dropdown_menu(move |mut menu, _, _| {
            for (id, label) in &options {
                let view = view.clone();
                let target = id.clone();
                menu = menu.item(PopupMenuItem::new(label.clone()).checked(active.as_ref() == Some(id)).on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if !this.inbox.iter().any(|item| !item.withdrawn && item.session_id == target) { return; }
                        if for_task {
                            if this.busy || this.confirming() || this.running.is_some() || this.external.is_some() { return; }
                            this.task_session = Some(target.clone());
                            cx.notify();
                        } else {
                            this.open_responses(target.clone(), window, cx);
                        }
                    });
                }));
            }
            menu.scrollable(true)
        })).child(note(format!("미처리 {pending}건 · 전체 {}건", items.len()), cx))
    }

    fn agent_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("에이전트 작업", cx);
        let running = self.running.is_some() || self.external.is_some();
        // 보내기 전 검사 · 실행 준비 · 확인 창이 답을 기다리는 동안에도 넘길 것(에이전트 · 참고 자료 · 할 일)을 바꾸지 못하게 한다(검사하고 확인한 그대로 보낸다)
        let locked = running || self.busy || self.confirming();
        if self.confirming() && !running {
            b = b.child(note(locked_note(self.pending_start.is_some()), cx));
        }

        // 에이전트 · 모델 · 추론 강도: 인라인 모델 선택기에서 고른다(이 작업에만 바꾸기 ● · 기본값으로 저장 · ★ 즐겨찾기 순환).
        // 맡기는 동안(검사 · 실행 준비 · 확인 창 · 실행)에는 넘길 것을 바꾸지 못하게 선택기 대신 고른 것을 보인다(검사하고 확인한 그대로 보낸다)
        if locked {
            b = b.child(h_flex().gap_2().flex_wrap().items_center().child(div().text_sm().text_color(muted).child("에이전트")).child(chip(self.model_picker.read(cx).summary(), cx)));
        } else {
            b = b.child(self.model_picker.clone());
        }
        // 이어가기 후보는 이 컴퓨터에서, 이 폴더로 끝낸 대화뿐이다
        let folder = self.active_folder();
        if self.agent == Some("claude")
            && let Some(mark) = self.last_agent_session.as_ref().filter(|m| folder.as_deref().is_some_and(|f| Path::new(&m.folder) == f))
        {
            b = b.child(Switch::new("resume-claude").label(resume_label(mark)).checked(self.resume_session).disabled(locked).on_change(cx.listener(|this, v: &bool, _, cx| {
                this.resume_session = *v;
                cx.notify();
            })));
        }
        if self.scanned && self.agent.is_none() {
            b = b.child(note("사용 가능한 에이전트가 없습니다. [지시문 복사]로 외부 도구에서 작업할 수 있습니다.", cx));
        }

        if let Some(a) = &self.analysis_ctx {
            b = b.child(ui::row().flex_wrap().child(Checkbox::new("ctx-analysis").small().label(format!("최근 분석 포함 · {}", a.brief))
                .checked(self.use_analysis).disabled(locked).on_change(cx.listener(|this, checked: &bool, _, cx| {
                    this.use_analysis = *checked;
                    cx.notify();
                }))));
            if self.use_analysis {
                b = b.child(note(match &self.as_is_folder {
                    Some(folder) => format!("분석 요약과 근거 파일 사본을 전달합니다. 원본 폴더 · {}", folder.display()),
                    None => "연결된 AS-IS 폴더가 없어 분석 요약만 전달합니다.".into(),
                }, cx));
            }
        }
        // 분석과 달리 체크한 자료만 에이전트에 전달한다. 접은 뒤에도 실제 선택한 파일 이름을 남긴다.
        if !self.files.is_empty() || !self.asis_repos.is_empty() {
            let selected = self.files.iter().filter(|f| self.selected_files.contains(&f.id)).map(|f| f.name.as_str())
                .chain(self.asis_repos.iter().filter(|r| self.selected_repos.contains(&r.id)).map(|r| r.path.as_str())).collect::<Vec<_>>();
            let mut sources = ui::row().flex_wrap().child(self.disclosure("work-context", "참고 자료", cx).tooltip("자료실 문서와 AS-IS 저장소 선택"));
            if !selected.is_empty() {
                sources = sources.child(note(format!("{}개 · {}", selected.len(), selected.join(", ")), cx));
            }
            b = b.child(sources);
            if self.expanded.contains("work-context") {
                let mut list = v_flex().gap_2();
                for (ix, f) in self.files.iter().enumerate() {
                    let id = f.id.clone();
                    list = list.child(Checkbox::new(("ctx-file", ix)).small().label(format!("[{}] {}", f.category, f.name)).checked(self.selected_files.contains(&id)).disabled(locked).on_change(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked { this.selected_files.insert(id.clone()); } else { this.selected_files.remove(&id); }
                        cx.notify();
                    })));
                }
                for (ix, r) in self.asis_repos.iter().enumerate() {
                    let id = r.id.clone();
                    list = list.child(Checkbox::new(("ctx-repo", ix)).small().label(format!("[AS-IS] {} ({})", r.path, r.branch)).checked(self.selected_repos.contains(&id)).disabled(locked).on_change(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked { this.selected_repos.insert(id.clone()); } else { this.selected_repos.remove(&id); }
                        cx.notify();
                    })));
                }
                b = b.child(div().id("context-sources").max_h(px(216.)).overflow_y_scroll().child(list));
            }
        }

        let waiting: Vec<&InboxItem> = self.inbox.iter().filter(|i| !i.withdrawn).collect();
        if waiting.is_empty() && self.task_session.is_none() {
            b = b.child(note("직접 지시", cx));
        } else {
            let tasks = ui::row().flex_wrap().child(Button::new("task-free").small().label("직접 지시").selected(self.task_session.is_none()).disabled(locked).on_click(cx.listener(|this, _, _, cx| {
                this.task_session = None;
                cx.notify();
            })));
            b = b.child(tasks.child(self.session_picker(&waiting, true, locked, cx)));
        }

        let same_as = self.effective_same_as(status);
        let versions = self.effective_versions(status);
        match self.task_session.as_ref().and_then(|id| waiting.iter().find(|i| &i.session_id == id)) {
            Some(item) => {
                b = b.child(div().text_sm().child(format!("{} · {} · 기준 버전 {} · 코멘트 {}건", item.session_id, item.title, item.version_id, item.count)));
                if same_as.as_ref() != Some(&item.version_id) {
                    let base = item.version_id.clone();
                    let exists = versions.iter().any(|v| v.id == base);
                    let state = match &same_as {
                        Some(v) => format!("작업본은 {v} 기준입니다."),
                        None => "작업본에 버전으로 남기지 않은 변경이 있습니다.".into(),
                    };
                    b = b.child(note(format!("{state} 피드백 기준 버전에서 작업하려면 먼저 {base} 버전으로 되돌리세요."), cx));
                    if exists {
                        b = b.child(ui::row().child(Button::new("to-base").xsmall().label(format!("작업본을 {base} 로 되돌리기")).disabled(locked).on_click(cx.listener(move |this, _, _, cx| {
                            this.ask_checkout = Some(base.clone());
                            cx.notify();
                        }))));
                    }
                }
            }
            None => match &self.task_session {
                Some(id) => b = b.child(note(format!("{id} 는 확정·공유된 세션 목록에 없습니다. [설계 검토]에서 확정했는지 확인하거나 [직접 지시]를 고르십시오."), cx)),
                None => b = b.child(Textarea::new(&self.instruction)),
            },
        }

        // 실행 버튼
        let mut actions = ui::row().flex_wrap();
        match (&self.running, &self.external) {
            (Some(run), _) => {
                let secs = run.started.elapsed().as_secs();
                actions = actions
                    .child(div().text_sm().font_semibold().child(format!("{} 이(가) 일하는 중 · {}분 {}초", run.agent_label, secs / 60, secs % 60)))
                    .child(Button::new("stop").small().label("멈추기").on_click(cx.listener(|this, _, _, cx| this.stop(cx))))
                    .child(note(RUNNING_ELSEWHERE_NOTE, cx));
            }
            (None, Some(ext)) => {
                let mins = ext.started.elapsed().as_secs() / 60;
                actions = actions
                    .child(div().text_sm().font_semibold().child(format!("밖의 도구로 {} 중 · {mins}분째", run_kind_label(ext.kind))))
                    .child(Button::new("external-done").small().primary().label("밖에서 끝냈음").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.external_done(cx))))
                    .child(Button::new("external-cancel").small().ghost().label("그만두기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.external_cancel(cx))))
                    .child(note(external_done_text(self.local_snapshot.policy.auto_check_after_work), cx));
            }
            (None, None) => {
                actions = actions
                    .child(Button::new("run").small().primary().icon(IconName::Play).label("실행").disabled(self.agent.is_none() || self.busy || self.confirming()).on_click(cx.listener(|this, _, window, cx| match this.prompt(cx) {
                        Ok(prompt) => {
                            let kind = if this.task_session.is_some() { "feedback" } else { "instruction" };
                            let sid = this.task_session.clone();
                            if let Some(session) = &sid
                                && this.v_sessions.read(cx).value().is_empty()
                            {
                                this.v_sessions.update(cx, |state, cx| state.set_value(session.clone(), window, cx));
                            }
                            this.request_start(kind, sid, prompt, cx);
                        }
                        Err(err) => this.fail(err),
                    })))
                    .child(Button::new("toggle-prompt").small().ghost().icon(if self.show_prompt { IconName::EyeOff } else { IconName::Eye }).label(if self.show_prompt { "지시문 접기" } else { "지시문 보기" }).on_click(cx.listener(|this, _, _, cx| {
                        this.show_prompt = !this.show_prompt;
                        cx.notify();
                    })))
                    .child(Button::new("copy-prompt").small().ghost().icon(IconName::Copy).label("지시문 복사").tooltip("참고 자료를 준비하고 외부 도구 실행 기록 시작").disabled(self.busy || self.confirming()).on_click(cx.listener(|this, _, _, cx| {
                        this.copy_prompt(cx);
                        cx.notify();
                    })));
            }
        }
        b = b.child(actions);
        if !running && !self.confirming() {
            b = b.child(note(format!("실행 전 체크포인트를 만들고 외부 전송은 승인을 거칩니다. {}", after_run_text(self.local_snapshot.policy.auto_check_after_work)), cx));
        }
        if self.show_prompt && !running {
            b = b.child(self.prompt_preview(cx));
        }
        if !self.log.is_empty() {
            let shown = &self.log[self.log.len().saturating_sub(200)..];
            b = b.child(div().id("agent-log").max_h(px(320.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(shown.iter().map(|l| div().text_xs().child(l.clone()))));
        }
        if let Some(how) = &self.finished {
            b = b.child(div().text_sm().child(how.clone()));
            if let Some(answer) = &self.finished_answer {
                b = b.child(
                    v_flex()
                        .gap_1()
                        .p_3()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(border)
                        .child(div().text_xs().font_semibold().child("에이전트가 남긴 말(한 일 · 확인하지 못한 것)"))
                        .children(answer.lines().take(40).map(|l| div().text_xs().child(l.to_string()))),
                );
            }
            if let Some(session) = self.task_session.clone() {
                b = b.child(ui::row().child(Button::new("to-responses").small().label("처리 결과 적기").on_click(cx.listener(move |this, _, window, cx| this.open_responses(session.clone(), window, cx)))).child(note("에이전트가 쓴 초안을 불러옵니다. 그 전에 [설계 검토]에서 작업본을 확인하십시오", cx)));
            }
        }
        b
    }

    /// [지시문 보기]: 실제로 보낼 최종 지시문(참고 자료 안내 포함)과 함께 넘기는 것
    fn prompt_preview(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut bx = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border);
        let prompt = match self.prompt(cx) {
            Ok(p) => p,
            Err(err) => return bx.child(div().text_xs().child(err)),
        };
        let sel = self.context_selection();
        let plan = workspace::context_plan(&sel);
        let mut text = prompt;
        if let Some(appendix) = &plan.appendix {
            text.push_str(appendix);
        }
        // 확인 창과 같은 목록(확정본 맞추기 + 참고 자료)
        let handed = Self::handed_items(self.task_session.as_deref(), &sel);
        bx = bx.child(div().text_xs().font_semibold().child("에이전트에게 보낼 최종 지시문(참고 자료 안내까지 붙인 그대로)"));
        bx = bx.child(div().text_xs().text_color(muted).child(if handed.is_empty() { "함께 넘기는 참고 자료: 없음".to_string() } else { format!("함께 넘기는 것: {}", handed.join(" · ")) }));
        if text.chars().count() > PROMPT_RECORD_LIMIT {
            bx = bx.child(div().text_xs().text_color(cx.theme().warning).child(format!("지시문이 {PROMPT_RECORD_LIMIT}자를 넘어 실행 기록에는 앞부분만 남습니다(에이전트에게는 모두 보냅니다)")));
        }
        bx = bx.child(div().text_xs().children(text.lines().map(|l| div().child(if l.is_empty() { " ".to_string() } else { l.to_string() }))));
        if let Some(a) = self.analysis_ctx.as_ref().filter(|_| self.use_analysis) {
            bx = bx.child(div().pt_2().border_t_1().border_color(border).text_xs().font_semibold().child(".feedev/context/analysis.md 에 넣을 분석 요약(앞부분)"));
            bx = bx.child(div().id("analysis-preview").max_h(px(260.)).overflow_y_scroll().text_xs().text_color(muted).children(a.markdown.lines().take(120).map(|l| div().child(if l.is_empty() { " ".to_string() } else { l.to_string() }))));
        }
        bx
    }

    fn review_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(border);
        // 진행 중인 검사, 검토 결과와 승인 대기 상태는 항상 노출한다.
        if !self.review_busy && self.review_scan.is_none() && self.review_result.is_none() {
            let mut header = ui::row().flex_wrap().child(self.disclosure("work-review", "독립 리뷰", cx));
            if let Some(choice) = self.selected_reviewer() {
                header = header.child(note(choice.display(), cx));
            }
            b = b.child(header);
            if !self.expanded.contains("work-review") {
                return b;
            }
        } else {
            b = b.child(div().font_semibold().child("독립 리뷰"));
        }
        b = b.child(note("설계 파일만 검토하며 세션과 버전 기록은 제외합니다. 외부 전송 전에는 민감정보 검사와 승인이 필요합니다.", cx));

        // 리뷰어 선택 (교차 계열 권장 그룹 + 동일 계열 그룹)
        if self.reviewers.is_empty() {
            b = b.child(note(format!("설정의 [{LOCAL_LLM_LABEL}] 또는 [{LOCAL_AGENTS_LABEL}]에서 리뷰어를 연결해 주세요."), cx));
        } else {
            let mut cross_row = h_flex().gap_1p5().flex_wrap().items_center();
            let mut same_row = h_flex().gap_1p5().flex_wrap().items_center();
            let mut has_cross = false;
            let mut has_same = false;
            for (ix, choice) in self.reviewers.iter().enumerate() {
                let key = choice.key();
                let choice_clone = choice.clone();
                let btn = Button::new(("reviewer", ix))
                    .xsmall()
                    .label(choice.display())
                    .selected(self.reviewer_key.as_ref() == Some(&key))
                    .disabled(self.review_busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.select_reviewer(&choice_clone, window, cx)));
                if choice.same_family_as(self.agent) {
                    has_same = true;
                    same_row = same_row.child(btn);
                } else {
                    has_cross = true;
                    cross_row = cross_row.child(btn);
                }
            }
            if has_cross {
                b = b.child(h_flex().gap_2().flex_wrap().items_center().child(accent_chip("권장 · 교차 계열", cx)).child(cross_row));
            }
            if has_same {
                b = b.child(h_flex().gap_2().flex_wrap().items_center().child(chip("동일 계열", cx)).child(same_row));
            }
        }

        let chosen = self.selected_reviewer().cloned();
        if let Some(ReviewerChoice::Llm { id, preset, .. }) = &chosen {
            let settings = &self.local_snapshot;
            let cur_rev_model = self.review_model.read(cx).value().trim().to_string();
            let mut quick_models: Vec<String> = Vec::new();
            if let Some(cached) = settings.cached_models.get(id) {
                for m in cached.iter().take(6) {
                    if !quick_models.contains(&m.id) {
                        quick_models.push(m.id.clone());
                    }
                }
            }
            for km in feedev_core::llm::known_models_for(preset) {
                let mid = km.id.to_string();
                if !quick_models.contains(&mid) {
                    quick_models.push(mid);
                }
            }
            let mut model_box = v_flex()
                .gap_1p5()
                .p_2p5()
                .rounded(px(6.))
                .bg(cx.theme().secondary)
                .border_1()
                .border_color(border)
                .child(h_flex().gap_2().items_center().child(div().text_xs().font_semibold().text_color(muted).child("리뷰 모델 선택")).child(div().w(px(300.)).child(Input::new(&self.review_model))));
            if !quick_models.is_empty() {
                let chips = h_flex().gap_1().flex_wrap().children(quick_models.into_iter().take(8).enumerate().map(|(ix, mid)| {
                    let mid_set = mid.clone();
                    Button::new(("rev-m-chip", ix))
                        .xsmall()
                        .label(mid.clone())
                        .selected(cur_rev_model == mid)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.review_model.update(cx, |s, cx| s.set_value(mid_set.clone(), window, cx));
                            cx.notify();
                        }))
                }));
                model_box = model_box.child(chips);
            }
            b = b.child(model_box);
        }

        if let Some(choice) = &chosen
            && choice.same_family_as(self.agent)
        {
            b = b.child(note("작성 에이전트와 같은 계열입니다. 교차 검증에는 다른 계열을 권장합니다.", cx));
        }

        // 1단계: 전송 판정
        b = b.child(
            ui::row()
                .child(Button::new("review-scan").small().label(if self.review_busy { "확인 중" } else { "1. 전송 판정 실행" }).disabled(self.review_busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.scan_for_review(cx))))
                .child(note("파일 목록과 SHA-256 지문, 비밀키 및 개인정보를 검사합니다.", cx)),
        );

        if let Some(scan) = &self.review_scan {
            let short_digest = abbrev(&scan.digest, 16);
            let kb = scan.total_bytes.div_ceil(1024);
            let mut box_div = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(chip(if scan.blocked { "전송 차단 (P0)" } else { "전송 가능" }, cx))
                    .child(div().text_xs().child(format!("파일 {}개 · {kb} KB · 지문 sha256 {short_digest}", scan.files.len()))),
            );
            for blk in &scan.blocks {
                box_div = box_div.child(div().text_xs().text_color(cx.theme().danger).child(format!("· 차단: {}:{} — {}", blk.file, blk.line, blk.reason)));
            }
            for warn in &scan.warnings {
                box_div = box_div.child(div().text_xs().text_color(muted).child(format!("· 참고: {warn}")));
            }
            b = b.child(box_div);

            // 2단계: 승인 및 실행
            let strict_local = self.local_snapshot.policy.strict_local_review_approval;
            let external = chosen.as_ref().is_some_and(ReviewerChoice::is_external);
            let needs_approval = external || strict_local;
            if needs_approval {
                let lbl = if external { "외부 전송 승인 문구(필수)" } else { "독립 리뷰 담당자 승인 문구(엄격 감사 정책)" };
                b = b.child(field(lbl, Input::new(&self.review_approval), cx));
            }
            let can_run = !scan.blocked && chosen.is_some() && !self.review_busy && self.running.is_none();
            b = b.child(
                ui::row().child(
                    Button::new("review-run")
                        .small()
                        .primary()
                        .label(if self.review_busy { "리뷰 실행 중" } else if needs_approval { "2. 승인하고 독립 리뷰 실행" } else { "2. 로컬 독립 리뷰 실행" })
                        .disabled(!can_run)
                        .on_click(cx.listener(|this, _, _, cx| this.execute_review(cx))),
                ),
            );
        }

        // 3단계: 리뷰 결과 및 1-click 수정 맡기기
        if let Some((result, markdown)) = &self.review_result {
            let mut res_box = v_flex()
                .gap_2()
                .p_3()
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .child(div().text_sm().font_semibold().child(format!("{} (P0 {} · P1 {} · P2 {} · P3 {})", result.summary, result.count("P0"), result.count("P1"), result.count("P2"), result.count("P3"))));
            for f in &result.findings {
                res_box = res_box.child(
                    v_flex()
                        .gap_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(border)
                        .child(h_flex().gap_2().child(chip(f.severity.clone(), cx)).child(div().text_xs().font_semibold().child(format!("{} · {}", f.id, f.location))))
                        .children((!f.impact.is_empty()).then(|| div().text_xs().child(format!("영향: {}", f.impact))))
                        .children((!f.suggestion.is_empty()).then(|| div().text_xs().text_color(muted).child(format!("제안: {}", f.suggestion)))),
                );
            }
            let mut r_actions = ui::row();
            if !result.findings.is_empty() && self.agent.is_some() {
                let prompt = instruction_prompt(&review_gate::fix_from_review_prompt(result));
                r_actions = r_actions.child(Button::new("fix-review").small().primary().label("에이전트에게 수정 맡기기").disabled(self.running.is_some() || self.busy).on_click(cx.listener(move |this, _, _, cx| this.request_start("review-fix", None, prompt.clone(), cx))));
            }
            let md = markdown.clone();
            r_actions = r_actions.child(Button::new("copy-review-md").small().ghost().label("리뷰 리포트 복사").on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(md.clone()));
                this.done("독립 리뷰 Markdown 리포트를 복사했습니다.");
                cx.notify();
            })));
            b = b.child(res_box.child(r_actions));
        }
        b
    }

    fn versions_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let has_design = self.effective_has_design(status);
        let same_as = self.effective_same_as(status);
        let versions = self.effective_versions(status);
        let can_mutate = self.server_folder_mode() || self.local_workspace_mode();

        let mut b = card("버전 · 문서 내보내기", cx);
        if has_design && can_mutate {
            b = b
                .child(note("버전은 만든 뒤 수정할 수 없습니다. 설계 검토에서 작업본을 먼저 확인하세요.", cx))
                .child(div().text_sm().font_medium().text_color(cx.theme().foreground).child(version_visibility(self.customer_versions_unset == Some(true))))
                .child(h_flex().gap_3().items_end().child(div().w(px(140.)).child(field("이름 · 고객 공개", Input::new(&self.v_id), cx))).child(div().flex_1().child(field(&format!("설명 · {VERSION_TITLE_HINT}"), Input::new(&self.v_title), cx))))
                .child(
                    h_flex()
                        .gap_3()
                        .items_end()
                        .child(div().w(px(140.)).child(field("기준 버전", Input::new(&self.v_based), cx)))
                        .child(div().flex_1().child(field("반영한 세션 번호", Input::new(&self.v_sessions), cx)))
                        .child(div().flex_1().child(field(&format!("메모 · {VERSION_NOTE_HINT}"), Input::new(&self.v_note), cx))),
                )
                .child(ui::row().child(Button::new("snapshot").small().primary().label(if self.local_workspace_mode() { "로컬 버전 만들기" } else { "버전 만들기" }).disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, window, cx| this.snapshot(window, cx)))).child(note("검사를 통과해야 만들어집니다", cx)));
        }
        if let Some(id) = &self.ask_checkout {
            let dirty = has_design && same_as.is_none();
            let text = if dirty { format!("작업본을 {id} 의 내용으로 바꿉니다. 버전으로 남기지 않은 변경은 사라집니다. 되돌릴 수 없습니다.") } else { format!("작업본을 {id} 의 내용으로 바꿉니다.") };
            let id = id.clone();
            b = b.child(v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(div().text_sm().child(text)).child(ui::row().child(Button::new("checkout-ok").small().primary().label(if dirty { "변경을 버리고 되돌리기" } else { "되돌리기" }).disabled(self.busy || self.keeps_running()).on_click(cx.listener(move |this, _, window, cx| this.checkout(id.clone(), dirty, window, cx)))).child(Button::new("checkout-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                this.ask_checkout = None;
                cx.notify();
            })))));
        }
        let limit = if self.expanded.contains("work-versions") { usize::MAX } else { 3 };
        for (ix, v) in versions.iter().rev().take(limit).enumerate() {
            let id = v.id.clone();
            let based = v.based_on.as_ref().map(|b| format!("기준 {b}")).unwrap_or_else(|| "기준 없음".into());
            let sessions = if v.sessions.is_empty() { String::new() } else { format!(" · 세션 {}", v.sessions.join(", ")) };
            let row = h_flex()
                .gap_2()
                .items_center()
                .py_2()
                .border_t_1()
                .border_color(border)
                .child(div().w(px(70.)).flex_shrink_0().text_sm().font_semibold().child(v.id.clone()))
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().child(v.title.clone())).child(div().text_xs().text_color(muted).child(format!("{} · {based}{sessions}", v.created_at.get(..10).unwrap_or(&v.created_at)))))
                .children((same_as.as_ref() == Some(&v.id)).then(|| chip("작업본과 같음", cx)));
            let view = cx.weak_entity();
            let export_disabled = self.busy;
            let checkout_disabled = self.keeps_running();
            let actions = Button::new(("version-actions", ix)).small().ghost().icon(IconName::Ellipsis)
                .accessibility_label(format!("{id} 버전 작업")).tooltip(if can_mutate { "내보내기 · 되돌리기" } else { "내보내기" })
                .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                    for (format, html) in [("Markdown 내보내기", false), ("HTML 한 파일로 내보내기", true)] {
                        let view = view.clone();
                        let version = id.clone();
                        menu = menu.item(PopupMenuItem::new(format).disabled(export_disabled).on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if this.busy { return; }
                                if html { this.export_html(version.clone(), window, cx); } else { this.export(version.clone(), window, cx); }
                            });
                        }));
                    }
                    if can_mutate {
                        let view = view.clone();
                        let version = id.clone();
                        menu = menu.separator().item(PopupMenuItem::new("작업본 되돌리기…").icon(IconName::Undo).disabled(checkout_disabled).on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if !this.keeps_running() {
                                    this.ask_checkout = Some(version.clone());
                                    cx.notify();
                                }
                            });
                        }));
                    }
                    menu
                });
            b = b.child(row.child(actions));
        }
        if versions.len() > 3 {
            let label = if limit == 3 { format!("이전 버전 {}개 보기", versions.len() - 3) } else { "이전 버전 접기".into() };
            b = b.child(ui::row().child(self.disclosure("work-versions", label, cx)));
        }
        if versions.is_empty() {
            b = b.child(note("아직 만든 버전이 없습니다", cx));
        } else {
            let mut row = ui::row().flex_wrap().child(div().text_sm().text_color(muted).child("내보낼 때"));
            row = row.child(Button::new("export-external").xsmall().label("회의용").selected(!self.export_internal).on_click(cx.listener(|this, _, _, cx| {
                this.export_internal = false;
                cx.notify();
            })));
            if self.can(perm::DESIGN_INTERNAL) {
                row = row.child(Button::new("export-internal").xsmall().label("내부용(내부 메모 포함)").selected(self.export_internal).on_click(cx.listener(|this, _, _, cx| {
                    this.export_internal = true;
                    cx.notify();
                })));
            }
            if self.active_folder().is_some() {
                row = row.child(Switch::new("export-shots").label("HTML에 화면 이미지 포함").checked(self.export_shots).on_change(cx.listener(|this, v: &bool, _, cx| {
                    this.export_shots = *v;
                    cx.notify();
                })));
            }
            b = b.child(row.child(note("내부용은 밖으로 내보내지 않습니다", cx)));
        }
        b
    }

    fn responses_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let can_save = self.server_folder_mode() || self.local_workspace_mode();
        let mut b = card("처리 결과", cx);
        let waiting: Vec<&InboxItem> = self.inbox.iter().filter(|i| !i.withdrawn).collect();
        if waiting.is_empty() {
            return b.child(note("확정된 피드백이 없습니다.", cx));
        }
        b = b.child(self.session_picker(&waiting, false, false, cx));
        let Some(session) = &self.resp_session else { return b };
        if !can_save {
            return b.child(note("로컬 작업 공간을 먼저 준비하면 처리 결과를 저장해 PR 로 올릴 수 있습니다.", cx));
        }
        b = b
            .child(note("처리 결과는 고객에게 보입니다. 내부 표기는 제외해 주세요.", cx))
            .child(div().text_sm().child(format!("{} · {} · 기준 버전 {}", session.id, session.title, session.version_id)))
            .child(h_flex().gap_3().items_end().child(div().flex_1().child(field("작업 요약", Input::new(&self.resp_plan), cx))).child(div().w(px(160.)).child(field("결과 버전", Input::new(&self.resp_version), cx))));
        let mut internal_header = false;
        for (ix, r) in self.resp_rows.iter().enumerate() {
            if r.internal && !internal_header {
                internal_header = true;
                b = b.child(div().pt_2().text_sm().font_semibold().child("내부 메모(고객에게 안 보임)")).child(note(internal_responses_hint(self.local_workspace_mode()), cx));
            }
            let statuses = h_flex().gap_1().children(RESPONSE_STATUSES.iter().enumerate().map(|(s, label)| {
                Button::new(("resp-status", ix * 10 + s)).xsmall().label(*label).selected(r.status == s).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(row) = this.resp_rows.get_mut(ix) {
                        row.status = s;
                    }
                    cx.notify();
                }))
            }));
            b = b.child(
                v_flex()
                    .gap_2()
                    .py_3()
                    .border_t_1()
                    .border_color(border)
                    .child(h_flex().gap_2().items_center().child(div().text_sm().font_semibold().child(r.id.clone())).children(r.internal.then(|| chip("내부", cx))).child(div().flex_1().min_w_0().text_xs().text_color(muted).child(r.place.clone())).child(statuses))
                    .child(div().text_sm().child(r.text.clone()))
                    .child(Textarea::new(&r.note))
                    .children((!r.refs.is_empty()).then(|| div().text_xs().text_color(muted).child(format!("바뀐 항목: {}", r.refs.join(", "))))),
            );
        }
        // 에이전트가 작업 폴더에서 일하는 동안에는 저장하지 않는다(그 폴더의 처리 결과를 쓰는 일이 실행과 겹치지 않게)
        let working = self.agent_working();
        b.child(
            ui::row()
                .child(Button::new("save-responses").small().primary().label(if self.local_workspace_mode() { "로컬에 처리 결과 저장" } else { "처리 결과 저장" }).disabled(self.busy || self.resp_rows.is_empty() || working).on_click(cx.listener(|this, _, window, cx| this.save_responses(window, cx))))
                .child(note(if working { RESPONSES_WHILE_RUNNING } else { "결과 버전은 먼저 만들어 두어야 합니다" }, cx)),
        )
    }

    fn git_submit_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut b = card("Git 저장소에 올리기 (새 가지 · PR / MR)", cx).child(note(
            "로컬 작업 공간에서 바뀐 design/ 파일과(선택) 새 버전·처리 결과를 서버에서 다시 검사한 뒤 새 가지로 푸시하고 병합 요청(PR/MR)을 만듭니다. 기준 가지에는 직접 올리지 않습니다.",
            cx,
        ));
        if let Some(base) = &self.base_commit {
            b = b.child(div().text_xs().text_color(muted).child(format!("기준 커밋 {} (이 작업 공간을 받은 때). 그 뒤 원격에서 바뀐 파일과 겹치면 서버가 올리지 않고 알립니다.", abbrev(base, 8))));
        }
        b = b
            .child(h_flex().gap_3().items_end().child(div().w(px(260.)).child(field("새 가지 이름", Input::new(&self.pr_branch), cx))).child(div().flex_1().child(field("PR / MR 제목", Input::new(&self.pr_title), cx))))
            .child(h_flex().gap_3().items_end().child(div().w(px(200.)).child(field("포함할 새 버전(선택)", Input::new(&self.pr_version), cx))).child(div().w(px(220.)).child(field("포함할 처리 결과 세션(선택)", Input::new(&self.pr_session), cx))).child(div().flex_1().child(field("설명(선택)", Input::new(&self.pr_desc), cx))))
            .child(ui::row().child(Button::new("submit-pr").small().primary().label(if self.busy { "올리는 중" } else { "검사 후 새 가지로 올리고 PR 만들기" }).disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.submit_pr(cx)))));
        if let Some(sub) = &self.last_submission {
            let short = abbrev(&sub.commit, 8);
            let outcome = submission_outcome(&sub.outcome, &sub.change_url);
            let mut row = ui::row().flex_wrap().child(chip(format!("가지: {}", sub.branch), cx)).children((!short.is_empty()).then(|| div().text_xs().child(format!("커밋 {short}"))));
            if outcome == "partial" || sub.change_url.is_empty() {
                // 가지는 올렸지만 PR 이 없다: 오류 색으로 알리고 PR 만 다시 만든다(같은 내용으로 다시 올려도 서버가 PR 만 다시 만든다)
                row = row
                    .child(div().text_xs().text_color(cx.theme().danger).child(format!("PR 없음{}", if sub.error.is_empty() { String::new() } else { format!(": {}", sub.error) })))
                    .child(Button::new("retry-pr").xsmall().primary().label("PR만 다시 만들기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.retry_pr(cx))));
            } else {
                let url = sub.change_url.clone();
                let what = match outcome {
                    "updated" => "열린 PR 에 새 내용 반영",
                    "same" => "같은 내용(앞서 올린 결과)",
                    _ => "새 PR",
                };
                let open = if sub.change_number.is_empty() { "PR 열기".to_string() } else { format!("PR #{} 열기", sub.change_number) };
                row = row.child(chip(what, cx)).child(Button::new("open-pr").xsmall().label(open).on_click(move |_, _, cx| cx.open_url(&url)));
            }
            b = b.child(row);
            // 다음 할 일은 서버가 알린 그대로 보인다(예전 기록에는 없어 앱의 안내를 쓴다)
            let next = submission_next_line(outcome, &sub.next_step, &sub.change_url);
            if !next.is_empty() {
                b = b.child(note(next, cx));
            }
        }
        b
    }

    fn history_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = v_flex().gap_2().p_4().rounded(cx.theme().radius).border_1().border_color(border);
        if self.runs.is_empty() && self.reviews.is_empty() {
            return b.child(note("실행 및 리뷰 이력이 없습니다.", cx));
        }
        let header = format!("이력 · 실행 {}건 · 독립 리뷰 {}건", self.runs.len(), self.reviews.len());
        b = b.child(ui::row().child(self.disclosure("work-history", header, cx)));
        if !self.expanded.contains("work-history") {
            return b;
        }
        if !self.runs.is_empty() {
            b = b.child(div().text_sm().font_semibold().child("최근 에이전트 실행"));
            for (ix, r) in self.runs.iter().enumerate() {
                let cost = r.cost_usd.map(|c| format!(" · ${c:.2}")).unwrap_or_default();
                let turns = r.turns.map(|t| format!(" · {t}턴")).unwrap_or_default();
                let secs = (r.duration_ms as f64) / 1000.0;
                let check_label = match r.check_passed {
                    Some(true) => " · 검사 통과",
                    Some(false) => " · 검사 실패",
                    None => "",
                };
                let agent = if r.agent_id == MANUAL_AGENT { "밖의 도구(지시문 복사)".to_string() } else { agents::agent(&r.agent_id).map(|d| d.label.to_string()).unwrap_or_else(|| r.agent_id.clone()) };
                let open = self.expanded_run.as_deref() == Some(r.id.as_str());
                let id = r.id.clone();
                let status_color = match r.status.as_str() {
                    "failed" | "interrupted" => cx.theme().danger,
                    "stopped" => cx.theme().warning,
                    _ => muted,
                };
                let mut item = v_flex().gap_1().py_1().border_t_1().border_color(border).child(
                    h_flex()
                        .id(("run-row", ix))
                        .gap_2()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.expanded_run = if this.expanded_run.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
                            cx.notify();
                        }))
                        .child(div().px_2().rounded(px(999.)).border_1().border_color(status_color).text_xs().text_color(status_color).child(run_status_label(&r.status)))
                        .child(chip(run_kind_label(&r.kind), cx))
                        .children(r.approval.as_ref().filter(|a| a.external).map(|_| chip("외부 승인", cx)))
                        .child(div().flex_1().min_w_0().text_xs().child(format!("{agent} {} · {secs:.0}초{turns}{cost}{check_label} · 변경 {}건", r.model, r.changed_files.len())))
                        .child(div().text_xs().text_color(muted).child(format!("{} · {}", r.user_name, r.created_at.get(..16).unwrap_or(&r.created_at))))
                        .child(if open { IconName::ChevronUp } else { IconName::ChevronDown }),
                );
                if open {
                    let mut detail = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(border);
                    if r.status == "interrupted" {
                        detail = detail.child(div().text_xs().text_color(cx.theme().danger).child("끊김: 실행 중에 앱이 닫혔거나 화면이 사라져 끝을 기록하지 못했습니다."));
                    }
                    if !r.summary.trim().is_empty() {
                        detail = detail.child(div().text_xs().font_semibold().child("에이전트가 남긴 말")).children(r.summary.lines().take(30).map(|l| div().text_xs().child(l.to_string())));
                    }
                    if let Some(a) = &r.approval {
                        detail = detail.child(div().text_xs().font_semibold().child(approval_line(a)));
                        if !a.text.is_empty() {
                            detail = detail.child(div().text_xs().text_color(muted).child(a.text.clone()));
                        }
                    }
                    if !r.check_summary.is_empty() {
                        detail = detail.child(div().text_xs().child(format!("검사: {}", r.check_summary)));
                    }
                    if !r.changed_files.is_empty() {
                        detail = detail.child(div().text_xs().child(format!("바뀐 파일: {}", r.changed_files.iter().take(30).cloned().collect::<Vec<_>>().join(", "))));
                    }
                    let cut = r.prompt.chars().count() >= PROMPT_RECORD_LIMIT;
                    detail = detail.child(div().text_xs().font_semibold().child(if cut { format!("지시문(기록 한도 {PROMPT_RECORD_LIMIT}자에서 잘림)") } else { "지시문".to_string() }));
                    detail = detail.child(div().id(("run-prompt", ix)).max_h(px(200.)).overflow_y_scroll().children(r.prompt.lines().take(200).map(|l| div().text_xs().text_color(muted).child(l.to_string()))));
                    if !r.log_tail.is_empty() {
                        detail = detail.child(div().text_xs().font_semibold().child("로그 끝"));
                        detail = detail.child(div().id(("run-log", ix)).max_h(px(200.)).overflow_y_scroll().children(r.log_tail.lines().map(|l| div().text_xs().text_color(muted).child(l.to_string()))));
                    }
                    item = item.child(detail);
                }
                b = b.child(item);
            }
        }
        if !self.reviews.is_empty() {
            b = b.child(div().pt_2().text_sm().font_semibold().child(format!("최근 교차 모델 독립 리뷰 {}건", self.reviews.len())));
            for (ix, rv) in self.reviews.iter().enumerate() {
                let md = rv.markdown.clone();
                let digest = abbrev(&rv.bundle_digest, 10);
                b = b.child(
                    h_flex()
                        .gap_2()
                        .py_1()
                        .border_t_1()
                        .border_color(border)
                        .child(chip(if rv.external { "외부 승인" } else { "로컬" }, cx))
                        .child(div().flex_1().min_w_0().text_xs().child(format!("{} ({}) · P0 {} P1 {} P2 {} P3 {} · 지문 {digest} · {}", rv.reviewer_label, rv.model, rv.p0, rv.p1, rv.p2, rv.p3, rv.summary)))
                        .child(div().text_xs().text_color(muted).child(format!("{} · {}", rv.user_name, rv.created_at.get(..16).unwrap_or(&rv.created_at))))
                        .child(Button::new(("copy-hist-rv", ix)).xsmall().ghost().label("복사").on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(md.clone()));
                            this.done("저장된 독립 리뷰 리포트를 복사했습니다.");
                            cx.notify();
                        }))),
                );
            }
        }
        b
    }

    /// 외부 모델로 보내기 전 확인 창(화면 아래에 떠 있어 어느 단추를 눌렀든 보인다)
    fn outgoing_overlay(&self, p: &PendingStart, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let blocked = p.scan.as_ref().is_some_and(|s| s.blocked);
        let line = |label: &str, value: String, cx: &App| h_flex().gap_2().items_start().child(div().w(px(84.)).flex_shrink_0().text_xs().text_color(cx.theme().muted_foreground).child(label.to_string())).child(div().flex_1().min_w_0().text_xs().child(value));
        let scan_line = match &p.scan {
            Some(scan) if scan.blocked => div().text_xs().text_color(danger).child(format!(
                "민감정보 검사: 차단 {}건 — {}. 예시 값으로 바꾼 뒤 다시 실행하십시오.{}",
                scan.blocks.len(),
                scan.blocks.iter().take(3).map(|b| format!("{}:{} {}", b.file, b.line, b.reason)).collect::<Vec<_>>().join(" / "),
                blocked_hint(scan, self.session_has_response(p.session.as_deref()))
            )),
            Some(scan) => div().text_xs().text_color(muted).child(scan_text(Some(scan), &[])),
            None => div().text_xs().text_color(cx.theme().warning).child(scan_failed_line(p.scan_error.as_deref())),
        };
        // 검사가 내용을 보지 못한 파일(압축 문서 · 그림)은 이름과 함께 알린다. '다시 묻지 않기'로 승인한 곳이어도 이 창을 띄운다
        let unscanned_note = (!p.unscanned.is_empty()).then(|| {
            div().text_xs().text_color(cx.theme().warning).child(format!("{}. 에이전트가 이 파일을 읽어 외부 모델로 보낼 수 있습니다. 내용을 직접 확인한 뒤 보내십시오.", unscanned_line(&p.unscanned)))
        });
        let panel = v_flex()
            .gap_2()
            .p_4()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(if blocked { danger } else { cx.theme().warning })
            .bg(cx.theme().background)
            .shadow_lg()
            .child(div().font_semibold().child("외부 모델로 보내기 전에 확인하십시오"))
            .child(note("에이전트가 지시문과 작업 폴더의 파일 내용을 아래 모델 서비스로 보냅니다. 이 창에 보인 그대로 보내며, 그 사이 에이전트 · 연결 설정 · 폴더 · 참고 자료가 바뀌면 보내지 않고 다시 검사합니다.", cx))
            .child(line("에이전트", p.outgoing.agent.clone(), cx))
            .child(line("모델 · 공급자", format!("{} · {}", p.outgoing.model, p.outgoing.provider), cx))
            .child(line("권한", p.outgoing.permissions.clone(), cx))
            .child(line("작업 폴더", p.inputs.folder.display().to_string(), cx))
            .child(line("보낼 맥락", p.context.join(" · "), cx))
            .child(scan_line)
            .children(unscanned_note)
            .child(Switch::new("remember-outgoing").label("이 세션 동안 다시 묻지 않기(앱을 다시 열면 다시 묻습니다)").checked(self.remember_outgoing).on_change(cx.listener(|this, v: &bool, _, cx| {
                this.remember_outgoing = *v;
                cx.notify();
            })))
            .child(
                ui::row()
                    .child(Button::new("outgoing-ok").small().primary().label("보내고 실행").disabled(blocked || self.busy).on_click(cx.listener(|this, _, _, cx| this.confirm_start(cx))))
                    .child(Button::new("outgoing-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                        this.pending_start = None;
                        cx.notify();
                    }))),
            );
        div().absolute().left(px(24.)).right(px(24.)).bottom(px(24.)).child(panel)
    }
}

/// 서버 작업본으로 바꾸기 전 확인의 첫 줄. 처리 결과(data/responses)와 버전 기록(versions/<버전>/manifest.json)도 서버 묶음의 같은 이름 파일로 덮인다
fn pull_confirm_head(changes: &LocalChanges) -> String {
    let n = changes.changed.len();
    let kept: Vec<&str> = [("data/responses/", "처리 결과"), ("versions/", "버전 기록")].into_iter().filter(|(place, _)| changes.changed.iter().any(|p| p.starts_with(place))).map(|(_, what)| what).collect();
    let also = if kept.is_empty() { String::new() } else { format!("({} 포함)", kept.join(" · ")) };
    if changes.has_base {
        format!("서버 작업본으로 바꾸면 이 컴퓨터에서 바꾼 파일 {n}개{also}가 서버의 것으로 덮이거나 사라집니다.")
    } else {
        format!("이 폴더의 파일 {n}개{also}가 서버 작업본으로 바뀝니다(받아 둔 기준이 없어 무엇을 바꿨는지 알 수 없습니다).")
    }
}

/// 실행 기록의 승인 한 줄: 누가 · 언제(이 컴퓨터의 시각) · 어디로
fn approval_line(a: &RunApproval) -> String {
    let when = chrono::DateTime::parse_from_rfc3339(&a.approved_at).map(|t| t.with_timezone(&chrono::Local).format("%-m. %-d. %H:%M").to_string()).unwrap_or_else(|_| a.approved_at.clone());
    let who = if a.approved_by.trim().is_empty() { "(이름 없음)" } else { a.approved_by.trim() };
    let place = if a.external { "외부 모델" } else { "이 컴퓨터의 모델" };
    format!("실행 전 승인: {who} · {when} · {place}({})", if a.provider.is_empty() { "공급자 모름" } else { a.provider.as_str() })
}

/// 체크포인트를 남긴 시각(이 컴퓨터의 시각)
fn checkpoint_time(cp: &CheckpointMeta) -> String {
    chrono::DateTime::parse_from_rfc3339(&cp.at).map(|t| t.with_timezone(&chrono::Local).format("%-m. %-d. %H:%M:%S").to_string()).unwrap_or_else(|_| if cp.id == "legacy" { "이전".into() } else { cp.id.clone() })
}

impl Drop for WorkView {
    /// 화면이 버려지면(프로젝트를 나가거나 로그아웃함. 프로젝트 안의 메뉴 이동은 앱이 이 화면을 붙들어 둔다) 에이전트를 멈추고,
    /// 실행 기록이 '진행 중'으로 남지 않게 멈춤과 로그 끝을 서버에 보낸다(로그아웃은 버리기 전에 `take_leave_job` 으로 먼저 꺼내 차례를 지킨다)
    fn drop(&mut self) {
        if let Some(job) = self.take_leave_job() {
            std::thread::spawn(job);
        }
    }
}

impl Render for WorkView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = ui::page("work", crate::app::menu_label("work"), cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(text) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).text_sm().child(text.clone()));
        }
        let Some(status) = self.status.clone() else {
            return div().size_full().child(page.child(note(if self.error.is_some() { "" } else { "불러오는 중" }, cx)));
        };
        let has_design = self.effective_has_design(&status);
        page = page.child(self.design_card(&status, cx));
        if self.active_folder().is_some() && has_design {
            page = page.child(self.agent_card(&status, cx));
            page = page.child(self.review_card(cx));
        }
        if has_design || !status.versions.is_empty() {
            page = page.child(self.versions_card(&status, cx));
            page = page.child(self.responses_card(cx));
        }
        if status.source == "git" && self.active_folder().is_some() && has_design {
            page = page.child(self.git_submit_card(cx));
        }
        page = page.child(self.history_card(cx));
        let overlay = self.pending_start.as_ref().map(|p| self.outgoing_overlay(p, cx));
        div().size_full().relative().child(page).children(overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        APPROVAL_TEXT_LIMIT, AgentSessionMark, ApprovedHow, CHANGED_FILES_LIMIT, CHECK_FAILED, CreateAgentRun, DRAFT_DIR, FinishAgentRun, MANUAL_AGENT, Outgoing, PROGRESS_EVERY, PROMPT_RECORD_LIMIT, ResponseValue,
        SERVER_STALE, VERSION_NOTE_HINT, VERSION_TITLE_HINT, WorkSubmission, abbrev, approval_line, clip_marked, draft_file, fallback_answer, feedback_prompt, fix_prompt, go_label, hand_over_session,
        instruction_prompt, internal_responses_hint, log_tail, read_draft, record_failed_line, record_prompt, response_items, resume_label, run_approval, run_kind_label, run_status_label,
        skip_confirmation, submission_next_line, submission_notice, submission_outcome, take_handed_session, unknown_sessions, version_visibility,
    };
    use super::WORK_TIMEOUT;
    use super::{after_run_text, external_done_text};
    use std::path::Path;

    /// 설계 작업의 기본 제한 시간은 이 컴퓨터 설정(실행 정책)의 기본값과 같다. 그보다 짧게 잡아도 서버가 끊김으로 보기 전에 진행 소식을 보낸다
    #[test]
    fn the_default_time_limit_is_the_execution_policy_default() {
        let policy = crate::local_settings::ExecutionPolicy::default();
        assert_eq!(policy.effective_timeout_mins() * 60, WORK_TIMEOUT.as_secs());
        // 정책 값이 범위를 벗어나면 기본값으로 돈다(5~180분)
        let odd = crate::local_settings::ExecutionPolicy { agent_timeout_mins: 2, ..Default::default() };
        assert_eq!(odd.effective_timeout_mins() * 60, WORK_TIMEOUT.as_secs());
        let short = crate::local_settings::ExecutionPolicy { agent_timeout_mins: 5, ..Default::default() };
        assert!(PROGRESS_EVERY.as_secs() < short.effective_timeout_mins() * 60);
    }

    /// 실행 정책이 '끝난 뒤 자동 검사'를 끄면, 끝난 뒤의 안내(에이전트 카드 · 밖의 도구)도 검사를 돌린다고 말하지 않고 [검사]를 가리킨다
    #[test]
    fn the_after_run_notes_follow_the_auto_check_policy() {
        assert!(crate::local_settings::ExecutionPolicy::default().auto_check_after_work, "기본은 끝난 뒤 검사를 돌린다");
        assert!(after_run_text(true).contains("검사와 실행 이력") && external_done_text(true).contains("검사를 돌리고"));
        assert!(!after_run_text(false).contains("검사와 실행 이력") && after_run_text(false).contains("[검사]"));
        assert!(!external_done_text(false).contains("검사를 돌리고") && external_done_text(false).contains("[검사]") && external_done_text(false).contains("[밖에서 끝냈음]"));
    }

    #[test]
    fn prompts_say_what_to_read_and_what_not_to_touch() {
        let p = feedback_prompt("S-20261122-01");
        assert!(p.starts_with("이 폴더는 FEEDEV 프로젝트의 설계 원본이다. 먼저 AGENTS.md"));
        assert!(p.contains("data/inbox/S-20261122-01.md") && p.contains(".feedev/responses-S-20261122-01.json"));
        assert!(p.contains("{\"plan\":\"<한 줄 요약>\",\"items\":{\"C-001\":{\"status\":\"반영\""));
        assert!(p.contains("versions/ 와 data/ 는 고치지 않는다") && p.contains("새 버전은 만들지 않는다"));
        // 내부 메모는 처리 결과에 적지 않는다(고객에게 그대로 보이는 글이다)
        assert!(p.contains("internal:true 코멘트(내부 메모)는 처리 결과에 적지 않는다") && !p.contains("확정본의 코멘트를 빠짐없이"));
        let p = instruction_prompt("  로그인 화면을 만든다  ");
        assert!(p.contains("할 일:\n로그인 화면을 만든다\n\n지킬 것"));
        let errors: Vec<String> = (0..70).map(|i| format!("오류 {i}")).collect();
        let p = fix_prompt(&errors);
        assert!(p.contains("오류가 70건") && p.contains("- 오류 59") && !p.contains("- 오류 60") && p.contains("(그 밖에 10건)"));
    }

    #[test]
    fn run_records_are_shown_in_korean() {
        for (status, label) in [("running", "진행 중"), ("done", "끝남"), ("succeeded", "끝남"), ("failed", "실패"), ("stopped", "멈춤"), ("interrupted", "끊김")] {
            assert_eq!(run_status_label(status), label);
        }
        assert_eq!(run_status_label("odd"), "알 수 없음");
        for (kind, label) in [("feedback", "피드백 반영"), ("instruction", "직접 지시"), ("fix", "오류 고치기"), ("review-fix", "리뷰 지적 수정"), ("code-task", "구현")] {
            assert_eq!(run_kind_label(kind), label);
        }
    }

    #[test]
    fn the_log_tail_keeps_recent_lines_within_the_server_limit() {
        let log: Vec<String> = (0..1000).map(|i| format!("{i}번째 줄 {}", "가".repeat(60))).collect();
        let tail = log_tail(&log);
        assert!(tail.chars().count() <= 20_000 && tail.ends_with(&log[999]) && tail.lines().next() != Some(log[0].as_str()));
        assert!(tail.lines().count() > 40, "예전(40줄)보다 많이 남긴다");
        // 마지막 답이 따로 없을 때는 명령·폴더 줄을 빼고 끝 몇 줄을 쓴다
        let lines: Vec<String> = ["$ claude -p …", "폴더: /tmp/ws", "로그인 화면을 고쳤다", "확인하지 못한 것: 모바일 폭"].map(String::from).to_vec();
        assert_eq!(fallback_answer(&lines), "로그인 화면을 고쳤다\n확인하지 못한 것: 모바일 폭");
    }

    #[test]
    fn resuming_offers_only_this_computers_conversation_and_says_when() {
        let mark = AgentSessionMark { agent: "claude".into(), session_id: "0123456789abcdef".into(), at: "2026-11-29T03:05:00Z".into(), folder: "/tmp/ws".into() };
        let label = resume_label(&mark);
        assert!(label.contains("이 컴퓨터에서 끝낸 대화") && label.contains("01234567") && !label.contains("89abcdef"), "{label}");
        // [설계 검토]에서 넘긴 세션은 그 프로젝트의 [설계 작업]이 한 번만 받는다
        hand_over_session("order", "S-20261129-01");
        assert_eq!(take_handed_session("other"), None);
        assert_eq!(take_handed_session("order").as_deref(), Some("S-20261129-01"));
        assert_eq!(take_handed_session("order"), None);
    }

    #[test]
    fn menu_buttons_use_the_menu_names_with_the_right_particle() {
        // 왼쪽 메뉴와 같은 이름에 끝소리에 맞는 '로'·'으로'
        assert_eq!(go_label("analysis"), "분석 · 설계로");
        assert_eq!(go_label("work"), "설계 작업으로");
        assert_eq!(go_label("repos"), "저장소로");
        assert_eq!(go_label("develop"), "구현 · 추적으로");
    }

    fn outgoing(external: bool) -> Outgoing {
        Outgoing { agent: "Claude Code".into(), provider: "Anthropic(에이전트 자체 로그인)".into(), model: "에이전트 기본 모델".into(), external, permissions: "작업 폴더 안의 파일 읽기·고치기 자동 승인".into(), key: "claude|||design".into() }
    }

    #[test]
    fn approvals_are_recorded_only_for_runs_that_leave_this_computer() {
        let context = vec!["할 일: 피드백 반영 S-20261129-01".to_string(), "확정본 data/inbox/S-20261129-01.md · .json(실행 전에 서버의 확정본으로 맞춤)".to_string()];
        let folder = Path::new("/tmp/ws");
        // 이 컴퓨터 안의 모델로만 일하면 남기지 않는다
        assert!(run_approval(&outgoing(false), folder, &context, None, &[], ApprovedHow::Confirmed).is_none());
        // 확인 창에서 승인: 어디로 · 무엇을(맥락 요약과 민감정보 검사 결과). 누가는 서버가 로그인한 사람으로 적는다
        let scan = feedev_core::design::review_gate::SendCheckReport { blocked: false, blocks: vec![], warnings: vec!["참고".into()], files: vec![], total_bytes: 0, digest: String::new() };
        let a = run_approval(&outgoing(true), folder, &context, Some(&scan), &[], ApprovedHow::Confirmed).expect("외부로 나가면 남긴다");
        assert_eq!((a.approved_by.as_str(), a.provider.as_str(), a.external), ("", "Anthropic(에이전트 자체 로그인)", true));
        assert!(chrono::DateTime::parse_from_rfc3339(&a.approved_at).is_ok(), "서버는 RFC 3339 로 받는다: {}", a.approved_at);
        for part in ["Claude Code · 에이전트 기본 모델 · Anthropic(에이전트 자체 로그인)", "권한: 작업 폴더 안의 파일 읽기·고치기 자동 승인", "폴더: /tmp/ws", "보낸 맥락: 민감정보 검사: 설계·참고 파일 0개 · 차단 없음 · 참고 1건 · 할 일: 피드백 반영 S-20261129-01 · 확정본 data/inbox/"] {
            assert!(a.text.contains(part), "{part}: {}", a.text);
        }
        assert!(!a.text.contains("앞서 승인") && !a.text.contains("다시 묻지 않기"), "{}", a.text);
        // 이 세션 동안 다시 묻지 않기로 앞서 승인한 보낼 곳도 실행마다 남긴다(그 사실과 이번 검사 결과를 적는다)
        let again = run_approval(&outgoing(true), folder, &context, Some(&scan), &[], ApprovedHow::Remembered).unwrap();
        assert!(again.text.ends_with("앞서 승인함") && again.text.contains("민감정보 검사: 설계·참고 파일"), "{}", again.text);
        // 확인 창에서 '다시 묻지 않기'를 고른 것과, 검사를 하지 못한 채 보낸 것도 남긴다
        let unscanned = run_approval(&outgoing(true), folder, &context, None, &[], ApprovedHow::ConfirmedAndRemembered).unwrap();
        assert!(unscanned.text.contains("보낸 맥락: 민감정보 검사를 하지 못함(보내는 내용을 직접 확인) · 이 세션 동안 다시 묻지 않기를 고름 · 할 일:"), "{}", unscanned.text);
        // 맥락이 길어도 서버가 받는 길이(2,000자) 안에서 맥락 끝을 줄였다고 적고, 보낼 곳 · 검사 결과 · 승인 방식은 남긴다
        let long: Vec<String> = (0..400).map(|i| format!("자료실 파일 {i}번 요구사항 정의서")).collect();
        let cut = run_approval(&outgoing(true), folder, &long, Some(&scan), &[], ApprovedHow::Confirmed).unwrap();
        assert!(cut.text.chars().count() <= APPROVAL_TEXT_LIMIT && cut.text.ends_with('…'), "{}", cut.text.chars().count());
        assert!(cut.text.starts_with("Claude Code · ") && cut.text.contains("민감정보 검사: 설계·참고 파일"));
        let cut_again = run_approval(&outgoing(true), folder, &long, Some(&scan), &[], ApprovedHow::Remembered).unwrap();
        assert!(cut_again.text.chars().count() <= APPROVAL_TEXT_LIMIT && cut_again.text.contains('…') && cut_again.text.ends_with("앞서 승인함"), "{}", cut_again.text);
        assert_eq!(clip_marked("  짧은 글 ", 10), "짧은 글");
        assert_eq!(clip_marked("가나다라마", 3), "가나…");
        // 실행 기록에서 보이는 한 줄(승인한 사람은 서버가 채운다)
        let recorded = feedev_core::RunApproval { approved_by: "김담당".into(), ..a.clone() };
        assert!(approval_line(&recorded).starts_with("실행 전 승인: 김담당 · ") && approval_line(&recorded).ends_with("외부 모델(Anthropic(에이전트 자체 로그인))"), "{}", approval_line(&recorded));
    }

    /// 설계 작업의 승인 글은 [구현 · 추적]의 구현 실행(`agents::run_approval`)과 같은 모양이다: 같은 틀 뒤에 보낸 맥락
    #[test]
    fn design_and_code_runs_record_approvals_in_the_same_shape() {
        let folder = Path::new("/tmp/ws");
        let context = vec!["할 일: 직접 지시".to_string()];
        let design = run_approval(&outgoing(true), folder, &context, None, &[], ApprovedHow::Confirmed).unwrap();
        let code = crate::agents::run_approval(&outgoing(true), folder, &context, false).unwrap();
        let frame = |text: &str| text.split(" · 보낸 맥락: ").next().unwrap_or_default().to_string();
        assert_eq!(frame(&design.text), frame(&code.text));
        assert_eq!((design.provider.as_str(), design.approved_by.as_str()), (code.provider.as_str(), code.approved_by.as_str()));
        assert!(design.text.ends_with("할 일: 직접 지시") && code.text.ends_with("할 일: 직접 지시"));
    }

    /// 보내기 전 검사는 설계 묶음만이 아니라 함께 넘기는 참고 자료(분석 요약 · AS-IS 원본 사본 · 자료실 · AS-IS 저장소 사본)도 본다
    #[test]
    fn the_outgoing_check_covers_what_is_staged_for_the_agent() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use feedev_core::{FileEntry, ProjectRepo, RepoBundle, RepoBundleFile, design::review_gate::scan_outgoing};
        let dir = std::env::temp_dir().join(format!("feedev-scan-{}", std::process::id()));
        let asis = dir.join("legacy");
        std::fs::create_dir_all(asis.join("src/main/resources")).unwrap();
        std::fs::write(asis.join("src/main/resources/application.properties"), "github.token=ghp_0123456789abcdefghijABCDEFGHIJ\n").unwrap();
        let analysis = crate::workspace::AnalysisContext { markdown: "# 분석 요약\n위험 없음\n".into(), sources: vec!["src/main/resources/application.properties".into()], as_is_folder: Some(asis.clone()), brief: String::new() };
        let no_fetch = |_: &FileEntry| -> Result<Vec<u8>, String> { Err("부르면 안 됨".into()) };
        let no_bundle = |_: &ProjectRepo| -> Result<RepoBundle, String> { Err("부르면 안 됨".into()) };
        // 분석을 고르면 분석 요약과 AS-IS 원본 사본이 검사에 들어가고, 사본의 토큰이 막힌다
        let sel = crate::workspace::ContextSelection { analysis: Some(analysis), ..Default::default() };
        let files = super::context_scan_files(&sel, no_fetch, no_bundle).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, [".feedev/context/analysis.md", ".feedev/context/asis/src/main/resources/application.properties"]);
        let report = scan_outgoing(&files);
        assert!(report.blocked && report.blocks[0].file.ends_with("application.properties"), "{:?}", report.blocks);
        // 고르지 않으면 넣지 않는다
        assert!(super::context_scan_files(&crate::workspace::ContextSelection::default(), no_fetch, no_bundle).unwrap().is_empty());
        // 자료실 파일과 AS-IS 저장소 사본도 받아서 본다(받지 못하면 검사하지 못한 것으로 확인 창을 띄운다)
        let file = FileEntry { id: "f1".into(), name: "요구사항.md".into(), category: "requirement".into(), size: 10, content_type: "text/markdown".into(), note: String::new(), uploaded_by: String::new(), uploaded_at: String::new() };
        let repo: ProjectRepo = serde_json::from_value(serde_json::json!({ "id": "r1", "connectionId": "c1", "connectionLabel": "", "hostName": "", "role": "as-is", "path": "acme/legacy", "branch": "main", "subdir": "", "webUrl": "", "state": "ready", "error": "", "headCommit": "", "headSubject": "", "headAt": null, "syncedAt": null })).unwrap();
        let sel = crate::workspace::ContextSelection { files: vec![file], repos: vec![repo], analysis: None };
        let files = super::context_scan_files(
            &sel,
            |f| Ok(format!("{} 담당 010-2345-6789\n", f.name).into_bytes()),
            |r| Ok(RepoBundle { repo_id: r.id.clone(), path: r.path.clone(), role: r.role.clone(), branch: r.branch.clone(), subdir: String::new(), head_commit: String::new(), files: vec![RepoBundleFile { path: "config.yml".into(), content_base64: STANDARD.encode("aws: AKIAABCDEFGHIJKLMNOP\n") }], skipped: 0 }),
        )
        .unwrap();
        let report = scan_outgoing(&files);
        let blocked: Vec<&str> = report.blocks.iter().map(|b| b.file.as_str()).collect();
        assert!(blocked.contains(&".feedev/context/files/요구사항.md") && blocked.contains(&".feedev/context/repos/acme/legacy/config.yml"), "{blocked:?}");
        assert!(super::context_scan_files(&sel, |_| Err("서버에 붙지 못했습니다".into()), no_bundle).unwrap_err().contains("요구사항.md"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 앱 위쪽 띠의 글: 실행 중 · 밖의 도구 · 끝남. [멈추기]는 이 앱이 띄운 에이전트에만 둔다
    #[test]
    fn the_top_band_tells_what_is_running_while_elsewhere() {
        use super::{RUNNING_ELSEWHERE_NOTE, RunBand};
        let agent = RunBand::Agent { agent: "Claude Code".into(), minutes: 7 };
        assert_eq!(agent.text(), "설계 작업 중 · Claude Code · 경과 7분");
        assert!(agent.can_stop());
        let external = RunBand::External { minutes: 3 };
        assert!(external.text().starts_with("설계 작업 중 · 밖의 도구 · 경과 3분") && external.text().contains("[밖에서 끝냈음]") && !external.can_stop());
        assert!(RunBand::Finished.text().contains("[보기]") && !RunBand::Finished.can_stop());
        // 맡기기 전 준비(검사 · 실행 준비)와 보내기 전 확인도 띠에 보인다. 아직 멈출 에이전트가 없다
        let preparing = RunBand::Preparing { agent: "Claude Code".into() };
        assert_eq!(preparing.text(), "설계 작업 준비 중 · Claude Code · 준비가 끝나면 바로 시작합니다");
        let confirm = RunBand::Confirm { agent: "Claude Code".into() };
        assert!(confirm.text().contains("보내기 전 확인을 기다립니다") && confirm.text().contains("[보기]"));
        assert!(!preparing.can_stop() && !confirm.can_stop());
        // 실행 중 안내는 다른 메뉴로 옮겨도 이어진다고 알린다(예전: 다른 메뉴로 가면 멈춘다)
        assert!(RUNNING_ELSEWHERE_NOTE.contains("다른 메뉴로 옮겨도 작업은 이어집니다") && RUNNING_ELSEWHERE_NOTE.contains("프로젝트를 나가거나 로그아웃하면"));
    }

    /// 이 컴퓨터에만 여는 가짜 서버: 로그인에 답하고, 받은 다른 요청(첫 줄과 본문)을 알린다
    fn fake_server() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let (mut first, mut len) = (String::new(), 0usize);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            first = line.trim().to_string();
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = reader.read_exact(&mut body);
                    let reply = if first.starts_with("POST /api/auth/login") {
                        r#"{"token":"t","user":{"id":"u","email":"dev@int.example","name":"개발자","systemAdmin":false,"active":true}}"#.to_string()
                    } else {
                        let _ = tx.send(format!("{first} {}", String::from_utf8_lossy(&body)));
                        "{}".to_string()
                    };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), rx)
    }

    /// 실행 준비를 마치며 만든 실행 기록: 에이전트를 띄웠으면 그 실행이 기록을 마치고, 그 사이 화면이 닫혀(프로젝트를 나감) 띄우지 못했으면
    /// 버려지면서 '멈춤'으로 마친다(기록이 '진행 중'으로 남지 않게). 로그아웃은 이 기록을 마친 뒤에 로그아웃한다
    #[test]
    fn a_run_recorded_before_the_agent_started_is_finished_if_the_screen_closed() {
        use std::time::Duration;
        let (server, rx) = fake_server();
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let started = super::RecordedRun { api: api.clone(), slug: "p".into(), id: Some("r1".into()) };
        assert_eq!(started.take().as_deref(), Some("r1"), "띄웠으면 기록 번호를 꺼낸다");
        drop(super::RecordedRun { api: api.clone(), slug: "p".into(), id: Some("r2".into()) });
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("버려진 기록을 마쳐야 함");
        assert!(got.starts_with("PATCH /api/projects/p/runs/r2") && got.contains(r#""status":"stopped""#) && got.contains(super::UNSTARTED_SUMMARY), "{got}");
        // 꺼낸 기록과, 만들지 못한 기록은 보내지 않는다
        drop(super::RecordedRun { api: api.clone(), slug: "p".into(), id: None });
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // 밖의 도구로 돌리던 기록을 마치는 일도 같은 꼴로 보낸다
        super::finish_stopped(&api, "p", "r3", super::EXTERNAL_LEFT_SUMMARY);
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(got.starts_with("PATCH /api/projects/p/runs/r3") && got.contains(super::EXTERNAL_LEFT_SUMMARY), "{got}");
    }

    #[test]
    fn remembered_destinations_skip_the_question_but_not_the_sensitive_data_check() {
        let report = |blocked: bool| feedev_core::design::review_gate::SendCheckReport { blocked, blocks: vec![], warnings: vec![], files: vec![], total_bytes: 0, digest: String::new() };
        // 처음 보내는 곳은 늘 묻는다
        assert!(!skip_confirmation(false, Some(&report(false)), &[]));
        // '다시 묻지 않기'로 승인한 곳은 검사에서 막힌 것이 없을 때만 묻지 않는다
        assert!(skip_confirmation(true, Some(&report(false)), &[]));
        assert!(!skip_confirmation(true, Some(&report(true)), &[]), "막힌 것이 있으면 확인 창에서 보인다");
        assert!(!skip_confirmation(true, None, &[]), "검사하지 못했으면 확인 창에서 직접 확인하게 한다");
    }

    fn check_report(blocked: bool) -> feedev_core::design::review_gate::SendCheckReport {
        feedev_core::design::review_gate::SendCheckReport { blocked, blocks: vec![], warnings: vec![], files: vec![], total_bytes: 0, digest: String::new() }
    }

    fn library_file(id: &str, name: &str) -> feedev_core::FileEntry {
        feedev_core::FileEntry { id: id.into(), name: name.into(), category: "requirement".into(), size: 10, content_type: String::new(), note: String::new(), uploaded_by: String::new(), uploaded_at: "2026-11-30T00:00:00Z".into() }
    }

    fn pending(inputs: super::StartInputs, scan: Option<feedev_core::design::review_gate::SendCheckReport>) -> super::PendingStart {
        super::PendingStart { kind: "feedback", session: Some("S-20261130-01".into()), prompt: "지시문".into(), outgoing: outgoing(true), inputs, context: vec![], scan, unscanned: vec![], scan_error: None }
    }

    /// 확인 창 · 검사 뒤 에이전트 · 보낼 곳 · 폴더 · 참고 자료 · 이어 갈 대화가 바뀌면 확인한 것과 다르게 보내지 않고 바뀐 값으로 다시 검사한다.
    /// 돌리기 직전에도 확인한 폴더와 보낼 곳 그대로인지 본다([구현 · 추적]의 구현 실행과 같은 기준)
    #[test]
    fn a_run_goes_only_as_it_was_checked_and_confirmed() {
        use super::{AfterScan, ConfirmStep, StartInputs, after_scan, confirm_step, still_as_confirmed, what_changed};
        use crate::workspace::{AnalysisContext, ContextSelection};
        let dir = std::env::temp_dir().join(format!("feedev-confirmed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = |id: &str| crate::agents::outgoing(crate::agents::agent(id).unwrap(), &crate::local_settings::AgentSettings::default(), None, false).key;
        let confirmed = StartInputs { agent_id: "claude", outgoing_key: key("claude"), folder: dir.clone(), selection: ContextSelection::default(), resume: None, checked_design: None, checked_contents: None };
        assert_eq!(what_changed(&confirmed, &confirmed.clone()), None);
        // 검사가 잰 설계 지문 · 내용 지문은 화면 값이 아니라서 견주지 않는다(돌리기 직전에 따로 다시 잰다)
        assert_eq!(what_changed(&StartInputs { checked_design: Some("d1".into()), checked_contents: Some(["h1".to_string()].into()), ..confirmed.clone() }, &confirmed), None);
        // 확인 창을 그대로 둔 채 Gemini CLI 를 누르고, 검사하지 않은 자료실 파일(고객명단.csv)을 더 골랐다
        let switched = StartInputs { agent_id: "gemini", outgoing_key: key("gemini"), selection: ContextSelection { files: vec![library_file("f9", "고객명단.csv")], ..Default::default() }, ..confirmed.clone() };
        let changed = "에이전트 · 보낼 곳(연결 · 주소 · 모델) · 참고 자료";
        assert_eq!(what_changed(&confirmed, &switched).as_deref(), Some(changed));
        let p = pending(confirmed.clone(), Some(check_report(false)));
        assert_eq!(confirm_step(&p, Some(&switched), false), ConfirmStep::Recheck(changed.into()), "[보내고 실행]은 바뀐 값으로 보내지 않고 다시 검사한다");
        assert_eq!(confirm_step(&p, Some(&confirmed), false), ConfirmStep::Send);
        // 작업 폴더나 에이전트가 없어졌어도 보내지 않는다
        assert_eq!(confirm_step(&p, None, false), ConfirmStep::Recheck("작업 폴더 · 에이전트".into()));
        // 확인 창이 떠 있는 동안 [지시문 복사]로 밖의 도구를 돌리기 시작했으면 그 실행을 말없이 버리지 않는다
        assert_eq!(confirm_step(&p, Some(&confirmed), true), ConfirmStep::ExternalPending);
        assert_eq!(confirm_step(&pending(confirmed.clone(), Some(check_report(true))), Some(&confirmed), false), ConfirmStep::Blocked);
        // 새 분석으로 바뀐 요약 · 다시 받은 AS-IS 저장소 · 이어 갈 대화도 바뀐 것이다
        let analysis = |md: &str| ContextSelection { analysis: Some(AnalysisContext { markdown: md.into(), ..Default::default() }), ..Default::default() };
        let with_analysis = StartInputs { selection: analysis("# 분석 요약 a1"), ..confirmed.clone() };
        assert_eq!(what_changed(&with_analysis, &StartInputs { selection: analysis("# 분석 요약 a2"), ..confirmed.clone() }).as_deref(), Some("참고 자료"));
        assert_eq!(what_changed(&with_analysis, &with_analysis.clone()), None);
        let repo = |head: &str| -> feedev_core::ProjectRepo {
            serde_json::from_value(serde_json::json!({ "id": "r1", "connectionId": "c1", "connectionLabel": "", "hostName": "", "role": "as-is", "path": "acme/legacy", "branch": "main", "subdir": "", "webUrl": "", "state": "ready", "error": "", "headCommit": head, "headSubject": "", "headAt": null, "syncedAt": null })).unwrap()
        };
        let synced = |head: &str| StartInputs { selection: ContextSelection { repos: vec![repo(head)], ..Default::default() }, ..confirmed.clone() };
        assert_eq!(what_changed(&synced("aaa111"), &synced("bbb222")).as_deref(), Some("참고 자료"));
        assert_eq!(what_changed(&confirmed, &StartInputs { resume: Some("sess-1".into()), ..confirmed.clone() }).as_deref(), Some("이어 갈 대화"));
        // '다시 묻지 않기'로 승인한 곳이어도 검사하는 동안 바뀌었으면 다시 검사한다
        assert_eq!(after_scan(Some("참고 자료".into()), true, Some(&check_report(false)), &[]), AfterScan::Recheck("참고 자료".into()));
        assert_eq!(after_scan(None, true, Some(&check_report(false)), &[]), AfterScan::Go);
        assert_eq!(after_scan(None, false, Some(&check_report(false)), &[]), AfterScan::Ask);
        // 돌리기 직전: 확인한 폴더 · 보낼 곳 그대로인지
        assert!(still_as_confirmed(&confirmed, Some(&dir), &key("claude")).is_ok());
        assert!(still_as_confirmed(&confirmed, Some(Path::new("/elsewhere")), &key("claude")).unwrap_err().contains("작업 폴더가 바뀌었거나"));
        assert!(still_as_confirmed(&confirmed, Some(&dir), &key("gemini")).unwrap_err().contains("설정이 바뀌어"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(still_as_confirmed(&confirmed, Some(&dir), &key("claude")).is_err(), "없어진 폴더에서는 돌리지 않는다");
    }

    /// 보내기 전 검사를 한 뒤 설계 파일이 바뀌었으면(버전 되돌리기 · 다른 편집기) 검사하지 않은 내용을 보내지 않는다. 설계 묶음만 재고, 함께 넘기는 확정본 · 참고 자료는 빼고 잰다
    #[test]
    fn design_files_changed_after_the_check_are_not_sent() {
        use super::{design_digest, design_unchanged};
        use feedev_core::design::review_gate::{BundleFile, collect_bundle};
        let dir = std::env::temp_dir().join(format!("feedev-design-digest-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("design/screens")).unwrap();
        std::fs::write(dir.join("design/model.json"), "{}").unwrap();
        std::fs::write(dir.join("design/screens/a.html"), "<p>주문 목록</p>").unwrap();
        std::fs::write(dir.join("AGENTS.md"), "# 규칙\n").unwrap();
        let mut scanned = collect_bundle(&dir).unwrap();
        scanned.push(BundleFile { path: "data/inbox/S-1.md".into(), bytes: b"# confirmed".to_vec() });
        scanned.push(BundleFile { path: ".feedev/context/analysis.md".into(), bytes: b"# analysis".to_vec() });
        let checked = design_digest(&scanned);
        assert_eq!(checked, design_digest(&collect_bundle(&dir).unwrap()));
        assert!(design_unchanged(&dir, Some(&checked)).is_ok());
        assert!(design_unchanged(&dir, None).is_ok(), "검사하지 않는 실행(이 컴퓨터 안의 모델)은 재지 않는다");
        // 실행 준비가 확정본 · 참고 자료를 새로 두어도 설계 묶음은 그대로다
        std::fs::create_dir_all(dir.join("data/inbox")).unwrap();
        std::fs::write(dir.join("data/inbox/S-1.md"), "# 다시 맞춘 확정본").unwrap();
        assert!(design_unchanged(&dir, Some(&checked)).is_ok());
        // 확인 창을 띄운 사이에 설계 파일이 바뀌었다
        std::fs::write(dir.join("design/screens/a.html"), "<p>담당 010-2345-6789</p>").unwrap();
        assert!(design_unchanged(&dir, Some(&checked)).unwrap_err().contains("설계 파일이 바뀌어 보내지 않았습니다"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 압축 문서(PDF · docx · xlsx · hwp)와 그림처럼 글로 읽을 수 없는 파일은 '검사하지 못함'으로 따로 센다. 있으면 확인 창에 이름과 함께 보이고, '다시 묻지 않기'로 승인했어도 묻는다
    #[test]
    fn documents_the_check_cannot_read_are_named_and_always_asked() {
        use super::{AfterScan, after_scan, scan_text, unscannable, unscanned_files, unscanned_line};
        use feedev_core::design::review_gate::{BundleFile, scan_outgoing};
        // 같은 표(이름 · 휴대폰 번호)를 csv 로 두면 검사가 막지만, 압축 스트림(PDF)이나 zip(docx) 안에 두면 글자가 드러나지 않는다
        let pdf = [b"%PDF-1.7\n1 0 obj << /Filter /FlateDecode /Length 9 >> stream\n".as_slice(), &[0x78, 0x9c, 0x00, 0x33, 0x34, 0x10, 0xff, 0x0f, 0x00], b"\nendstream\n"].concat();
        let files = vec![
            BundleFile { path: ".feedev/context/files/고객명단.csv".into(), bytes: "이름,연락처\n김OO,010-2345-6789\n".as_bytes().to_vec() },
            BundleFile { path: ".feedev/context/files/고객샘플.pdf".into(), bytes: pdf },
            BundleFile { path: ".feedev/context/files/명세.docx".into(), bytes: b"PK\x03\x04\x14\x00\x06\x00".to_vec() },
            // UTF-16 으로 쓴 글(NUL 이 섞여 패턴이 맞지 않는다)
            BundleFile { path: ".feedev/context/repos/acme/legacy/notes.txt".into(), bytes: "\u{FEFF}phone 010-2345-6789".encode_utf16().flat_map(|u| u.to_le_bytes()).collect() },
            BundleFile { path: "design/model.json".into(), bytes: b"{}".to_vec() },
        ];
        let report = scan_outgoing(&files);
        assert_eq!(report.blocks.iter().map(|b| b.file.as_str()).collect::<Vec<_>>(), [".feedev/context/files/고객명단.csv"], "압축 문서 안의 번호는 검사가 보지 못한다");
        let unscanned = unscanned_files(&files);
        assert_eq!(unscanned, [".feedev/context/files/고객샘플.pdf", ".feedev/context/files/명세.docx", ".feedev/context/repos/acme/legacy/notes.txt"]);
        assert!(unscannable("a.HWP", b"text") && unscannable("logo.png", b"") && !unscannable("a.md", "# 글".as_bytes()));
        // 막힌 것이 없어도 '다시 묻지 않기'로 넘어가지 않고 확인 창을 띄운다
        let clean = scan_outgoing(&files[1..]);
        assert!(!clean.blocked);
        assert!(!super::skip_confirmation(true, Some(&clean), &unscanned));
        assert_eq!(after_scan(None, true, Some(&clean), &unscanned), AfterScan::Ask);
        // 확인 창 · 실행 기록에 이름과 함께 남는다(맥락 폴더 앞부분은 떼고 셋까지)
        assert_eq!(unscanned_line(&unscanned), "검사하지 못한 파일 3개(압축 문서 · 그림처럼 글로 읽을 수 없는 파일: files/고객샘플.pdf, files/명세.docx, repos/acme/legacy/notes.txt)");
        let more: Vec<String> = (0..5).map(|i| format!(".feedev/context/files/{i}.pdf")).collect();
        assert!(unscanned_line(&more).ends_with("files/2.pdf 외 2개)"), "{}", unscanned_line(&more));
        assert!(scan_text(Some(&clean), &unscanned).starts_with("민감정보 검사: 설계·참고 파일 4개 · 차단 없음 · 참고 0건 · 검사하지 못한 파일 3개"));
        let approval = super::run_approval(&outgoing(true), Path::new("/tmp/ws"), &["할 일: 직접 지시".to_string()], Some(&clean), &unscanned, super::ApprovedHow::Confirmed).unwrap();
        assert!(approval.text.contains("검사하지 못한 파일 3개") && approval.text.contains("고객샘플.pdf"), "{}", approval.text);
    }

    /// 피드백 반영 실행의 보내기 전 검사는 에이전트가 먼저 읽을 확정본(고객 코멘트 · 작성자)까지 본다
    #[test]
    fn a_feedback_run_checks_the_confirmed_copy_it_hands_over() {
        use feedev_core::design::review_gate::scan_outgoing;
        let sid = "S-20261130-02";
        let server = crate::workspace::tests::confirmed_session_server(sid, "담당 김OO 010-2345-6789로 연락 주세요");
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let dir = std::env::temp_dir().join(format!("feedev-feedback-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("design")).unwrap();
        std::fs::write(dir.join("design/model.json"), "{}").unwrap();
        std::fs::write(dir.join("AGENTS.md"), "# 규칙\n").unwrap();
        let sel = crate::workspace::ContextSelection::default();
        // 예전 검사(설계 묶음 + 참고 자료)만으로는 확정본의 번호를 보지 못해 '차단 없음'이었다
        let before = feedev_core::design::review_gate::collect_bundle(&dir).unwrap();
        assert!(!scan_outgoing(&before).blocked);
        let files = super::outgoing_files(&api, "p", &dir, Some(sid), &sel).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let (md, js) = (format!("data/inbox/{sid}.md"), format!("data/inbox/{sid}.json"));
        assert_eq!(paths, ["AGENTS.md", "design/model.json", md.as_str(), js.as_str()]);
        let report = scan_outgoing(&files);
        assert!(report.blocked && report.blocks.iter().any(|b| b.file == js) && report.blocks.iter().any(|b| b.file == md), "{:?}", report.blocks);
        // 막힌 값이 확정본에서 나왔으면 고칠 곳([설계 검토])과 하는 사람(검토·확정 담당자)을 알린다
        let hint = super::blocked_hint(&report, false);
        assert!(hint.contains("[설계 검토]에서 그 세션의 공유를 취소하고 코멘트를 고친 뒤 다시 확정·공유") && hint.contains("검토·확정 담당자"), "{hint}");
        // 처리 결과를 저장한 세션은 공유를 취소할 수 없다(서버가 막는다): 폐기하고 새 세션으로 다시 받게 한다
        let answered = super::blocked_hint(&report, true);
        assert!(answered.contains("처리 결과가 있어 공유를 취소할 수 없습니다") && answered.contains("[설계 검토]에서 이 세션을 폐기하고") && !answered.contains("공유를 취소하고 코멘트를 고친"), "{answered}");
        // 직접 지시(세션 없음)에는 확정본을 넣지 않는다
        let plain = super::outgoing_files(&api, "p", &dir, None, &sel).unwrap();
        assert!(!plain.iter().any(|f| f.path.starts_with("data/inbox/")) && !scan_outgoing(&plain).blocked && super::blocked_hint(&scan_outgoing(&plain), true).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// [지시문 복사]도 작업 폴더에 둔 확정본 · 참고 자료를 [실행]과 같은 기준으로 검사해, 걸리는 값이나 검사하지 못한 파일이 있으면 알린다(복사는 한다)
    #[test]
    fn copying_the_prompt_warns_about_what_was_staged() {
        use super::staged_warning;
        let dir = std::env::temp_dir().join(format!("feedev-copy-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("design")).unwrap();
        std::fs::write(dir.join("design/model.json"), "{}").unwrap();
        assert_eq!(staged_warning(&dir, None, false), None, "걸린 것이 없으면 알리지 않는다");
        // '[분석] 최근 분석 결과'를 골라 둔 AS-IS 사본의 토큰과, 자료실의 PDF
        std::fs::create_dir_all(dir.join(".feedev/context/asis/src/main/resources")).unwrap();
        std::fs::write(dir.join(".feedev/context/asis/src/main/resources/application.properties"), "github.token=ghp_0123456789abcdefghijABCDEFGHIJ\n").unwrap();
        std::fs::create_dir_all(dir.join(".feedev/context/files")).unwrap();
        std::fs::write(dir.join(".feedev/context/files/requirement-ab12cd34-고객샘플.pdf"), b"%PDF-1.7\n\x00\x01").unwrap();
        let warning = staged_warning(&dir, None, false).expect("걸린 것이 있으면 알린다");
        assert!(warning.starts_with("민감정보 검사: 차단 1건 — .feedev/context/asis/src/main/resources/application.properties:1 GitHub 토큰 감지. 그 도구가 외부 모델로 보내기 전에"), "{warning}");
        assert!(warning.contains("검사하지 못한 파일 1개(압축 문서 · 그림처럼 글로 읽을 수 없는 파일: files/requirement-ab12cd34-고객샘플.pdf)"), "{warning}");
        // 점으로 시작하는 AS-IS 사본(분석이 가리킨 .env.production)도 놓인 그대로 밖의 도구가 읽으므로 검사한다
        std::fs::write(dir.join(".feedev/context/asis/.env.production"), "AWS_ACCESS_KEY_ID=AKIAABCDEFGHIJKLMNOP\n").unwrap();
        let dotted = staged_warning(&dir, None, false).unwrap();
        assert!(dotted.starts_with("민감정보 검사: 차단 2건 — .feedev/context/asis/.env.production:1 AWS 액세스 키 감지 / "), "{dotted}");
        // 확정본에서 걸리면 고칠 곳을 알린다(처리 결과가 있는 세션이면 폐기하고 새 세션으로)
        std::fs::create_dir_all(dir.join("data/inbox")).unwrap();
        std::fs::write(dir.join("data/inbox/S-1.json"), "{\"comments\":[{\"text\":\"담당 010-2345-6789\"}]}").unwrap();
        let with_inbox = staged_warning(&dir, Some("S-1"), false).unwrap();
        assert!(with_inbox.contains("data/inbox/S-1.json:1") && with_inbox.contains("[설계 검토]에서 그 세션의 공유를 취소하고"), "{with_inbox}");
        assert!(staged_warning(&dir, Some("S-1"), true).unwrap().contains("[설계 검토]에서 이 세션을 폐기하고"));
        // 설계 원본이 없으면 검사하지 못했다고 알린다
        std::fs::remove_file(dir.join("design/model.json")).unwrap();
        assert!(staged_warning(&dir, None, false).unwrap().starts_with("보내기 전 민감정보 검사를 하지 못했습니다"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검사한 뒤(확인 창을 띄운 사이) 서버의 확정본이 다시 공유되었거나 AS-IS 원본이 바뀌면, 실행 준비가 둔 그 내용은 검사하지 않은 것이다:
    /// 체크포인트를 남기기 전에 멈추고 보내지 않는다. 검사한 그대로면 돌린다(앱이 만드는 목차 INDEX.md 는 견주지 않는다)
    #[test]
    fn what_is_staged_must_be_what_was_checked() {
        use super::{checked_contents_of, outgoing_files, staged_as_checked};
        use crate::workspace::{AnalysisContext, ContextSelection, list_checkpoints, prepare_run_checked};
        use feedev_core::design::review_gate::scan_outgoing;
        let sid = "S-20261130-03";
        let server = crate::workspace::tests::confirmed_session_server(sid, "주문 목록을 날짜순으로 보여 주세요");
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let dir = std::env::temp_dir().join(format!("feedev-staged-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (ws, legacy) = (dir.join("ws"), dir.join("legacy"));
        std::fs::create_dir_all(ws.join("design")).unwrap();
        std::fs::write(ws.join("design/model.json"), "{}").unwrap();
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("OrderService.java"), "class OrderService {}\n").unwrap();
        let sel = ContextSelection { analysis: Some(AnalysisContext { markdown: "# 분석 요약".into(), sources: vec!["OrderService.java".into()], as_is_folder: Some(legacy.clone()), brief: String::new() }), ..Default::default() };
        // [실행]을 누른 때의 검사
        let scan = scan_outgoing(&outgoing_files(&api, "p", &ws, Some(sid), &sel).unwrap());
        assert!(!scan.blocked);
        let checked = checked_contents_of(&scan);
        let prepare = |api: &crate::client::Api| prepare_run_checked(api, "p", &ws, Some(sid), "지시문", "Claude Code · 피드백 반영", &sel, |f| staged_as_checked(f, Some(sid), &checked));
        // 검사한 그대로면 둔 뒤에 체크포인트를 남긴다
        let prepared = prepare(&api).unwrap();
        assert!(ws.join(".feedev/context/INDEX.md").is_file() && ws.join(".feedev/context/asis/OrderService.java").is_file());
        assert!(list_checkpoints(&ws).iter().any(|c| c.id == prepared.checkpoint.id));
        let kept = list_checkpoints(&ws).len();
        // 확인 창을 띄운 사이 고객 코멘트가 고쳐져 다시 공유되었다(실제 연락처가 들어감): 실행 준비가 받은 확정본은 검사하지 않은 내용이다
        let reshared = crate::workspace::tests::confirmed_session_server(sid, "담당 김OO 010-2345-6789로 연락 주세요");
        let (api2, _) = crate::client::login(&reshared, "dev@int.example", "pw").unwrap();
        let err = prepare(&api2).unwrap_err();
        assert!(err.starts_with(&format!("보내기 전 검사를 한 뒤 넘길 파일이 바뀌어 보내지 않았습니다(data/inbox/{sid}.json, data/inbox/{sid}.md)")) && err.ends_with("[실행]을 다시 누르면 바뀐 내용으로 검사합니다"), "{err}");
        assert_eq!(list_checkpoints(&ws).len(), kept, "돌리지 않은 실행의 체크포인트는 남기지 않는다(오래된 체크포인트를 밀어내지 않게)");
        // AS-IS 폴더의 원본이 그 사이 바뀌어도 같다(놓인 사본은 검사한 내용과 다르다)
        std::fs::write(legacy.join("OrderService.java"), "class OrderService { String phone = \"010-2345-6789\"; }\n").unwrap();
        let err = prepare(&api).unwrap_err();
        assert!(err.contains("넘길 파일이 바뀌어 보내지 않았습니다(asis/OrderService.java)"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 검사를 하지 못했으면 그 까닭을 확인 창에 보인다(무엇을 고칠지 알게). 맡기는 동안 넘길 것을 바꾸지 못하게 한 안내는 확인 창이 떠 있을 때만 [그만두기]를 가리킨다
    #[test]
    fn the_confirmation_says_why_the_check_failed_and_how_to_change_what_goes() {
        assert_eq!(
            super::scan_failed_line(Some("확정된 피드백 세션(S-1)을 서버에서 찾지 못했습니다")),
            "민감정보 검사를 하지 못했습니다(확정된 피드백 세션(S-1)을 서버에서 찾지 못했습니다). 보내는 내용을 직접 확인하십시오."
        );
        assert_eq!(super::scan_failed_line(None), "민감정보 검사를 하지 못했습니다. 보내는 내용을 직접 확인하십시오.");
        assert_eq!(super::scan_failed_line(Some("  ")), super::scan_failed_line(None));
        assert!(super::locked_note(true).contains("확인 창에서 [그만두기]") && !super::locked_note(false).contains("[그만두기]"));
    }

    /// [서버 작업본으로 바꾸기] 확인은 처리 결과 · 버전 기록도 덮인다고 알린다
    #[test]
    fn the_pull_question_says_saved_responses_and_versions_are_replaced_too() {
        use crate::workspace::LocalChanges;
        let with = LocalChanges { has_base: true, changed: vec!["data/responses/S-01.json".into(), "versions/v0.2/manifest.json".into()] };
        assert_eq!(super::pull_confirm_head(&with), "서버 작업본으로 바꾸면 이 컴퓨터에서 바꾼 파일 2개(처리 결과 · 버전 기록 포함)가 서버의 것으로 덮이거나 사라집니다.");
        let design_only = LocalChanges { has_base: true, changed: vec!["design/model.json".into()] };
        assert_eq!(super::pull_confirm_head(&design_only), "서버 작업본으로 바꾸면 이 컴퓨터에서 바꾼 파일 1개가 서버의 것으로 덮이거나 사라집니다.");
        let unknown = LocalChanges { has_base: false, changed: vec!["data/responses/S-01.json".into(), "design/model.json".into()] };
        assert!(super::pull_confirm_head(&unknown).starts_with("이 폴더의 파일 2개(처리 결과 포함)가 서버 작업본으로 바뀝니다"));
    }

    #[test]
    fn run_records_fit_what_the_server_takes() {
        // 지시문은 서버가 자른 표시를 붙일 만큼만 더 남기고 줄여 보낸다(본문 한도 256KB 에 걸려 기록과 승인이 빠지지 않게)
        let huge = "가".repeat(300_000);
        let sent = record_prompt(&huge);
        assert!(sent.chars().count() > PROMPT_RECORD_LIMIT && sent.len() < 256 * 1024, "{}", sent.len());
        assert_eq!(record_prompt("짧은 지시"), "짧은 지시");
        // 끝낼 때의 본문(로그 끝 · 마지막 답 · 바뀐 파일)도 서버 한도 안에 든다
        let log: Vec<String> = (0..2000).map(|i| format!("{i} {}", "출력".repeat(40))).collect();
        let files: Vec<String> = (0..5000).map(|i| format!("design/screens/{i}/{}", "a".repeat(180))).collect();
        let body = FinishAgentRun { status: "succeeded".into(), log_tail: log_tail(&log), summary: crate::client::run_summary(&"답".repeat(20_000)), changed_files: files.into_iter().take(CHANGED_FILES_LIMIT).collect(), ..Default::default() };
        assert!(serde_json::to_vec(&body).unwrap().len() < 256 * 1024);
        // 기록을 남기지 못하면 로그에 그 사실을 남긴다(승인도 함께 빠졌는지)
        assert!(record_failed_line("서버에 붙지 못했습니다", true).contains("이 실행과 실행 전 승인이 남지 않습니다"));
        assert!(!record_failed_line("요청을 처리하지 못했습니다(413)", false).contains("승인"));
    }

    #[test]
    fn short_ids_are_cut_on_character_boundaries() {
        assert_eq!(abbrev("0123456789abcdef", 8), "01234567");
        assert_eq!(abbrev("abc", 8), "abc");
        assert_eq!(abbrev("가나다라마바사아자차", 8), "가나다라마바사아");
        // 설정 파일의 대화 번호가 ASCII 가 아니어도 멈추지 않는다
        let mark = AgentSessionMark { agent: "claude".into(), session_id: "대화번호가한글로적힌경우".into(), at: String::new(), folder: "/tmp/ws".into() };
        assert!(resume_label(&mark).ends_with("· 대화번호가한글로)"), "{}", resume_label(&mark));
    }

    #[test]
    fn long_runs_tell_the_server_they_are_alive_before_it_calls_them_interrupted() {
        // 서버는 15분 넘게 소식이 없는 실행을 '끊김'으로 보인다. 그 사이에 여러 번 소식을 보낸다
        assert!(PROGRESS_EVERY * 4 <= SERVER_STALE, "{PROGRESS_EVERY:?}");
        assert!(PROGRESS_EVERY >= std::time::Duration::from_secs(60), "너무 자주 보내지 않는다");
    }

    fn submission(outcome: &str, url: &str, next: &str) -> WorkSubmission {
        WorkSubmission { branch: "feedev/work-1".into(), commit: "abc1234".into(), change_url: url.into(), change_number: if url.is_empty() { String::new() } else { "12".into() }, error: if url.is_empty() { "호스트 응답 502".into() } else { String::new() }, outcome: outcome.into(), next_step: next.into() }
    }

    #[test]
    fn pr_results_follow_the_server_outcome_and_show_its_next_step() {
        let url = "https://git.example.com/acme/design/pull/12";
        // 서버(gitapi next_step_of)가 알리는 글 그대로
        let after_merge = "호스트에서 병합한 뒤 [저장소]에서 설계 원본 저장소를 동기화하면 새 버전 v0.2 이 설계 검토에 보입니다";
        let created_step = after_merge.to_string();
        let updated_step = format!("열린 PR에 새 내용이 반영되었습니다. {after_merge}");
        let same_step = format!("같은 내용을 이미 올렸습니다. 리뷰를 반영하려면 고친 뒤 같은 가지 이름으로 다시 올리십시오. 열린 PR에 새 내용이 반영됩니다. {after_merge}");
        let partial_step = "가지는 올라갔습니다. 같은 내용으로 다시 올리면 가지는 그대로 두고 PR만 다시 만듭니다(호스트에서 직접 만들어도 됩니다)";

        let (text, error) = submission_notice(&submission("created", url, &created_step));
        assert!(!error && text.starts_with(&format!("가지 feedev/work-1 에 올리고 PR #12도 만들었습니다: {url}. 다음: ")) && text.ends_with(&format!("{after_merge}.")), "{text}");
        // 서버의 글이 이미 말하는 것(열린 PR 에 반영 · 같은 내용)은 앞에서 되풀이하지 않고, 결과를 말하는 글에는 '다음:'을 붙이지 않는다
        let (text, error) = submission_notice(&submission("updated", url, &updated_step));
        assert!(!error && text.starts_with(&format!("가지 feedev/work-1 의 내용을 새로 바꿨습니다(PR #12: {url}). 열린 PR에 새 내용이 반영되었습니다.")), "{text}");
        assert!(text.matches("열린 PR").count() == 1 && !text.contains("다음:") && !text.contains(".."), "{text}");
        let (text, error) = submission_notice(&submission("same", url, &same_step));
        assert!(!error && text.starts_with(&format!("앞서 올린 결과입니다(가지 feedev/work-1 · PR #12: {url}). 같은 내용을 이미 올렸습니다.")), "{text}");
        assert!(text.matches("같은 내용을 이미").count() == 1 && !text.contains("다음:"), "{text}");
        // 가지만 올라갔으면 오류 색. 까닭 · 서버의 글 · [PR만 다시 만들기]
        let (text, error) = submission_notice(&submission("partial", "", partial_step));
        assert!(error && text.contains("PR 은 만들지 못했습니다: 호스트 응답 502. 가지는 올라갔습니다.") && text.ends_with("(호스트에서 직접 만들어도 됩니다). 아래 [PR만 다시 만들기]로 바로 다시 만들 수도 있습니다."), "{text}");
        // 예전 서버(결과를 알리지 않음)는 PR 주소로 가린다
        assert_eq!((submission_outcome("", ""), submission_outcome("", url), submission_outcome("same", url)), ("partial", "created", "same"));
        let (text, error) = submission_notice(&submission("", "", ""));
        assert!(error && text.ends_with("아래 [PR만 다시 만들기]로 같은 가지에 PR 만 다시 만드십시오."), "{text}");
        let (text, error) = submission_notice(&submission("", url, ""));
        assert!(!error && text.ends_with("다음: 호스트에서 리뷰·병합된 뒤 [동기화]를 누르면 새 버전이 [설계 검토]에 보입니다."), "{text}");

        // PR 카드의 다음 할 일 줄: 서버의 글을 그대로(끝 마침표만 맞춤), 예전 기록은 앱의 안내, 가지만 올라간 예전 기록은 [PR만 다시 만들기]가 대신한다
        assert_eq!(submission_next_line("created", &format!("{created_step}.."), url), format!("다음: {after_merge}."));
        assert_eq!(submission_next_line("same", &same_step, url), format!("{same_step}."));
        assert_eq!(submission_next_line("partial", partial_step, ""), format!("{partial_step}."));
        assert!(submission_next_line("created", "  ", url).starts_with("다음: 호스트에서 리뷰·병합된 뒤 위 [작업본 · 검증]의 [동기화]"));
        assert_eq!(submission_next_line("partial", "", ""), "");
    }

    #[test]
    fn empty_internal_memo_rows_are_left_out_of_the_responses() {
        let refs = vec!["UI-AN-010-01".to_string()];
        let rows = [
            ResponseValue { id: "C-001", internal: false, status: 0, note: " 목록에 합계 금액을 넣었습니다 ".into(), refs: &refs },
            ResponseValue { id: "C-002", internal: true, status: 1, note: "  ".into(), refs: &[] },
            ResponseValue { id: "C-003", internal: true, status: 2, note: "다음 협의에서 다시 봄".into(), refs: &[] },
            ResponseValue { id: "C-004", internal: false, status: 1, note: "다음 버전에서 봅니다".into(), refs: &[] },
        ];
        let items = response_items(&rows, "v0.2").unwrap();
        assert_eq!(items.keys().collect::<Vec<_>>(), ["C-001", "C-003", "C-004"]);
        assert_eq!(items["C-001"], serde_json::json!({ "status": "반영", "note": "목록에 합계 금액을 넣었습니다", "version": "v0.2", "refs": ["UI-AN-010-01"] }));
        assert_eq!(items["C-004"], serde_json::json!({ "status": "보류", "note": "다음 버전에서 봅니다" }));
        // 고객에게 보이는 코멘트의 글이 비면 보내기 전에 막는다(서버 PUT · Git 저장소 길 모두 막는다)
        let empty = [ResponseValue { id: "C-005", internal: false, status: 0, note: "".into(), refs: &[] }];
        assert!(response_items(&empty, "").unwrap_err().starts_with("C-005: 처리 결과의 글을 적으십시오"));
        // Git 저장소로 올리는 길은 파일 전체를 검사하므로 내부 메모의 글도 내부 표기 없이 쓰라고 알린다
        assert!(internal_responses_hint(true).contains("파일 전체가 검사를 받으므로") && !internal_responses_hint(false).contains("검사"));
    }

    /// 이 컴퓨터에 띄운 시험 서버에 붙어, 실행 전 승인 · 도는 중 소식 · 마지막 답 · 코멘트 권한이 서버 기록까지 가는지 본다.
    /// 시험 서버와 계정을 따로 준비해야 해서 기본으로는 돌지 않는다:
    /// `FEEDEV_INT_SERVER=http://127.0.0.1:<포트> FEEDEV_INT_EMAIL=… FEEDEV_INT_PASSWORD=… FEEDEV_INT_SLUG=… cargo test -p feedev-desktop -- --ignored live_server`
    /// (`FEEDEV_INT_READER_*` 를 주면 코멘트 권한이 없는 계정의 `viewer.canComment` 도 본다)
    #[test]
    #[ignore]
    fn live_server_keeps_the_approval_progress_and_last_answer() {
        let env = |k: &str| std::env::var(k).unwrap_or_default();
        let (server, slug) = (env("FEEDEV_INT_SERVER"), env("FEEDEV_INT_SLUG"));
        if server.is_empty() {
            eprintln!("FEEDEV_INT_SERVER 가 없어 건너뜀");
            return;
        }
        let (api, user) = crate::client::login(&server, &env("FEEDEV_INT_EMAIL"), &env("FEEDEV_INT_PASSWORD")).expect("로그인");
        let context = vec!["할 일: 직접 지시".to_string(), "지시문 12자 · 작업 폴더의 파일을 에이전트가 읽고 고칩니다".to_string()];
        let approval = run_approval(&outgoing(true), Path::new("/tmp/ws"), &context, None, &[], ApprovedHow::Confirmed);
        let new_run = |approval| CreateAgentRun { kind: "instruction".into(), session_id: String::new(), agent_id: "claude".into(), model: String::new(), branch: String::new(), prompt: instruction_prompt("시험"), approval };
        let run = api.create_run(&slug, &new_run(approval)).expect("실행 기록");
        let a = run.approval.clone().expect("승인이 실행 기록에 남아야 함");
        // 승인한 사람은 서버가 로그인한 사람으로 적는다. 공급자는 구현 실행과 같은 이름이다
        assert_eq!((a.approved_by.as_str(), a.provider.as_str(), a.external), (user.name.as_str(), "Anthropic(에이전트 자체 로그인)", true));
        assert!(a.text.starts_with("Claude Code · 에이전트 기본 모델 · ") && a.text.contains("민감정보 검사를 하지 못함"), "{}", a.text);
        // 도는 중 소식: 끝내지 않고 로그 끝만 갱신한다
        let alive = api.run_progress(&slug, &run.id, "도는 중 로그 한 줄").expect("도는 중 소식");
        assert_eq!((alive.status.as_str(), alive.log_tail.as_str(), alive.finished_at.is_none()), ("running", "도는 중 로그 한 줄", true));
        // 마칠 때 마지막 답은 구조체 칸 하나로 간다
        let done = api.finish_run(&slug, &run.id, &FinishAgentRun { status: "succeeded".into(), log_tail: "끝".into(), summary: crate::client::run_summary("  한 일: 시험\n확인하지 못한 것: 없음 "), ..Default::default() }).expect("마치기");
        assert_eq!((done.status.as_str(), done.summary.as_str()), ("succeeded", "한 일: 시험\n확인하지 못한 것: 없음"));
        // 끝난 뒤 늦게 온 소식은 기록을 되살리지 않는다
        let late = api.run_progress(&slug, &run.id, "늦은 소식").expect("늦은 소식");
        assert_eq!((late.status.as_str(), late.log_tail.as_str()), ("succeeded", "끝"));
        let listed = api.runs(&slug).expect("실행 목록");
        let found = listed.iter().find(|r| r.id == run.id).expect("목록에 있어야 함");
        assert_eq!((found.summary.as_str(), found.approval.as_ref().map(|a| a.external)), ("한 일: 시험\n확인하지 못한 것: 없음", Some(true)));
        // 이 컴퓨터 안의 모델 · 밖의 도구로 돌린 기록에는 승인이 없다
        let manual = api.create_run(&slug, &CreateAgentRun { agent_id: MANUAL_AGENT.into(), ..new_run(None) }).expect("밖의 도구 기록");
        assert!(manual.approval.is_none());
        api.finish_run(&slug, &manual.id, &FinishAgentRun { status: "stopped".into(), check_summary: "시험".into(), ..Default::default() }).expect("멈춤");
        // 아주 긴 지시문: 그대로 보내면 서버의 본문 한도(256KB)에 걸려 기록도 승인도 남지 않는다. 줄여 보내면 서버가 잘랐다고 적어 남긴다
        // (거절은 따로 로그인한 연결로 본다. 서버는 한도를 넘은 요청에 답한 뒤 그 연결을 닫으므로, 같은 연결을 다시 쓰는 다음 요청이 '붙지 못함'이 된다)
        let huge = instruction_prompt(&"요구사항 정의서 붙여 넣기 ".repeat(30_000));
        let (other, _) = crate::client::login(&server, &env("FEEDEV_INT_EMAIL"), &env("FEEDEV_INT_PASSWORD")).expect("로그인");
        assert!(other.create_run(&slug, &CreateAgentRun { prompt: huge.clone(), ..new_run(None) }).is_err(), "줄이지 않은 지시문은 서버가 받지 않는다");
        let long_context: Vec<String> = (0..400).map(|i| format!("자료실 파일 {i}번 요구사항 정의서")).collect();
        let long_approval = run_approval(&outgoing(true), Path::new("/tmp/ws"), &long_context, None, &[], ApprovedHow::Confirmed);
        let big = api.create_run(&slug, &CreateAgentRun { prompt: record_prompt(&huge), ..new_run(long_approval) }).expect("줄인 지시문의 실행 기록");
        assert!(big.prompt.chars().count() >= PROMPT_RECORD_LIMIT && big.prompt.ends_with("앞부분만 남겼습니다)"), "{}", big.prompt.chars().count());
        let kept = big.approval.clone().expect("긴 맥락의 승인도 남는다");
        assert!(kept.text.chars().count() <= APPROVAL_TEXT_LIMIT && kept.text.ends_with('…') && kept.text.contains("민감정보 검사"), "{}", kept.text.chars().count());
        let files: Vec<String> = (0..5000).map(|i| format!("design/screens/{i}.html")).collect();
        let finished = api.finish_run(&slug, &big.id, &FinishAgentRun { status: "stopped".into(), changed_files: files.into_iter().take(CHANGED_FILES_LIMIT).collect(), ..Default::default() }).expect("바뀐 파일이 많아도 마친다");
        assert_eq!(finished.changed_files.len(), CHANGED_FILES_LIMIT);
        // 검토 상태와 함께 코멘트 권한을 받는다(개발자는 있다)
        let (_, can_comment) = api.review_state_and_access(&slug).expect("검토 상태");
        assert!(can_comment);
        let reader = env("FEEDEV_INT_READER_EMAIL");
        if !reader.is_empty() {
            let (api, _) = crate::client::login(&server, &reader, &env("FEEDEV_INT_READER_PASSWORD")).expect("읽기 전용 계정 로그인");
            let (state, can_comment) = api.review_state_and_access(&slug).expect("읽기 전용 계정의 검토 상태");
            assert!(!can_comment && state.meeting, "코멘트 권한이 없는 계정: canComment {can_comment} · meeting {}", state.meeting);
        }
    }

    #[test]
    fn the_version_card_says_what_customers_see() {
        assert_eq!((VERSION_TITLE_HINT, VERSION_NOTE_HINT), ("고객 공개", "고객 비공개 · 버전 기록에 보관"));
        assert!(version_visibility(false).contains("이름·설명·메모") && !version_visibility(false).contains("즉시 공개"));
        assert!(version_visibility(true).starts_with("새 버전은 고객에게 즉시 공개됩니다. 공개 범위는 [프로젝트 설정]"));
        // 세션 번호는 이 프로젝트의 세션 목록과 견준다
        let asked = vec!["S-20261129-01".to_string(), "S-29991231-99".to_string()];
        assert_eq!(unknown_sessions(&asked, &["S-20261129-01", "S-20261129-02"]), ["S-29991231-99"]);
        assert!(unknown_sessions(&[], &[]).is_empty());
        // 검사가 떨어져 버전을 만들지 못했을 때만 검사를 다시 돌린다(로컬 · 서버가 같은 말로 시작한다)
        let err = feedev_core::design::version::Error::Check(feedev_core::design::check::Report::default()).to_string();
        assert!(err.starts_with(CHECK_FAILED), "{err}");
    }

    #[test]
    fn drafts_are_read_only_when_well_formed() {
        let dir = std::env::temp_dir().join(format!("feedev-draft-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(DRAFT_DIR)).unwrap();
        assert!(read_draft(&dir, "S-1").is_none());
        std::fs::write(dir.join(draft_file("S-1")), r#"{"plan":"1건 반영","items":{"C-001":{"status":"반영","note":"고침","refs":["UI-EX-010-01"]}}}"#).unwrap();
        let draft = read_draft(&dir, "S-1").unwrap();
        assert_eq!((draft.plan.as_str(), draft.items["C-001"]["note"].as_str()), ("1건 반영", Some("고침")));
        std::fs::write(dir.join(draft_file("S-2")), "JSON 이 아님").unwrap();
        assert!(read_draft(&dir, "S-2").is_none());
        std::fs::write(dir.join("outside.json"), r#"{"plan":"밖"}"#).unwrap();
        assert!(read_draft(&dir.join(DRAFT_DIR), "../outside").is_none() && read_draft(&dir, "x/../../S-1").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
