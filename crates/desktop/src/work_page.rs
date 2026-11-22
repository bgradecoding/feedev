//! 설계 작업. 확정된 피드백을 받아 설계를 고치고, 새 버전으로 남기고, 코멘트별 처리 결과를 적는 곳이다.
//! 기존 도구에서는 작업자가 저장소에서 코드 에이전트를 띄우고 `tools/check.mjs`, `tools/version.mjs`를 돌려 하던 일이다.
//!
//!   1. 작업본: 지금 상태(어느 버전과 같은지), 검사
//!   2. 에이전트에게 맡기기: 확정된 피드백 세션을 반영하게 하거나 직접 지시한다. 이 컴퓨터의 코드 에이전트가 프로젝트 폴더에서 돈다
//!   3. 버전: 화면을 확인한 뒤 사람이 만든다. 이전 버전으로 되돌릴 수도 있다
//!   4. 처리 결과: 코멘트마다 반영 · 보류 · 범위 검토와 그 글. 고객에게 그대로 보인다
//!   5. 문서 내보내기
//!
//! 에이전트는 사용자가 [실행]을 눌렀을 때만 돌고, 프로젝트 폴더 안의 파일만 고친다. 검사는 에이전트가 아니라 앱(서버)이 돌린다.
//! 새 버전은 에이전트가 만들지 않는다. 사람이 [설계 검토]에서 작업본을 확인한 뒤 여기서 만든다.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use feedev_core::{CheckResult, DesignStatus, InboxItem, ProjectDetail, RESPONSE_STATUSES, Responses, design::version::NewVersion, perm, review::Session};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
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
    ui::{self, chip, error_banner, field, note},
};

const MAX_LOG: usize = 600;
/// 에이전트 한 번의 작업에 주는 시간. 넘으면 멈춘다
const WORK_TIMEOUT: Duration = Duration::from_secs(40 * 60);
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

/// 에이전트가 써 둔 처리 결과 초안을 읽는다. 없거나 모양이 틀리면 없는 것으로 본다(초안일 뿐이다)
pub fn read_draft(folder: &Path, session: &str) -> Option<Responses> {
    // 세션 번호가 파일 이름에 들어간다. 번호 모양이 아니면 읽지 않는다(폴더 밖을 가리키지 못하게)
    if !feedev_core::design::version::valid_id(session) {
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
    /// 이 코멘트로 바뀐 항목의 번호(에이전트의 초안이나 앞서 저장한 것에서 온다)
    refs: Vec<String>,
}

struct Running {
    handle: WorkHandle,
    agent: &'static str,
}

pub struct WorkView {
    api: Api,
    slug: String,
    permissions: Vec<String>,
    status: Option<DesignStatus>,
    check: Option<CheckResult>,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
    // 버전
    v_id: Entity<InputState>,
    v_title: Entity<InputState>,
    v_based: Entity<InputState>,
    v_sessions: Entity<InputState>,
    v_note: Entity<InputState>,
    /// 되돌리기를 한 번 더 묻는 중인 버전
    ask_checkout: Option<String>,
    // 에이전트
    found: Vec<(&'static str, Detected)>,
    scanned: bool,
    agent: Option<&'static str>,
    inbox: Vec<InboxItem>,
    /// 반영하게 할 세션. 없으면 직접 지시
    task_session: Option<String>,
    instruction: Entity<TextareaState>,
    show_prompt: bool,
    running: Option<Running>,
    log: Vec<String>,
    /// 마지막 실행이 어떻게 끝났는지
    finished: Option<String>,
    // 처리 결과
    resp_session: Option<Session>,
    resp_rows: Vec<ResponseRow>,
    resp_plan: Entity<InputState>,
    resp_version: Entity<InputState>,
    // 내보내기
    export_internal: bool,
}

impl WorkView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            api,
            slug: project.summary.slug,
            permissions: project.permissions,
            status: None,
            check: None,
            error: None,
            notice: None,
            busy: false,
            v_id: cx.new(|cx| InputState::new(window, cx).placeholder("예: v0.2")),
            v_title: cx.new(|cx| InputState::new(window, cx).placeholder("무엇이 바뀐 버전인지. 예: 1차 협의 반영")),
            v_based: cx.new(|cx| InputState::new(window, cx).placeholder("기준 버전(없으면 비움)")),
            v_sessions: cx.new(|cx| InputState::new(window, cx).placeholder("반영한 세션. 쉼표로 이음(없으면 비움)")),
            v_note: cx.new(|cx| InputState::new(window, cx).placeholder("메모(선택)")),
            ask_checkout: None,
            found: Vec::new(),
            scanned: false,
            agent: None,
            inbox: Vec::new(),
            task_session: None,
            instruction: cx.new(|cx| TextareaState::new(window, cx).rows(5).placeholder("에이전트에게 시킬 일. 예: 자료실의 요구사항을 바탕으로 로그인 화면과 회원가입 화면의 초안을 만들고, 원본에 요구사항·기능·프로세스를 함께 적는다")),
            show_prompt: false,
            running: None,
            log: Vec::new(),
            finished: None,
            resp_session: None,
            resp_rows: Vec::new(),
            resp_plan: cx.new(|cx| InputState::new(window, cx).placeholder("작업 요약. 예: 코멘트 3건 반영, 1건 범위 검토")),
            resp_version: cx.new(|cx| InputState::new(window, cx).placeholder("결과 버전. 예: v0.2")),
            export_internal: false,
        };
        this.refresh(window, cx);
        this.scan(cx);
        #[cfg(debug_assertions)]
        this.dev_script(window, cx);
        this
    }

    fn can(&self, permission: &str) -> bool {
        feedev_core::has(&self.permissions, permission)
    }
    fn fail(&mut self, err: String) {
        #[cfg(debug_assertions)]
        eprintln!("[dev] 설계 작업 오류: {err}");
        self.busy = false;
        self.notice = None;
        self.error = Some(err);
    }
    fn done(&mut self, notice: impl Into<String>) {
        let notice = notice.into();
        #[cfg(debug_assertions)]
        eprintln!("[dev] 설계 작업: {notice}");
        self.busy = false;
        self.error = None;
        self.notice = Some(notice);
    }

    /// 에이전트가 일할 폴더. 서버가 이 컴퓨터에서 돌 때만 프로젝트 폴더를 직접 쓴다
    fn local_folder(&self) -> Option<PathBuf> {
        let folder = self.status.as_ref()?.folder.as_ref()?;
        (self.api.is_local() && Path::new(folder).is_dir()).then(|| PathBuf::from(folder))
    }

    // ---- 불러오기 -----------------------------------------------------------

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run_in(window, cx, move || Ok((api.design_status(&slug)?, api.inbox(&slug).unwrap_or_default())), |this, res, window, cx| match res {
            Ok((status, inbox)) => {
                #[cfg(debug_assertions)]
                eprintln!("[dev] 설계 작업 상태: {} · 작업 가능 {} · 작업본 {} · 같은 버전 {:?} · 버전 {}개 · 만들 수 있음 {} · 확정된 피드백 {}건", status.source, status.can_work, status.has_design, status.same_as, status.versions.len(), status.can_init, inbox.len());
                // 버전 만들기의 기준 버전은 가장 뒤의 버전으로 채워 둔다
                if this.v_based.read(cx).value().is_empty()
                    && let Some(last) = status.versions.last() {
                        let id = last.id.clone();
                        this.v_based.update(cx, |state, cx| state.set_value(id, window, cx));
                    }
                this.status = Some(status);
                this.inbox = inbox;
            }
            Err(err) => this.fail(err),
        });
    }

    /// 작업을 맡길 수 있는 에이전트를 찾는다
    fn scan(&mut self, cx: &mut Context<Self>) {
        ui::run(
            cx,
            || {
                let settings = local_settings::load();
                let dirs = agents::search_dirs();
                let found: Vec<(&'static str, Detected)> = agents::AGENTS.iter().filter(|def| !def.work_args.is_empty()).map(|def| (def.id, agents::detect(def, &settings.agent(def.id), &dirs))).collect();
                Ok((found, settings.default_agent))
            },
            |this, res, _| {
                if let Ok((found, default)) = res {
                    let usable = |id: &str| found.iter().any(|(a, d)| *a == id && d.path.is_some() && d.problem.is_empty());
                    this.agent = found.iter().map(|(id, _)| *id).find(|id| *id == default && usable(id)).or_else(|| found.iter().map(|(id, _)| *id).find(|id| usable(id)));
                    #[cfg(debug_assertions)]
                    eprintln!("[dev] 작업을 맡길 수 있는 에이전트: {:?} · 고른 것 {:?}", found.iter().map(|(id, d)| format!("{id}={}", if d.path.is_some() { d.version.as_str() } else { "없음" })).collect::<Vec<_>>(), this.agent);
                    this.found = found;
                }
                this.scanned = true;
            },
        );
    }

    // ---- 작업본 · 버전 -------------------------------------------------------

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
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.design_check(&slug), |this, res, _| match res {
            Ok(result) => {
                #[cfg(debug_assertions)]
                eprintln!("[dev] 검사: {} {:?}", result.summary, result.errors.iter().take(3).collect::<Vec<_>>());
                this.busy = false;
                this.check = Some(result);
            }
            Err(err) => this.fail(err),
        });
    }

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
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run_in(window, cx, move || api.design_snapshot(&slug, &body), |this, res, window, cx| match res {
            Ok(manifest) => {
                this.done(format!("버전 {} 을 만들었습니다. 이제 [설계 검토]에서 이 버전으로 피드백 세션을 열 수 있습니다.", manifest.id));
                for input in [&this.v_id, &this.v_title, &this.v_sessions, &this.v_note] {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                // 다음 버전의 기준과 처리 결과의 결과 버전을 방금 만든 것으로 채운다
                let id = manifest.id.clone();
                this.v_based.update(cx, |state, cx| state.set_value(id.clone(), window, cx));
                this.resp_version.update(cx, |state, cx| state.set_value(id, window, cx));
                this.check = None;
                this.refresh(window, cx);
            }
            Err(err) => {
                this.fail(err);
                // 검사에 걸려 만들지 못했으면 무엇이 걸렸는지 바로 보인다
                this.run_check(cx);
            }
        });
    }

    fn checkout(&mut self, id: String, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.ask_checkout = None;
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

    fn start(&mut self, prompt: String, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(folder) = self.local_folder() else { return self.fail("이 컴퓨터에서 프로젝트 폴더를 찾지 못했습니다".into()) };
        let Some(def) = self.agent.and_then(agents::agent) else { return self.fail("작업을 맡길 에이전트가 없습니다. [이 컴퓨터] → [코드 에이전트 연결]에서 확인하십시오".into()) };
        let Some(program) = self.found.iter().find(|(id, _)| *id == def.id).and_then(|(_, d)| d.path.clone()) else { return self.fail(format!("{} 의 실행 파일을 찾지 못했습니다", def.label)) };
        let settings = local_settings::load();
        let agent_settings = settings.agent(def.id);
        let connection = settings.connection(&agent_settings.llm).cloned();
        let key = match &connection {
            Some(conn) => match local_settings::key_for(&SecretStore::current(), conn) {
                Ok((key, _)) => key,
                Err(err) => return self.fail(err),
            },
            None => String::new(),
        };
        let plan = match agents::plan_work(def, &agent_settings, &prompt, connection.as_ref().map(|c| (c, key.as_str()))) {
            Ok(plan) => plan,
            Err(err) => return self.fail(err),
        };
        // 처리 결과 초안을 둘 자리를 먼저 만든다
        let _ = std::fs::create_dir_all(folder.join(DRAFT_DIR));
        self.error = None;
        self.notice = None;
        self.finished = None;
        self.check = None;
        self.log = vec![format!("$ {}", plan.display), format!("폴더: {}", folder.display())];
        #[cfg(debug_assertions)]
        eprintln!("[dev] 에이전트 실행: {} · 폴더 {}", plan.display, folder.display());
        let (rx, handle) = agents::start_work(program, plan, folder, agents::search_dirs(), WORK_TIMEOUT, agents::renderer(def.id));
        self.running = Some(Running { handle, agent: def.label });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn on_event(&mut self, event: WorkEvent, cx: &mut Context<Self>) {
        match event {
            WorkEvent::Line(line) => {
                #[cfg(debug_assertions)]
                if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
                    eprintln!("[dev] 에이전트: {}", line.chars().take(200).collect::<String>());
                }
                self.log.push(line);
                if self.log.len() > MAX_LOG {
                    let cut = self.log.len() - MAX_LOG;
                    self.log.drain(..cut);
                }
            }
            WorkEvent::Done { ok, code, millis, stopped } => {
                let agent = self.running.take().map(|r| r.agent).unwrap_or("에이전트");
                let seconds = millis as f64 / 1000.0;
                let how = match (ok, stopped, code) {
                    (true, _, _) => format!("{agent} 의 작업이 끝났습니다({seconds:.0}초). 검사를 돌립니다."),
                    (false, true, _) => format!("{agent} 의 작업을 멈췄습니다({seconds:.0}초). 고치던 파일이 남아 있을 수 있습니다."),
                    (false, false, Some(code)) => format!("{agent} 이(가) 오류로 끝났습니다(종료 코드 {code}, {seconds:.0}초). 위의 출력을 확인하십시오."),
                    (false, false, None) => format!("{agent} 을(를) 실행하지 못했습니다."),
                };
                #[cfg(debug_assertions)]
                eprintln!("[dev] 에이전트 끝: {how}");
                self.finished = Some(how);
                // 끝나면 앱이 검사를 돌리고, 처리 결과 초안이 있으면 불러온다
                self.run_check(cx);
                self.reload_status(cx);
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
        });
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &self.running {
            run.handle.stop();
            self.log.push("멈추는 중…".into());
            cx.notify();
        }
    }

    // ---- 처리 결과 -----------------------------------------------------------

    /// 처리 결과를 적을 세션을 연다. 이미 적은 것이 있으면 그것으로, 없으면 에이전트의 초안으로 채운다
    fn open_responses(&mut self, session: String, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let folder = self.local_folder();
        ui::run_in(window, cx, move || api.session(&slug, &session), move |this, res, window, cx| match res {
            Ok(session) => {
                let saved: Option<Responses> = session.responses.clone().and_then(|v| serde_json::from_value(v).ok());
                let draft = folder.as_deref().and_then(|f| read_draft(f, &session.id));
                let from_draft = saved.is_none() && draft.is_some();
                let source = saved.or(draft).unwrap_or_default();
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
                #[cfg(debug_assertions)]
                eprintln!("[dev] 처리 결과 열기: {} · 코멘트 {}건 · 초안에서 채움 {from_draft}", session.id, this.resp_rows.len());
                this.notice = from_draft.then(|| "에이전트가 쓴 초안으로 채웠습니다. 고객에게 그대로 보이는 글이니 읽고 고친 뒤 저장하십시오.".to_string());
                this.error = None;
                this.resp_session = Some(session);
            }
            Err(err) => this.fail(err),
        });
    }

    fn save_responses(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.resp_session.as_ref().map(|s| s.id.clone()) else { return };
        let version = self.resp_version.read(cx).value().trim().to_string();
        let mut items = serde_json::Map::new();
        for row in &self.resp_rows {
            let status = RESPONSE_STATUSES[row.status];
            let mut item = json!({ "status": status, "note": row.note.read(cx).value().trim() });
            // 반영한 코멘트에는 반영한 버전을 함께 적는다
            if status == "반영" && !version.is_empty() {
                item["version"] = json!(version);
            }
            if !row.refs.is_empty() {
                item["refs"] = json!(row.refs);
            }
            items.insert(row.id.clone(), item);
        }
        let body = Responses { session_id: session.clone(), plan: self.resp_plan.read(cx).value().trim().to_string(), result_version: version, responded_at: String::new(), items };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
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

    // ---- 문서 내보내기 --------------------------------------------------------

    fn export(&mut self, version: String, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("이 폴더에 내보내기".into()) });
        let (api, slug, internal) = (self.api.clone(), self.slug.clone(), self.export_internal);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                this.busy = true;
                ui::run(cx, move || write_export(&api, &slug, &version, internal, &folder), |this, res, _| match res {
                    Ok(text) => this.done(text),
                    Err(err) => this.fail(err),
                });
            });
        })
        .detach();
    }

    // ---- 개발 중 확인용(배포용 빌드에는 들어가지 않는다) ----------------------------

    /// `FEEDEV_DEV_WORK` 에 적은 일을 차례로 한다(`;;` 로 나눈다). 앞의 일이 끝나기를 기다렸다가 다음 일을 한다:
    /// `init` · `check` · `snapshot:<이름>|<설명>` · `checkout:<버전>` · `agent:<지시>` · `feedback:<세션>` · `responses:<세션>` · `save-responses`
    #[cfg(debug_assertions)]
    fn dev_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(script) = std::env::var("FEEDEV_DEV_WORK") else { return };
        let steps: Vec<String> = script.split(";;").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        cx.spawn_in(window, async move |this, cx| {
            for step in steps {
                // 상태를 받았고, 하던 일이 없고, 에이전트를 다 찾았을 때 다음 일을 한다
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
            "agent" => self.start(instruction_prompt(arg), cx),
            "feedback" => {
                self.task_session = Some(arg.to_string());
                self.start(feedback_prompt(arg), cx);
            }
            "responses" => self.open_responses(arg.to_string(), window, cx),
            "save-responses" => self.save_responses(cx),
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
        let mut b = card("작업본", cx);
        if let Some(folder) = &status.folder {
            b = b.child(div().text_sm().text_color(muted).child(format!("폴더: {folder}")));
        }
        if !status.can_work {
            let why = if status.source == "git" {
                "설계 원본을 Git 저장소에서 받는 프로젝트입니다. 작업은 저장소에서 하고, 병합한 뒤 [저장소]에서 다시 받으면 새 버전이 여기에 나타납니다."
            } else {
                "이 프로젝트에는 설계 폴더가 없습니다. 시스템 관리자가 [프로젝트 설정]에서 폴더를 정하거나 [저장소]에서 설계 저장소를 연결해야 합니다."
            };
            return b.child(note(why, cx));
        }
        if !status.has_design {
            b = b.child(note("이 폴더에는 아직 설계 원본(design/)이 없습니다.", cx));
            if status.can_init {
                b = b
                    .child(note("설계 원본을 만들면 쓰는 규칙(AGENTS.md)과 예시 화면 하나가 든 가장 작은 한 벌이 놓입니다. 그 뒤에 에이전트에게 실제 화면과 문서를 쓰게 합니다. 폴더에 이미 있는 파일은 건드리지 않습니다.", cx))
                    .child(ui::row().child(Button::new("init").primary().label("설계 원본 만들기").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.init(window, cx)))));
            } else {
                b = b.child(note("설계 원본은 프로젝트 설정 권한이 있는 사람이 만듭니다.", cx));
            }
            return b;
        }
        let state = match &status.same_as {
            Some(v) => format!("버전 {v} 과 같습니다(버전으로 남기지 않은 변경이 없습니다)."),
            None if status.versions.is_empty() => "아직 버전이 없습니다. 화면을 확인한 뒤 첫 버전을 만드십시오.".into(),
            None => "버전으로 남기지 않은 변경이 있습니다.".into(),
        };
        b = b.child(div().text_sm().child(state));
        if !status.show_work {
            b = b.child(note("작업본이 [설계 검토]에 보이지 않게 되어 있습니다. [프로젝트 설정]에서 '작업본 보이기'를 켜면 내부용 보기에서 확인할 수 있습니다.", cx));
        }
        b = b.child(ui::row().child(Button::new("check").small().label(if self.busy { "하는 중" } else { "검사" }).disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, _, cx| this.run_check(cx)))).child(note("원본과 화면이 맞는지, 설명이 빠지거나 끊긴 연결이 없는지, 고객에게 보이는 글에 내부 표기가 없는지 봅니다", cx)));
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
                b = b.child(div().id("check-errors").max_h(px(260.)).overflow_y_scroll().child(list));
                if self.local_folder().is_some() && self.agent.is_some() {
                    let errors = check.errors.clone();
                    b = b.child(ui::row().child(Button::new("fix").small().label("오류를 에이전트에게 고치게 하기").disabled(self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| this.start(fix_prompt(&errors), cx)))));
                }
            }
        }
        b
    }

    fn agent_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("에이전트에게 맡기기", cx);
        if self.local_folder().is_none() {
            let why = if self.api.is_local() { "프로젝트 폴더가 이 컴퓨터에 없습니다." } else { "서버가 다른 컴퓨터에 있어 프로젝트 폴더를 여기서 고칠 수 없습니다. 지금은 이 컴퓨터에서 도는 서버의 프로젝트만 에이전트에게 맡길 수 있습니다." };
            return b.child(note(why, cx));
        }
        b = b.child(note("이 컴퓨터의 코드 에이전트가 프로젝트 폴더에서 일합니다. 폴더 안의 파일만 고치고, 명령 실행과 웹 접근은 주지 않습니다. 에이전트의 계정으로 모델에 요청이 나갑니다.", cx));

        // 에이전트
        let mut agents_row = h_flex().gap_2().flex_wrap().items_center().child(div().text_sm().text_color(muted).child("에이전트"));
        if !self.scanned {
            agents_row = agents_row.child(note("찾는 중", cx));
        }
        for (ix, (id, detected)) in self.found.iter().enumerate() {
            let Some(def) = agents::agent(id) else { continue };
            let usable = detected.path.is_some() && detected.problem.is_empty();
            let id: &'static str = def.id;
            let label = if usable { format!("{} {}", def.label, detected.version) } else { format!("{} (없음)", def.label) };
            agents_row = agents_row.child(Button::new(("agent", ix)).small().label(label).selected(self.agent == Some(id)).disabled(!usable || self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                this.agent = Some(id);
                cx.notify();
            })));
        }
        b = b.child(agents_row);
        if self.scanned && self.agent.is_none() {
            b = b.child(note("작업을 맡길 수 있는 에이전트(Claude Code, Codex)를 찾지 못했습니다. [이 컴퓨터] → [코드 에이전트 연결]에서 설치와 자리를 확인하십시오. 다른 에이전트를 쓰려면 아래 지시문을 복사해 그 도구에 직접 주십시오.", cx));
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
        match self.task_session.as_ref().and_then(|id| waiting.iter().find(|i| &i.session_id == id)) {
            Some(item) => {
                b = b.child(div().text_sm().child(format!("{} · {} · 기준 버전 {} · 코멘트 {}건", item.session_id, item.title, item.version_id, item.count)));
                // 반영은 그 세션의 기준 버전 형상에서 시작한다
                if status.same_as.as_ref() != Some(&item.version_id) {
                    let base = item.version_id.clone();
                    let exists = status.versions.iter().any(|v| v.id == base);
                    let state = match &status.same_as {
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

        // 실행
        let mut actions = ui::row().flex_wrap();
        match &self.running {
            Some(run) => {
                actions = actions.child(div().text_sm().font_semibold().child(format!("{} 이(가) 일하는 중", run.agent))).child(Button::new("stop").small().label("멈추기").on_click(cx.listener(|this, _, _, cx| this.stop(cx))));
            }
            None => {
                actions = actions
                    .child(Button::new("run").small().primary().label("실행").disabled(self.agent.is_none() || self.busy).on_click(cx.listener(|this, _, window, cx| match this.prompt(cx) {
                        Ok(prompt) => {
                            // 이 세션을 반영한 버전을 만들 때 적을 수 있게 '반영한 세션'을 채워 둔다
                            if let Some(session) = this.task_session.clone()
                                && this.v_sessions.read(cx).value().is_empty() {
                                    this.v_sessions.update(cx, |state, cx| state.set_value(session, window, cx));
                                }
                            this.start(prompt, cx)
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
            // 끝에서부터 보이게 뒤의 줄만 그린다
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

    fn versions_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut b = card("버전", cx).child(note("버전은 한번 만들면 고치지 않습니다. 피드백 세션은 버전을 기준으로 열립니다. 작업본을 [설계 검토]에서 확인한 뒤에 만드십시오.", cx));
        if status.has_design {
            b = b
                .child(h_flex().gap_3().items_end().child(div().w(px(140.)).child(field("이름", Input::new(&self.v_id), cx))).child(div().flex_1().child(field("설명", Input::new(&self.v_title), cx))))
                .child(h_flex().gap_3().items_end().child(div().w(px(140.)).child(field("기준 버전", Input::new(&self.v_based), cx))).child(div().flex_1().child(field("반영한 세션", Input::new(&self.v_sessions), cx))).child(div().flex_1().child(field("메모", Input::new(&self.v_note), cx))))
                .child(ui::row().child(Button::new("snapshot").small().primary().label("버전 만들기").disabled(self.busy || self.running.is_some()).on_click(cx.listener(|this, _, window, cx| this.snapshot(window, cx)))).child(note("검사를 통과해야 만들어집니다", cx)));
        }
        if let Some(id) = &self.ask_checkout {
            let dirty = status.has_design && status.same_as.is_none();
            let text = if dirty { format!("작업본을 {id} 의 내용으로 바꿉니다. 버전으로 남기지 않은 변경은 사라집니다. 되돌릴 수 없습니다.") } else { format!("작업본을 {id} 의 내용으로 바꿉니다.") };
            let id = id.clone();
            b = b.child(v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(div().text_sm().child(text)).child(ui::row().child(Button::new("checkout-ok").small().primary().label(if dirty { "변경을 버리고 되돌리기" } else { "되돌리기" }).disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| this.checkout(id.clone(), dirty, window, cx)))).child(Button::new("checkout-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                this.ask_checkout = None;
                cx.notify();
            })))));
        }
        for (ix, v) in status.versions.iter().rev().enumerate() {
            let id = v.id.clone();
            let based = v.based_on.as_ref().map(|b| format!("기준 {b}")).unwrap_or_else(|| "기준 없음".into());
            let sessions = if v.sessions.is_empty() { String::new() } else { format!(" · 세션 {}", v.sessions.join(", ")) };
            let mut row = h_flex()
                .gap_3()
                .items_start()
                .py_2()
                .border_t_1()
                .border_color(border)
                .child(div().w(px(70.)).flex_shrink_0().text_sm().font_semibold().child(v.id.clone()))
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().child(v.title.clone())).child(div().text_xs().text_color(muted).child(format!("{} · {based}{sessions}", v.created_at.get(..10).unwrap_or(&v.created_at)))))
                .children((status.same_as.as_ref() == Some(&v.id)).then(|| chip("작업본과 같음", cx)));
            if status.can_work {
                row = row.child(Button::new(("checkout", ix)).xsmall().ghost().label("이 버전으로 되돌리기").disabled(self.running.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                    this.ask_checkout = Some(id.clone());
                    cx.notify();
                })));
            }
            let export_id = v.id.clone();
            row = row.child(Button::new(("export", ix)).xsmall().ghost().label("문서 내보내기").disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| this.export(export_id.clone(), window, cx))));
            b = b.child(row);
        }
        if status.versions.is_empty() {
            b = b.child(note("아직 만든 버전이 없습니다", cx));
        } else {
            let mut row = ui::row().child(div().text_sm().text_color(muted).child("내보낼 때"));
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
            b = b.child(row.child(note("Markdown 파일과 그림을 고른 폴더에 씁니다. 내부용은 밖으로 내보내지 않습니다", cx)));
        }
        b
    }

    fn responses_card(&self, status: &DesignStatus, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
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
        if !status.can_work {
            return b.child(note("이 프로젝트의 처리 결과는 저장소에서 옵니다", cx));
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
        b.child(ui::row().child(Button::new("save-responses").small().primary().label("처리 결과 저장").disabled(self.busy || self.resp_rows.is_empty()).on_click(cx.listener(|this, _, _, cx| this.save_responses(cx)))).child(note("결과 버전은 먼저 만들어 두어야 합니다", cx)))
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
        page = page.child(self.design_card(&status, cx));
        if status.can_work && status.has_design {
            page = page.child(self.agent_card(&status, cx));
        }
        if status.has_design || !status.versions.is_empty() {
            page = page.child(self.versions_card(&status, cx));
            page = page.child(self.responses_card(&status, cx));
        }
        page
    }
}

#[cfg(test)]
mod tests {
    // 화면 라이브러리를 통째로 들여오면 그쪽의 `test` 가 잡힌다. 쓰는 것만 들여온다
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
        // 번호 모양이 아닌 이름으로는 폴더 밖을 읽지 않는다
        std::fs::write(dir.join("outside.json"), r#"{"plan":"밖"}"#).unwrap();
        assert!(read_draft(&dir.join(DRAFT_DIR), "../outside").is_none() && read_draft(&dir, "x/../../S-1").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
