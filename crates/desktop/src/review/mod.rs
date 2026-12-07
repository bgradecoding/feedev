//! 설계 검토. 가운데는 웹뷰이고 양옆은 네이티브다.
//!
//! 가운데 웹뷰는 브라우저용 검토 화면(`app/`)을 '끼워 넣기' 모드(`?embed`)로 연다. 그 화면이 화면 시연(기기 틀, 코멘트 핀,
//! 요소 강조), 설계 문서, 시스템 단계를 그린다. 브라우저로 들어온 고객이 보는 것과 같은 코드다.
//! 양옆의 패널(버전·세션, 프로세스·화면·문서 목록, 코멘트·호출 흐름·화면 항목)은 앱이 그리고, 둘은 짧은 알림을 주고받는다.
//!   앱 → 화면: `window.__feedev.cmd({ type, … })`  (어느 화면·문서·단계를 열지, 모드, 보기)
//!   화면 → 앱: `window.ipc.postMessage(JSON)`      (지금 보는 것, 고른 코멘트 대상과 미리 채운 글, 일어난 호출, 버전을 바꿔 달라는 부탁)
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
/// 작업본이 보이지 않는 프로젝트에서 가운데 화면이 작업본으로 옮겨 달라고 했을 때의 안내.
/// 가운데 띠의 알림 칸(한 줄, 360px)에 다 들어가게 짧게 쓴다(웹 검토 화면은 같은 뜻을 길게 쓴다)
const WORK_HIDDEN: &str = "작업본 보이기가 꺼져 있음(프로젝트 설정)";

/// 고치던 코멘트에 저장하지 않은 수정이 있어 다른 대상으로 옮기지 않고 기다릴 때의 알림(한 줄에 들어가게 짧게)
fn pending_notice(comment: &str) -> String {
    format!("{comment} 고친 글 저장 안 됨 · 같은 대상을 한 번 더 누르면 옮김")
}

#[derive(Clone, Copy, PartialEq)]
enum LeftTab {
    Process,
    Screens,
    Docs,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviewMode {
    Demo,
    Comment,
    Backend,
}

impl ReviewMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Demo => "demo",
            Self::Comment => "comment",
            Self::Backend => "backend",
        }
    }
    pub(super) fn from_wire(raw: &str) -> Self {
        match raw {
            "comment" => Self::Comment,
            "backend" => Self::Backend,
            _ => Self::Demo,
        }
    }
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
        /// 화면이 미리 채운 코멘트 글과 종류('코멘트로 기록', '불일치 수정 코멘트 등록' 등). 없을 수 있다
        #[serde(default, deserialize_with = "page_draft")]
        draft: Option<PageDraft>,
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
    /// 화면이 버전을 바꿔 달라고 부탁했다('작업본 편집' 등). 버전 고르기는 앱이 하고, 앱이 화면에 시킨다
    #[serde(rename = "version-request")]
    VersionRequest {
        id: String,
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

/// 화면이 대상과 함께 보내는 미리 채운 코멘트. 둘 다 빈 글일 수 있다
#[derive(Deserialize, Default, Clone)]
struct PageDraft {
    #[serde(default)]
    text: String,
    #[serde(default)]
    kind: String,
}

impl PageDraft {
    /// 코멘트 종류의 번호. `KINDS` 에 없는 종류는 버린다
    fn kind_index(&self) -> Option<usize> {
        KINDS.iter().position(|k| *k == self.kind)
    }
    /// 입력 칸에 넣을 글. 앞뒤 빈칸을 떼고, 비었거나 서버가 받는 코멘트 길이(4000자)를 넘으면 버린다
    fn usable_text(&self) -> Option<&str> {
        let text = self.text.trim();
        (!text.is_empty() && text.chars().count() <= 4000).then_some(text)
    }
}

/// 미리 채운 코멘트의 모양이 틀리면 그것만 버린다(고른 대상은 그대로 받는다)
fn page_draft<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<PageDraft>, D::Error> {
    Ok(Value::deserialize(de).ok().and_then(|v| serde_json::from_value(v).ok()))
}

/// 코멘트 쓰기 칸의 다음 상태(글, 종류 번호, 내부 메모 표시, 쓰던 글 뒤에 붙였는지)
#[derive(Debug, PartialEq)]
struct DraftState {
    text: String,
    kind: usize,
    internal: bool,
    appended: bool,
}

/// 새 대상을 고르며 미리 채운 코멘트를 받은 뒤의 쓰기 칸. 웹 검토 화면(shell.js 의 setTarget·mergeDraft)과 같은 규칙이다.
/// - 고치던 코멘트가 있었으면(`editing`) 그 글·종류·내부 메모 표시는 버리고 새 코멘트로 시작한다(옛 글이 새 대상에 등록되지 않게)
/// - 미리 채운 글은 쓰던 글이 없으면 넣고, 있으면 줄을 바꿔 뒤에 붙인다(말없이 버리지 않는다). 이미 들어 있으면 그대로 둔다
/// - 종류는 글을 넣거나 붙였을 때만 미리 정한 종류로 바꾼다
fn next_draft(editing: bool, text: &str, kind: usize, internal: bool, draft: Option<&PageDraft>) -> DraftState {
    let mut out = if editing { DraftState { text: String::new(), kind: 0, internal: false, appended: false } } else { DraftState { text: text.to_string(), kind, internal, appended: false } };
    let Some((add, draft_kind)) = draft.and_then(|d| d.usable_text().map(|t| (t, d.kind_index()))) else { return out };
    let cur = out.text.trim().to_string();
    let changed = if cur.is_empty() {
        out.text = add.to_string();
        true
    } else if !cur.contains(add) {
        out.text = format!("{cur}\n{add}");
        out.appended = true;
        true
    } else {
        false
    };
    if changed && let Some(k) = draft_kind {
        out.kind = k;
    }
    out
}

/// 고치는 코멘트: 그 번호와 그 코멘트가 든 세션. 코멘트 번호는 세션마다 C-001 부터 다시 매기므로 세션까지 함께 둔다
/// (다른 세션의 같은 번호 코멘트를 고치지 않게)
#[derive(Clone, Debug, PartialEq)]
struct Editing {
    comment: String,
    session: String,
}

/// 창이 없는 곳(세션·버전 바꾸기, 세션 동작의 결과)에서 고치기를 그만둔다. 고치던 중이었으면 쓰기 칸(옛 글·종류·내부 메모 표시)을
/// 비울 일을 남긴다(`stale`). 쓰기 칸은 창이 있는 다음 자리(대상 고르기·쓰기 그만두기)에서 비운다
fn drop_edit_mark<T>(editing: &mut Option<T>, stale: &mut bool) {
    if editing.take().is_some() {
        *stale = true;
    }
}

/// 대상을 고르거나 쓰기를 그만둘 때 쓰기 칸을 비워야 하는지: 고치던 중이었거나, 앞서 고치기를 그만두고 비울 일이 남았다. 둘 다 지운다
fn take_edit_reset<T>(editing: &mut Option<T>, stale: &mut bool) -> bool {
    let was_editing = editing.take().is_some();
    let left_over = std::mem::take(stale);
    was_editing || left_over
}

/// 고치던 코멘트에 저장하지 않은 수정이 있는지(웹 검토 화면의 `editChanged` 와 같은 판정).
/// 그 코멘트가 지금 세션에 없으면(지워짐, 다른 세션으로 옮김) 쓰기 칸에 글이 있는지로 본다
fn unsaved_edit(editing: &Editing, session: Option<&Session>, text: &str, kind: usize, speaker: usize, internal: bool) -> bool {
    match session.filter(|s| s.id == editing.session).and_then(|s| s.comments.iter().find(|c| c.id == editing.comment)) {
        Some(c) => draft_differs(c, text, kind, speaker, internal),
        None => !text.trim().is_empty(),
    }
}

/// 세션이 바뀔 때(세션을 고름·새로 만듦·처음 열기·버전을 바꿔 세션을 닫음·세션 동작의 결과) 코멘트 쓰기를 정리한다. 창 없이 부를 수 있다.
/// 고른 대상·기다리던 대상을 비우고 고치기를 그만둔다(쓰기 칸의 옛 글은 다음에 대상을 고를 때 비운다). `draft` 는 쓰기 칸의
/// 지금 값(글, 종류 번호, 발언자 번호, 내부 메모 표시)이다. 고치던 글에 저장하지 않은 수정이 있었으면 그 알림 글을 돌려준다.
/// 세션을 바꾸기 전에 부른다(고친 것이 있는지 그 세션의 코멘트와 견준다)
fn stop_writing(
    target: &mut Option<Target>,
    editing: &mut Option<Editing>,
    stale: &mut bool,
    pending: &mut Option<(Target, Option<PageDraft>)>,
    session: Option<&Session>,
    draft: (&str, usize, usize, bool),
) -> Option<String> {
    let (text, kind, speaker, internal) = draft;
    let notice = editing.as_ref().filter(|e| unsaved_edit(e, session, text, kind, speaker, internal)).map(|e| format!("{} 코멘트를 고치던 글은 저장하지 않고 닫았습니다", e.comment));
    *target = None;
    *pending = None;
    drop_edit_mark(editing, stale);
    notice
}

/// 저장할 고치기가 지금 세션의 코멘트인지. 다른 세션의 코멘트를 고치던 것이면 보내지 않는다(그 세션의 같은 번호 코멘트를 덮지 않게).
/// 새 코멘트(고치기 없음)는 지금 세션에 단다
fn edit_belongs_to(editing: Option<&Editing>, session: &str) -> bool {
    editing.is_none_or(|e| e.session == session)
}

/// 고치던 코멘트와 쓰기 칸이 다른지(글·종류·발언자·내부 메모 표시). 웹 검토 화면의 `editChanged` 와 같은 판정.
/// 종류·발언자는 고치기를 시작할 때(`edit`)와 같은 번호로 견준다
fn draft_differs(c: &Comment, text: &str, kind: usize, speaker: usize, internal: bool) -> bool {
    let kind_of = KINDS.iter().position(|k| *k == c.kind).unwrap_or(0);
    let speaker_of = SPEAKERS.iter().position(|k| *k == c.speaker).unwrap_or(0);
    text != c.text || kind != kind_of || speaker != speaker_of || internal != c.internal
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
    mode: ReviewMode,
    internal_view: bool,
    left_tab: LeftTab,
    right_tab: RightTab,
    show_left: bool,
    show_right: bool,
    /// 가운데에 검토·확정 표를 보이는 중(웹뷰는 감춘다)
    reviewing: bool,
    // 코멘트 쓰기
    target: Option<Target>,
    editing: Option<Editing>,
    /// 창이 없는 곳에서 고치기를 그만둬, 쓰기 칸의 옛 글을 다음에 대상을 고를 때 비워야 함(`drop_edit_mark`)
    stale_edit: bool,
    /// 고치던 코멘트에 저장하지 않은 수정이 있어 옮기지 않고 기다리는 새 대상(과 미리 채운 글). 같은 대상을 한 번 더 고르거나 [고치던 글 버리고 옮기기]로 옮긴다
    pending_target: Option<(Target, Option<PageDraft>)>,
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

        // 미리 채운 코멘트 글을 입력 칸에 넣으려면 창이 필요하다
        let from_page = cx.spawn_in(window, async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                // 창을 잠깐 잡지 못해도 받기는 이어 간다. 이 보기가 사라졌을 때만 그만둔다
                if this.update_in(cx, |this, window, cx| this.on_page_message(&message, window, cx)).is_err() && this.upgrade().is_none() {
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
            mode: ReviewMode::Demo,
            internal_view,
            left_tab: LeftTab::Process,
            right_tab: RightTab::Comments,
            show_left: true,
            show_right: true,
            reviewing: false,
            target: None,
            editing: None,
            stale_edit: false,
            pending_target: None,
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
        if self.mode != ReviewMode::Demo {
            self.page(json!({ "type": "mode", "mode": self.mode.as_str() }), cx);
        }
    }

    fn valid_target(t: &Target) -> bool {
        TARGET_TYPES.contains(&t.kind.as_str()) && !t.id.is_empty() && t.id.chars().count() <= 120 && t.label.chars().count() <= 400 && t.context.chars().count() <= 400
    }

    fn on_page_message(&mut self, message: &str, window: &mut Window, cx: &mut Context<Self>) {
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
            FromPage::Mode { mode } => self.mode = ReviewMode::from_wire(&mode),
            FromPage::Target { target: None, .. } => self.cancel_draft(window, cx),
            FromPage::Target { target: Some(target), draft } if Self::valid_target(&target) => self.pick_target(target, draft, window, cx),
            // 목록에 있는 버전일 때만 옮긴다(화면에서 온 번호는 믿지 않는다). 없는 버전이면 옮기지 않고 까닭을 알린다
            FromPage::VersionRequest { id } => {
                if self.state.as_ref().is_some_and(|st| st.versions.iter().any(|v| v.id == id)) {
                    self.select_version(id, cx);
                } else if id == "work" {
                    self.show_toast(WORK_HIDDEN.into(), cx);
                } else {
                    self.show_toast(format!("목록에 없는 버전이라 옮기지 못했습니다: {}", id.chars().take(40).collect::<String>()), cx);
                }
            }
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
            FromPage::Key { key } => self.on_key(&key, window, cx),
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
        self.leave_session(cx);
        self.version = Some(version);
        self.session = None;
        self.load_model(cx);
        match session {
            Some(id) => {
                let (api, slug) = (self.api.clone(), self.slug.clone());
                ui::run(cx, move || api.session(&slug, &id), |this, res, cx| {
                    match res {
                        Ok(session) => {
                            this.leave_session(cx);
                            this.session = Some(session);
                        }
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
            self.leave_session(cx);
            self.session = None;
            if self.mode == ReviewMode::Comment {
                self.mode = ReviewMode::Demo;
            }
        }
        self.version = Some(version.clone());
        self.load_model(cx);
        self.page(json!({ "type": "version", "id": version }), cx);
        cx.notify();
    }

    fn select_session(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.show_sessions = false;
        self.confirm = None;
        self.leave_session(cx);
        self.focus = None;
        let Some(id) = id else {
            self.session = None;
            if self.mode == ReviewMode::Comment {
                self.mode = ReviewMode::Demo;
            }
            self.page(json!({ "type": "session", "id": null }), cx);
            return cx.notify();
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.session(&slug, &id), |this, res, cx| match res {
            Ok(session) => {
                // 응답을 기다리는 사이 옛 세션 목록에서 고르기·고치기를 시작했어도 새 세션으로 가져가지 않는다
                this.leave_session(cx);
                #[cfg(debug_assertions)]
                if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
                    eprintln!("[dev] 세션 {} · {} · 코멘트 {}건 · 올린 기록 {:?}", session.id, session.status, session.comments.len(), session.publication.as_ref().map(|p| (&p.branch, &p.change_number)));
                }
                // 세션은 버전에 묶인다. 다른 버전의 세션을 고르면 그 버전으로 옮긴다(가운데 화면도 스스로 옮긴다)
                if this.version.as_deref() != Some(session.version_id.as_str()) {
                    this.version = Some(session.version_id.clone());
                    this.load_model(cx);
                }
                if session.status != "open" && this.mode == ReviewMode::Comment {
                    this.mode = ReviewMode::Demo;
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

    fn set_mode(&mut self, mode: ReviewMode, cx: &mut Context<Self>) {
        if mode == ReviewMode::Comment && !self.session_open() {
            let why = if self.session.is_some() { "확정했거나 폐기한 세션에는 코멘트를 달 수 없습니다" } else { "피드백 세션을 시작하면 코멘트를 달 수 있습니다" };
            return self.show_toast(why.into(), cx);
        }
        self.mode = mode;
        self.page(json!({ "type": "mode", "mode": mode.as_str() }), cx);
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

    fn on_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "1" => self.set_mode(ReviewMode::Demo, cx),
            "2" => self.set_mode(ReviewMode::Comment, cx),
            "3" => self.set_mode(ReviewMode::Backend, cx),
            "b" | "B" => {
                let next = if self.mode == ReviewMode::Backend { ReviewMode::Demo } else { ReviewMode::Backend };
                self.set_mode(next, cx);
            }
            "[" => self.show_left = !self.show_left,
            "]" => self.show_right = !self.show_right,
            "Escape" | "escape" if self.target.is_some() => self.cancel_draft(window, cx),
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
        if picked || (self.follow_flow && self.mode == ReviewMode::Demo && self.target.is_none()) {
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

    /// 세션이 바뀔 때 코멘트 쓰기를 정리한다(`stop_writing`, 창이 없는 곳에서도 부른다). 세션을 바꾸기 전에 부른다.
    /// 고치던 글을 저장하지 않고 닫았으면 알린다(웹은 다음 대상을 고를 때 확인창으로 알린다)
    fn leave_session(&mut self, cx: &mut Context<Self>) {
        if let Some(notice) = self.leave_session_quietly(cx) {
            self.show_toast(notice, cx);
        }
    }

    /// `leave_session` 의 본체: 알림 글을 띄우지 않고 돌려준다(뒤에 다른 알림을 띄우는 곳에서 이 알림을 마지막에 띄운다)
    fn leave_session_quietly(&mut self, cx: &App) -> Option<String> {
        let text = self.text.read(cx).value().to_string();
        let draft = (text.as_str(), self.kind, self.speaker, self.internal);
        stop_writing(&mut self.target, &mut self.editing, &mut self.stale_edit, &mut self.pending_target, self.session.as_ref(), draft)
    }

    /// 고치던 코멘트에 저장하지 않은 수정이 있는지(웹의 `editChanged` 와 같은 판정)
    fn edit_changed(&self, cx: &App) -> bool {
        let Some(editing) = &self.editing else { return false };
        let text = self.text.read(cx).value().to_string();
        unsaved_edit(editing, self.session.as_ref(), &text, self.kind, self.speaker, self.internal)
    }

    /// 코멘트를 달 대상을 고른다(화면 요소·문서의 행·[코멘트] 단추). 미리 채운 글이 있으면 함께 넣는다.
    /// 고치던 코멘트에 저장하지 않은 수정이 있으면 바로 버리지 않는다: 같은 대상을 한 번 더 고르거나
    /// 오른쪽 패널의 [고치던 글 버리고 옮기기]를 누르면 옮긴다(웹의 확인창과 같은 보호). 취소(Esc·취소 단추)는 묻지 않는다
    fn pick_target(&mut self, target: Target, draft: Option<PageDraft>, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_comment() && self.edit_changed(cx) && !self.pending_target.as_ref().is_some_and(|(t, _)| t.id == target.id) {
            let id = self.editing.as_ref().map(|e| e.comment.clone()).unwrap_or_default();
            self.show_toast(pending_notice(&id), cx);
            // [고치던 글 버리고 옮기기] 줄이 보이게 오른쪽 패널의 코멘트 탭을 연다
            self.show_right = true;
            self.right_tab = RightTab::Comments;
            // 화면의 강조는 고치던 코멘트의 대상으로 둔다
            self.page(json!({ "type": "select", "id": self.target.as_ref().map(|t| t.id.clone()) }), cx);
            self.pending_target = Some((target, draft));
            return cx.notify();
        }
        if self.set_target(target, window, cx)
            && let Some(draft) = draft
        {
            self.fill_draft(draft, window, cx);
        }
    }

    /// 기다리던 새 대상으로 옮긴다(고치던 글은 버린다)
    fn take_pending_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((target, draft)) = self.pending_target.take()
            && self.set_target(target, window, cx)
            && let Some(draft) = draft
        {
            self.fill_draft(draft, window, cx);
        }
    }

    /// 코멘트를 달 대상을 고른다(묻지 않음, `pick_target` 이 부른다). 코멘트를 달 수 없으면 알리고 false
    fn set_target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_comment() {
            self.show_toast("진행 중인 세션을 골라야 코멘트를 달 수 있습니다".into(), cx);
            return false;
        }
        self.error = None;
        self.pending_target = None;
        // 고치던 코멘트에서 다른 대상으로 옮기면 그 글·종류·내부 메모 표시는 버린다(옛 글이 새 대상의 새 코멘트로 등록되지 않게. 웹과 같음).
        // 세션·버전을 바꿔 고치기를 그만둔 뒤 쓰기 칸에 남은 옛 글도 여기서 비운다
        if take_edit_reset(&mut self.editing, &mut self.stale_edit) {
            let next = next_draft(true, "", self.kind, self.internal, None);
            self.apply_draft(next, window, cx);
        }
        self.focus = Some(target.id.clone());
        self.right_tab = RightTab::Comments;
        self.show_right = true;
        self.page(json!({ "type": "select", "id": target.id }), cx);
        self.target = Some(target);
        cx.notify();
        true
    }

    /// 화면이 대상과 함께 보낸 미리 채운 코멘트를 받는다. `set_target` 뒤에 부른다(규칙은 `next_draft`). 이상한 값은 버린다
    fn fill_draft(&mut self, draft: PageDraft, window: &mut Window, cx: &mut Context<Self>) {
        // 코멘트를 달 수 없어 대상을 받지 않았으면 글도 받지 않는다
        if !self.can_comment() {
            return;
        }
        let current = self.text.read(cx).value().to_string();
        let next = next_draft(false, &current, self.kind, self.internal, Some(&draft));
        self.apply_draft(next, window, cx);
    }

    /// 쓰기 칸을 `next` 로 맞춘다. 글이 같으면 칸을 건드리지 않는다(쓰던 자리가 움직이지 않게)
    fn apply_draft(&mut self, next: DraftState, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = next.kind;
        self.internal = next.internal;
        if self.text.read(cx).value() != next.text {
            let text = next.text;
            self.text.update(cx, |state, cx| state.set_value(text, window, cx));
        }
        if next.appended {
            self.show_toast("쓰던 글 뒤에 미리 채운 글을 붙였습니다".into(), cx);
        }
    }

    /// 코멘트 쓰기를 그만둔다. 고치던 코멘트였으면 그 글은 버리고, 새 코멘트를 쓰던 중이면 글은 남긴다
    fn cancel_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_target = None;
        if take_edit_reset(&mut self.editing, &mut self.stale_edit) {
            let next = next_draft(true, "", self.kind, self.internal, None);
            self.apply_draft(next, window, cx);
        }
        self.target = None;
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
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        self.editing = Some(Editing { comment: comment.id.clone(), session });
        self.stale_edit = false;
        self.pending_target = None;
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
        // 다른 세션의 코멘트를 고치던 것이면 보내지 않는다(이 세션의 같은 번호 코멘트를 덮지 않게)
        if !edit_belongs_to(self.editing.as_ref(), &session) {
            let id = self.editing.as_ref().map(|e| e.comment.clone()).unwrap_or_default();
            self.error = Some(format!("{id} 은 다른 세션의 코멘트라 저장하지 않았습니다. [취소]를 누르고 이 세션의 코멘트를 다시 고르십시오"));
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
                Some(e) => api.update_comment(&slug, &session, &e.comment, &body),
                None => api.add_comment(&slug, &session, &body),
            },
            move |this, res, window, cx| match res {
                Ok(_) => {
                    this.busy = false;
                    this.target = None;
                    this.editing = None;
                    this.stale_edit = false;
                    this.pending_target = None;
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
                // 세션을 바꾸기 전에 코멘트 쓰기를 정리한다(옛 세션의 C-001 고치기가 새 세션의 C-001 로 가지 않게)
                let notice = this.leave_session_quietly(cx);
                this.busy = false;
                this.new_session = None;
                this.show_sessions = false;
                this.page(json!({ "type": "session", "id": session.id }), cx);
                this.show_toast(format!("{} 세션을 시작했습니다. 구성원 화면도 이 세션으로 열립니다", session.id), cx);
                this.session = Some(session);
                // 세션을 시작하면 곧바로 코멘트를 달 수 있게(백엔드 모드가 아니면 코멘트 모드로) 둔다
                if this.mode != ReviewMode::Backend {
                    this.set_mode(ReviewMode::Comment, cx);
                }
                // 고치던 글을 저장하지 않고 닫았다는 알림을 마지막에 띄운다(세션 시작 알림에 가리지 않게)
                if let Some(notice) = notice {
                    this.show_toast(notice, cx);
                }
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
                let notice = this.leave_session_quietly(cx);
                if session.status != "open" && this.mode == ReviewMode::Comment {
                    this.mode = ReviewMode::Demo;
                    this.page(json!({ "type": "mode", "mode": "demo" }), cx);
                }
                this.session = Some(session);
                this.page(json!({ "type": "refresh" }), cx);
                if action == "share" {
                    this.show_toast("피드백을 확정해 공유했습니다".into(), cx);
                }
                if let Some(notice) = notice {
                    this.show_toast(notice, cx);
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
            "mode" => self.set_mode(ReviewMode::from_wire(arg), cx),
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
                    match self.mode {
                        ReviewMode::Demo => "시연",
                        ReviewMode::Comment => "코멘트",
                        ReviewMode::Backend => "백엔드 API",
                    },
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
            .child(Button::new("toggle-left").small().ghost().label("◧").tooltip("왼쪽 패널 접기·펴기 ( [ )").on_click(cx.listener(|this, _, window, cx| this.on_key("[", window, cx))))
            .child(
                h_flex()
                    .gap_1()
                    .child(Button::new("mode-demo").small().label("시연").tooltip("화면을 실제처럼 조작 ( 1 )").selected(self.mode == ReviewMode::Demo).on_click(cx.listener(|this, _, _, cx| this.set_mode(ReviewMode::Demo, cx))))
                    .child(Button::new("mode-comment").small().label("코멘트").tooltip("화면 요소를 골라 코멘트 ( 2 )").selected(self.mode == ReviewMode::Comment).on_click(cx.listener(|this, _, _, cx| this.set_mode(ReviewMode::Comment, cx))))
                    .child(Button::new("mode-backend").small().label("백엔드 API").tooltip("매트릭스 API · 데이터 인스펙터 및 계약 편집 ( 3 또는 B )").selected(self.mode == ReviewMode::Backend).on_click(cx.listener(|this, _, _, cx| this.set_mode(ReviewMode::Backend, cx)))),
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
        bar = bar.child(Button::new("toggle-right").small().ghost().label("◨").tooltip("오른쪽 패널 접기·펴기 ( ] )").on_click(cx.listener(|this, _, window, cx| this.on_key("]", window, cx))));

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

        let hint = match self.mode {
            ReviewMode::Demo => None,
            ReviewMode::Comment => {
                let text = if self.step.is_some() {
                    "코멘트 모드: [이 단계에 코멘트]나 처리 흐름 단계의 [코멘트]를 누르면 그 항목에 코멘트가 붙습니다"
                } else if self.doc.is_some() {
                    "코멘트 모드: 표의 행이나 문단을 누르면 그 항목에 코멘트가 붙습니다"
                } else {
                    "코멘트 모드: 화면 요소를 누르면 그 요소에, 빈 곳을 누르면 화면 전체에 코멘트가 붙습니다"
                };
                Some(div().px_3().py_1().child(note(text, cx)))
            }
            ReviewMode::Backend => Some(
                div()
                    .px_3()
                    .py_1()
                    .child(tone_badge("백엔드 X-Ray 모드 · 화면 요소를 누르면 연동 API 데이터를 열고, 필드·테이블 행의 [코멘트]로 의견을 남깁니다", Tone::Green, cx)),
            ),
        };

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
                    this.on_key(&ev.keystroke.key, window, cx);
                }
            }))
            .children(self.show_left.then(|| self.left(cx).into_any_element()))
            .child(center)
            .children(self.show_right.then(|| self.right(cx).into_any_element()))
    }
}

#[cfg(test)]
mod tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{
        Comment, DraftState, Editing, FromPage, PageDraft, Session, Target, WORK_HIDDEN, draft_differs, drop_edit_mark, edit_belongs_to, next_draft, pending_notice, stop_writing, take_edit_reset,
        unsaved_edit,
    };

    fn comment(id: &str, target: &str, kind: &str, speaker: &str, internal: bool, text: &str) -> Comment {
        serde_json::from_value(serde_json::json!({ "id": id, "target": { "type": "element", "id": target }, "kind": kind, "speaker": speaker, "internal": internal, "text": text })).unwrap()
    }

    fn session(id: &str, comments: Vec<Comment>) -> Session {
        serde_json::from_value(serde_json::json!({ "id": id, "title": id, "date": "2026-11-29", "owner": "시험 담당", "versionId": "v0.1", "status": "open", "comments": comments })).unwrap()
    }

    fn target(id: &str) -> Target {
        serde_json::from_value(serde_json::json!({ "type": "element", "id": id, "label": format!("{id} 이름"), "screen": "UI-PT-210" })).unwrap()
    }

    /// S-01: C-001(질문·우리·내부 메모), C-002(의견·고객)
    fn first_session() -> Session {
        session("S-20261129-01", vec![comment("C-001", "UI-PT-210-01", "질문", "우리", true, "옛 코멘트 글"), comment("C-002", "UI-PT-210-04", "의견", "고객", false, "둘째 코멘트")])
    }

    fn editing(comment: &str, session: &str) -> Option<Editing> {
        Some(Editing { comment: comment.into(), session: session.into() })
    }

    #[test]
    fn a_new_or_switched_session_never_inherits_the_comment_being_edited() {
        let s1 = first_session();
        // ① C-001 을 고쳐 쓰던 중 [새 세션] 으로 S-03 을 만듦(create_session 결과): 세션을 바꾸기 전에 대상을 비우고 고치기를 그만둔다.
        // 쓰기 칸이 닫혀(대상 없음) [저장]·⌘+Enter 로 보낼 것이 없고, 고친 글을 저장하지 않고 닫았다고 알린다
        let (mut tgt, mut edit, mut stale, mut pending) = (Some(target("UI-PT-210-01")), editing("C-001", &s1.id), false, None);
        let notice = stop_writing(&mut tgt, &mut edit, &mut stale, &mut pending, Some(&s1), ("고친 글(저장 안 함)", 3, 1, true));
        assert_eq!(notice.as_deref(), Some("C-001 코멘트를 고치던 글은 저장하지 않고 닫았습니다"));
        assert!(tgt.is_none() && edit.is_none() && pending.is_none() && stale);
        // 다음 대상을 고르면 쓰기 칸(옛 글·종류·내부 메모 표시)을 비운다
        assert!(take_edit_reset(&mut edit, &mut stale));
        // ② 세션 S-02 를 고른 직후(응답 전) 옛 목록의 C-002 [수정]: 응답 콜백도 같은 정리를 한다(고친 것이 없으면 알리지 않음)
        let (mut tgt, mut edit, mut stale, mut pending) = (Some(target("UI-PT-210-04")), editing("C-002", &s1.id), false, Some((target("UI-PT-210-03"), None)));
        assert_eq!(stop_writing(&mut tgt, &mut edit, &mut stale, &mut pending, Some(&s1), ("둘째 코멘트", 0, 0, false)), None);
        assert!(tgt.is_none() && edit.is_none() && pending.is_none() && stale);
        // 저장 규칙: 고치던 코멘트의 세션과 지금 세션이 다르면 보내지 않는다(번호가 같은 다른 세션의 코멘트를 덮지 않게).
        // 새 코멘트(고치기 없음)는 지금 세션에 단다
        let c2 = editing("C-002", "S-20261129-01");
        assert!(!edit_belongs_to(c2.as_ref(), "S-20261129-02") && !edit_belongs_to(c2.as_ref(), "S-20261129-03"));
        assert!(edit_belongs_to(c2.as_ref(), "S-20261129-01") && edit_belongs_to(None, "S-20261129-03"));
        // 새 코멘트를 쓰던 중이면 대상만 비우고 쓰던 글은 남긴다(비울 일도 알림도 없음)
        let (mut tgt, mut edit, mut stale, mut pending) = (Some(target("UI-PT-210-01")), None, false, None);
        assert_eq!(stop_writing(&mut tgt, &mut edit, &mut stale, &mut pending, Some(&s1), ("새로 쓰던 글", 0, 0, false)), None);
        assert!(tgt.is_none() && !stale && !take_edit_reset(&mut edit, &mut stale));
    }

    #[test]
    fn closing_an_unsaved_edit_on_a_session_or_version_change_is_announced() {
        let s1 = first_session();
        let c1 = editing("C-001", &s1.id);
        // 고치기를 시작한 그대로(질문=3, 우리=1, 내부)면 알리지 않고, 글·종류·발언자·내부 표시 가운데 하나라도 바꿨으면 알린다
        let close = |draft: (&str, usize, usize, bool), session: Option<&Session>| {
            let (mut tgt, mut edit, mut stale, mut pending) = (Some(target("UI-PT-210-01")), c1.clone(), false, None);
            stop_writing(&mut tgt, &mut edit, &mut stale, &mut pending, session, draft)
        };
        assert_eq!(close(("옛 코멘트 글", 3, 1, true), Some(&s1)), None);
        for draft in [("R4 고친 글(저장 안 함)", 3, 1, true), ("옛 코멘트 글", 0, 1, true), ("옛 코멘트 글", 3, 0, true), ("옛 코멘트 글", 3, 1, false)] {
            assert_eq!(close(draft, Some(&s1)).as_deref(), Some("C-001 코멘트를 고치던 글은 저장하지 않고 닫았습니다"), "{draft:?}");
        }
        // 고치던 코멘트는 그 세션의 것과 견준다: 다른 세션에 번호가 같은 코멘트가 있어도 그것과 견주지 않는다(글이 있으면 고친 것으로 본다)
        let s3 = session("S-20261129-03", vec![comment("C-001", "UI-PT-210-02", "의견", "고객", false, "다른 구성원이 단 첫 코멘트")]);
        assert!(unsaved_edit(c1.as_ref().unwrap(), Some(&s3), "다른 구성원이 단 첫 코멘트", 0, 0, false));
        assert!(!unsaved_edit(c1.as_ref().unwrap(), Some(&s3), "  ", 0, 0, false));
        assert!(!unsaved_edit(c1.as_ref().unwrap(), Some(&s1), "옛 코멘트 글", 3, 1, true));
        // 세션을 닫은 뒤(세션 없음)에 남은 글도 고친 것으로 본다
        assert!(close(("옛 코멘트 글", 3, 1, true), None).is_some());
    }

    /// 가운데 띠 알림 칸(12px semibold, 한 줄 360px)에서 글이 차지하는 폭의 어림. 크롬으로 같은 글꼴을 잰 값보다 조금 크게 나오도록 잡았다
    fn toast_px(text: &str) -> f32 {
        text.chars()
            .map(|ch| match ch {
                '가'..='힣' => 10.5,
                ' ' => 3.5,
                c if c.is_ascii_alphanumeric() => 7.5,
                '.' | ',' | ':' | ';' | '(' | ')' | '[' | ']' | '\'' | '-' | '·' => 4.5,
                _ => 12.0,
            })
            .sum()
    }

    #[test]
    fn app_notices_fit_one_line_of_the_center_bar() {
        // 어림은 잰 값보다 작지 않다(크롬·같은 글꼴로 잰 값: 20자 179px, 27자 222px, 3차의 기다림 알림 603px)
        assert!(toast_px("담당자가 연 회의 세션으로 바꿨습니다") >= 179.0);
        assert!(toast_px("목록에 없는 버전이라 옮기지 못했습니다: v9.9") >= 222.0);
        assert!(toast_px("C-001 코멘트를 고치던 글이 저장되지 않았습니다. 같은 대상을 한 번 더 누르거나 [고치던 글 버리고 옮기기]를 누르면 옮깁니다") >= 603.0);
        let (mut tgt, mut edit, mut stale, mut pending) = (Some(target("UI-PT-210-01")), editing("C-1000", "S-20261129-01"), false, None);
        let closed = stop_writing(&mut tgt, &mut edit, &mut stale, &mut pending, None, ("고친 글", 0, 0, false)).unwrap();
        for text in [pending_notice("C-001"), pending_notice("C-1000"), WORK_HIDDEN.to_string(), closed] {
            assert!(toast_px(&text) <= 360.0, "{text}: {}px", toast_px(&text));
        }
        // 짧게 써도 누를 것과 켤 곳은 남긴다
        assert!(pending_notice("C-001").starts_with("C-001 ") && pending_notice("C-001").contains("같은 대상을 한 번 더 누르면 옮김"));
        assert!(WORK_HIDDEN.contains("작업본 보이기") && WORK_HIDDEN.contains("프로젝트 설정"));
    }

    #[test]
    fn edit_dropped_without_a_window_is_reset_at_the_next_target() {
        // C-001 을 고치던 중 세션·버전을 바꾸면(창이 없는 곳) 고치기는 그만두고, 다음에 대상을 고를 때 쓰기 칸을 비운다
        let (mut editing, mut stale) = (Some("C-001".to_string()), false);
        drop_edit_mark(&mut editing, &mut stale);
        assert_eq!((editing.as_deref(), stale), (None, true));
        assert!(take_edit_reset(&mut editing, &mut stale), "세션을 바꾼 뒤 새 대상을 고르면 옛 글·종류·내부 표시를 비워야 함");
        // 비운 뒤에는 다시 비우지 않는다(새 코멘트를 쓰던 글은 남는다)
        assert!(!take_edit_reset(&mut editing, &mut stale));
        // 고치던 코멘트가 없으면 세션을 바꿔도 비울 일이 없다
        drop_edit_mark(&mut editing, &mut stale);
        assert!(!stale && !take_edit_reset(&mut editing, &mut stale));
        // 고치던 중 바로 다른 대상을 고르면 비운다
        let mut editing = Some("C-002".to_string());
        assert!(take_edit_reset(&mut editing, &mut stale) && editing.is_none());
        // 버전을 두 번 바꿔도(작업본 요청 → 세션 고름) 한 번 비운다
        let mut editing = Some("C-003".to_string());
        drop_edit_mark(&mut editing, &mut stale);
        drop_edit_mark(&mut editing, &mut stale);
        assert!(take_edit_reset(&mut editing, &mut stale) && !take_edit_reset(&mut editing, &mut stale));
    }

    #[test]
    fn unsaved_edit_is_detected_like_the_web_review_page() {
        let c: Comment = serde_json::from_value(serde_json::json!({
            "id": "C-001", "target": { "type": "element", "id": "UI-PT-210-01" }, "kind": "질문", "speaker": "우리", "internal": true, "text": "옛 코멘트 글"
        }))
        .unwrap();
        // 고치기를 시작한 그대로면(종류 질문=3, 발언자 우리=1, 내부 표시) 바뀐 것이 없다
        assert!(!draft_differs(&c, "옛 코멘트 글", 3, 1, true));
        assert!(draft_differs(&c, "옛 코멘트 글(고침)", 3, 1, true));
        assert!(draft_differs(&c, "옛 코멘트 글", 0, 1, true));
        assert!(draft_differs(&c, "옛 코멘트 글", 3, 0, true));
        assert!(draft_differs(&c, "옛 코멘트 글", 3, 1, false));
        // 목록에 없는 종류의 코멘트는 고치기를 시작할 때처럼 첫 종류(의견)로 견준다
        let odd: Comment = serde_json::from_value(serde_json::json!({ "id": "C-002", "target": { "type": "element", "id": "E1" }, "kind": "옛 종류", "speaker": "고객", "text": "글" })).unwrap();
        assert!(!draft_differs(&odd, "글", 0, 0, false));
    }

    fn draft(text: &str, kind: &str) -> PageDraft {
        PageDraft { text: text.into(), kind: kind.into() }
    }

    #[test]
    fn next_draft_matches_the_web_rule() {
        let state = |text: &str, kind: usize, internal: bool, appended: bool| DraftState { text: text.into(), kind, internal, appended };
        // 고치던 코멘트(C-001, 종류 질문·내부 메모)에서 새 대상이 미리 채운 글과 오면: 옛 글·종류·내부 표시는 버리고 미리 채운 글로 시작
        assert_eq!(next_draft(true, "고치던 옛 글", 3, true, Some(&draft("미선언 필드 검토 필요", "결정 필요"))), state("미선언 필드 검토 필요", 2, false, false));
        // 고치던 중 미리 채운 글 없이 다른 대상을 고르거나 취소: 빈 칸, 종류 처음(의견), 내부 표시 끔
        assert_eq!(next_draft(true, "고치던 옛 글", 3, true, None), state("", 0, false, false));
        // 새 코멘트를 쓰던 중이면 글은 남고, 미리 채운 글은 줄을 바꿔 뒤에 붙는다. 종류는 붙였을 때만 바뀐다
        assert_eq!(next_draft(false, "정렬 기준이 궁금함 ", 3, true, Some(&draft("불일치 수정 필요", "의견"))), state("정렬 기준이 궁금함\n불일치 수정 필요", 0, true, true));
        // 빈 칸이면 넣고 종류를 바꾼다
        assert_eq!(next_draft(false, "  ", 0, false, Some(&draft("  미선언 필드 확인 ", "결정 필요"))), state("미선언 필드 확인", 2, false, false));
        // 이미 들어 있는 글이면 그대로 두고 종류도 바꾸지 않는다(같은 단추를 두 번 눌러도 겹치지 않게)
        assert_eq!(next_draft(false, "앞 글\n미선언 필드 확인", 3, false, Some(&draft("미선언 필드 확인", "결정 필요"))), state("앞 글\n미선언 필드 확인", 3, false, false));
        // 글이 없는 미리 채움(종류만)은 아무것도 바꾸지 않는다. 없는 종류는 글만 넣는다
        assert_eq!(next_draft(false, "쓰던 글", 1, false, Some(&draft("", "결정 필요"))), state("쓰던 글", 1, false, false));
        assert_eq!(next_draft(false, "", 1, false, Some(&draft("새 글", "합의함"))), state("새 글", 1, false, false));
    }

    #[test]
    fn version_request_is_read_from_the_page() {
        match serde_json::from_str::<FromPage>(r#"{"type":"version-request","id":"work"}"#) {
            Ok(FromPage::VersionRequest { id }) => assert_eq!(id, "work"),
            _ => panic!("버전 부탁 알림으로 읽지 못함"),
        }
        assert!(serde_json::from_str::<FromPage>(r#"{"type":"version-request"}"#).is_err());
    }

    fn target_message(raw: &str) -> (Option<Target>, Option<PageDraft>) {
        match serde_json::from_str::<FromPage>(raw) {
            Ok(FromPage::Target { target, draft }) => (target, draft),
            _ => panic!("대상 알림으로 읽지 못함: {raw}"),
        }
    }

    #[test]
    fn target_message_carries_prefilled_draft() {
        let (target, draft) = target_message(r#"{"type":"target","target":{"type":"api-field","id":"IF-01:response.readingTime"},"draft":{"text":"  응답 필드 추가 필요 ","kind":"결정 필요"}}"#);
        assert_eq!(target.map(|t| t.id).as_deref(), Some("IF-01:response.readingTime"));
        let draft = draft.expect("미리 채운 글");
        assert_eq!(draft.kind_index(), Some(2));
        assert_eq!(draft.usable_text(), Some("응답 필드 추가 필요"));
    }

    #[test]
    fn missing_or_malformed_draft_keeps_target() {
        for raw in [
            r#"{"type":"target","target":{"type":"element","id":"E1"}}"#,
            r#"{"type":"target","target":{"type":"element","id":"E1"},"draft":null}"#,
            r#"{"type":"target","target":{"type":"element","id":"E1"},"draft":"글"}"#,
            r#"{"type":"target","target":{"type":"element","id":"E1"},"draft":{"text":5,"kind":"의견"}}"#,
        ] {
            let (target, draft) = target_message(raw);
            assert_eq!(target.map(|t| t.id).as_deref(), Some("E1"), "{raw}");
            assert!(draft.is_none(), "{raw}");
        }
        let (target, _) = target_message(r#"{"type":"target","target":null}"#);
        assert!(target.is_none());
    }

    #[test]
    fn odd_draft_values_are_dropped() {
        let (_, draft) = target_message(r#"{"type":"target","target":{"type":"element","id":"E1"},"draft":{}}"#);
        let draft = draft.expect("빈 미리 채운 글");
        assert_eq!((draft.kind_index(), draft.usable_text()), (None, None));
        let odd = PageDraft { text: "   \n ".into(), kind: "합의함".into() };
        assert_eq!((odd.kind_index(), odd.usable_text()), (None, None));
        let long = PageDraft { text: "가".repeat(4001), kind: "질문".into() };
        assert_eq!((long.kind_index(), long.usable_text()), (Some(3), None));
        let edge = PageDraft { text: "가".repeat(4000), kind: String::new() };
        assert_eq!(edge.usable_text().map(|t| t.chars().count()), Some(4000));
    }
}
