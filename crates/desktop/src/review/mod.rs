//! 설계 검토. 가운데는 웹뷰이고 양옆은 네이티브다.
//!
//! 가운데 웹뷰는 브라우저용 검토 화면(`app/`)을 '끼워 넣기' 모드(`?embed`)로 연다. 그 화면이 화면 시연(기기 틀, 코멘트 핀,
//! 요소 강조), 설계 문서, 시스템 단계를 그린다. 브라우저로 들어온 고객이 보는 것과 같은 코드다.
//! 양옆의 패널(버전·세션, 프로세스·화면·문서 목록, 코멘트·호출 흐름·화면 항목)은 앱이 그리고, 둘은 짧은 알림을 주고받는다.
//!   앱 → 화면: `window.__feedev.cmd({ type, … })`  (어느 화면·문서·단계를 열지, 모드, 보기)
//!   화면 → 앱: `window.ipc.postMessage(JSON)`      (지금 보는 것, 고른 코멘트 대상, 일어난 호출)
//! 화면에서 온 값은 믿지 않는다. 원본에 있는 번호인지 맞춰 본 뒤에 쓰고, 글자로만 보인다.
//!
//! 웹뷰는 창 위에 얹히는 네이티브 뷰라서 그 자리에 겹치는 네이티브 요소(대화상자, 펼침 목록)를 가린다.
//! 그래서 이 화면에서는 대화상자를 쓰지 않는다. 고르기와 확인은 양옆 패널에서 하고, 검토·확정 표는 웹뷰를 감추고 그 자리에 그린다.

mod confirm;
mod left;
mod right;

use std::{collections::HashSet, time::Duration};

use feedev_core::{
    ProjectDetail, perm,
    review::{Action, Comment, CommentInput, KINDS, Model, NewSession, ReviewState, SPEAKERS, Screen, Session, Step, TARGET_TYPES, Target, target_label},
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_webview::WebView;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    client::{Api, encode},
    ui::{self, note},
};

const LEFT_W: f32 = 280.;
const RIGHT_W: f32 = 360.;
const BLANK: &str = "<!doctype html><meta charset=\"utf-8\"><body style=\"margin:0;background:#e9edf1\"></body>";

#[derive(Clone, Copy, PartialEq)]
enum LeftTab {
    Process,
    Screens,
    Docs,
}

#[derive(Clone, Copy, PartialEq)]
enum RightTab {
    Comments,
    Flow,
    Items,
}

/// 가운데 화면이 앱에 알려 오는 것
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FromPage {
    /// 화면이 떴다. `empty` 이면 볼 수 있는 버전이 없다
    Ready {
        #[serde(default)]
        empty: bool,
    },
    /// 이 버전의 설계 문서 목록
    Docs {
        #[serde(default)]
        docs: Vec<DocEntry>,
    },
    /// 지금 보고 있는 것
    View(PageView),
    Mode {
        mode: String,
    },
    /// 코멘트를 달 대상을 골랐다(화면 요소, 문서의 행, 처리 흐름의 단계)
    Target {
        target: Option<Target>,
    },
    /// 그 대상의 코멘트를 보려고 눌렀다(핀, 문서의 코멘트 수)
    Focus {
        target: Target,
    },
    /// 화면이 서버를 부르는 동작을 알렸다
    Action {
        id: String,
        #[serde(default)]
        screen: Option<String>,
        /// 사용자가 '호출 흐름 그림으로 보기'를 눌렀다
        #[serde(default)]
        picked: bool,
    },
    Toast {
        text: String,
    },
    Key {
        key: String,
    },
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct PageView {
    screen: Option<String>,
    state: String,
    doc: Option<String>,
    step: Option<String>,
    width: String,
}

#[derive(Deserialize, Clone)]
struct DocEntry {
    id: String,
    no: String,
    title: String,
    #[serde(default)]
    size: String,
    /// 이 문서에서 코멘트를 달 수 있는 대상의 번호
    #[serde(default)]
    targets: HashSet<String>,
}

struct NewSessionForm {
    title: Entity<InputState>,
    date: Entity<InputState>,
    attendees: Entity<InputState>,
    owner: Entity<InputState>,
}

struct FlowLog {
    action: String,
    screen: String,
    at: String,
}

#[derive(Default)]
struct Flow {
    /// 지금 보이는 동작
    current: Option<String>,
    /// 이 차례까지의 단계를 밝힌다. 단계 수와 같으면 끝까지 본 것이다
    upto: usize,
    log: Vec<FlowLog>,
    _timer: Option<Task<()>>,
}

pub struct ReviewView {
    api: Api,
    slug: String,
    permissions: Vec<String>,
    /// 설계 원본을 Git 저장소에서 받는 프로젝트인지(확정본을 저장소에 올릴 수 있다)
    from_git: bool,
    state: Option<ReviewState>,
    model: Option<Model>,
    version: Option<String>,
    session: Option<Session>,
    // 가운데 화면이 지금 보이는 것. 화면이 알려 온 값이다(화면 안의 버튼으로 옮겨 갈 수 있다)
    screen: Option<String>,
    screen_state: String,
    doc: Option<String>,
    step: Option<String>,
    phone: bool,
    docs: Vec<DocEntry>,
    comment_mode: bool,
    internal_view: bool,
    left_tab: LeftTab,
    right_tab: RightTab,
    show_left: bool,
    show_right: bool,
    /// 가운데에 검토·확정 표를 보이는 중(웹뷰는 감춘다)
    reviewing: bool,
    // 코멘트 쓰기
    target: Option<Target>,
    editing: Option<String>,
    kind: usize,
    speaker: usize,
    internal: bool,
    text: Entity<TextareaState>,
    /// 강조하는 대상(고른 대상, 핀이나 목록에서 누른 대상)
    focus: Option<String>,
    all_screens: bool,
    /// 코멘트 종류 필터(None=전체, Some(ix)=KINDS[ix])
    comment_kind_filter: Option<usize>,
    /// 왼쪽 패널(프로세스·화면·문서) 빠른 검색어
    left_filter: Entity<InputState>,
    flow: Flow,
    /// 동작이 일어나면 호출 흐름 탭으로 옮긴다
    follow_flow: bool,
    // 왼쪽 패널에서 펼친 것
    show_versions: bool,
    show_sessions: bool,
    new_session: Option<NewSessionForm>,
    /// 한 번 더 물어야 하는 세션 동작(`share` · `unshare` · `discard`)
    confirm: Option<&'static str>,
    reason: Entity<InputState>,
    error: Option<String>,
    toast: Option<String>,
    busy: bool,
    webview: Entity<WebView>,
    /// 웹뷰에 로그인 쿠키를 놓았는지
    signed_in: bool,
    /// 가운데 화면이 떠서 시키는 일을 받을 수 있는지
    page_ready: bool,
    /// 가운데 화면을 열 때 주소에 적은 버전·세션·내부용 보기. 뜨는 사이에 앱에서 바꾼 것을 맞추는 데 쓴다
    opened_with: (String, Option<String>, bool),
    focus_handle: FocusHandle,
    _toast_timer: Option<Task<()>>,
    _subs: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl ReviewView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::unbounded::<String>();
        let origin = format!("{}/", api.server);
        let builder = wry::WebViewBuilder::new()
            // 로그인 쿠키를 디스크에 남기지 않는다
            .with_incognito(true)
            .with_ipc_handler(move |req| {
                let _ = tx.try_send(req.body().clone());
            })
            // 이 서버의 주소만 연다. 화면 안의 바깥 링크를 눌러도 가운데 영역이 다른 사이트로 가지 않는다
            .with_navigation_handler(move |url| url.starts_with(&origin) || url == "about:blank")
            .with_html(BLANK);
        let webview = cx.new(|cx| WebView::build(builder, window, cx).expect("웹뷰를 만들지 못했습니다"));

        let from_page = cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_page_message(&message, cx)).is_err() {
                    break;
                }
            }
        });
        // 다른 사람이 단 코멘트와 회의 세션을 10초마다 받아 온다
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(10)).await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        });

        let internal_view = feedev_core::has(&project.permissions, perm::DESIGN_INTERNAL);
        let from_git = project.design_source == "git";
        let left_filter = cx.new(|cx| InputState::new(window, cx).placeholder("프로세스 · 화면 · 문서 검색"));
        let filter_sub = cx.subscribe(&left_filter, |_, _, _: &InputEvent, cx| cx.notify());
        let mut this = Self {
            api,
            slug: project.summary.slug.clone(),
            permissions: project.permissions,
            from_git,
            state: None,
            model: None,
            version: None,
            session: None,
            screen: None,
            screen_state: String::new(),
            doc: None,
            step: None,
            phone: true,
            docs: Vec::new(),
            comment_mode: false,
            internal_view,
            left_tab: LeftTab::Process,
            right_tab: RightTab::Comments,
            show_left: true,
            show_right: true,
            reviewing: false,
            target: None,
            editing: None,
            kind: 0,
            speaker: 0,
            internal: false,
            text: cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("회의에서 나온 말이나 합의한 내용. 실제 개인정보는 적지 않습니다 (⌘+Enter 등록)")),
            focus: None,
            all_screens: false,
            comment_kind_filter: None,
            left_filter,
            flow: Flow::default(),
            follow_flow: true,
            show_versions: false,
            show_sessions: false,
            new_session: None,
            confirm: None,
            reason: cx.new(|cx| InputState::new(window, cx).placeholder("폐기 사유(선택)")),
            error: None,
            toast: None,
            busy: false,
            webview,
            signed_in: false,
            page_ready: false,
            opened_with: (String::new(), None, false),
            focus_handle: cx.focus_handle(),
            _toast_timer: None,
            _subs: vec![filter_sub],
            _tasks: vec![from_page, poll],
        };
        this.load_state(true, cx);
        #[cfg(debug_assertions)]
        this.dev_script(cx);
        this
    }

    fn can(&self, permission: &str) -> bool {
        feedev_core::has(&self.permissions, permission)
    }
    fn my_login(&self) -> Option<&str> {
        self.state.as_ref()?.viewer.login.as_deref()
    }
    fn session_open(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.status == "open")
    }
    fn can_comment(&self) -> bool {
        self.session_open() && self.can(perm::COMMENT_WRITE)
    }
    fn current_screen(&self) -> Option<&Screen> {
        let id = self.screen.as_deref()?;
        self.model.as_ref()?.screens.iter().find(|s| s.id == id)
    }
    /// 화면 시연을 보고 있는지(문서나 시스템 단계가 아니라)
    fn showing_screen(&self) -> bool {
        self.doc.is_none() && self.step.is_none()
    }
    fn find_step(&self, id: &str) -> Option<&Step> {
        self.model.as_ref()?.processes.iter().flat_map(|p| &p.steps).find(|st| st.id == id)
    }
    fn action(&self, id: &str) -> Option<&Action> {
        self.model.as_ref()?.actions.iter().find(|a| a.id == id)
    }
    /// 이 보기에서 보이는 코멘트. 회의용 보기에서는 내부 메모를 뺀다
    fn comments(&self) -> impl Iterator<Item = &Comment> {
        let internal = self.internal_view;
        self.session.iter().flat_map(|s| &s.comments).filter(move |c| internal || !c.internal)
    }
    fn count(&self, test: impl Fn(&Comment) -> bool) -> usize {
        self.comments().filter(|c| test(c)).count()
    }
    fn can_edit(&self, c: &Comment) -> bool {
        let mine = c.author.as_ref().and_then(|a| a.login.as_deref()).is_some_and(|login| Some(login) == self.my_login());
        self.session_open() && self.can(perm::COMMENT_WRITE) && (self.can(perm::COMMENT_MODERATE) || mine)
    }
    fn fail(&mut self, err: String) {
        #[cfg(debug_assertions)]
        eprintln!("[dev] 오류: {err}");
        self.busy = false;
        self.error = Some(err);
    }
    fn show_toast(&mut self, text: String, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        eprintln!("[dev] 알림: {text}");
        self.toast = Some(text.chars().take(200).collect());
        self._toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    // ---- 가운데 화면과 주고받기 ------------------------------------------------

    /// 가운데 화면에 일을 시킨다. 아직 뜨지 않았으면 버린다(뜬 뒤에 `sync_page` 가 맞춘다)
    fn page(&self, command: Value, cx: &App) {
        if self.page_ready {
            let _ = self.webview.read(cx).raw().evaluate_script(&format!("window.__feedev && window.__feedev.cmd({command})"));
        }
    }

    /// 가운데 화면을 지금 고른 버전·세션으로 연다. 처음 한 번은 로그인 표를 거친다(웹뷰에 쿠키가 놓인다)
    fn open_page(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.version.clone() else { return };
        let session = self.session.as_ref().map(|s| s.id.clone());
        let mut path = format!("/p/{}/?embed=1&v={}&view={}", self.slug, encode(&version), if self.internal_view { "internal" } else { "external" });
        if let Some(id) = &session {
            path.push_str(&format!("&s={}", encode(id)));
        }
        self.page_ready = false;
        self.opened_with = (version, session, self.internal_view);
        if self.signed_in {
            let url = format!("{}{}", self.api.server, path);
            self.webview.update(cx, |view, _| view.load_url(&url));
            return;
        }
        let api = self.api.clone();
        ui::run(cx, move || api.webview_login_url(&path), |this, res, cx| match res {
            Ok(url) => {
                this.signed_in = true;
                this.webview.update(cx, |view, _| view.load_url(&url));
            }
            Err(err) => this.fail(err),
        });
    }

    /// 가운데 화면이 뜨는 사이에 앱에서 바꾼 것(버전, 세션, 보기, 모드)을 맞춘다
    fn sync_page(&mut self, cx: &mut Context<Self>) {
        let (version, session, internal) = self.opened_with.clone();
        if self.version.as_ref() != Some(&version)
            && let Some(v) = &self.version {
                self.page(json!({ "type": "version", "id": v }), cx);
            }
        let now = self.session.as_ref().map(|s| s.id.clone());
        if now != session {
            self.page(json!({ "type": "session", "id": now }), cx);
        }
        if self.internal_view != internal {
            self.page(json!({ "type": "view", "view": if self.internal_view { "internal" } else { "external" } }), cx);
        }
        if self.comment_mode {
            self.page(json!({ "type": "mode", "mode": "comment" }), cx);
        }
    }

    fn valid_target(t: &Target) -> bool {
        TARGET_TYPES.contains(&t.kind.as_str()) && !t.id.is_empty() && t.id.chars().count() <= 120 && t.label.chars().count() <= 400 && t.context.chars().count() <= 400
    }

    fn on_page_message(&mut self, message: &str, cx: &mut Context<Self>) {
        let Ok(msg) = serde_json::from_str::<FromPage>(message) else { return };
        #[cfg(debug_assertions)]
        if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
            let short: String = message.chars().take(260).collect();
            eprintln!("[dev] 화면에서 온 알림: {short}");
        }
        match msg {
            FromPage::Ready { empty } => {
                self.page_ready = true;
                if empty {
                    self.error = Some("이 프로젝트에는 아직 볼 수 있는 설계 버전이 없습니다".into());
                } else {
                    self.sync_page(cx);
                }
            }
            FromPage::Docs { docs } => self.docs = docs.into_iter().take(200).collect(),
            FromPage::View(v) => {
                // 원본에 있는 번호만 받는다
                let model = self.model.as_ref();
                self.screen = v.screen.filter(|id| model.is_some_and(|m| m.screens.iter().any(|s| &s.id == id))).or(self.screen.take());
                self.doc = v.doc.filter(|id| self.docs.iter().any(|d| &d.id == id));
                self.step = v.step.filter(|id| self.find_step(id).is_some());
                let known = self.current_screen().is_some_and(|s| s.states.iter().any(|st| st.id == v.state));
                self.screen_state = if known { v.state } else { String::new() };
                self.phone = v.width != "pc";
            }
            FromPage::Mode { mode } => self.comment_mode = mode == "comment",
            FromPage::Target { target: None } => self.cancel_draft(cx),
            FromPage::Target { target: Some(target) } if Self::valid_target(&target) => self.set_target(target, cx),
            FromPage::Focus { target } if Self::valid_target(&target) => {
                // 화면에 묶이지 않은 대상의 코멘트는 '전체' 범위에서 보인다
                if target.screen.is_empty() || Some(&target.screen) != self.screen.as_ref() {
                    self.all_screens = true;
                }
                self.focus = Some(target.id);
                self.right_tab = RightTab::Comments;
            }
            FromPage::Action { id, screen, picked } => self.play(id, screen.unwrap_or_default(), picked, cx),
            FromPage::Toast { text } => self.show_toast(text, cx),
            FromPage::Key { key } => self.on_key(&key, cx),
            _ => {}
        }
        cx.notify();
    }

    // ---- 불러오기 -----------------------------------------------------------

    /// 버전과 세션 목록을 받는다. `first` 이면 회의 세션(없으면 맨 뒤 버전)을 연다.
    fn load_state(&mut self, first: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.review_state(&slug), move |this, res, cx| match res {
            Ok(state) => {
                let meeting = state.meeting_session.clone();
                // 개발 중 확인용: 열 세션을 정해서 띄운다. 배포용 빌드에는 들어가지 않는다
                #[cfg(debug_assertions)]
                let meeting = if first { std::env::var("FEEDEV_DEV_SESSION").ok().or(meeting) } else { meeting };
                let session = meeting.and_then(|id| state.sessions.iter().find(|s| s.id == id).map(|s| (s.id.clone(), s.version_id.clone())));
                let last = state.versions.iter().rev().find(|v| !v.work).or(state.versions.last()).map(|v| v.id.clone());
                let gone = this.version.as_ref().is_some_and(|v| !state.versions.iter().any(|x| &x.id == v));
                this.state = Some(state);
                if first || gone {
                    match session.as_ref().map(|(_, v)| v.clone()).or(last) {
                        Some(version) => this.start(version, session.map(|(id, _)| id), cx),
                        None => {
                            this.version = None;
                            this.model = None;
                            this.session = None;
                        }
                    }
                }
            }
            Err(err) => this.fail(err),
        });
    }

    /// 그 버전(과 세션)으로 처음부터 연다
    fn start(&mut self, version: String, session: Option<String>, cx: &mut Context<Self>) {
        self.version = Some(version);
        self.session = None;
        self.target = None;
        self.editing = None;
        self.load_model(cx);
        match session {
            Some(id) => {
                let (api, slug) = (self.api.clone(), self.slug.clone());
                ui::run(cx, move || api.session(&slug, &id), |this, res, cx| {
                    match res {
                        Ok(session) => this.session = Some(session),
                        Err(err) => this.fail(err),
                    }
                    this.open_page(cx);
                });
            }
            None => self.open_page(cx),
        }
    }

    fn load_model(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.version.clone() else { return };
        let (api, slug, internal) = (self.api.clone(), self.slug.clone(), self.internal_view);
        ui::run(cx, move || api.model(&slug, &version, internal), |this, res, _| match res {
            Ok(model) => {
                if !this.screen.as_ref().is_some_and(|id| model.screens.iter().any(|s| &s.id == id)) {
                    this.screen = model.screens.first().map(|s| s.id.clone());
                    this.screen_state.clear();
                }
                if this.flow.current.as_ref().is_some_and(|id| !model.actions.iter().any(|a| &a.id == id)) {
                    this.flow = Flow::default();
                }
                this.model = Some(model);
            }
            Err(err) => this.fail(err),
        });
    }

    fn select_version(&mut self, version: String, cx: &mut Context<Self>) {
        self.show_versions = false;
        if self.version.as_ref() == Some(&version) {
            return cx.notify();
        }
        if self.session.as_ref().is_some_and(|s| s.version_id != version) {
            self.session = None;
            self.target = None;
            self.editing = None;
            self.comment_mode = false;
        }
        self.version = Some(version.clone());
        self.load_model(cx);
        self.page(json!({ "type": "version", "id": version }), cx);
        cx.notify();
    }

    fn select_session(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.show_sessions = false;
        self.confirm = None;
        self.target = None;
        self.editing = None;
        self.focus = None;
        let Some(id) = id else {
            self.session = None;
            self.comment_mode = false;
            self.page(json!({ "type": "session", "id": null }), cx);
            return cx.notify();
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.session(&slug, &id), |this, res, cx| match res {
            Ok(session) => {
                #[cfg(debug_assertions)]
                if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
                    eprintln!("[dev] 세션 {} · {} · 코멘트 {}건 · 올린 기록 {:?}", session.id, session.status, session.comments.len(), session.publication.as_ref().map(|p| (&p.branch, &p.change_number)));
                }
                // 세션은 버전에 묶인다. 다른 버전의 세션을 고르면 그 버전으로 옮긴다(가운데 화면도 스스로 옮긴다)
                if this.version.as_deref() != Some(session.version_id.as_str()) {
                    this.version = Some(session.version_id.clone());
                    this.load_model(cx);
                }
                if session.status != "open" {
                    this.comment_mode = false;
                }
                this.page(json!({ "type": "session", "id": session.id }), cx);
                this.session = Some(session);
            }
            Err(err) => this.fail(err),
        });
    }

    /// 세션을 다시 받는다. `tell_page` 이면 가운데 화면도 다시 받게 한다(앱에서 코멘트나 세션을 바꾼 뒤)
    fn reload_session(&mut self, tell_page: bool, cx: &mut Context<Self>) {
        if tell_page {
            self.page(json!({ "type": "refresh" }), cx);
        }
        let Some(id) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.session(&slug, &id), |this, res, _| match res {
            // 그 사이에 다른 세션으로 옮겼으면 버린다
            Ok(session) if this.session.as_ref().is_some_and(|s| s.id == session.id) => this.session = Some(session),
            Ok(_) => {}
            Err(err) => this.fail(err),
        });
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.reload_session(false, cx);
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let drafting = self.target.is_some() || self.editing.is_some();
        ui::run(cx, move || api.review_state(&slug), move |this, res, cx| {
            let Ok(state) = res else { return }; // 잠깐 끊긴 것은 다음 차례에 다시 받는다
            let moved = state.meeting_session.clone().filter(|id| Some(id) != this.state.as_ref().and_then(|s| s.meeting_session.as_ref()));
            let had_versions = this.version.is_some();
            this.state = Some(state);
            // 버전이 없던 프로젝트에 버전이 생겼으면 연다
            if !had_versions {
                return this.load_state(true, cx);
            }
            // 담당자가 회의 세션을 바꾸면 따라간다. 코멘트를 쓰는 중이거나 세션을 관리하는 사람은 그대로 둔다
            if let Some(id) = moved
                && !drafting && !this.can(perm::SESSION_MANAGE) && this.session.as_ref().map(|s| &s.id) != Some(&id) {
                    this.select_session(Some(id), cx);
                    this.show_toast("담당자가 연 회의 세션으로 바꿨습니다".into(), cx);
                }
        });
    }

    // ---- 가운데에 무엇을 보일지 -------------------------------------------------

    fn go_screen(&mut self, screen: String, state: String, cx: &mut Context<Self>) {
        self.set_reviewing(false, cx);
        self.page(json!({ "type": "screen", "id": screen, "state": state }), cx);
        self.screen = Some(screen);
        self.screen_state = state;
        self.doc = None;
        self.step = None;
        cx.notify();
    }

    fn open_doc(&mut self, doc: String, cx: &mut Context<Self>) {
        self.set_reviewing(false, cx);
        self.page(json!({ "type": "doc", "id": doc }), cx);
        self.doc = Some(doc);
        self.step = None;
        self.all_screens = true; // 문서의 코멘트는 화면에 묶이지 않는다
        cx.notify();
    }

    fn open_step(&mut self, step: String, cx: &mut Context<Self>) {
        self.set_reviewing(false, cx);
        self.page(json!({ "type": "step", "id": step }), cx);
        self.focus = Some(step.clone());
        self.step = Some(step);
        self.doc = None;
        self.all_screens = true;
        cx.notify();
    }

    fn set_screen_state(&mut self, state: String, cx: &mut Context<Self>) {
        if self.current_screen().is_some_and(|s| s.states.iter().any(|st| st.id == state)) {
            self.page(json!({ "type": "state", "state": state }), cx);
            self.screen_state = state;
            cx.notify();
        }
    }

    fn set_width(&mut self, phone: bool, cx: &mut Context<Self>) {
        self.phone = phone;
        self.page(json!({ "type": "width", "width": if phone { "phone" } else { "pc" } }), cx);
        cx.notify();
    }

    fn widths(&self) -> Vec<String> {
        let app = self.current_screen().map(|s| s.app.clone());
        self.model.as_ref().and_then(|m| m.apps.iter().find(|a| Some(&a.id) == app.as_ref())).map(|a| a.widths.clone()).unwrap_or_default()
    }

    fn set_mode(&mut self, comment: bool, cx: &mut Context<Self>) {
        if comment && !self.session_open() {
            let why = if self.session.is_some() { "확정했거나 폐기한 세션에는 코멘트를 달 수 없습니다" } else { "피드백 세션을 시작하면 코멘트를 달 수 있습니다" };
            return self.show_toast(why.into(), cx);
        }
        self.comment_mode = comment;
        self.page(json!({ "type": "mode", "mode": if comment { "comment" } else { "demo" } }), cx);
        cx.notify();
    }

    fn toggle_internal_view(&mut self, cx: &mut Context<Self>) {
        self.internal_view = !self.internal_view;
        self.load_model(cx);
        self.page(json!({ "type": "view", "view": if self.internal_view { "internal" } else { "external" } }), cx);
        cx.notify();
    }

    /// 검토·확정 표를 가운데에 보이거나 닫는다. 보이는 동안에는 웹뷰를 감춘다(네이티브 요소 위에 얹히므로)
    fn set_reviewing(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.reviewing == on {
            return;
        }
        self.reviewing = on;
        self.confirm = None;
        self.webview.update(cx, |view, _| if on { view.hide() } else { view.show() });
        cx.notify();
    }

    fn on_key(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "1" => self.set_mode(false, cx),
            "2" => self.set_mode(true, cx),
            "[" => self.show_left = !self.show_left,
            "]" => self.show_right = !self.show_right,
            "Escape" | "escape" if self.target.is_some() => self.cancel_draft(cx),
            _ => {}
        }
        cx.notify();
    }

    // ---- 호출 흐름 ----------------------------------------------------------

    /// 동작이 일어났다. 설계 기준의 호출 순서를 한 단계씩 밝힌다
    fn play(&mut self, id: String, screen: String, picked: bool, cx: &mut Context<Self>) {
        let Some(steps) = self.action(&id).map(|a| a.steps.len()) else { return };
        if !picked {
            let screen = if self.model.as_ref().is_some_and(|m| m.screens.iter().any(|s| s.id == screen)) { screen } else { String::new() };
            self.flow.log.insert(0, FlowLog { action: id.clone(), screen, at: chrono::Local::now().format("%H:%M:%S").to_string() });
            self.flow.log.truncate(12);
        }
        if picked || (self.follow_flow && !self.comment_mode && self.target.is_none()) {
            self.right_tab = RightTab::Flow;
        }
        self.show_action(id, steps, true, cx);
    }

    fn replay_flow(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.flow.current.clone() else { return };
        let Some(steps) = self.action(&id).map(|a| a.steps.len()) else { return };
        self.show_action(id, steps, true, cx);
    }

    fn show_action(&mut self, id: String, steps: usize, animate: bool, cx: &mut Context<Self>) {
        self.flow.current = Some(id);
        self.flow.upto = if animate { 0 } else { steps };
        self.flow._timer = animate.then(|| {
            cx.spawn(async move |this, cx| {
                for _ in 0..steps {
                    cx.background_executor().timer(Duration::from_millis(480)).await;
                    let alive = this.update(cx, |this, cx| {
                        this.flow.upto += 1;
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
        });
        cx.notify();
    }

    // ---- 코멘트 ------------------------------------------------------------

    fn target_of(&self, kind: &str, id: impl Into<String>, label: impl Into<String>, context: impl Into<String>) -> Target {
        Target { kind: kind.into(), id: id.into(), label: label.into(), screen: String::new(), state: String::new(), context: context.into() }
    }
    /// 지금 보는 화면과 상태에 묶인 대상
    fn target_on_screen(&self, kind: &str, id: impl Into<String>, label: impl Into<String>, context: impl Into<String>) -> Target {
        Target { screen: self.screen.clone().unwrap_or_default(), state: self.screen_state.clone(), ..self.target_of(kind, id, label, context) }
    }
    fn target_screen(&self) -> Option<Target> {
        let screen = self.current_screen()?;
        Some(self.target_on_screen("screen", screen.id.clone(), screen.title.clone(), ""))
    }

    fn set_target(&mut self, target: Target, cx: &mut Context<Self>) {
        if !self.can_comment() {
            return self.show_toast("진행 중인 세션을 골라야 코멘트를 달 수 있습니다".into(), cx);
        }
        self.error = None;
        self.editing = None;
        self.focus = Some(target.id.clone());
        self.right_tab = RightTab::Comments;
        self.show_right = true;
        self.page(json!({ "type": "select", "id": target.id }), cx);
        self.target = Some(target);
        cx.notify();
    }

    fn cancel_draft(&mut self, cx: &mut Context<Self>) {
        self.target = None;
        self.editing = None;
        self.focus = None;
        self.page(json!({ "type": "select", "id": null }), cx);
        cx.notify();
    }

    /// 코멘트 목록에서 대상을 눌렀다. 그 대상이 있는 화면·문서·단계로 간다
    fn focus_target(&mut self, target: Target, cx: &mut Context<Self>) {
        self.set_reviewing(false, cx);
        self.focus = Some(target.id.clone());
        self.page(json!({ "type": "focus", "target": target }), cx);
        cx.notify();
    }

    fn edit(&mut self, comment: &Comment, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some(comment.id.clone());
        self.target = Some(comment.target.clone());
        self.focus = Some(comment.target.id.clone());
        self.kind = KINDS.iter().position(|k| *k == comment.kind).unwrap_or(0);
        self.speaker = SPEAKERS.iter().position(|k| *k == comment.speaker).unwrap_or(0);
        self.internal = comment.internal;
        self.right_tab = RightTab::Comments;
        self.show_right = true;
        let text = comment.text.clone();
        self.text.update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(target)) = (self.session.as_ref().map(|s| s.id.clone()), self.target.clone()) else { return };
        let text = self.text.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.error = Some("코멘트 내용을 적으십시오".into());
            return cx.notify();
        }
        let body = CommentInput {
            target: self.editing.is_none().then(|| target.clone()),
            text: Some(text),
            kind: Some(KINDS[self.kind].into()),
            speaker: Some(SPEAKERS[self.speaker].into()),
            internal: self.can(perm::DESIGN_INTERNAL).then_some(self.internal),
            include: None,
        };
        let (api, slug, editing) = (self.api.clone(), self.slug.clone(), self.editing.clone());
        self.busy = true;
        self.error = None;
        ui::run_in(
            window,
            cx,
            move || match editing {
                Some(id) => api.update_comment(&slug, &session, &id, &body),
                None => api.add_comment(&slug, &session, &body),
            },
            move |this, res, window, cx| match res {
                Ok(_) => {
                    this.busy = false;
                    this.target = None;
                    this.editing = None;
                    this.internal = false;
                    this.kind = 0;
                    // 방금 단 코멘트가 목록에서 눈에 띄게 그 대상을 강조해 둔다
                    this.focus = Some(target.id.clone());
                    this.text.update(cx, |state, cx| state.set_value("", window, cx));
                    this.reload_session(true, cx);
                    this.page(json!({ "type": "select", "id": target.id }), cx);
                }
                Err(err) => this.fail(err),
            },
        );
    }

    fn delete(&mut self, comment: String, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.delete_comment(&slug, &session, &comment), |this, res, cx| match res {
            Ok(_) => this.reload_session(true, cx),
            Err(err) => this.fail(err),
        });
    }

    fn set_include(&mut self, comment: String, include: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = CommentInput { include: Some(include), ..Default::default() };
        ui::run(cx, move || api.update_comment(&slug, &session, &comment, &body), |this, res, cx| match res {
            Ok(_) => this.reload_session(true, cx),
            Err(err) => this.fail(err),
        });
    }

    fn set_comment_meta(&mut self, comment: String, kind: Option<String>, speaker: Option<String>, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = CommentInput { kind, speaker, ..Default::default() };
        ui::run(cx, move || api.update_comment(&slug, &session, &comment, &body), |this, res, cx| match res {
            Ok(_) => this.reload_session(true, cx),
            Err(err) => this.fail(err),
        });
    }

    // ---- 세션 --------------------------------------------------------------

    fn toggle_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.state.as_ref().and_then(|s| s.viewer.name.clone()).unwrap_or_default();
        self.new_session = match self.new_session {
            Some(_) => None,
            None => Some(NewSessionForm {
                title: cx.new(|cx| InputState::new(window, cx).placeholder("예: 화면 협의 2차")),
                date: cx.new(|cx| InputState::new(window, cx).default_value(chrono::Local::now().format("%Y-%m-%d").to_string())),
                attendees: cx.new(|cx| InputState::new(window, cx).placeholder("소속과 이름(선택)")),
                owner: cx.new(|cx| InputState::new(window, cx).default_value(me)),
            }),
        };
        cx.notify();
    }

    fn create_session(&mut self, body: NewSession, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.create_session(&slug, &body), |this, res, cx| match res {
            Ok(session) => {
                this.busy = false;
                this.new_session = None;
                this.show_sessions = false;
                this.page(json!({ "type": "session", "id": session.id }), cx);
                this.show_toast(format!("{} 세션을 시작했습니다. 구성원 화면도 이 세션으로 열립니다", session.id), cx);
                this.session = Some(session);
                // 세션을 시작하면 곧바로 코멘트를 달 수 있게 코멘트 모드로 둔다
                this.set_mode(true, cx);
                this.load_state(false, cx);
            }
            Err(err) => this.fail(err),
        });
    }

    fn create_session_from_form(&mut self, cx: &mut Context<Self>) {
        let (Some(form), Some(version)) = (&self.new_session, self.version.clone()) else { return };
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let body = NewSession { version_id: version, title: value(&form.title), date: value(&form.date), attendees: value(&form.attendees), owner: value(&form.owner) };
        self.create_session(body, cx);
    }

    fn session_action(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let reason = self.reason.read(cx).value().trim().to_string();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        self.confirm = None;
        ui::run(cx, move || api.session_action(&slug, &session, action, &reason), move |this, res, cx| match res {
            Ok(session) => {
                this.busy = false;
                this.target = None;
                this.editing = None;
                if session.status != "open" {
                    this.comment_mode = false;
                    this.page(json!({ "type": "mode", "mode": "demo" }), cx);
                }
                this.session = Some(session);
                this.page(json!({ "type": "refresh" }), cx);
                if action == "share" {
                    this.show_toast("피드백을 확정해 공유했습니다".into(), cx);
                }
                this.load_state(false, cx);
            }
            Err(err) => this.fail(err),
        });
    }

    /// 확정한 세션을 저장소의 새 가지에 올리고 병합 요청을 만든다
    fn publish(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.publish_session(&slug, &session), |this, res, cx| match res {
            Ok(_) => {
                this.busy = false;
                this.reload_session(false, cx); // 올린 기록이 세션에 붙어 온다
            }
            Err(err) => this.fail(err),
        });
    }

    fn make_meeting_session(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.choose_meeting_session(&slug, &session), move |this, res, cx| match res {
            Ok(_) => {
                this.show_toast("회의 세션으로 정했습니다. 구성원 화면도 이 세션으로 바뀝니다".into(), cx);
                this.load_state(false, cx);
            }
            Err(err) => this.fail(err),
        });
    }

    fn reset_demo(&mut self, cx: &mut Context<Self>) {
        self.flow = Flow::default();
        self.page(json!({ "type": "reset" }), cx);
        cx.notify();
    }

    // ---- 개발 중 확인용(배포용 빌드에는 들어가지 않는다) ----------------------------

    /// `FEEDEV_DEV_SCRIPT` 에 적은 일을 차례로 한다. 화면을 볼 수 없는 환경에서 앱과 가운데 화면이 맞물리는지 확인하는 데 쓴다.
    /// 일은 `;;` 로 나눈다: `js:<코드>` · `screen:<번호>` · `doc:<문서>` · `step:<단계>` · `mode:comment` · `view:external` ·
    /// `left:docs` · `right:flow` · `session:<번호>` · `new-session:<이름>` · `comment:<글>` · `review:on` · `do:share` · `dump`
    #[cfg(debug_assertions)]
    fn dev_script(&mut self, cx: &mut Context<Self>) {
        let Ok(script) = std::env::var("FEEDEV_DEV_SCRIPT") else { return };
        let steps: Vec<String> = script.split(";;").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        self._tasks.push(cx.spawn(async move |this, cx| {
            // 가운데 화면이 뜰 때까지 기다린다
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                if this.update(cx, |this, _| this.page_ready && this.model.is_some()).unwrap_or(true) {
                    break;
                }
            }
            for step in steps {
                cx.background_executor().timer(Duration::from_millis(1300)).await;
                if this.update(cx, |this, cx| this.dev_step(&step, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    #[cfg(debug_assertions)]
    fn dev_step(&mut self, step: &str, cx: &mut Context<Self>) {
        let (name, arg) = step.split_once(':').unwrap_or((step, ""));
        eprintln!("[dev] ▶ {step}");
        match name {
            "js" => {
                let _ = self.webview.read(cx).raw().evaluate_script(arg);
            }
            "screen" => self.go_screen(arg.to_string(), String::new(), cx),
            "state" => self.set_screen_state(arg.to_string(), cx),
            "width" => self.set_width(arg == "phone", cx),
            "action" => self.play(arg.to_string(), self.screen.clone().unwrap_or_default(), true, cx),
            "replay" => self.replay_flow(cx),
            "doc" => self.open_doc(arg.to_string(), cx),
            "step" => self.open_step(arg.to_string(), cx),
            "mode" => self.set_mode(arg == "comment", cx),
            "view" => {
                if self.internal_view != (arg == "internal") {
                    self.toggle_internal_view(cx);
                }
            }
            "left" => self.left_tab = if arg == "docs" { LeftTab::Docs } else if arg == "screens" { LeftTab::Screens } else { LeftTab::Process },
            "right" => self.right_tab = if arg == "flow" { RightTab::Flow } else if arg == "items" { RightTab::Items } else { RightTab::Comments },
            "session" => self.select_session(Some(arg.to_string()), cx),
            "new-session" => {
                if let Some(version) = self.version.clone() {
                    let body = NewSession { version_id: version, title: arg.to_string(), date: chrono::Local::now().format("%Y-%m-%d").to_string(), attendees: String::new(), owner: "시험 담당".into() };
                    self.create_session(body, cx);
                }
            }
            "comment" => {
                if let (Some(session), Some(target)) = (self.session.as_ref().map(|s| s.id.clone()), self.target.clone()) {
                    let body = CommentInput { target: Some(target), text: Some(arg.to_string()), kind: Some(KINDS[0].into()), speaker: Some(SPEAKERS[1].into()), internal: None, include: None };
                    let (api, slug) = (self.api.clone(), self.slug.clone());
                    ui::run(cx, move || api.add_comment(&slug, &session, &body), |this, res, cx| match res {
                        Ok(c) => {
                            eprintln!("[dev] 코멘트 {} 를 달았음: {} {}", c.id, c.target.kind, c.target.id);
                            this.target = None;
                            this.reload_session(true, cx);
                        }
                        Err(err) => this.fail(err),
                    });
                }
            }
            "review" => self.set_reviewing(arg == "on", cx),
            "do" => match arg {
                "share" => self.session_action("share", cx),
                "unshare" => self.session_action("unshare", cx),
                "discard" => self.session_action("discard", cx),
                "reset" => self.reset_demo(cx),
                _ => {}
            },
            "dump" => {
                let m = self.model.as_ref();
                eprintln!(
                    "[dev] 상태: 버전 {:?} · 세션 {:?}({}) · 화면 {:?}/{} · 문서 {:?} · 단계 {:?} · 폭 {} · 모드 {} · 보기 {} · 대상 {:?} · 강조 {:?} · 문서 {}종 · 프로세스 {} · 호출 {:?}@{} 기록 {} · 코멘트 {} · 검토표 {}",
                    self.version,
                    self.session.as_ref().map(|s| &s.id),
                    self.session.as_ref().map(|s| s.status.as_str()).unwrap_or("-"),
                    self.screen,
                    self.screen_state,
                    self.doc,
                    self.step,
                    if self.phone { "휴대폰" } else { "PC" },
                    if self.comment_mode { "코멘트" } else { "시연" },
                    if self.internal_view { "내부용" } else { "회의용" },
                    self.target.as_ref().map(|t| format!("{} {}", t.kind, t.id)),
                    self.focus,
                    self.docs.len(),
                    m.map(|m| m.processes.len()).unwrap_or(0),
                    self.flow.current,
                    self.flow.upto,
                    self.flow.log.len(),
                    self.comments().count(),
                    self.reviewing,
                );
            }
            _ => eprintln!("[dev] 모르는 일: {step}"),
        }
        cx.notify();
    }

    // ---- 그리기: 가운데 ------------------------------------------------------

    fn title(&self) -> String {
        if let Some(st) = self.step.as_deref().and_then(|id| self.find_step(id)) {
            return format!("시스템 단계 · {} {}", st.id, st.text);
        }
        if let Some(doc) = self.doc.as_deref().and_then(|id| self.docs.iter().find(|d| d.id == id)) {
            return format!("문서 · {} {}", doc.no, doc.title);
        }
        self.current_screen().map(|s| format!("{} {}", s.id, s.title)).unwrap_or_default()
    }

    fn center(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let has_version = self.version.is_some();

        let mut bar = h_flex()
            .gap_2()
            .items_center()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(Button::new("toggle-left").small().ghost().label("◧").tooltip("왼쪽 패널 접기·펴기 ( [ )").on_click(cx.listener(|this, _, _, cx| this.on_key("[", cx))))
            .child(
                h_flex()
                    .gap_1()
                    .child(Button::new("mode-demo").small().label("시연").tooltip("화면을 실제처럼 조작 ( 1 )").selected(!self.comment_mode).on_click(cx.listener(|this, _, _, cx| this.set_mode(false, cx))))
                    .child(Button::new("mode-comment").small().label("코멘트").tooltip("화면 요소를 골라 코멘트 ( 2 )").selected(self.comment_mode).on_click(cx.listener(|this, _, _, cx| this.set_mode(true, cx)))),
            );
        if self.can(perm::DESIGN_INTERNAL) {
            bar = bar.child(
                h_flex()
                    .gap_1()
                    .child(Button::new("view-external").small().label("회의용").selected(!self.internal_view).on_click(cx.listener(|this, _, _, cx| if this.internal_view { this.toggle_internal_view(cx) })))
                    .child(Button::new("view-internal").small().label("내부용").selected(self.internal_view).on_click(cx.listener(|this, _, _, cx| if !this.internal_view { this.toggle_internal_view(cx) }))),
            );
        }
        if self.showing_screen() && !self.reviewing && self.widths().len() > 1 {
            bar = bar.child(
                h_flex()
                    .gap_1()
                    .child(Button::new("width-phone").small().label("휴대폰").selected(self.phone).on_click(cx.listener(|this, _, _, cx| this.set_width(true, cx))))
                    .child(Button::new("width-pc").small().label("PC").selected(!self.phone).on_click(cx.listener(|this, _, _, cx| this.set_width(false, cx)))),
            );
        }
        if !self.show_left
            && let Some(ver) = &self.version {
                let ctx = match &self.session {
                    Some(s) => format!("{ver} · {} ({}건)", s.id, self.comments().count()),
                    None => ver.clone(),
                };
                bar = bar.child(tone_badge(ctx, Tone::Slate, cx));
            }
        bar = bar.child(div().flex_1().min_w_0().truncate().text_sm().font_semibold().child(if self.reviewing { "검토 · 확정".to_string() } else { self.title() }));
        if let Some(toast) = &self.toast {
            bar = bar.child(div().max_w(px(360.)).truncate().text_xs().font_semibold().text_color(cx.theme().danger).child(toast.clone()));
        }
        if self.can(perm::SESSION_MANAGE) && self.session.is_some() {
            bar = bar.child(Button::new("toggle-review").small().primary().label(if self.reviewing { "화면으로 돌아가기" } else { "검토 · 확정" }).on_click(cx.listener(|this, _, _, cx| {
                let on = !this.reviewing;
                this.set_reviewing(on, cx);
            })));
        }
        bar = bar.child(Button::new("toggle-right").small().ghost().label("◨").tooltip("오른쪽 패널 접기·펴기 ( ] )").on_click(cx.listener(|this, _, _, cx| this.on_key("]", cx))));

        // 화면 시연 중 상태가 2개 이상이면 가운데 띠 바로 아래에 상태 전환 띠를 둔다(브라우저 검토 화면의 '상태' 고르기와 대응)
        let state_bar = (self.showing_screen() && !self.reviewing)
            .then(|| self.current_screen())
            .flatten()
            .filter(|sc| sc.states.len() > 1)
            .map(|sc| {
                let states = sc.states.clone();
                let as_is = sc.as_is_source.clone();
                let mut row = h_flex().gap_1().flex_wrap().items_center().px_3().py_1().border_b_1().border_color(border).child(div().text_xs().text_color(muted).child("상태"));
                for (ix, st) in states.into_iter().enumerate() {
                    let id = st.id.clone();
                    let current = self.screen_state == st.id || (self.screen_state.is_empty() && ix == 0);
                    row = row.child(Button::new(("stage-state", ix)).xsmall().label(st.label).selected(current).on_click(cx.listener(move |this, _, _, cx| this.set_screen_state(id.clone(), cx))));
                }
                if !as_is.is_empty() {
                    row = row.child(div().flex_1()).child(tone_badge(format!("AS-IS {as_is}"), Tone::Indigo, cx));
                }
                row
            });

        let hint = self.comment_mode.then(|| {
            let text = if self.step.is_some() {
                "코멘트 모드: [이 단계에 코멘트]나 처리 흐름 단계의 [코멘트]를 누르면 그 항목에 코멘트가 붙습니다"
            } else if self.doc.is_some() {
                "코멘트 모드: 표의 행이나 문단을 누르면 그 항목에 코멘트가 붙습니다"
            } else {
                "코멘트 모드: 화면 요소를 누르면 그 요소에, 빈 곳을 누르면 화면 전체에 코멘트가 붙습니다"
            };
            div().px_3().py_1().child(note(text, cx))
        });

        let body = if self.reviewing {
            self.review_table(cx).into_any_element()
        } else if !has_version {
            div()
                .flex_1()
                .p_6()
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().font_semibold().child("아직 볼 수 있는 설계 버전이 없습니다"))
                        .child(div().text_sm().text_color(muted).child("기존 코드가 있는 리빌드 프로젝트라면 [기존 분석·초안]에서 코드 분석 후 초안을 합성하고, 신규 프로젝트라면 [설계 작업]에서 설계 원본을 만드십시오."))
                        .children(self.error.as_ref().map(|e| ui::error_banner(e, cx))),
                )
                .into_any_element()
        } else {
            div().flex_1().min_h_0().child(self.webview.clone()).into_any_element()
        };
        v_flex().flex_1().min_w_0().h_full().child(bar).children(state_bar).children(if self.reviewing { None } else { hint }).child(body)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Tone {
    Accent,
    Green,
    Blue,
    Amber,
    Red,
    Dark,
    Indigo,
    Slate,
}

pub(super) fn tone_colors(tone: Tone, cx: &App) -> (Hsla, Hsla, Hsla) {
    let dark = cx.theme().background.l < 0.5;
    match (tone, dark) {
        (Tone::Accent, _) => (rgb(0xc2410c).into(), rgb(0xc2410c).into(), rgb(0xffffff).into()),
        (Tone::Dark, _) => (rgb(0x2a3644).into(), rgb(0x2a3644).into(), rgb(0xffffff).into()),
        (Tone::Green, false) => (rgb(0xe1f3ea).into(), rgb(0xbfe3d2).into(), rgb(0x176a50).into()),
        (Tone::Green, true) => (rgb(0x12382b).into(), rgb(0x246b53).into(), rgb(0x8be2c0).into()),
        (Tone::Blue, false) => (rgb(0xe9f1fc).into(), rgb(0xc9dcf6).into(), rgb(0x1d5fbf).into()),
        (Tone::Blue, true) => (rgb(0x162b4d).into(), rgb(0x2d5494).into(), rgb(0x9bc4ff).into()),
        (Tone::Amber, false) => (rgb(0xfff1d7).into(), rgb(0xf0d9a4).into(), rgb(0x7a4f00).into()),
        (Tone::Amber, true) => (rgb(0x422e09).into(), rgb(0x7d5814).into(), rgb(0xfcd58b).into()),
        (Tone::Red, false) => (rgb(0xffecec).into(), rgb(0xf3c3c8).into(), rgb(0xa12a36).into()),
        (Tone::Red, true) => (rgb(0x4a161c).into(), rgb(0x8c2e38).into(), rgb(0xffa6b0).into()),
        (Tone::Indigo, false) => (rgb(0xeef2ff).into(), rgb(0xc7d2fe).into(), rgb(0x3730a3).into()),
        (Tone::Indigo, true) => (rgb(0x1e204a).into(), rgb(0x434794).into(), rgb(0xb8c0ff).into()),
        (Tone::Slate, false) => (rgb(0xf1f4f8).into(), rgb(0xd5dde6).into(), rgb(0x44525f).into()),
        (Tone::Slate, true) => (rgb(0x252d38).into(), rgb(0x3f4c5e).into(), rgb(0xcbd5e1).into()),
    }
}

pub(super) fn tone_badge(label: impl Into<SharedString>, tone: Tone, cx: &App) -> Div {
    let (bg, border, fg) = tone_colors(tone, cx);
    div().flex_shrink_0().px(px(6.)).py(px(1.)).rounded(px(4.)).bg(bg).border_1().border_color(border).text_xs().font_semibold().text_color(fg).child(label.into())
}

pub(super) fn count_pill(n: usize, cx: &App) -> Option<Div> {
    if n == 0 {
        return None;
    }
    let (bg, _, fg) = tone_colors(Tone::Accent, cx);
    Some(div().flex_shrink_0().min_w(px(18.)).px(px(5.)).rounded(px(999.)).bg(bg).text_xs().font_semibold().text_color(fg).text_center().child(n.to_string()))
}

pub(super) fn actor_badge(actor: &str, cx: &App) -> Div {
    let tone = match actor {
        "환자" | "사용자" | "고객" => Tone::Green,
        "의료진" | "개발자" | "담당자" => Tone::Blue,
        "관리자" | "운영자" => Tone::Amber,
        _ => Tone::Slate,
    };
    tone_badge(actor.to_string(), tone, cx)
}

pub(super) fn tone_for_label(label: &str) -> Tone {
    match label {
        "합의" | "계약" | "반영" => Tone::Green,
        "결정 필요" | "기본안" | "보류" => Tone::Amber,
        "질문" | "설계 기준" => Tone::Blue,
        "내부" => Tone::Dark,
        "범위 검토" | "공유 제외" => Tone::Red,
        _ => Tone::Slate,
    }
}

pub(super) fn kind_badge(label: &str, cx: &App) -> Div {
    tone_badge(label.to_string(), tone_for_label(label), cx)
}

pub(super) fn internal_box(text: impl Into<SharedString>) -> Div {
    div().px_2().py_1().rounded(px(4.)).bg(rgb(0x2a3644)).text_xs().text_color(rgb(0xdfe6ec)).child(text.into())
}

fn status_label(status: &str) -> &'static str {
    match status {
        "open" => "진행 중",
        "shared" => "확정 · 공유됨",
        "discarded" => "폐기",
        _ => "",
    }
}

/// 대상을 한 줄로: 번호 + 종류 · 이름 · 상태
fn target_line(t: &Target, state_label: Option<&str>) -> (String, String) {
    let state = if t.kind != "step" { state_label.filter(|s| !s.is_empty()).map(|s| format!("상태 {s}")) } else { None };
    let rest = [Some(target_label(&t.kind).to_string()), Some(t.label.clone()), state].into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    (t.id.clone(), rest)
}

impl Render for ReviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 버전이 없으면 웹뷰를 그리지 않는다. 그리지 않는 동안에는 감춰 둔다
        let center = self.center(cx).into_any_element();
        h_flex()
            .size_full()
            .items_start()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if this.target.is_some() && !this.busy && ev.keystroke.key == "enter" && (m.platform || m.control) {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                // 글을 쓰는 칸에 초점이 있을 때는 단축키로 보지 않는다
                let m = &ev.keystroke.modifiers;
                if this.focus_handle.is_focused(window) && !m.platform && !m.control && !m.alt {
                    this.on_key(&ev.keystroke.key, cx);
                }
            }))
            .children(self.show_left.then(|| self.left(cx).into_any_element()))
            .child(center)
            .children(self.show_right.then(|| self.right(cx).into_any_element()))
    }
}
