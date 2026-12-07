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
    time::Duration,
};

use chrono::Utc;
use feedev_core::{
    AgentRun, CheckResult, CreateAgentRun, CreateDesignReview, DesignReviewRecord, DesignStatus, FigureReport, FileEntry, FinishAgentRun, InboxItem, ProjectDetail, ProjectRepo, RESPONSE_STATUSES,
    Responses, SubmitWorkPr, WorkSubmission,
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
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use serde_json::{Value, json};

use crate::{
    agents::{self, Detected, WorkEvent, WorkHandle},
    client::Api,
    local_settings::{self, SecretStore},
    model_picker::{ModelPicker, ModelPickerEvent},
    ui::{self, accent_chip, chip, error_banner, field, note},
    workspace::{self, ReviewTarget, WorkspaceDiff},
};

const MAX_LOG: usize = 600;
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
         status 는 반영, 보류, 범위 검토 가운데 하나다. 확정본의 코멘트를 빠짐없이 적는다.\n\n{CLOSING}",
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
            Self::Cli { label, external, .. } => format!("{label} CLI (읽기 전용 · {})", if *external { "외부" } else { "로컬" }),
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
    last_agent_session_id: Option<String>,
    inbox: Vec<InboxItem>,
    files: Vec<FileEntry>,
    selected_files: BTreeSet<String>,
    asis_repos: Vec<ProjectRepo>,
    selected_repos: BTreeSet<String>,
    task_session: Option<String>,
    instruction: Entity<TextareaState>,
    show_prompt: bool,
    running: Option<Running>,
    log: Vec<String>,
    finished: Option<String>,
    // 독립 리뷰
    reviewers: Vec<ReviewerChoice>,
    reviewer_key: Option<String>,
    review_model: Entity<InputState>,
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
    // 내보내기
    export_internal: bool,
    export_shots: bool,
    // Git 작업 PR
    pr_branch: Entity<InputState>,
    pr_title: Entity<InputState>,
    pr_desc: Entity<InputState>,
    pr_version: Entity<InputState>,
    pr_session: Entity<InputState>,
    last_submission: Option<WorkSubmission>,
    // DB 영속화 이력
    runs: Vec<AgentRun>,
    reviews: Vec<DesignReviewRecord>,
}

impl WorkView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved_ws = local_settings::load().workspace_for(&api.server, &project.summary.slug);
        let model_picker = cx.new(|cx| ModelPicker::new(true, window, cx));
        let _picker_sub = cx.subscribe_in(&model_picker, window, |this, picker, _: &ModelPickerEvent, window, cx| {
            let next_agent = picker.read(cx).selected_agent();
            let agent_changed = this.agent != next_agent;
            this.agent = next_agent;
            if agent_changed {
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
            v_title: cx.new(|cx| InputState::new(window, cx).placeholder("무엇이 바뀐 버전인지. 예: 1차 협의 반영")),
            v_based: cx.new(|cx| InputState::new(window, cx).placeholder("기준 버전(없으면 비움)")),
            v_sessions: cx.new(|cx| InputState::new(window, cx).placeholder("반영한 세션. 쉼표로 이음(없으면 비움)")),
            v_note: cx.new(|cx| InputState::new(window, cx).placeholder("메모(선택)")),
            ask_checkout: None,
            model_picker,
            _picker_sub,
            found: Vec::new(),
            scanned: false,
            agent: None,
            resume_session: false,
            last_agent_session_id: None,
            inbox: Vec::new(),
            files: Vec::new(),
            selected_files: BTreeSet::new(),
            asis_repos: Vec::new(),
            selected_repos: BTreeSet::new(),
            task_session: None,
            instruction: cx.new(|cx| TextareaState::new(window, cx).rows(5).placeholder("에이전트에게 시킬 일. 예: 자료실의 요구사항을 바탕으로 로그인 화면과 회원가입 화면의 초안을 만들고, 원본에 요구사항·기능·프로세스를 함께 적는다")),
            show_prompt: false,
            running: None,
            log: Vec::new(),
            finished: None,
            reviewers: Vec::new(),
            reviewer_key: None,
            review_model: cx.new(|cx| InputState::new(window, cx).placeholder("리뷰에 사용할 모델 ID")),
            review_bundle: None,
            review_scan: None,
            review_approval: cx.new(|cx| InputState::new(window, cx).placeholder("예: 김담당: 외부 모델 전송 승인")),
            review_busy: false,
            review_result: None,
            resp_session: None,
            resp_rows: Vec::new(),
            resp_plan: cx.new(|cx| InputState::new(window, cx).placeholder("작업 요약. 예: 코멘트 3건 반영, 1건 범위 검토")),
            resp_version: cx.new(|cx| InputState::new(window, cx).placeholder("결과 버전. 예: v0.2")),
            export_internal: false,
            export_shots: false,
            pr_branch: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 feedev/work-<시각> 자동 생성")),
            pr_title: cx.new(|cx| InputState::new(window, cx).placeholder("예: 1차 협의 피드백 반영 및 v0.2 생성")),
            pr_desc: cx.new(|cx| InputState::new(window, cx).placeholder("PR 설명 메모(선택)")),
            pr_version: cx.new(|cx| InputState::new(window, cx).placeholder("함께 올릴 새 버전(선택, 예: v0.2)")),
            pr_session: cx.new(|cx| InputState::new(window, cx).placeholder("함께 올릴 처리 결과 세션(선택)")),
            last_submission: None,
            runs: Vec::new(),
            reviews: Vec::new(),
        };
        this.refresh(window, cx);
        this.scan(window, cx);
        #[cfg(debug_assertions)]
        this.dev_script(window, cx);
        this
    }

    pub fn cycle_favorite_model(&mut self, cx: &mut Context<Self>) {
        self.model_picker.update(cx, |mp, cx| {
            let _ = mp.cycle_favorite(cx);
        });
    }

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
            self.diff = workspace::compute_diff(&folder);
            self.local_status = version::status(&folder).ok();
        } else {
            self.diff = WorkspaceDiff::default();
            self.local_status = None;
        }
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
                Ok((status, inbox, files, asis_repos, runs, reviews))
            },
            |this, res, window, cx| match res {
                Ok((status, inbox, files, asis_repos, runs, reviews)) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[dev] 설계 작업 상태: {} · 작업 가능 {} · 작업본 {} · 같은 버전 {:?} · 버전 {}개 · 만들 수 있음 {} · 확정된 피드백 {}건", status.source, status.can_work, status.has_design, status.same_as, status.versions.len(), status.can_init, inbox.len());
                    if this.v_based.read(cx).value().is_empty()
                        && let Some(last) = status.versions.last()
                    {
                        let id = last.id.clone();
                        this.v_based.update(cx, |state, cx| state.set_value(id, window, cx));
                    }
                    if this.last_agent_session_id.is_none()
                        && let Some(prev) = runs.iter().find(|r| r.agent_id == "claude" && !r.agent_session_id.is_empty())
                    {
                        this.last_agent_session_id = Some(prev.agent_session_id.clone());
                    }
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
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("로컬 설계 작업 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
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

    fn pull_workspace_from_server(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.status.as_ref().and_then(|s| s.design_repo.clone()) else {
            return self.fail("연결된 설계 Git 저장소가 없습니다".into());
        };
        if repo.state != "ready" {
            return self.fail("설계 저장소가 아직 준비되지 않았습니다. [저장소]에서 먼저 동기화하십시오".into());
        }
        let dest = self.local_workspace.clone().unwrap_or_else(|| workspace::default_workspace_dir(&self.slug));
        let (api, slug, server) = (self.api.clone(), self.slug.clone(), self.api.server.to_string());
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let bundle = api.repo_bundle(&slug, &repo.id)?;
                let (dir, count) = workspace::materialize_from_bundle(&bundle, &dest)?;
                let mut settings = local_settings::load();
                settings.set_workspace(&server, &slug, Some(dir.to_string_lossy().into_owned()));
                local_settings::save(&settings)?;
                Ok((dir, count, bundle.head_commit, bundle.skipped))
            },
            |this, res, _| match res {
                Ok((dir, count, head, skipped)) => {
                    this.local_workspace = Some(dir.clone());
                    this.check = None;
                    this.browser_report = None;
                    this.figure_report = None;
                    this.refresh_local_state();
                    let short = &head[..head.len().min(8)];
                    let skip_note = if skipped > 0 { format!(" (용량 제한으로 {skipped}개 생략)") } else { String::new() };
                    this.done(format!("서버 저장소({short})에서 파일 {count}개를 로컬 작업 공간에 받았습니다{skip_note}: {}", dir.display()));
                }
                Err(err) => this.fail(err),
            },
        );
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
        self.busy = true;
        self.error = None;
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

    fn rollback(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.active_folder() else {
            return self.fail("되돌릴 로컬 작업 폴더가 없습니다".into());
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || workspace::rollback_checkpoint(&folder), |this, res, cx| match res {
            Ok(()) => {
                this.check = None;
                this.browser_report = None;
                this.refresh_local_state();
                this.done("직전 에이전트 실행 전 체크포인트로 design/ 을 되돌렸습니다.");
                this.reload_status(cx);
            }
            Err(err) => this.fail(err),
        });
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
            ui::run_in(
                window,
                cx,
                move || {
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
                    Err(err) => {
                        this.fail(err);
                        this.run_check(cx);
                    }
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
            Err(err) => {
                this.fail(err);
                this.run_check(cx);
            }
        });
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

    fn start(&mut self, kind: &'static str, session_for_run: Option<String>, prompt: String, cx: &mut Context<Self>) {
        if self.running.is_some() || self.busy {
            return;
        }
        let Some(folder) = self.active_folder() else {
            return self.fail("이 컴퓨터에 설계 작업 폴더가 없습니다. Git 프로젝트라면 위에서 [서버에서 작업본 내려받기] 또는 [로컬 폴더 고르기]를 누르십시오".into());
        };
        let resolved = match self.model_picker.read(cx).resolve_for_run() {
            Ok(r) => r,
            Err(err) => return self.fail(err),
        };
        let def = resolved.agent_def;
        let program = resolved.program;
        let agent_settings = resolved.settings;
        let connection = resolved.connection;
        let model_hint = resolved.display_model;

        let settings = local_settings::load();
        let auto_checkpoint = settings.policy.auto_checkpoint;
        let timeout_dur = Duration::from_secs(settings.policy.effective_timeout_mins() * 60);
        let key = match &connection {
            Some(conn) => match local_settings::key_for(&SecretStore::current(), conn) {
                Ok((key, _)) => key,
                Err(err) => return self.fail(err),
            },
            None => String::new(),
        };
        let resume = (self.resume_session && def.id == "claude").then(|| self.last_agent_session_id.clone()).flatten();

        let selected_files: Vec<FileEntry> = self.files.iter().filter(|f| self.selected_files.contains(&f.id)).cloned().collect();
        let selected_repos: Vec<ProjectRepo> = self.asis_repos.iter().filter(|r| self.selected_repos.contains(&r.id)).cloned().collect();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let branch = self.pr_branch.read(cx).value().trim().to_string();

        self.busy = true;
        self.error = None;
        self.notice = None;
        self.finished = None;
        self.check = None;

        // 뒤에서 체크포인트·피드백 동기화·참고 자료 스테이징·DB 실행 기록을 마친 뒤 에이전트를 띄운다
        ui::run(
            cx,
            move || {
                let _ = std::fs::create_dir_all(folder.join(DRAFT_DIR));
                if auto_checkpoint {
                    workspace::save_checkpoint(&folder)?;
                }
                if let Some(sid) = &session_for_run {
                    workspace::sync_inbox_session(&api, &slug, sid, &folder)?;
                }
                let mut full_prompt = prompt;
                if let Some(appendix) = workspace::stage_context(&api, &slug, &folder, &selected_files, &selected_repos)? {
                    full_prompt.push_str(&appendix);
                }
                let plan = agents::plan_work(def, &agent_settings, &full_prompt, connection.as_ref().map(|c| (c, key.as_str())), resume.as_deref())?;
                let run_id = api
                    .create_run(
                        &slug,
                        &CreateAgentRun {
                            kind: kind.to_string(),
                            session_id: session_for_run.unwrap_or_default(),
                            agent_id: def.id.to_string(),
                            model: model_hint,
                            branch,
                            prompt: full_prompt,
                        },
                    )
                    .ok()
                    .map(|r| r.id);
                Ok((def, program, plan, folder, run_id, timeout_dur))
            },
            |this, res, cx| match res {
                Ok((def, program, plan, folder, run_id, timeout_dur)) => {
                    this.busy = false;
                    this.log = vec![format!("$ {}", plan.display), format!("폴더: {}", folder.display())];
                    let (rx, handle) = agents::start_work(program, plan, folder.clone(), agents::search_dirs(), timeout_dur, agents::event_parser(def.id));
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
                    });
                    cx.spawn(async move |this, cx| {
                        while let Ok(event) = rx.recv().await {
                            if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                Err(err) => this.fail(err),
            },
        );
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
            WorkEvent::Done { ok, code, millis, stopped } => {
                let Some(run) = self.running.take() else { return };
                if run.agent_id == "claude"
                    && let Some(sid) = &run.session_id
                {
                    self.last_agent_session_id = Some(sid.clone());
                }
                let auto_check = local_settings::load().policy.auto_check_after_work;
                let seconds = millis as f64 / 1000.0;
                let how = match (ok, stopped, code) {
                    (true, _, _) if auto_check => format!("{} 의 작업이 끝났습니다({seconds:.0}초). 검사를 돌립니다.", run.agent_label),
                    (true, _, _) => format!("{} 의 작업이 끝났습니다({seconds:.0}초). [검사] 버튼으로 정합성을 확인하십시오.", run.agent_label),
                    (false, true, _) => format!("{} 의 작업을 멈췄습니다({seconds:.0}초). 고치던 파일이 남아 있을 수 있습니다.", run.agent_label),
                    (false, false, Some(code)) => format!("{} 이(가) 오류로 끝났습니다(종료 코드 {code}, {seconds:.0}초). 위의 출력을 확인하십시오.", run.agent_label),
                    (false, false, None) => format!("{} 을(를) 실행하지 못했습니다.", run.agent_label),
                };
                self.finished = Some(how);

                let diff = workspace::compute_diff(&run.folder);
                let changed_files: Vec<String> = diff.changes.iter().map(|c| c.path.clone()).collect();
                self.diff = diff;

                let log_tail = self.log[self.log.len().saturating_sub(40)..].join("\n");
                let status_str = if stopped { "stopped" } else if ok { "succeeded" } else { "failed" };
                let (api, slug, local_mode) = (self.api.clone(), self.slug.clone(), self.local_workspace_mode());
                let folder = run.folder.clone();
                self.busy = true;
                ui::run(
                    cx,
                    move || {
                        let check_res = if !auto_check {
                            None
                        } else if local_mode {
                            let rep = check::check(&folder.join("design"), check::Options { work: true });
                            Some(Ok(CheckResult { passed: rep.passed(), summary: rep.summary(), errors: rep.errors }))
                        } else {
                            Some(api.design_check(&slug))
                        };
                        let (check_passed, check_summary) = match &check_res {
                            Some(Ok(c)) => (Some(c.passed), c.summary.clone()),
                            _ => (None, String::new()),
                        };
                        if let Some(run_id) = &run.run_id {
                            let _ = api.finish_run(
                                &slug,
                                run_id,
                                &FinishAgentRun {
                                    status: status_str.into(),
                                    exit_code: code,
                                    duration_ms: millis as i64,
                                    agent_session_id: run.session_id.unwrap_or_default(),
                                    model: run.model.unwrap_or_default(),
                                    cost_usd: run.cost_usd,
                                    turns: run.turns,
                                    check_passed,
                                    check_summary,
                                    changed_files,
                                    log_tail,
                                },
                            );
                        }
                        let runs = api.runs(&slug).unwrap_or_default();
                        Ok((check_res.and_then(Result::ok), runs))
                    },
                    |this, res, cx| {
                        this.busy = false;
                        if let Ok((check_res, runs)) = res {
                            this.check = check_res;
                            this.runs = runs;
                        }
                        this.refresh_local_state();
                        this.reload_status(cx);
                    },
                );
            }
        }
        cx.notify();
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
                        ResponseRow { id: c.id.clone(), place, text: c.text.clone(), status, refs, note: cx.new(|cx| TextareaState::new(window, cx).rows(2).placeholder("무엇을 어떻게 바꿨는지, 또는 하지 않은 까닭. 고객에게 그대로 보입니다").default_value(text)) }
                    })
                    .collect();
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

    fn save_responses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.resp_session.as_ref().map(|s| s.id.clone()) else { return };
        let version = self.resp_version.read(cx).value().trim().to_string();
        let mut items = serde_json::Map::new();
        for row in &self.resp_rows {
            let status = RESPONSE_STATUSES[row.status];
            let mut item = json!({ "status": status, "note": row.note.read(cx).value().trim() });
            if status == "반영" && !version.is_empty() {
                item["version"] = json!(version);
            }
            if !row.refs.is_empty() {
                item["refs"] = json!(row.refs);
            }
            items.insert(row.id.clone(), item);
        }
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
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let files = workspace::collect_submission_files(&folder, &version_id, &session_id)?;
                api.submit_work_pr(&slug, &SubmitWorkPr { branch, title, description, session_id, version_id, files })
            },
            |this, res, _| match res {
                Ok(sub) => {
                    let msg = if sub.change_url.is_empty() {
                        format!("가지 {} 에 커밋했습니다. 다만 PR 생성에 실패했습니다: {}", sub.branch, sub.error)
                    } else {
                        format!("가지 {} 에 올리고 PR #{} 을 만들었습니다: {}", sub.branch, sub.change_number, sub.change_url)
                    };
                    this.last_submission = Some(sub);
                    this.done(msg);
                }
                Err(err) => this.fail(err),
            },
        );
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
        let Ok(script) = std::env::var("FEEDEV_DEV_WORK") else { return };
        let steps: Vec<String> = script.split(";;").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        cx.spawn_in(window, async move |this, cx| {
            for step in steps {
                for _ in 0..600 {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    if this.update(cx, |this, _| this.status.is_some() && !this.busy && this.running.is_none() && this.scanned).unwrap_or(true) {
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
            "agent" => self.start("instruction", None, instruction_prompt(arg), cx),
            "feedback" => {
                self.task_session = Some(arg.to_string());
                self.start("feedback", Some(arg.to_string()), feedback_prompt(arg), cx);
            }
            "responses" => self.open_responses(arg.to_string(), window, cx),
            "save-responses" => self.save_responses(window, cx),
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
    fn design_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("작업본 · 검증", cx);

        if let Some(folder) = &status.folder {
            b = b.child(div().text_sm().text_color(muted).child(format!("서버 폴더: {folder}")));
        }
        if let Some(repo) = &status.design_repo {
            let short = &repo.head_commit[..repo.head_commit.len().min(8)];
            b = b.child(div().text_sm().text_color(muted).child(format!("설계 Git 저장소: {} ({} @ {short}) · 상태 {}", repo.path, repo.branch, repo.state)));
        }
        if let Some(ws) = &self.local_workspace
            && !self.server_folder_mode()
        {
            b = b.child(div().text_sm().text_color(muted).child(format!("로컬 작업 공간: {}", ws.display())));
        }

        // Git 프로젝트 또는 원격 서버일 때는 로컬 작업 공간 내려받기/고르기 제공
        if !self.server_folder_mode() {
            let mut ws_row = ui::row().flex_wrap();
            if status.design_repo.as_ref().is_some_and(|r| r.state == "ready") {
                ws_row = ws_row.child(Button::new("ws-pull").small().primary().label("서버에서 작업본 내려받기").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.pull_workspace_from_server(cx))));
            }
            ws_row = ws_row.child(Button::new("ws-pick").small().label("로컬 폴더 고르기").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, window, cx| this.pick_workspace(window, cx))));
            b = b.child(ws_row);
            if self.active_folder().is_none() {
                let why = if status.source == "git" {
                    "설계 원본을 Git 저장소에서 받는 프로젝트입니다. [서버에서 작업본 내려받기]로 이 컴퓨터에 작업 공간을 만들거나, 이미 클론한 로컬 폴더를 고르면 여기서 에이전트 실행·검증·리뷰·PR 올리기까지 모두 할 수 있습니다."
                } else if status.source == "folder" {
                    "서버가 다른 컴퓨터에 있습니다. 이 컴퓨터에 둔 설계 폴더를 고르면 로컬 검증·에이전트 실행·독립 리뷰를 쓸 수 있습니다."
                } else {
                    "이 프로젝트에는 설계 원본이 없습니다. 시스템 관리자가 [프로젝트 설정]에서 폴더를 정하거나 [저장소]에서 설계 저장소를 연결해야 합니다."
                };
                return b.child(note(why, cx));
            }
        }

        let has_design = self.effective_has_design(status);
        if !has_design {
            b = b.child(note("이 폴더에는 아직 설계 원본(design/model.json)이 없습니다.", cx));
            if status.can_init && self.server_folder_mode() {
                b = b
                    .child(note("설계 원본을 만들면 쓰는 규칙(AGENTS.md)과 예시 화면 하나가 든 가장 작은 한 벌이 놓입니다. 그 뒤에 에이전트에게 실제 화면과 문서를 쓰게 합니다.", cx))
                    .child(ui::row().child(Button::new("init").primary().label("설계 원본 만들기").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.init(window, cx)))));
            }
            return b;
        }

        let same_as = self.effective_same_as(status);
        let versions = self.effective_versions(status);
        let state = match &same_as {
            Some(v) => format!("버전 {v} 과 같습니다(버전으로 남기지 않은 변경이 없습니다)."),
            None if versions.is_empty() => "아직 버전이 없습니다. 화면을 확인한 뒤 첫 버전을 만드십시오.".into(),
            None => "버전으로 남기지 않은 변경이 있습니다.".into(),
        };
        b = b.child(div().text_sm().child(state));
        if self.server_folder_mode() && !status.show_work {
            b = b.child(note("작업본이 [설계 검토]에 보이지 않게 되어 있습니다. [프로젝트 설정]에서 '작업본 보이기'를 켜면 내부용 보기에서 확인할 수 있습니다.", cx));
        }

        // 검증 도구 막대: 정적 검사 · 구성도 SVG · 헤드리스 브라우저 검증 · 작업본 HTML
        let mut toolbar = ui::row()
            .flex_wrap()
            .child(Button::new("check").small().label(if self.busy { "하는 중" } else { "검사" }).disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.run_check(cx))))
            .child(Button::new("gen-figures").small().ghost().label("그림 다시 만들기").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.regenerate_figures(cx))));
        if self.active_folder().is_some() {
            toolbar = toolbar
                .child(Button::new("verify-browser").small().ghost().label("브라우저 검증(Chrome)").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.verify_browser(cx))))
                .child(Button::new("export-work-html").small().ghost().label("작업본 HTML 내보내기").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, window, cx| this.export_html("work".into(), window, cx))));
        }
        b = b.child(toolbar);

        // 정적 검사 결과
        if let Some(check) = &self.check {
            b = b.child(div().text_sm().font_semibold().text_color(if check.passed { cx.theme().foreground } else { cx.theme().danger }).child(check.summary.clone()));
            if !check.errors.is_empty() {
                let mut list = v_flex().gap_1();
                for e in check.errors.iter().take(80) {
                    list = list.child(div().text_xs().child(format!("· {e}")));
                }
                if check.errors.len() > 80 {
                    list = list.child(div().text_xs().text_color(muted).child(format!("그 밖에 {}건", check.errors.len() - 80)));
                }
                b = b.child(div().id("check-errors").max_h(px(220.)).overflow_y_scroll().child(list));
                if self.active_folder().is_some() && self.agent.is_some() {
                    let errors = check.errors.clone();
                    b = b.child(ui::row().child(Button::new("fix").small().label("오류를 에이전트에게 고치게 하기").disabled(self.running.is_some() || self.busy).on_click(cx.listener(move |this, _, _, cx| this.start("fix", None, fix_prompt(&errors), cx)))));
                }
            }
        }

        // 구성도 생성 결과
        if let Some(rep) = &self.figure_report {
            b = b.child(note(format!("구성도 SVG {}개 생성: {}", rep.generated.len(), rep.generated.join(", ")), cx));
        }

        // 헤드리스 브라우저 검증 결과
        if let Some(br) = &self.browser_report {
            b = b.child(div().text_sm().font_semibold().text_color(if br.passed { cx.theme().foreground } else { cx.theme().danger }).child(br.summary.clone()));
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
                b = b.child(ui::row().child(Button::new("fix-browser").small().label("브라우저 오류를 에이전트에게 고치게 하기").disabled(self.running.is_some() || self.busy).on_click(cx.listener(move |this, _, _, cx| this.start("fix", None, prompt.clone(), cx)))));
            }
        }

        // 체크포인트 Diff & 롤백
        if self.diff.has_checkpoint && !self.diff.changes.is_empty() {
            let mut diff_box = v_flex()
                .gap_2()
                .p_3()
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().text_sm().font_semibold().child(format!("직전 실행 이후 바뀐 파일 {}개", self.diff.changes.len())))
                        .child(Button::new("rollback-cp").xsmall().ghost().label("직전 체크포인트로 되돌리기").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.rollback(cx)))),
                );
            for ch in self.diff.changes.iter().take(20) {
                let mut row = v_flex().gap_1().child(h_flex().gap_2().child(chip(ch.kind.label(), cx)).child(div().text_xs().font_semibold().child(ch.path.clone())));
                if !ch.preview.is_empty() {
                    row = row.child(v_flex().pl_3().children(ch.preview.lines().map(|l| div().text_xs().text_color(muted).child(l.to_string()))));
                }
                diff_box = diff_box.child(row);
            }
            if self.diff.changes.len() > 20 {
                diff_box = diff_box.child(note(format!("그 밖에 {}개 파일 변경됨", self.diff.changes.len() - 20), cx));
            }
            b = b.child(diff_box);
        }

        b
    }

    fn agent_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("에이전트에게 맡기기", cx);
        if self.active_folder().is_none() {
            return b.child(note("먼저 위 [작업본 · 검증]에서 이 컴퓨터의 설계 작업 폴더를 준비하십시오.", cx));
        }
        b = b.child(note("코드 에이전트와 모델·추론 강도를 바로 고르고 작업을 맡깁니다. 모델 선택기에서 세션 임시 변경(●) 또는 기본값 저장, ★ 즐겨찾기 순환(⌥M)을 쓸 수 있습니다.", cx));

        // Zed / Antigravity 스타일 인라인 에이전트·모델·추론 강도 선택기
        b = b.child(self.model_picker.clone());

        if self.agent == Some("claude")
            && let Some(sid) = &self.last_agent_session_id
        {
            let short = &sid[..sid.len().min(12)];
            b = b.child(Switch::new("resume-claude").label(format!("이전 Claude 대화 이어가기 (--resume {short})")).checked(self.resume_session).on_change(cx.listener(|this, v: &bool, _, cx| {
                this.resume_session = *v;
                cx.notify();
            })));
        }

        // 참고 자료 스테이징 (자료실 + AS-IS 저장소)
        if !self.files.is_empty() || !self.asis_repos.is_empty() {
            let mut ctx_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_sm().text_color(muted).child("참고 자료(.feedev/context/)"));
            for (ix, f) in self.files.iter().take(15).enumerate() {
                let id = f.id.clone();
                let selected = self.selected_files.contains(&id);
                ctx_row = ctx_row.child(Button::new(("ctx-file", ix)).xsmall().label(format!("[{}] {}", f.category, f.name)).selected(selected).disabled(self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.selected_files.remove(&id) {
                        this.selected_files.insert(id.clone());
                    }
                    cx.notify();
                })));
            }
            for (ix, r) in self.asis_repos.iter().enumerate() {
                let id = r.id.clone();
                let selected = self.selected_repos.contains(&id);
                ctx_row = ctx_row.child(Button::new(("ctx-repo", ix)).xsmall().label(format!("[AS-IS] {}", r.path)).selected(selected).disabled(self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.selected_repos.remove(&id) {
                        this.selected_repos.insert(id.clone());
                    }
                    cx.notify();
                })));
            }
            b = b.child(ctx_row);
        }

        // 무엇을 시킬지
        let waiting: Vec<&InboxItem> = self.inbox.iter().filter(|i| !i.withdrawn).collect();
        let mut tasks = h_flex().gap_2().flex_wrap().items_center().child(div().text_sm().text_color(muted).child("할 일")).child(Button::new("task-free").small().label("직접 지시").selected(self.task_session.is_none()).on_click(cx.listener(|this, _, _, cx| {
            this.task_session = None;
            cx.notify();
        })));
        for (ix, item) in waiting.iter().enumerate() {
            let id = item.session_id.clone();
            let label = format!("{} 반영{}", item.session_id, if item.has_response { " (처리 결과 있음)" } else { "" });
            tasks = tasks.child(Button::new(("task", ix)).small().label(label).selected(self.task_session.as_ref() == Some(&item.session_id)).on_click(cx.listener(move |this, _, _, cx| {
                this.task_session = Some(id.clone());
                cx.notify();
            })));
        }
        b = b.child(tasks);

        let same_as = self.effective_same_as(status);
        let versions = self.effective_versions(status);
        match self.task_session.as_ref().and_then(|id| waiting.iter().find(|i| &i.session_id == id)) {
            Some(item) => {
                b = b.child(div().text_sm().child(format!("{} · {} · 기준 버전 {} · 코멘트 {}건", item.session_id, item.title, item.version_id, item.count)));
                if same_as.as_ref() != Some(&item.version_id) {
                    let base = item.version_id.clone();
                    let exists = versions.iter().any(|v| v.id == base);
                    let state = match &same_as {
                        Some(v) => format!("작업본은 지금 {v} 과 같습니다."),
                        None => "작업본에 버전으로 남기지 않은 변경이 있습니다.".into(),
                    };
                    b = b.child(note(format!("{state} 이 세션은 {base} 을 보고 나온 피드백입니다. 뒤의 버전에서 이어서 고칠 것이 아니라면 {base} 로 되돌린 뒤 시작하십시오."), cx));
                    if exists {
                        b = b.child(ui::row().child(Button::new("to-base").xsmall().label(format!("작업본을 {base} 로 되돌리기")).disabled(self.busy || self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                            this.ask_checkout = Some(base.clone());
                            cx.notify();
                        }))));
                    }
                }
            }
            None => b = b.child(Textarea::new(&self.instruction)),
        }

        // 실행 버튼
        let mut actions = ui::row().flex_wrap();
        match &self.running {
            Some(run) => {
                actions = actions.child(div().text_sm().font_semibold().child(format!("{} 이(가) 일하는 중", run.agent_label))).child(Button::new("stop").small().label("멈추기").on_click(cx.listener(|this, _, _, cx| this.stop(cx))));
            }
            None => {
                actions = actions
                    .child(Button::new("run").small().primary().label("실행").disabled(self.agent.is_none() || self.busy).on_click(cx.listener(|this, _, window, cx| match this.prompt(cx) {
                        Ok(prompt) => {
                            let kind = if this.task_session.is_some() { "feedback" } else { "instruction" };
                            let sid = this.task_session.clone();
                            if let Some(session) = &sid
                                && this.v_sessions.read(cx).value().is_empty()
                            {
                                this.v_sessions.update(cx, |state, cx| state.set_value(session.clone(), window, cx));
                            }
                            this.start(kind, sid, prompt, cx);
                        }
                        Err(err) => this.fail(err),
                    })))
                    .child(Button::new("toggle-prompt").small().ghost().label(if self.show_prompt { "지시문 접기" } else { "지시문 보기" }).on_click(cx.listener(|this, _, _, cx| {
                        this.show_prompt = !this.show_prompt;
                        cx.notify();
                    })))
                    .child(Button::new("copy-prompt").small().ghost().label("지시문 복사").on_click(cx.listener(|this, _, _, cx| match this.prompt(cx) {
                        Ok(prompt) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(prompt));
                            this.done("지시문을 복사했습니다. 다른 코드 에이전트를 이 프로젝트 폴더에서 띄워 붙여 넣으면 같은 일을 시킬 수 있습니다.");
                            cx.notify();
                        }
                        Err(err) => this.fail(err),
                    })));
            }
        }
        b = b.child(actions);
        if self.show_prompt && self.running.is_none() {
            let text = self.prompt(cx).unwrap_or_else(|e| e);
            b = b.child(div().p_3().rounded(px(4.)).border_1().border_color(border).text_xs().children(text.lines().map(|l| div().child(if l.is_empty() { " ".to_string() } else { l.to_string() }))));
        }
        if !self.log.is_empty() {
            let shown = &self.log[self.log.len().saturating_sub(200)..];
            b = b.child(div().id("agent-log").max_h(px(320.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(shown.iter().map(|l| div().text_xs().child(l.clone()))));
        }
        if let Some(how) = &self.finished {
            b = b.child(div().text_sm().child(how.clone()));
            if let Some(session) = self.task_session.clone() {
                b = b.child(ui::row().child(Button::new("to-responses").small().label("처리 결과 적기").on_click(cx.listener(move |this, _, window, cx| this.open_responses(session.clone(), window, cx)))).child(note("에이전트가 쓴 초안을 불러옵니다. 그 전에 [설계 검토]에서 작업본을 확인하십시오", cx)));
            }
        }
        b
    }

    fn review_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("교차 모델 독립 리뷰 (전송 판정 · 승인 관문)", cx).child(note(
            "작성 에이전트와 독립된 모델이 AGENTS.md 5절 기준으로 설계 묶음만 검토합니다. data/(세션 기록)와 versions/ 는 묶음에서 제외되며, 외부 전송 전 비밀키·개인정보 스캔과 작업자 승인을 거칩니다.",
            cx,
        ));

        // 리뷰어 선택 (교차 계열 권장 그룹 + 동일 계열 그룹)
        if self.reviewers.is_empty() {
            b = b.child(note("쓸 수 있는 리뷰어가 없습니다. 좌측 하단 [환경설정 (⌘,)] → [모델 · 공급자] 또는 [코드 에이전트]에서 설정하십시오.", cx));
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
            let settings = local_settings::load();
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
            b = b.child(note("주의: 작성 에이전트와 같은 공급자 계열입니다. 교차 검증 효과를 높이려면 다른 계열의 모델(예: Codex, Gemini, OpenAI, 로컬 Ollama)을 고르십시오.", cx));
        }

        // 1단계: 전송 판정
        b = b.child(
            ui::row()
                .child(Button::new("review-scan").small().label(if self.review_busy { "확인 중" } else { "1. 전송 판정 실행" }).disabled(self.review_busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.scan_for_review(cx))))
                .child(note("전송할 설계 파일 목록, 크기, SHA-256 지문, 비밀키·실제 전화번호·주민번호 패턴을 확인합니다", cx)),
        );

        if let Some(scan) = &self.review_scan {
            let short_digest = &scan.digest[..scan.digest.len().min(16)];
            let kb = (scan.total_bytes + 1023) / 1024;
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
            let strict_local = local_settings::load().policy.strict_local_review_approval;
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
                r_actions = r_actions.child(Button::new("fix-review").small().primary().label("지적 사항을 작성 에이전트에게 수정 맡기기").disabled(self.running.is_some() || self.busy).on_click(cx.listener(move |this, _, _, cx| this.start("review-fix", None, prompt.clone(), cx))));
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

        let mut b = card("버전 · 문서 내보내기", cx).child(note("버전은 한번 만들면 고치지 않습니다. 피드백 세션은 버전을 기준으로 열립니다. 작업본을 [설계 검토]에서 확인한 뒤에 만드십시오.", cx));
        if has_design && can_mutate {
            b = b
                .child(h_flex().gap_3().items_end().child(div().w(px(140.)).child(field("이름", Input::new(&self.v_id), cx))).child(div().flex_1().child(field("설명", Input::new(&self.v_title), cx))))
                .child(h_flex().gap_3().items_end().child(div().w(px(140.)).child(field("기준 버전", Input::new(&self.v_based), cx))).child(div().flex_1().child(field("반영한 세션", Input::new(&self.v_sessions), cx))).child(div().flex_1().child(field("메모", Input::new(&self.v_note), cx))))
                .child(ui::row().child(Button::new("snapshot").small().primary().label(if self.local_workspace_mode() { "로컬 버전 만들기" } else { "버전 만들기" }).disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, window, cx| this.snapshot(window, cx)))).child(note("검사를 통과해야 만들어집니다", cx)));
        }
        if let Some(id) = &self.ask_checkout {
            let dirty = has_design && same_as.is_none();
            let text = if dirty { format!("작업본을 {id} 의 내용으로 바꿉니다. 버전으로 남기지 않은 변경은 사라집니다. 되돌릴 수 없습니다.") } else { format!("작업본을 {id} 의 내용으로 바꿉니다.") };
            let id = id.clone();
            b = b.child(v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(div().text_sm().child(text)).child(ui::row().child(Button::new("checkout-ok").small().primary().label(if dirty { "변경을 버리고 되돌리기" } else { "되돌리기" }).disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| this.checkout(id.clone(), dirty, window, cx)))).child(Button::new("checkout-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                this.ask_checkout = None;
                cx.notify();
            })))));
        }
        for (ix, v) in versions.iter().rev().enumerate() {
            let id = v.id.clone();
            let based = v.based_on.as_ref().map(|b| format!("기준 {b}")).unwrap_or_else(|| "기준 없음".into());
            let sessions = if v.sessions.is_empty() { String::new() } else { format!(" · 세션 {}", v.sessions.join(", ")) };
            let mut row = h_flex()
                .gap_2()
                .items_start()
                .py_2()
                .border_t_1()
                .border_color(border)
                .child(div().w(px(70.)).flex_shrink_0().text_sm().font_semibold().child(v.id.clone()))
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().child(v.title.clone())).child(div().text_xs().text_color(muted).child(format!("{} · {based}{sessions}", v.created_at.get(..10).unwrap_or(&v.created_at)))))
                .children((same_as.as_ref() == Some(&v.id)).then(|| chip("작업본과 같음", cx)));
            if can_mutate {
                row = row.child(Button::new(("checkout", ix)).xsmall().ghost().label("되돌리기").disabled(self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                    this.ask_checkout = Some(id.clone());
                    cx.notify();
                })));
            }
            let export_id = v.id.clone();
            let html_id = v.id.clone();
            row = row
                .child(Button::new(("export", ix)).xsmall().ghost().label("Markdown").disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| this.export(export_id.clone(), window, cx))))
                .child(Button::new(("export-html", ix)).xsmall().ghost().label("HTML 한 파일").disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| this.export_html(html_id.clone(), window, cx))));
            b = b.child(row);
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
                row = row.child(Switch::new("export-shots").label("HTML에 화면 그림 포함(--shots)").checked(self.export_shots).on_change(cx.listener(|this, v: &bool, _, cx| {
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
        let mut b = card("처리 결과", cx).child(note("확정한 세션의 코멘트마다 어떻게 처리했는지 적습니다. 회의용 보기에 그대로 나오므로 내부 표기 없이 적습니다.", cx));
        let waiting: Vec<&InboxItem> = self.inbox.iter().filter(|i| !i.withdrawn).collect();
        if waiting.is_empty() {
            return b.child(note("확정해 공유한 세션이 아직 없습니다", cx));
        }
        let mut row = h_flex().gap_2().flex_wrap();
        for (ix, item) in waiting.iter().enumerate() {
            let id = item.session_id.clone();
            let label = format!("{}{}", item.session_id, if item.has_response { " · 적음" } else { " · 반영 전" });
            row = row.child(Button::new(("resp", ix)).small().label(label).selected(self.resp_session.as_ref().map(|s| &s.id) == Some(&item.session_id)).on_click(cx.listener(move |this, _, window, cx| this.open_responses(id.clone(), window, cx))));
        }
        b = b.child(row);
        let Some(session) = &self.resp_session else { return b };
        if !can_save {
            return b.child(note("로컬 작업 공간을 먼저 준비하면 처리 결과를 저장해 PR 로 올릴 수 있습니다.", cx));
        }
        b = b
            .child(div().text_sm().child(format!("{} · {} · 기준 버전 {}", session.id, session.title, session.version_id)))
            .child(h_flex().gap_3().items_end().child(div().flex_1().child(field("작업 요약", Input::new(&self.resp_plan), cx))).child(div().w(px(160.)).child(field("결과 버전", Input::new(&self.resp_version), cx))));
        for (ix, r) in self.resp_rows.iter().enumerate() {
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
                    .child(h_flex().gap_2().items_center().child(div().text_sm().font_semibold().child(r.id.clone())).child(div().flex_1().min_w_0().text_xs().text_color(muted).child(r.place.clone())).child(statuses))
                    .child(div().text_sm().child(r.text.clone()))
                    .child(Textarea::new(&r.note))
                    .children((!r.refs.is_empty()).then(|| div().text_xs().text_color(muted).child(format!("바뀐 항목: {}", r.refs.join(", "))))),
            );
        }
        b.child(
            ui::row()
                .child(Button::new("save-responses").small().primary().label(if self.local_workspace_mode() { "로컬에 처리 결과 저장" } else { "처리 결과 저장" }).disabled(self.busy || self.resp_rows.is_empty()).on_click(cx.listener(|this, _, window, cx| this.save_responses(window, cx))))
                .child(note("결과 버전은 먼저 만들어 두어야 합니다", cx)),
        )
    }

    fn git_submit_card(&self, cx: &mut Context<Self>) -> Div {
        let mut b = card("Git 저장소에 올리기 (새 가지 · PR / MR)", cx).child(note(
            "로컬 작업 공간에서 바뀐 design/ 파일과(선택) 새 버전·처리 결과를 서버에서 다시 검사한 뒤 새 가지로 푸시하고 병합 요청(PR/MR)을 만듭니다. 기준 가지에는 직접 올리지 않습니다.",
            cx,
        ));
        b = b
            .child(h_flex().gap_3().items_end().child(div().w(px(260.)).child(field("새 가지 이름", Input::new(&self.pr_branch), cx))).child(div().flex_1().child(field("PR / MR 제목", Input::new(&self.pr_title), cx))))
            .child(h_flex().gap_3().items_end().child(div().w(px(200.)).child(field("포함할 새 버전(선택)", Input::new(&self.pr_version), cx))).child(div().w(px(220.)).child(field("포함할 처리 결과 세션(선택)", Input::new(&self.pr_session), cx))).child(div().flex_1().child(field("설명(선택)", Input::new(&self.pr_desc), cx))))
            .child(ui::row().child(Button::new("submit-pr").small().primary().label(if self.busy { "올리는 중" } else { "검사 후 새 가지로 올리고 PR 만들기" }).disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.submit_pr(cx)))));
        if let Some(sub) = &self.last_submission {
            let mut row = ui::row().flex_wrap().child(chip(format!("가지: {}", sub.branch), cx)).child(div().text_xs().child(format!("커밋 {}", &sub.commit[..sub.commit.len().min(8)])));
            if !sub.change_url.is_empty() {
                let url = sub.change_url.clone();
                row = row.child(Button::new("open-pr").xsmall().label(format!("PR #{} 열기", sub.change_number)).on_click(move |_, _, cx| cx.open_url(&url)));
            }
            b = b.child(row);
        }
        b
    }

    fn history_card(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("실행 · 독립 리뷰 이력", cx);
        if self.runs.is_empty() && self.reviews.is_empty() {
            return b.child(note("아직 기록된 에이전트 실행이나 독립 리뷰 이력이 없습니다.", cx));
        }
        if !self.runs.is_empty() {
            b = b.child(div().text_sm().font_semibold().child(format!("최근 에이전트 실행 {}건", self.runs.len())));
            for r in self.runs.iter().take(10) {
                let cost = r.cost_usd.map(|c| format!(" · ${c:.2}")).unwrap_or_default();
                let turns = r.turns.map(|t| format!(" · {t}턴")).unwrap_or_default();
                let secs = (r.duration_ms as f64) / 1000.0;
                let check_label = match r.check_passed {
                    Some(true) => " · 검사 통과",
                    Some(false) => " · 검사 실패",
                    None => "",
                };
                b = b.child(
                    h_flex()
                        .gap_2()
                        .py_1()
                        .border_t_1()
                        .border_color(border)
                        .child(chip(r.status.clone(), cx))
                        .child(chip(r.kind.clone(), cx))
                        .child(div().flex_1().min_w_0().text_xs().child(format!("{} {} · {secs:.0}초{turns}{cost}{check_label} · 변경 {}건", r.agent_id, r.model, r.changed_files.len())))
                        .child(div().text_xs().text_color(muted).child(format!("{} · {}", r.user_name, r.created_at.get(..16).unwrap_or(&r.created_at)))),
                );
            }
        }
        if !self.reviews.is_empty() {
            b = b.child(div().pt_2().text_sm().font_semibold().child(format!("최근 교차 모델 독립 리뷰 {}건", self.reviews.len())));
            for (ix, rv) in self.reviews.iter().take(10).enumerate() {
                let md = rv.markdown.clone();
                let digest = &rv.bundle_digest[..rv.bundle_digest.len().min(10)];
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
}

impl Drop for WorkView {
    fn drop(&mut self) {
        if let Some(run) = &self.running {
            run.handle.stop();
        }
    }
}

impl Render for WorkView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = ui::page("work", "설계 작업", cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(text) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).text_sm().child(text.clone()));
        }
        let Some(status) = self.status.clone() else {
            return page.child(note(if self.error.is_some() { "" } else { "불러오는 중" }, cx));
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
        page
    }
}

#[cfg(test)]
mod tests {
    use super::{DRAFT_DIR, draft_file, feedback_prompt, fix_prompt, instruction_prompt, read_draft};

    #[test]
    fn prompts_say_what_to_read_and_what_not_to_touch() {
        let p = feedback_prompt("S-20261122-01");
        assert!(p.starts_with("이 폴더는 FEEDEV 프로젝트의 설계 원본이다. 먼저 AGENTS.md"));
        assert!(p.contains("data/inbox/S-20261122-01.md") && p.contains(".feedev/responses-S-20261122-01.json"));
        assert!(p.contains("{\"plan\":\"<한 줄 요약>\",\"items\":{\"C-001\":{\"status\":\"반영\""));
        assert!(p.contains("versions/ 와 data/ 는 고치지 않는다") && p.contains("새 버전은 만들지 않는다"));
        let p = instruction_prompt("  로그인 화면을 만든다  ");
        assert!(p.contains("할 일:\n로그인 화면을 만든다\n\n지킬 것"));
        let errors: Vec<String> = (0..70).map(|i| format!("오류 {i}")).collect();
        let p = fix_prompt(&errors);
        assert!(p.contains("오류가 70건") && p.contains("- 오류 59") && !p.contains("- 오류 60") && p.contains("(그 밖에 10건)"));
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
