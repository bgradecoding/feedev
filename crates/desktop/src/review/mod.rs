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
    ActiveTheme as _, Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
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
    analysis_page::OpenMenu,
    app::menu_label,
    client::{Api, encode},
    ui::{self, note},
    work_page,
};

const LEFT_W: f32 = 280.;
const RIGHT_W: f32 = 360.;
const BLANK: &str = r#"<!doctype html><meta charset="utf-8"><body style="margin:0;background:#e9edf1"></body>"#;
const BLANK_DARK: &str = r#"<!doctype html><meta charset="utf-8"><body style="margin:0;background:#17191d"></body>"#;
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

/// 가운데 띠 알림의 종류. 색으로 나눈다(성공은 초록, 주의는 노랑, 오류는 빨강)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ToastKind {
    Info,
    Success,
    Warn,
    Error,
}

/// 알림을 보이는 시간. 긴 글은 더 오래 둔다(웹 검토 화면과 같은 기준)
fn toast_duration(text: &str) -> Duration {
    if text.chars().count() > 40 { Duration::from_secs(6) } else { Duration::from_secs(4) }
}

/// 백엔드 모드 단추의 설명과 안내 띠. 회의용 보기에서는 도구 이름(X-Ray · 매트릭스 · 인스펙터)을 쓰지 않는다
fn backend_texts(internal_view: bool) -> (&'static str, &'static str) {
    if internal_view {
        ("API 확인 및 계약 편집 (3 또는 B)", "화면 요소를 눌러 연결된 API와 데이터를 확인하세요.")
    } else {
        ("백엔드 API 보기 (3 또는 B)", "백엔드 API 보기 · 화면 요소를 눌러 연결된 API를 확인하세요.")
    }
}

/// 발언자 이름의 번호(`SPEAKERS`). 모르는 이름은 고객(0)
fn speaker_index(name: &str) -> usize {
    SPEAKERS.iter().position(|s| *s == name).unwrap_or(0)
}

/// 새 코멘트의 발언자 기본값의 번호. 웹 검토 화면과 같은 기준(core `review::default_speaker`)을 쓴다:
/// 내부용 보기 권한이 있으면 '우리', 없으면 '고객'
fn default_speaker_index(internal: bool) -> usize {
    speaker_index(feedev_core::review::default_speaker(internal))
}

/// 웹 지시문 탭의 [설계 작업으로]가 넘긴 세션을 받을지. 이 프로젝트의 확정해 공유한 세션이고 이 사람에게 [설계 작업] 메뉴가 있을 때만
/// 그 세션 번호를 돌려준다. 아니면 옮기지 않은 까닭(화면에서 온 번호는 믿지 않는다)
fn open_work_target(state: Option<&ReviewState>, session: &str, has_work_menu: bool) -> Result<String, String> {
    let work = menu_label("work");
    if !has_work_menu {
        return Err(format!("[{work}] 메뉴가 없어 옮기지 않았습니다. 이 세션의 반영은 담당 개발자에게 요청하십시오."));
    }
    match state.and_then(|st| st.sessions.iter().find(|s| s.id == session)) {
        Some(s) if s.status == "shared" => Ok(s.id.clone()),
        Some(s) => Err(format!("{} 세션은 아직 확정해 공유하지 않아 [{work}]에서 맡길 수 없습니다. 먼저 [검토 · 확정]에서 확정하십시오.", s.id)),
        None => Err("이 프로젝트의 세션 목록에 없는 세션이라 옮기지 않았습니다.".into()),
    }
}

/// 가운데 화면이 뜬 뒤 버전을 다시 맞출지: 화면을 연 뒤 앱에서 버전을 바꿨거나, 다른 버전의 세션을 넘겨 웹이 그 세션의 버전으로 옮겨 갔다
fn page_needs_version(now: Option<&str>, opened: &str, session_version: Option<&str>) -> bool {
    let Some(now) = now else { return false };
    now != opened || session_version.is_some_and(|v| v != now)
}

fn show_review_webview(tab_active: bool, has_version: bool, reviewing: bool, modal_open: bool) -> bool {
    tab_active && has_version && !reviewing && !modal_open
}

/// 가운데 화면이 뜬 뒤(ready) 앱이 고른 세션(`now`)을 다시 보낼지. `page` 는 ready 에 실린, 웹이 실제로 고른 세션이다
/// (`Some(None)`: 고른 세션 없음. 주소의 세션을 받지 못한 때 등). 그 칸이 없는 예전 웹(`None`)이면
/// 지금까지처럼 주소에 적어 연 세션(`opened`)을 골랐다고 본다. 이번에 읽은 화면에 같은 세션을 이미 다시 보냈으면(`resent`) 또 보내지 않는다
/// (다시 보낸 세션도 받지 못했을 때 같은 일을 되풀이하지 않게)
fn page_needs_session(page: Option<Option<&str>>, opened: Option<&str>, now: Option<&str>, resent: Option<Option<&str>>) -> bool {
    match page {
        None => opened != now,
        Some(shown) => shown != now && resent != Some(now),
    }
}

/// ready 를 받은 뒤 이어 쓸 '다시 보낸 세션' 기록. 웹이 화면을 읽은 뒤 처음 보낸 ready(`first`)면 비운다:
/// 웹뷰가 스스로 다시 읽혀(앱이 화면을 다시 열지 않음) 새로 읽은 화면이 세션을 고르지 못했어도 한 번은 다시 보낸다.
/// 같은 화면이 ready 를 또 보내면(열지 못한 버전을 [다시 시도]로 연 때) 기록을 이어 써 같은 세션을 되풀이해 보내지 않는다.
/// 그 칸이 없는 예전 웹(`None`)이면 지금까지처럼 화면을 다시 열 때만 비운다
fn resent_after_ready(first: Option<bool>, resent: Option<Option<String>>) -> Option<Option<String>> {
    if first == Some(true) { None } else { resent }
}

/// 가운데 화면 한 번 열기 동안 세션을 다시 보낼지 가리는 기록: 주소에 적어 연 세션과, 이번에 읽은 화면에 다시 보낸 세션.
/// 화면을 열 때(`open`)와 ready 를 받을 때(`on_ready`)만 바뀐다(`PageLink` 가 부른다). GPUI 와 떨어져 있어 시험이 ready 알림을 그대로 넣어 본다
#[derive(Debug, Default)]
struct PageSession {
    /// 화면을 열 때 주소에 적은 세션
    opened: Option<String>,
    /// 이 화면이 뜬 뒤(ready) 웹이 고르지 못해 다시 보낸 세션(`page_needs_session`). 화면을 다시 열거나 웹이 화면을 새로 읽으면(첫 ready) 비운다
    resent: Option<Option<String>>,
}

impl PageSession {
    /// 화면을 연다: 주소에 적은 세션을 두고, 앞 화면에 다시 보낸 기록은 비운다
    fn open(&mut self, session: Option<String>) {
        self.opened = session;
        self.resent = None;
    }

    /// ready 알림 하나를 받는다. 웹이 화면을 새로 읽었으면(첫 ready) 다시 보낸 기록을 비우고, 볼 버전이 있으면 앱이 고른 세션(`now`)을
    /// 다시 보낼지 정한다. 보낼 세션 명령을 돌려주고 기록에 적는다. ready 가 아니거나 보낼 것이 없으면 None
    fn on_ready(&mut self, ready: &FromPage, now: Option<&str>) -> Option<Value> {
        let FromPage::Ready { empty, session, first } = ready else { return None };
        self.resent = resent_after_ready(*first, self.resent.take());
        if *empty || !page_needs_session(session.as_ref().map(|s| s.as_deref()), self.opened.as_deref(), now, self.resent.as_ref().map(|s| s.as_deref())) {
            return None;
        }
        self.resent = Some(now.map(String::from));
        Some(json!({ "type": "session", "id": now }))
    }
}

/// 가운데 화면과 맞출 앱의 지금 값: 버전, 고른 세션(번호와 기준 버전), 내부용 보기, 모드, 색상 테마.
/// 화면을 열 때와 ready 를 받을 때 같은 값을 만들어 `PageLink` 에 넘긴다(테마는 여는 주소에만 쓴다. 뜬 뒤에는 `sync_theme` 이 늘 보낸다)
struct PagePicks {
    version: Option<String>,
    session: Option<(String, String)>,
    internal_view: bool,
    mode: ReviewMode,
    theme: &'static str,
}

impl PagePicks {
    fn new(version: Option<&str>, session: Option<&Session>, internal_view: bool, mode: ReviewMode, theme: &'static str) -> Self {
        Self { version: version.map(String::from), session: session.map(|s| (s.id.clone(), s.version_id.clone())), internal_view, mode, theme }
    }
}

/// 가운데 화면 한 번 열기의 기록: 주소에 적은 버전·내부용 보기와 세션 기록(`PageSession`). 화면을 열 때(`open`: 열 주소를 만든다)와
/// ready 를 받을 때(`on_ready`: 보낼 명령을 정한다)만 바뀐다. 앱은 받은 주소를 열고 받은 명령을 차례로 보내기만 하므로,
/// 시험이 화면 열기 → 실제 ready 알림 → 보낼 명령을 GPUI 없이 그대로 본다
#[derive(Debug, Default)]
struct PageLink {
    /// 화면을 열 때 주소에 적은 버전
    version: String,
    /// 화면을 열 때 주소에 적은 보기(내부용인지)
    internal: bool,
    session: PageSession,
}

impl PageLink {
    /// 화면을 연다: 앱의 지금 값으로 열 주소(서버 뒤의 경로)를 만들고, 주소에 적은 값을 기록하며 앞 화면에 다시 보낸 세션 기록은 비운다.
    /// 고른 세션은 기준 버전이 지금 버전과 달라도 넘긴다(작업본을 보며 확정 세션의 코멘트를 읽고, 인스펙터가 그 세션을 반영할 근거로 잡는다).
    /// 웹은 세션을 고르면 그 세션의 버전으로 옮겨 가므로, 뜬 뒤 ready 를 받으면 지금 버전으로 되돌린다(세션은 읽기 전용으로 남는다).
    /// 볼 버전이 없으면 열지 않고 기록도 그대로 둔다(None)
    fn open(&mut self, slug: &str, now: &PagePicks) -> Option<String> {
        let version = now.version.clone()?;
        let session = now.session.as_ref().map(|(id, _)| id.clone());
        let mut path = format!("/p/{}/?embed=1&v={}&view={}&theme={}", slug, encode(&version), if now.internal_view { "internal" } else { "external" }, now.theme);
        if let Some(id) = &session {
            path.push_str(&format!("&s={}", encode(id)));
        }
        self.version = version;
        self.internal = now.internal_view;
        self.session.open(session);
        Some(path)
    }

    /// ready 알림 하나를 받아, 화면이 뜨는 사이 앱에서 바꾼 것을 맞추는 명령을 보낼 차례대로 돌려준다:
    /// 다시 보낼 세션(`PageSession::on_ready`. 웹이 실제로 고른 세션이 앱과 다를 때) → 버전 → 보기 → 모드.
    /// 세션 명령 뒤에 버전 명령이 가면 웹은 세션을 받은 뒤에도 그 버전에 남는다(웹 selectSession).
    /// 볼 버전이 없다는 ready 나 ready 가 아닌 알림이면 보내지 않는다(첫 ready 면 다시 보낸 세션 기록은 비운다)
    fn on_ready(&mut self, ready: &FromPage, now: &PagePicks) -> Vec<Value> {
        let resend = self.session.on_ready(ready, now.session.as_ref().map(|(id, _)| id.as_str()));
        if !matches!(ready, FromPage::Ready { empty: false, .. }) {
            return Vec::new();
        }
        let mut commands: Vec<Value> = resend.into_iter().collect();
        // 다른 버전의 세션을 넘겼으면 웹이 그 세션의 버전으로 옮겨 가 있다. 지금 버전으로 되돌린다(세션은 읽기 전용으로 남는다)
        if let Some(v) = &now.version
            && page_needs_version(Some(v.as_str()), &self.version, now.session.as_ref().map(|(_, sv)| sv.as_str()))
        {
            commands.push(json!({ "type": "version", "id": v }));
        }
        if now.internal_view != self.internal {
            commands.push(json!({ "type": "view", "view": if now.internal_view { "internal" } else { "external" } }));
        }
        if now.mode != ReviewMode::Demo {
            commands.push(json!({ "type": "mode", "mode": now.mode.as_str() }));
        }
        commands
    }
}

/// 코멘트를 달 수 있는지 가리는 데 쓰는 지금 상태
#[derive(Clone, Copy, Default)]
struct CommentFacts<'a> {
    /// 코멘트 쓰기 권한(프로젝트 권한과 서버가 알린 `viewer.canComment`)
    can_write: bool,
    has_versions: bool,
    /// 내부용 보기 권한(담당자·개발자)
    internal: bool,
    /// 세션 관리 권한(담당자)
    owner: bool,
    /// 고른 세션의 상태와, 그 세션이 지금 보는 버전의 것인지
    session: Option<(&'a str, bool)>,
    /// 고른 세션의 기준 버전(지금 보는 버전과 다르면 '(기준 v0.2)'로 알린다)
    session_version: &'a str,
    /// 지금 보는 것이 작업본인지
    work_version: bool,
    /// 지금 보는 버전에 진행 중인 세션이 있는지
    open_here: bool,
}

/// 버전·세션을 고르는 곳. 데스크톱은 왼쪽 패널이다(웹 검토 화면은 위쪽 막대라 '위의'라고 쓴다)
const PICKERS_AT: &str = "왼쪽";
const ASK_OWNER: &str = "담당자에게 새 세션을 요청하세요";
/// 다른 버전의 진행 중 세션을 읽기 전용으로 둔 때(데스크톱에만 있는 경우: 버전을 바꿔도 세션을 닫지 않는다)
const OTHER_VERSION_HINT: &str = "다른 버전의 세션입니다. 코멘트를 남기려면 세션을 다시 고르세요.";

/// 코멘트를 달 수 없을 때 할 일. 웹 검토 화면(`shell/shell.js` 의 `commentHint`)과 같은 문구·차례를 쓴다. 달 수 있으면 None
fn comment_hint(f: &CommentFacts) -> Option<String> {
    if !f.can_write {
        return Some("관리자에게 코멘트 권한을 요청하세요.".into());
    }
    if !f.has_versions {
        return Some(if f.internal { "코멘트를 남기려면 설계 버전을 먼저 만드세요." } else { "설계가 공유되면 코멘트를 남길 수 있습니다." }.into());
    }
    match f.session {
        Some((status @ ("shared" | "discarded"), here)) => {
            // 다른 버전(작업본 등)을 보며 읽는 중이면 기준 버전을 적고, 작업본으로는 세션을 열 수 없으니 고정 버전부터 고르라고 알린다(웹과 같은 글)
            let base = if here || f.session_version.is_empty() { String::new() } else { format!("(기준 {})", f.session_version) };
            let what = if status == "shared" { format!("확정해 공유한 세션{base}입니다") } else { format!("폐기한 세션{base}입니다") };
            let next = if f.work_version { format!("{PICKERS_AT} [버전]에서 고정된 버전을 고른 뒤 [새 세션]을 여세요") } else { "[새 세션]을 여세요".to_string() };
            return Some(if f.owner { format!("{what}. 읽기 전용입니다. {next}.") } else { format!("{what}. 읽기 전용입니다. {ASK_OWNER}.") });
        }
        Some(("open", true)) => return None,
        Some(("open", false)) => return Some(OTHER_VERSION_HINT.into()),
        _ => {}
    }
    if f.work_version {
        return Some(format!("작업본에서는 세션을 열 수 없습니다. {PICKERS_AT} [버전]에서 고정된 버전을 고르세요."));
    }
    if f.open_here {
        return Some(format!("{PICKERS_AT} [피드백 세션]에서 진행 중인 세션을 고르세요."));
    }
    Some(if f.owner { "코멘트를 남기려면 [새 세션]을 여세요.".to_string() } else { format!("진행 중인 세션이 없습니다. {ASK_OWNER}.") })
}

/// 이 보기에서 보이는 코멘트인지. 회의용 보기(고객과 함께 보는 화면)에서는 내부 메모와, 고객에게 공유하지 않기로 한 코멘트(공유 제외)를 뺀다.
/// 웹 검토 화면도 회의용 · 고객 보기의 목록과 건수에서 둘 다 뺀다. 내부용 보기에서는 모두 보인다('내부' · '공유 제외' 표시와 함께)
fn shown_in_view(internal_view: bool, c: &Comment) -> bool {
    internal_view || (!c.internal && c.include)
}

/// 회의용 보기의 검토·확정 표에서 숨긴 것을 알리는 글. 숨긴 것이 없으면 None
fn hidden_in_meeting_note(comments: &[Comment]) -> Option<String> {
    let memos = comments.iter().filter(|c| c.internal).count();
    let excluded = comments.iter().filter(|c| !c.internal && !c.include).count();
    let what: Vec<String> = [(memos, "내부 메모"), (excluded, "공유 제외 코멘트")].into_iter().filter(|(n, _)| *n > 0).map(|(n, w)| format!("{w} {n}건")).collect();
    (!what.is_empty()).then(|| format!("{}은 회의용 보기에서 숨겼습니다. 확정 전에 내부용 보기로 바꿔 함께 검토하십시오.", what.join(" · ")))
}

/// [삭제]를 한 번 누른 뒤 보이는 경고. 웹 검토 화면의 확인 창과 같은 글이다(서버는 세션 기록에 지운 사람과 글 앞부분을 남긴다)
pub(super) fn delete_warning(comment: &str) -> String {
    format!("{comment} 코멘트를 지웁니다. 되돌릴 수 없습니다. 세션 기록에 지운 사람과 글 앞부분이 남습니다.")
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
    /// 화면이 떴다. `empty` 이면 볼 수 있는 버전이 없다. `session` 은 웹이 실제로 고른 세션(`page_needs_session`),
    /// `first` 는 웹이 화면을 읽은 뒤 처음 보낸 ready 인지(`resent_after_ready`. 칸이 없으면 예전 웹)
    Ready {
        #[serde(default)]
        empty: bool,
        #[serde(default, deserialize_with = "page_session")]
        session: Option<Option<String>>,
        #[serde(default, deserialize_with = "page_flag")]
        first: Option<bool>,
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
    Lint {
        active: bool,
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
    /// 웹 지시문 탭의 [설계 작업으로]: 그 확정 세션을 [설계 작업]에서 에이전트에게 맡긴다(설계 작업 화면이 그 세션을 미리 고른다)
    #[serde(rename = "open-work")]
    OpenWork {
        session: String,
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

/// 화면이 대상과 함께 보내는 미리 채운 코멘트. 모두 빈 글일 수 있다
#[derive(Deserialize, Default, Clone)]
struct PageDraft {
    #[serde(default)]
    text: String,
    #[serde(default)]
    kind: String,
    /// 화면이 정한 발언자. 웹은 내부용 보기 권한이 있을 때 화면이 채운 글(실호출 결과, 빠른 문구)에 '우리'를 붙인다
    #[serde(default)]
    speaker: String,
}

impl PageDraft {
    /// 코멘트 종류의 번호. `KINDS` 에 없는 종류는 버린다
    fn kind_index(&self) -> Option<usize> {
        KINDS.iter().position(|k| *k == self.kind)
    }
    /// 발언자의 번호. `SPEAKERS` 에 없거나 비었으면 버린다
    fn speaker_index(&self) -> Option<usize> {
        SPEAKERS.iter().position(|s| *s == self.speaker)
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

/// ready 의 세션 칸: null 이면 고른 세션 없음(`Some(None)`), 글이면 그 번호. 칸이 없으면(예전 웹) `#[serde(default)]` 로 None.
/// 모양이 틀리면 칸이 없는 것으로 본다(ready 알림 전체를 버리지 않게)
fn page_session<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Option<String>>, D::Error> {
    Ok(match Value::deserialize(de).ok() {
        Some(Value::Null) => Some(None),
        Some(Value::String(id)) => Some(Some(id)),
        _ => None,
    })
}

/// ready 의 참·거짓 칸(`first`). 칸이 없거나(예전 웹) 모양이 틀리면 None(ready 알림 전체를 버리지 않게)
fn page_flag<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<bool>, D::Error> {
    Ok(Value::deserialize(de).ok().and_then(|v| v.as_bool()))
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

/// 화면이 채운 글을 넣었을 때의 발언자 번호. 내부용 보기 권한이 있으면 화면이 알린 발언자(웹은 '우리'를 보낸다, 없으면 기본값 '우리'),
/// 없으면 늘 고객이다(서버도 고객의 코멘트는 '고객'으로 적는다)
fn draft_speaker(internal: bool, draft: &PageDraft) -> usize {
    if !internal {
        return speaker_index(feedev_core::review::default_speaker(false));
    }
    draft.speaker_index().unwrap_or_else(|| default_speaker_index(true))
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

pub struct OpenSourceModal(pub crate::source_modal::SourceContext);

impl EventEmitter<OpenMenu> for ReviewView {}
impl EventEmitter<OpenSourceModal> for ReviewView {}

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
    // 검사 중에만 오른쪽 공간을 시연에 준다. 패널을 접어 둔 사용자 설정은 유지한다.
    linting: bool,
    /// 설계 작업 탭에 있을 때도 검토 화면과 작성 중인 글은 그대로 둔다
    tab_active: bool,
    /// 가운데에 검토·확정 표를 보이는 중(웹뷰는 감춘다)
    reviewing: bool,
    /// 사이드 소스 코드 모달이 열려 있는 중(네이티브 웹뷰가 모달을 가리지 않게 감춘다)
    modal_open: bool,
    // 웹뷰가 펼침 목록을 가리므로 선택지는 도구 모음이나 코멘트 바로 아래에 펼친다.
    show_states: bool,
    review_meta: Option<String>,
    show_presets: bool,
    show_kind_filter: bool,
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
    toast: Option<(String, ToastKind)>,
    /// 긴 알림을 눌러 펼쳤는지
    toast_open: bool,
    /// 한 번 더 누르면 지울 코멘트(잘못 눌러 지우지 않게)
    delete_armed: Option<String>,
    /// 방금 확정해 공유한 세션(다음 단계 안내를 보인다)
    just_shared: Option<String>,
    /// 프로젝트에 설계 원본이 있는지(없으면 버전이 없을 때 안내가 다르다)
    design_source: String,
    /// 설계 원본을 지금 읽을 수 있는지(Git 저장소는 받아 왔고 design/·versions/ 가 있을 때)
    design_ready: bool,
    /// 이 프로젝트에서 열 수 있는 메뉴(안내의 이동 단추를 그 메뉴가 있을 때만 둔다)
    menus: Vec<String>,
    /// 서버가 알린 이 사람의 코멘트 권한(`viewer.canComment`). 받기 전에는 프로젝트 권한만 본다
    server_can_comment: bool,
    /// 시스템 관리자인지(이 컴퓨터 서버면 설계 폴더를 정할 수 있다). 앱 틀이 가진 내 정보로 알려 준다
    system_admin: bool,
    /// 검토 상태를 한 번이라도 받았는지(받기 전에는 빈 화면 안내 대신 '불러오는 중')
    loaded: bool,
    busy: bool,
    webview: Entity<WebView>,
    /// 웹뷰에 로그인 쿠키를 놓았는지
    signed_in: bool,
    /// 가운데 화면이 떠서 시키는 일을 받을 수 있는지
    page_ready: bool,
    /// 가운데 화면을 열 때 주소에 적은 버전·세션·내부용 보기와, 이 화면이 뜬 뒤(ready) 웹이 고르지 못해 다시 보낸 세션.
    /// 뜨는 사이에 앱에서 바꾼 것을 맞추는 데 쓴다
    page_link: PageLink,
    focus_handle: FocusHandle,
    _toast_timer: Option<Task<()>>,
    _delete_timer: Option<Task<()>>,
    _subs: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl ReviewView {
    /// `system_admin`: 로그인한 사람이 시스템 관리자인지(앱 틀이 알려 준다. 화면이 따로 묻지 않는다)
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            .with_html(if cx.theme().is_dark() { BLANK_DARK } else { BLANK });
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
        let design_source = project.design_source.clone();
        let design_ready = project.design_ready;
        let menus = project.menu.iter().filter(|m| m.stage == "ready").map(|m| m.id.clone()).collect();
        let left_filter = cx.new(|cx| InputState::new(window, cx).placeholder("프로세스 · 화면 · 문서 검색"));
        let filter_sub = cx.subscribe(&left_filter, |_, _, _: &InputEvent, cx| cx.notify());
        let theme_sub = cx.observe_global::<gpui_kit::component::theme::Theme>(|this, cx| this.sync_theme(cx));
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
            linting: false,
            tab_active: true,
            reviewing: false,
            modal_open: false,
            show_states: false,
            review_meta: None,
            show_presets: false,
            show_kind_filter: false,
            target: None,
            editing: None,
            stale_edit: false,
            pending_target: None,
            kind: 0,
            speaker: default_speaker_index(internal_view),
            internal: false,
            text: cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("의견이나 합의한 내용 (개인정보 제외)")),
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
            toast_open: false,
            delete_armed: None,
            just_shared: None,
            design_source,
            design_ready,
            menus,
            server_can_comment: true,
            system_admin,
            loaded: false,
            busy: false,
            webview,
            signed_in: false,
            page_ready: false,
            page_link: PageLink::default(),
            focus_handle: cx.focus_handle(),
            _toast_timer: None,
            _delete_timer: None,
            _subs: vec![filter_sub, theme_sub],
            _tasks: vec![from_page, poll],
        };
        this.sync_webview_visibility(cx);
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
    /// 고른 세션이 지금 보는 버전의 세션인지. 다르면(다른 버전을 보는 중) 그 세션의 코멘트는 읽기만 한다
    fn session_on_version(&self) -> bool {
        self.session.as_ref().is_some_and(|s| Some(&s.version_id) == self.version.as_ref())
    }
    /// 코멘트 쓰기 권한: 프로젝트 권한과, 서버가 검토 상태에 함께 알린 `viewer.canComment`
    fn can_write_comments(&self) -> bool {
        self.can(perm::COMMENT_WRITE) && self.server_can_comment
    }
    fn can_comment(&self) -> bool {
        self.session_open() && self.session_on_version() && self.can_write_comments()
    }
    /// 내부용 보기 권한(개발자·담당자). 서버의 회의용 고정(`meeting`)이 아니면 있다. 없으면 발언자를 고르지 않는다(서버가 늘 '고객'으로 적는다)
    fn internal_permission(&self) -> bool {
        self.can(perm::DESIGN_INTERNAL) || self.state.as_ref().is_some_and(|s| !s.meeting)
    }
    /// 새 코멘트의 발언자 기본값(내부용 보기 권한이 있으면 '우리')
    fn speaker_default(&self) -> usize {
        default_speaker_index(self.internal_permission())
    }
    fn comment_facts(&self) -> CommentFacts<'_> {
        let state = self.state.as_ref();
        let version = self.version.as_deref();
        CommentFacts {
            can_write: self.can_write_comments(),
            has_versions: state.is_some_and(|s| !s.versions.is_empty()),
            internal: self.internal_permission(),
            owner: self.can(perm::SESSION_MANAGE),
            session: self.session.as_ref().map(|s| (s.status.as_str(), self.session_on_version())),
            session_version: self.session.as_ref().map(|s| s.version_id.as_str()).unwrap_or(""),
            work_version: version.is_some_and(|v| state.and_then(|s| s.versions.iter().find(|x| x.id == v)).is_some_and(|x| x.work)),
            open_here: state.is_some_and(|s| s.sessions.iter().any(|x| Some(x.version_id.as_str()) == version && x.status == "open")),
        }
    }
    /// 코멘트를 달 수 없을 때 할 일(웹 검토 화면과 같은 문구). 달 수 있으면 None. 검토 상태를 받기 전에는 '버전 없음'으로 잘못 알리지 않는다
    fn comment_hint(&self) -> Option<String> {
        if !self.loaded && self.state.is_none() {
            return Some("검토 상태를 불러오는 중입니다".into());
        }
        comment_hint(&self.comment_facts())
    }
    /// 코멘트를 달 수 없어 할 일을 알린다. 긴 글은 오른쪽 패널의 코멘트 칸에 다 보이게 그 탭을 연다
    fn tell_why_no_comment(&mut self, cx: &mut Context<Self>) {
        let why = self.comment_hint().unwrap_or_else(|| "지금은 코멘트를 달 수 없습니다".into());
        self.show_right = true;
        self.right_tab = RightTab::Comments;
        self.show_toast_kind(why, ToastKind::Warn, cx);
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
    /// 이 보기에서 보이는 코멘트. 회의용 보기에서는 내부 메모와 공유 제외 코멘트를 뺀다(`shown_in_view`)
    fn comments(&self) -> impl Iterator<Item = &Comment> {
        let internal = self.internal_view;
        self.session.iter().flat_map(|s| &s.comments).filter(move |c| shown_in_view(internal, c))
    }
    fn count(&self, test: impl Fn(&Comment) -> bool) -> usize {
        self.comments().filter(|c| test(c)).count()
    }
    fn can_edit(&self, c: &Comment) -> bool {
        let mine = c.author.as_ref().and_then(|a| a.login.as_deref()).is_some_and(|login| Some(login) == self.my_login());
        self.session_open() && self.session_on_version() && self.can_write_comments() && (self.can(perm::COMMENT_MODERATE) || mine)
    }
    fn fail(&mut self, err: String) {
        #[cfg(debug_assertions)]
        eprintln!("[dev] 오류: {err}");
        self.busy = false;
        self.error = Some(err);
    }
    fn show_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.show_toast_kind(text, ToastKind::Info, cx);
    }

    /// 가운데 띠에 알림을 보인다. 종류에 따라 색을 나누고, 긴 글은 오래 두며 눌러서 펼칠 수 있다
    fn show_toast_kind(&mut self, text: String, kind: ToastKind, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        eprintln!("[dev] 알림({kind:?}): {text}");
        let text: String = text.chars().take(600).collect();
        let wait = toast_duration(&text);
        self.toast = Some((text, kind));
        self.toast_open = false;
        self._toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                // 펼쳐 읽는 중이면 닫지 않는다
                if !this.toast_open {
                    this.toast = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    // ---- 가운데 화면과 주고받기 ------------------------------------------------

    /// 네이티브 웹뷰는 GPUI 트리에서 빼도 남으므로 탭을 옮길 때 직접 감춘다.
    pub fn suspend_tab(&mut self, cx: &mut Context<Self>) {
        self.page(json!({ "type": "lint-close" }), cx);
        self.tab_active = false;
        self.sync_webview_visibility(cx);
        cx.notify();
    }

    pub fn resume_tab(&mut self, cx: &mut Context<Self>) {
        if self.tab_active {
            return;
        }
        self.tab_active = true;
        self.sync_webview_visibility(cx);
        // 고른 버전과 세션을 유지한다. 작업 중 처음 생긴 버전은 바로 열고, 내용이 바뀔 수 있는 작업본은 다시 읽는다.
        self.load_state(self.version.is_none(), cx);
        if self.version.as_deref() == Some("work") {
            self.load_model(cx);
        }
        self.reload_session(false, cx);
        self.page(json!({ "type": "resume" }), cx);
        cx.notify();
    }

    pub fn set_modal_open(&mut self, open: bool, saved_any: bool, cx: &mut Context<Self>) {
        if self.modal_open == open && !saved_any {
            return;
        }
        self.modal_open = open;
        if open {
            self.page(json!({ "type": "lint-close" }), cx);
        }
        self.sync_webview_visibility(cx);
        if !open && saved_any {
            self.load_state(self.version.is_none(), cx);
            if self.version.as_deref() == Some("work") {
                self.load_model(cx);
            }
            self.page(json!({ "type": "resume" }), cx);
        }
        cx.notify();
    }

    /// ADE 영역 모달에서 다른 화면·상태를 탐색한 뒤 [검토 화면 맞춤]을 눌렀을 때 가운데 미리보기를 그 위치로 옮긴다.
    pub fn sync_from_source_modal(&mut self, screen_id: String, state_id: Option<String>, cx: &mut Context<Self>) {
        if !self.model.as_ref().is_some_and(|m| m.screens.iter().any(|s| s.id == screen_id)) {
            return;
        }
        let st = state_id.unwrap_or_default();
        if self.showing_screen() && self.screen.as_deref() == Some(screen_id.as_str()) {
            if !st.is_empty() {
                self.set_screen_state(st, cx);
            }
        } else {
            self.go_screen(screen_id, st, cx);
        }
    }

    /// 지금 보고 있는 화면·상태·문서·프로세스 단계·선택 항목에 맞춘 ADE 영역 코드 렌즈 초점을 만든다.
    pub fn source_context(&self) -> crate::source_modal::SourceContext {
        let focused = self
            .target
            .as_ref()
            .map(|t| t.id.clone())
            .or_else(|| self.focus.clone())
            .filter(|id| !id.is_empty() && id != "GENERAL");
        self.build_source_context(focused, self.mode == ReviewMode::Backend)
    }

    /// 오른쪽 패널(화면 항목 · 호출 흐름)에서 특정 항목 번호의 코드 영역을 바로 열 때 쓴다.
    pub(super) fn source_context_for_item(
        &self,
        target_id: impl Into<String>,
        backend_mode: bool,
    ) -> crate::source_modal::SourceContext {
        self.build_source_context(Some(target_id.into()), backend_mode)
    }

    fn build_source_context(
        &self,
        target_id: Option<String>,
        backend_mode: bool,
    ) -> crate::source_modal::SourceContext {
        let version = self.version.clone().unwrap_or_else(|| "work".into());
        let (screen_id, screen_state, preferred_path) = if self.showing_screen()
            && let Some(sc) = self.current_screen()
        {
            let eff_state = if !self.screen_state.is_empty() {
                self.screen_state.clone()
            } else {
                sc.states
                    .first()
                    .map(|st| st.id.clone())
                    .unwrap_or_else(|| "normal".into())
            };
            let file = sc.file.trim_start_matches('/');
            let path = if file.is_empty() {
                None
            } else if file.starts_with("design/") {
                Some(file.to_string())
            } else {
                Some(format!("design/{file}"))
            };
            (Some(sc.id.clone()), eff_state, path)
        } else {
            (None, String::new(), None)
        };

        crate::source_modal::SourceContext {
            version,
            screen_id,
            screen_state,
            doc_hint: self.doc.clone(),
            step_id: self.step.clone(),
            target_id,
            preferred_path,
            backend_mode,
            from_review: true,
            agent_busy: false,
        }
    }

    fn sync_webview_visibility(&mut self, cx: &mut Context<Self>) {
        let visible = show_review_webview(self.tab_active, self.version.is_some(), self.reviewing, self.modal_open);
        self.webview.update(cx, |view, _| {
            if visible != view.visible() {
                if visible { view.show() } else { view.hide() }
            }
        });
    }

    /// 가운데 화면에 일을 시킨다. 아직 뜨지 않았으면 버린다(뜬 뒤 ready 를 받으면 `PageLink::on_ready` 가 맞출 명령을 정한다)
    fn page(&self, command: Value, cx: &App) {
        if self.page_ready {
            let _ = self.webview.read(cx).raw().evaluate_script(&format!("window.__feedev && window.__feedev.cmd({command})"));
        }
    }

    /// 가운데 화면과 맞출 앱의 지금 값. 화면을 열 때와 ready 를 받을 때 이 값을 `PageLink` 에 넘긴다
    fn page_picks(&self, cx: &App) -> PagePicks {
        PagePicks::new(self.version.as_deref(), self.session.as_ref(), self.internal_view, self.mode, cx.theme().mode.name())
    }

    /// 가운데 화면을 지금 고른 버전·세션으로 연다. 열 주소와 그 기록은 `PageLink::open` 이 만든다. 처음 한 번은 로그인 표를 거친다(웹뷰에 쿠키가 놓인다)
    fn open_page(&mut self, cx: &mut Context<Self>) {
        let now = self.page_picks(cx);
        let Some(path) = self.page_link.open(&self.slug, &now) else { return };
        self.page_ready = false;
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

    /// 버전·세션과 작성 중인 코멘트를 유지한 채 웹뷰의 색상만 바꾼다.
    fn sync_theme(&self, cx: &App) {
        self.page(json!({ "type": "theme", "dark": cx.theme().is_dark() }), cx);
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
            ready @ FromPage::Ready { .. } => {
                self.page_ready = true;
                self.linting = false;
                self.sync_theme(cx);
                // 화면이 뜨는 사이 앱에서 바꾼 것(세션, 버전, 보기, 모드)을 맞추는 명령을 기록에서 받아 차례로 보낸다. 기록은 웹이 화면을 새로 읽었으면(첫 ready)
                // 앞서 다시 보낸 세션 기록을 비우고, 웹이 고른 세션이 앱과 다르면 세션을 다시 보내게 한다
                let now = self.page_picks(cx);
                for command in self.page_link.on_ready(&ready, &now) {
                    self.page(command, cx);
                }
                if matches!(ready, FromPage::Ready { empty: true, .. }) {
                    self.error = Some("이 프로젝트에는 아직 볼 수 있는 설계 버전이 없습니다".into());
                }
            }
            FromPage::Docs { docs } => self.docs = docs.into_iter().take(200).collect(),
            FromPage::View(v) => {
                // 원본에 있는 번호만 받는다
                let model = self.model.as_ref();
                self.screen = v.screen.filter(|id| model.is_some_and(|m| m.screens.iter().any(|s| &s.id == id))).or(self.screen.take());
                self.show_states = false;
                self.doc = v.doc.filter(|id| self.docs.iter().any(|d| &d.id == id));
                self.step = v.step.filter(|id| self.find_step(id).is_some());
                let known = self.current_screen().is_some_and(|s| s.states.iter().any(|st| st.id == v.state));
                self.screen_state = if known { v.state } else { String::new() };
                self.phone = v.width != "pc";
            }
            FromPage::Mode { mode } => self.mode = ReviewMode::from_wire(&mode),
            FromPage::Lint { active } => {
                self.linting = active && self.tab_active && !self.modal_open && !self.reviewing && self.can(perm::DESIGN_INTERNAL);
            }
            // 감추기 직전 웹뷰에서 보낸 입력이 작업 탭에서 코멘트를 닫거나 탭을 옮기지 않게 한다
            _ if !self.tab_active => return,
            FromPage::Target { target: None, .. } => self.cancel_draft(window, cx),
            FromPage::Target { target: Some(target), draft } if Self::valid_target(&target) => self.pick_target(target, draft, window, cx),
            // 목록에 있는 버전일 때만 옮긴다(화면에서 온 번호는 믿지 않는다). 없는 버전이면 옮기지 않고 까닭을 알린다
            FromPage::VersionRequest { id } => {
                if self.state.as_ref().is_some_and(|st| st.versions.iter().any(|v| v.id == id)) {
                    self.select_version(id, cx);
                } else if id == "work" {
                    self.show_toast_kind(WORK_HIDDEN.into(), ToastKind::Warn, cx);
                } else {
                    self.show_toast_kind(format!("목록에 없는 버전이라 옮기지 못했습니다: {}", id.chars().take(40).collect::<String>()), ToastKind::Warn, cx);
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
            // 화면에서 온 세션 번호는 이 프로젝트의 확정 세션일 때만 받는다(설계 작업 메뉴가 없는 사람에게는 옮기지 않는다)
            FromPage::OpenWork { session } => match open_work_target(self.state.as_ref(), &session, self.menus.iter().any(|m| m == "work")) {
                Ok(session) => return self.go_work_with(session, cx),
                Err(why) => self.show_toast_kind(why, ToastKind::Warn, cx),
            },
            _ => {}
        }
        cx.notify();
    }

    // ---- 불러오기 -----------------------------------------------------------

    /// 버전과 세션 목록을 받는다. `first` 이면 회의 세션(없으면 맨 뒤 버전)을 연다.
    fn load_state(&mut self, first: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(
            cx,
            move || Ok(api.review_state_and_access(&slug)),
            move |this, res, cx| {
                let Ok(res) = res else { return };
                this.loaded = true;
                this.apply_state(first, res, cx);
            },
        );
    }

    /// 받은 검토 상태를 넣는다. `first` 이면 회의 세션(없으면 맨 뒤 버전)을 연다
    fn apply_state(&mut self, first: bool, res: Result<(ReviewState, bool), String>, cx: &mut Context<Self>) {
        match res {
            Ok((state, can_comment)) => {
                self.server_can_comment = can_comment;
                // 발언자 기본값은 서버가 알린 보기(meeting)로도 맞춘다. 쓰는 중인 코멘트는 건드리지 않는다
                let idle = self.target.is_none() && self.editing.is_none();
                let meeting = state.meeting_session.clone();
                // 개발 중 확인용: 열 세션을 정해서 띄운다. 배포용 빌드에는 들어가지 않는다
                #[cfg(debug_assertions)]
                let meeting = if first { std::env::var("FEEDEV_DEV_SESSION").ok().or(meeting) } else { meeting };
                let session = meeting.and_then(|id| state.sessions.iter().find(|s| s.id == id).map(|s| (s.id.clone(), s.version_id.clone())));
                let last = state.versions.iter().rev().find(|v| !v.work).or(state.versions.last()).map(|v| v.id.clone());
                let gone = self.version.as_ref().is_some_and(|v| !state.versions.iter().any(|x| &x.id == v));
                self.state = Some(state);
                if idle {
                    self.speaker = self.speaker_default();
                }
                if (first && self.version.is_none()) || gone {
                    match session.as_ref().map(|(_, v)| v.clone()).or(last) {
                        Some(version) => self.start(version, session.map(|(id, _)| id), cx),
                        None => {
                            self.version = None;
                            self.model = None;
                            self.session = None;
                        }
                    }
                }
                self.sync_webview_visibility(cx);
            }
            // 설계 원본이 없거나 아직 준비되지 않은 프로젝트는 빈 화면의 안내가 같은 말을 하므로 오류 띠를 겹쳐 띄우지 않는다
            Err(_) if self.design_known_missing() => {}
            Err(err) => self.fail(err),
        }
    }

    /// 설계 원본이 없거나(폴더·저장소 모두 없음) Git 설계 저장소가 아직 준비되지 않았는지(서버가 검토 상태를 409로 막는다)
    fn design_known_missing(&self) -> bool {
        !matches!(self.design_source.as_str(), "git" | "folder") || (self.design_source == "git" && !self.design_ready)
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
        let requested = version.clone();
        ui::run(cx, move || api.model(&slug, &version, internal), move |this, res, _| match res {
            _ if this.version.as_ref() != Some(&requested) || this.internal_view != internal => {}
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
        // 세션은 닫지 않고 읽기 전용으로 둔다(작업본을 보면서 확정한 코멘트를 보며 계약을 고칠 수 있게). 코멘트를 달려면 세션을 다시 고른다
        if self.session.as_ref().is_some_and(|s| s.version_id != version) {
            self.leave_session(cx);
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
            // [세션 없이 보기]로 옮기면 검토표와 그 닫기 단추도 함께 사라진다.
            self.set_reviewing(false, cx);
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
        if !self.tab_active || self.busy {
            return;
        }
        self.reload_session(false, cx);
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.review_state_and_access(&slug), move |this, res, cx| {
            if !this.tab_active || this.busy {
                return;
            }
            let Ok((state, can_comment)) = res else { return }; // 잠깐 끊긴 것은 다음 차례에 다시 받는다
            this.server_can_comment = can_comment;
            let moved = state.meeting_session.clone().filter(|id| Some(id) != this.state.as_ref().and_then(|s| s.meeting_session.as_ref()));
            let had_versions = this.version.is_some();
            this.state = Some(state);
            // 버전이 없던 프로젝트에 버전이 생겼으면 연다
            if !had_versions {
                return this.load_state(true, cx);
            }
            // 담당자가 회의 세션을 바꾸면 따라간다. 코멘트를 쓰는 중이거나 세션을 관리하는 사람은 그대로 둔다
            let drafting = this.target.is_some() || this.editing.is_some();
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
            self.show_states = false;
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
        if mode == ReviewMode::Comment && !self.can_comment() {
            return self.tell_why_no_comment(cx);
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
        if on {
            self.page(json!({ "type": "lint-close" }), cx);
        }
        self.review_meta = None;
        self.confirm = None;
        self.sync_webview_visibility(cx);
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
            "]" if self.linting => {
                self.page(json!({ "type": "lint-close" }), cx);
                self.show_right = true;
            }
            "]" => self.show_right = !self.show_right,
            "Escape" | "escape" if self.linting => self.page(json!({ "type": "lint-close" }), cx),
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
        self.delete_armed = None;
        if let Some(notice) = self.leave_session_quietly(cx) {
            self.show_toast_kind(notice, ToastKind::Warn, cx);
        }
    }

    /// `leave_session` 의 본체: 알림 글을 띄우지 않고 돌려준다(뒤에 다른 알림을 띄우는 곳에서 이 알림을 마지막에 띄운다)
    fn leave_session_quietly(&mut self, cx: &App) -> Option<String> {
        self.review_meta = None;
        self.show_kind_filter = false;
        self.show_presets = false;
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
            self.show_toast_kind(pending_notice(&id), ToastKind::Warn, cx);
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
            self.tell_why_no_comment(cx);
            return false;
        }
        self.error = None;
        self.pending_target = None;
        // 고치던 코멘트에서 다른 대상으로 옮기면 그 글·종류·내부 메모 표시는 버린다(옛 글이 새 대상의 새 코멘트로 등록되지 않게. 웹과 같음).
        // 세션·버전을 바꿔 고치기를 그만둔 뒤 쓰기 칸에 남은 옛 글도 여기서 비운다
        if take_edit_reset(&mut self.editing, &mut self.stale_edit) {
            let next = next_draft(true, "", self.kind, self.internal, None);
            self.apply_draft(next, window, cx);
            self.speaker = self.speaker_default();
        }
        self.focus = Some(target.id.clone());
        self.right_tab = RightTab::Comments;
        self.show_right = true;
        self.page(json!({ "type": "select", "id": target.id }), cx);
        self.show_presets = false;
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
        // 화면이 채운 글(실호출 불일치, 빠른 문구)을 넣었으면 발언자를 화면이 알린 대로(웹은 '우리') 둔다. 웹과 같은 규칙이다
        if next.text != current {
            self.speaker = draft_speaker(self.internal_permission(), &draft);
        }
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
            self.speaker = self.speaker_default();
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
        self.show_presets = false;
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
        // 내부용 보기 권한이 없으면 발언자는 늘 고객이고 내부 메모 표시는 보내지 않는다(웹과 같다. 서버도 그렇게 적는다)
        let internal_permission = self.internal_permission();
        let body = CommentInput {
            target: self.editing.is_none().then(|| target.clone()),
            text: Some(text),
            kind: Some(KINDS[self.kind].into()),
            speaker: Some(SPEAKERS[if internal_permission { self.speaker.min(SPEAKERS.len() - 1) } else { 0 }].into()),
            internal: internal_permission.then_some(self.internal),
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
                    this.speaker = this.speaker_default();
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

    /// [삭제]: 처음 누르면 '한 번 더 눌러 지우기'로 바뀌고(5초) 그 아래에 웹과 같은 경고(`delete_warning`)가 보인다.
    /// 그 안에 한 번 더 누르면 지운다(되돌릴 수 없다. 서버가 세션 기록에 지운 사람과 글 앞부분을 남긴다)
    fn delete(&mut self, comment: String, cx: &mut Context<Self>) {
        if self.delete_armed.as_deref() != Some(comment.as_str()) {
            self.delete_armed = Some(comment.clone());
            self._delete_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.delete_armed.as_deref() == Some(comment.as_str()) {
                        this.delete_armed = None;
                        cx.notify();
                    }
                });
            }));
            return cx.notify();
        }
        self.delete_armed = None;
        let Some(session) = self.session.as_ref().map(|s| s.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let id = comment.clone();
        ui::run(cx, move || api.delete_comment(&slug, &session, &comment), move |this, res, cx| match res {
            Ok(_) => {
                this.show_toast_kind(format!("{id} 코멘트를 지웠습니다 · 세션 기록에 남김"), ToastKind::Success, cx);
                this.reload_session(true, cx)
            }
            Err(err) => this.fail(err),
        });
    }

    /// 지우기 단추의 글(한 번 누른 뒤에는 확인을 바란다)
    pub(super) fn delete_label(&self, comment: &str) -> &'static str {
        if self.delete_armed.as_deref() == Some(comment) { "한 번 더 눌러 지우기" } else { "삭제" }
    }

    /// 다음 단계: [설계 작업]에서 그 세션을 에이전트에게 맡긴다(설계 작업 화면이 그 세션을 미리 고른다)
    pub(super) fn go_work_with(&mut self, session: String, cx: &mut Context<Self>) {
        work_page::hand_over_session(&self.slug, &session);
        cx.emit(OpenMenu("work"));
    }

    /// 확정 세션 코멘트 카드의 [근거로 계약 편집]: 작업본으로 옮겨 가운데 화면의 백엔드 API 를 그 코멘트의 대상으로 열고, 그 코멘트를 계약 편집의 근거로 잡는다.
    /// 근거의 확정 세션·공유 대상 여부는 반영할 때 서버가 세션 기록으로 다시 본다. 작업본이 보이지 않는 프로젝트면 옮기지 않고 까닭을 알린다
    pub(super) fn edit_contract_with(&mut self, comment: &Comment, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if !self.state.as_ref().is_some_and(|st| st.versions.iter().any(|v| v.work)) {
            return self.show_toast_kind(WORK_HIDDEN.into(), ToastKind::Warn, cx);
        }
        self.set_reviewing(false, cx);
        if self.version.as_deref() != Some("work") {
            self.select_version("work".into(), cx);
        }
        self.mode = ReviewMode::Backend;
        self.page(json!({ "type": "mode", "mode": "backend" }), cx);
        self.page(json!({ "type": "focus", "target": basis_target(&session, comment) }), cx);
        self.focus = Some(comment.target.id.clone());
        self.show_toast_kind(format!("{} 코멘트를 근거로 작업본 계약을 엽니다 · 고친 뒤 반영하면 근거가 함께 남습니다", comment.id), ToastKind::Info, cx);
        cx.notify();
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
                this.show_toast_kind(format!("{} 세션을 시작했습니다. 구성원 화면도 이 세션으로 열립니다", session.id), ToastKind::Success, cx);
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
                let shared_id = session.id.clone();
                this.session = Some(session);
                this.page(json!({ "type": "refresh" }), cx);
                if action == "share" {
                    this.just_shared = Some(shared_id);
                    this.show_toast_kind("확정해 공유했습니다 · 다음: [설계 작업]에서 반영".into(), ToastKind::Success, cx);
                } else {
                    this.just_shared = None;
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
            Ok(p) => {
                this.busy = false;
                if p.change_url.is_empty() {
                    this.show_toast_kind(format!("가지 {} 에 올렸지만 병합 요청을 만들지 못했습니다", p.branch), ToastKind::Error, cx);
                } else {
                    this.show_toast_kind(format!("저장소에 올리고 병합 요청 {} 을 만들었습니다", p.change_number), ToastKind::Success, cx);
                }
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
                this.show_toast_kind("회의 세션으로 정했습니다. 구성원 화면도 이 세션으로 바뀝니다".into(), ToastKind::Success, cx);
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
        // 처음 연 설계 검토 화면에서만 한 번 돈다(다른 메뉴에 갔다 와도 되풀이하지 않는다)
        static RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(script) = std::env::var("FEEDEV_DEV_SCRIPT") else { return };
        if RAN.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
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
            "delete" => self.delete(arg.to_string(), cx),
            "version" => self.select_version(arg.to_string(), cx),
            "next-work" => {
                if let Some(id) = self.session.as_ref().map(|s| s.id.clone()) {
                    self.go_work_with(id, cx);
                }
            }
            "speaker" => eprintln!(
                "[dev] 발언자 기본값: {} · 발언자 고르기 {} · 코멘트 달 수 있음 {} · 서버 canComment {} · 세션이 이 버전의 것 {} · 안내 {:?}",
                SPEAKERS[self.speaker],
                self.internal_permission(),
                self.can_comment(),
                self.server_can_comment,
                self.session_on_version(),
                self.comment_hint()
            ),
            // 버전이 없을 때 빈 화면의 안내와 이동 단추
            "empty" => {
                let facts = EmptyFacts { design_source: &self.design_source, design_ready: self.design_ready, can_set_folder_here: self.api.is_local() && self.system_admin, can_work: self.can(perm::DESIGN_WORK), internal: self.internal_permission(), menus: &self.menus };
                eprintln!("[dev] 빈 화면 안내: {:?}", no_version_guide(&facts));
            }
            // 코멘트 카드마다 [근거로 계약 편집]이 보이는지(내부용 보기 · 설계 작업 권한 · 확정 세션의 공유 대상 API 코멘트)
            "cards" => {
                for c in self.comments() {
                    let shown = self.internal_view && self.can(perm::DESIGN_WORK) && self.session.as_ref().is_some_and(|s| basis_ready(&s.status, c));
                    eprintln!("[dev] 코멘트 카드 {} · {} {} · 공유 {} · 내부 {} · 근거로 계약 편집 {}", c.id, c.target.kind, c.target.id, c.include, c.internal, shown);
                }
            }
            // 확정 세션 코멘트 카드의 [근거로 계약 편집]을 누른 것과 같다
            "basis" => match self.session.as_ref().and_then(|s| s.comments.iter().find(|c| c.id == arg)).cloned() {
                Some(c) => self.edit_contract_with(&c, cx),
                None => eprintln!("[dev] 근거로 쓸 코멘트를 이 세션에서 찾지 못함: {arg}"),
            },
            "do" => match arg {
                "share" => self.session_action("share", cx),
                "unshare" => self.session_action("unshare", cx),
                "discard" => self.session_action("discard", cx),
                "reset" => self.reset_demo(cx),
                _ => {}
            },
            "dump" => {
                eprintln!(
                    "[dev] 띠 · 알림 {:?} · 방금 공유 {:?} · 지우기 대기 {:?} · 백엔드 안내 {:?} · 발언자 {}",
                    self.toast,
                    self.just_shared,
                    self.delete_armed,
                    backend_texts(self.internal_view).1,
                    SPEAKERS[self.speaker]
                );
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

        let left = if self.show_left { (IconName::PanelLeftClose, "왼쪽 패널 접기 ([)") } else { (IconName::PanelLeftOpen, "왼쪽 패널 열기 ([)") };
        let right = if self.show_right && !self.linting { (IconName::PanelRightClose, "오른쪽 패널 접기 (])") } else { (IconName::PanelRightOpen, "오른쪽 패널 열기 (])") };
        let mut bar = h_flex()
            .gap_2()
            .flex_wrap()
            .items_center()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(border)
            .child(icon_button("toggle-left", left.0, left.1).on_click(cx.listener(|this, _, window, cx| this.on_key("[", window, cx))));
        if has_version && !self.reviewing {
            bar = bar.child(
                ButtonGroup::new("review-mode").small().ghost()
                    .child(Button::new("mode-demo").label("시연").tooltip("화면 조작 (1)").selected(self.mode == ReviewMode::Demo).on_click(cx.listener(|this, _, _, cx| this.set_mode(ReviewMode::Demo, cx))))
                    .child(Button::new("mode-comment").label("코멘트").tooltip("코멘트 작성 (2)").selected(self.mode == ReviewMode::Comment).on_click(cx.listener(|this, _, _, cx| this.set_mode(ReviewMode::Comment, cx))))
                    .child(Button::new("mode-backend").label("백엔드 API").tooltip(backend_texts(self.internal_view).0).selected(self.mode == ReviewMode::Backend).on_click(cx.listener(|this, _, _, cx| this.set_mode(ReviewMode::Backend, cx)))),
            );
        }
        bar = bar.child(div().flex_1());
        if self.can(perm::DESIGN_INTERNAL) {
            bar = bar.child(
                ButtonGroup::new("review-audience").small()
                    .child(Button::new("view-external").label("회의용").tooltip("내부 메모와 공유 제외 코멘트 숨기기").selected(!self.internal_view).on_click(cx.listener(|this, _, _, cx| if this.internal_view { this.toggle_internal_view(cx) })))
                    .child(Button::new("view-internal").label("내부용").tooltip("내부 메모와 공유 제외 코멘트 표시").selected(self.internal_view).on_click(cx.listener(|this, _, _, cx| if !this.internal_view { this.toggle_internal_view(cx) }))),
            );
        }
        if self.can(perm::DESIGN_INTERNAL) && !self.menus.iter().any(|m| m == "work") {
            bar = bar.child(
                Button::new("review-top-source")
                    .small()
                    .ghost()
                    .icon(IconName::FileText)
                    .label("영역 코드")
                    .tooltip("현재 검토 화면·항목의 코드 영역만 뽑아 탐색·편집합니다")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(OpenSourceModal(this.source_context()));
                    })),
            );
        }
        if self.can(perm::SESSION_MANAGE) && self.session.is_some() {
            bar = bar.child(Button::new("toggle-review").small().primary().label(if self.reviewing { "화면으로" } else { "검토 · 확정" }).on_click(cx.listener(|this, _, _, cx| this.set_reviewing(!this.reviewing, cx))));
        }
        bar = bar.child(icon_button("toggle-right", right.0, right.1).on_click(cx.listener(|this, _, window, cx| this.on_key("]", window, cx))));

        // 제목과 미리보기 설정을 한 줄에 둔다. 화면 폭이 좁아져도 작업 전환과 패널 단추에 제목이 가려지지 않는다.
        let preview = (has_version && !self.reviewing).then(|| {
            let mut row = h_flex().gap_2().items_center().px_3().py_1();
            if !self.show_left && let Some(ver) = &self.version {
                let context = self.session.as_ref().map(|s| format!("{ver} · {} ({}건)", s.id, self.comments().count())).unwrap_or_else(|| ver.clone());
                row = row.child(div().max_w(relative(0.4)).truncate().text_xs().text_color(muted).child(context));
            }
            row = row.child(div().flex_1().min_w_0().truncate().text_sm().font_semibold().child(self.title()));
            if self.can(perm::DESIGN_INTERNAL) && self.showing_screen() && self.current_screen().is_some() && self.mode == ReviewMode::Demo {
                row = row.child(
                    Button::new("preview-design-lint")
                        .xsmall()
                        .ghost()
                        .icon(IconName::Palette)
                        .label("디자인 린트")
                        .selected(self.linting)
                        .tooltip(if self.linting { "디자인 린트 닫기" } else { "현재 화면을 검사하고 자동 수정 결과와 근거를 확인합니다" })
                        .disabled(!self.page_ready)
                        .on_click(cx.listener(|this, _, _, cx| this.page(json!({ "type": if this.linting { "lint-close" } else { "lint" } }), cx))),
                );
            }
            if self.internal_view && self.can(perm::DESIGN_INTERNAL) {
                row = row.child(
                    Button::new("preview-open-source")
                        .xsmall()
                        .ghost()
                        .icon(IconName::FileText)
                        .label("영역 코드")
                        .tooltip("지금 보고 있는 화면 상태·항목·연결 설계 계약 영역만 사이드 모달로 엽니다")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.emit(OpenSourceModal(this.source_context()));
                        })),
                );
            }
            let mut preview = v_flex().border_b_1().border_color(border);
            if self.showing_screen() && self.widths().len() > 1 {
                let (label, hint) = if self.phone { ("휴대폰", "PC 화면으로 전환") } else { ("PC", "휴대폰 화면으로 전환") };
                row = row.child(Button::new("switch-width").xsmall().ghost().icon(IconName::Replace).label(label).accessibility_label(format!("{label} · {hint}")).tooltip(hint).on_click(cx.listener(|this, _, _, cx| this.set_width(!this.phone, cx))));
            }
            if self.showing_screen() && let Some(sc) = self.current_screen().filter(|sc| sc.states.len() > 1) {
                let current = sc.states.iter().position(|st| st.id == self.screen_state).unwrap_or(0);
                let state = &sc.states[current];
                row = row.child(disclosure("toggle-states", self.show_states).label(format!("상태 · {}", state.label)).tooltip("화면 상태 변경").on_click(cx.listener(|this, _, _, cx| {
                    this.show_states = !this.show_states;
                    cx.notify();
                })));
                preview = preview.child(row);
                if self.show_states {
                    let mut states = h_flex().gap_1().flex_wrap().items_center().px_3().pb_1();
                    for (ix, st) in sc.states.iter().enumerate() {
                        let id = st.id.clone();
                        states = states.child(Button::new(("stage-state", ix)).xsmall().ghost().label(st.label.clone()).selected(ix == current).toggled(ix == current).on_click(cx.listener(move |this, _, _, cx| this.set_screen_state(id.clone(), cx))));
                    }
                    preview = preview.child(states);
                    if !sc.as_is_source.is_empty() && self.internal_view {
                        preview = preview.child(div().px_3().pb_1().text_xs().text_color(muted).child(format!("AS-IS · {}", sc.as_is_source)));
                    }
                }
            } else {
                preview = preview.child(row);
            }
            preview
        });

        // 알림이 모드 전환 단추를 밀어내지 않도록 따로 표시한다. 펼치면 자동으로 닫히지 않는다.
        let toast = self.toast.as_ref().map(|(text, kind)| {
            let color = match kind {
                ToastKind::Success => cx.theme().success,
                ToastKind::Warn => cx.theme().warning,
                ToastKind::Error => cx.theme().danger,
                ToastKind::Info => cx.theme().foreground,
            };
            div().id("center-toast").px_3().py_1().cursor_pointer().text_xs().text_color(color)
                .when(!self.toast_open, |el| el.truncate())
                .child(text.clone())
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.toast_open {
                        this.toast = None;
                    }
                    this.toast_open = !this.toast_open;
                    cx.notify();
                }))
        });

        let hint = match self.mode {
            ReviewMode::Comment if self.target.is_none() => Some(if self.step.is_some() {
                "의견을 남길 단계의 코멘트 버튼을 누르세요."
            } else if self.doc.is_some() {
                "의견을 남길 행이나 문단을 누르세요."
            } else {
                "요소를 누르거나 빈 곳을 눌러 화면 전체에 의견을 남기세요."
            }),
            ReviewMode::Backend if self.showing_screen() => Some(backend_texts(self.internal_view).1),
            _ => None,
        };

        let body = if self.reviewing {
            self.review_table(cx).into_any_element()
        } else if !has_version && !self.loaded && self.error.is_none() {
            // 검토 상태를 받기 전에는 빈 화면의 안내(버전 없음)를 먼저 보이지 않는다
            div().flex_1().p_6().child(note("불러오는 중", cx)).into_any_element()
        } else if !has_version {
            let facts = EmptyFacts {
                design_source: &self.design_source,
                design_ready: self.design_ready,
                can_set_folder_here: self.api.is_local() && self.system_admin,
                can_work: self.can(perm::DESIGN_WORK),
                internal: self.internal_permission(),
                menus: &self.menus,
            };
            let (text, go) = no_version_guide(&facts);
            let title = if self.internal_permission() { "아직 볼 수 있는 설계 버전이 없습니다" } else { "아직 공유된 설계가 없습니다" };
            div()
                .flex_1()
                .p_6()
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().font_semibold().child(title))
                        .child(div().text_sm().text_color(muted).child(text))
                        .children(go.map(|(menu, label)| ui::row().child(Button::new("no-version-go").small().primary().label(label).on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenMenu(menu)))))))
                        .children(self.error.as_ref().filter(|e| !e.contains("볼 수 있는 설계 버전이 없습니다")).map(|e| ui::error_banner(e, cx))),
                )
                .into_any_element()
        } else if self.modal_open {
            div()
                .flex_1()
                .p_6()
                .child(note("사이드 모달에서 설계 소스 코드를 보는 중입니다. 닫으면 화면 시연으로 돌아갑니다.", cx))
                .into_any_element()
        } else {
            div().flex_1().min_h_0().child(self.webview.clone()).into_any_element()
        };
        v_flex().flex_1().min_w_0().h_full().child(bar).children(preview).children(toast)
            .children(hint.filter(|_| has_version && !self.reviewing && self.toast.is_none()).map(|t| div().px_3().py_1().text_xs().text_color(muted).child(t)))
            .child(body)
    }
}

fn icon_button(id: impl Into<ElementId>, icon: IconName, label: &'static str) -> Button {
    Button::new(id).small().ghost().icon(icon).accessibility_label(label).tooltip(label)
}

fn disclosure(id: impl Into<ElementId>, open: bool) -> Button {
    Button::new(id).xsmall().ghost().icon(if open { IconName::ChevronUp } else { IconName::ChevronDown }).toggled(open)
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

/// 코멘트 카드에 [근거로 계약 편집]을 낼지: 확정해 공유한 세션의 공유 대상 코멘트이고(내부 메모가 아님), 대상이 API·필드·데이터 모델이다.
/// 서버도 같은 규칙으로 근거를 받는다(확정 전·공유 제외·내부 메모 코멘트는 400)
fn basis_ready(session_status: &str, c: &Comment) -> bool {
    session_status == "shared" && c.include && !c.internal && matches!(c.target.kind.as_str(), "interface" | "api-field" | "entity")
}

/// 가운데 화면에 보내는 대상(코멘트의 대상)과 근거. 화면은 근거의 세션·코멘트 번호만 서버에 보내고, 발언자·글·기준 버전은 근거 칸에 보이기만 한다
fn basis_target(session: &Session, c: &Comment) -> Value {
    let mut target = serde_json::to_value(&c.target).unwrap_or(Value::Null);
    if let Some(map) = target.as_object_mut() {
        map.insert(
            "basis".into(),
            json!({ "session": session.id, "comment": c.id, "speaker": c.speaker, "text": c.text.chars().take(160).collect::<String>(), "version": session.version_id }),
        );
    }
    target
}

/// 빈 설계 검토 화면의 안내를 정하는 데 쓰는 것
struct EmptyFacts<'a> {
    /// `git` · `folder` · `none`
    design_source: &'a str,
    design_ready: bool,
    /// 이 컴퓨터 서버의 시스템 관리자(설계 작업 폴더를 이 앱에서 정할 수 있다)
    can_set_folder_here: bool,
    can_work: bool,
    /// 내부용 보기 권한(담당자·개발자)
    internal: bool,
    /// 이 프로젝트에서 열 수 있는 메뉴
    menus: &'a [String],
}

/// 볼 버전이 없을 때 화면 가운데의 안내와 갈 메뉴(메뉴 번호, 단추 글). 설계 원본이 없으면 화면마다 같은 처방(`app::missing_design_hint`)을 쓰고,
/// 메뉴 이름은 왼쪽 메뉴와 같은 이름(`app::menu_label`)을 쓴다. 단추는 그 메뉴를 열 수 있을 때만 둔다
fn no_version_guide(f: &EmptyFacts) -> (String, Option<(&'static str, String)>) {
    let go = |menu: &'static str| f.menus.iter().any(|m| m == menu).then(|| (menu, work_page::go_label(menu)));
    if !f.internal {
        return ("담당자가 설계 버전을 만들어 공유하면 여기에 보입니다.".into(), None);
    }
    if f.design_source != "git" && f.design_source != "folder" {
        return (crate::app::missing_design_hint(f.can_set_folder_here), go("analysis"));
    }
    if f.design_source == "git" && !f.design_ready {
        // 설계 작업 화면과 같은 안내
        return (work_page::design_repo_unready_hint(), go("repos"));
    }
    if f.can_work {
        (format!("작업본은 있지만 고정한 버전이 없습니다. [{}]에서 화면을 확인한 뒤 첫 버전을 만드십시오. 버전을 기준으로 피드백 세션을 엽니다.", menu_label("work")), go("work"))
    } else {
        (format!("아직 고정한 버전이 없습니다. 담당자가 [{}]에서 첫 버전을 만들면 여기서 검토할 수 있습니다.", menu_label("work")), None)
    }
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
            .children((self.show_right && !self.linting).then(|| self.right(cx).into_any_element()))
    }
}

#[cfg(test)]
mod tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{
        CommentFacts, Comment, DraftState, Editing, EmptyFacts, FromPage, OTHER_VERSION_HINT, PageDraft, PageLink, PagePicks, PageSession, ReviewMode, SPEAKERS, Session, Target, WORK_HIDDEN, backend_texts, basis_ready, basis_target, comment_hint,
        default_speaker_index, delete_warning, draft_differs, draft_speaker, drop_edit_mark, edit_belongs_to, hidden_in_meeting_note, next_draft, no_version_guide, pending_notice, right::as_is_summary,
        open_work_target, page_needs_session, page_needs_version, resent_after_ready, show_review_webview, shown_in_view, stop_writing, take_edit_reset, toast_duration, unsaved_edit,
    };
    use std::time::Duration;

    #[test]
    fn the_review_webview_stays_hidden_on_work_and_behind_the_confirmation_table() {
        assert!(!show_review_webview(true, false, false, false), "아직 설계 버전이 없다");
        assert!(!show_review_webview(false, true, false, false), "작업 탭에 있는 동안 첫 버전이 도착했다");
        assert!(show_review_webview(true, true, false, false), "검토 탭에 돌아와 설계를 본다");
        assert!(!show_review_webview(true, true, true, false), "검토·확정 표를 열어 둔 채 돌아왔다");
        assert!(!show_review_webview(true, true, false, true), "사이드 소스 코드 모달이 열려 있는 동안에는 네이티브 웹뷰를 감춘다");
    }

    /// 웹 지시문 탭의 [설계 작업으로]: {type:'open-work', session} 을 받아, 이 프로젝트의 확정 세션이고 설계 작업 메뉴가 있을 때만 그 세션을 맡기러 간다
    #[test]
    fn the_web_can_hand_a_confirmed_session_to_design_work() {
        match serde_json::from_str::<FromPage>(r#"{"type":"open-work","session":"S-20261129-01"}"#) {
            Ok(FromPage::OpenWork { session }) => assert_eq!(session, "S-20261129-01"),
            _ => panic!("open-work 알림을 읽지 못함"),
        }
        assert!(serde_json::from_str::<FromPage>(r#"{"type":"open-work"}"#).is_err(), "세션 번호가 없으면 받지 않는다");
        let state: feedev_core::review::ReviewState = serde_json::from_value(serde_json::json!({
            "versions": [{ "id": "v0.2" }, { "id": "work", "work": true }],
            "sessions": [
                { "id": "S-1", "title": "1차", "date": "2026-11-29", "versionId": "v0.2", "status": "shared", "owner": "김담당", "count": 3 },
                { "id": "S-2", "title": "2차", "date": "2026-11-30", "versionId": "v0.2", "status": "open", "owner": "김담당", "count": 1 }
            ],
            "meeting": false, "team": true, "viewer": { "role": "owner", "name": "김담당", "login": "kim" }, "meetingSession": null
        }))
        .unwrap();
        assert_eq!(open_work_target(Some(&state), "S-1", true), Ok("S-1".to_string()));
        assert!(open_work_target(Some(&state), "S-2", true).unwrap_err().contains("아직 확정해 공유하지 않아"));
        assert!(open_work_target(Some(&state), "S-9", true).unwrap_err().contains("세션 목록에 없는"));
        assert!(open_work_target(Some(&state), "S-1", false).unwrap_err().contains("[설계 작업] 메뉴가 없어"));
        assert!(open_work_target(None, "S-1", true).is_err());
    }

    /// 다른 버전의 세션도 가운데 화면에 넘긴다. 웹은 그 세션의 버전으로 옮겨 가므로, 뜬 뒤 지금 버전으로 되돌린다(세션은 읽기 전용으로 남는다)
    #[test]
    fn a_session_of_another_version_is_passed_and_the_version_restored() {
        // 작업본을 보며 v0.2 의 확정 세션을 읽는 중: 뜬 뒤 작업본으로 되돌린다
        assert!(page_needs_version(Some("work"), "work", Some("v0.2")));
        // 같은 버전의 세션이고 연 뒤 버전을 바꾸지 않았으면 다시 보내지 않는다
        assert!(!page_needs_version(Some("v0.2"), "v0.2", Some("v0.2")));
        assert!(!page_needs_version(Some("v0.2"), "v0.2", None));
        // 연 뒤 앱에서 버전을 바꿨으면 보낸다
        assert!(page_needs_version(Some("v0.3"), "v0.2", None));
        assert!(!page_needs_version(None, "v0.2", Some("v0.2")));
    }

    /// ready 의 세션 칸: 글이면 웹이 고른 세션, null 이면 고른 세션 없음, 칸이 없으면 예전 웹. 모양이 틀려도 ready 는 받는다.
    /// 첫 ready 칸(first): 웹이 화면을 읽은 뒤 처음 보낸 ready 인지. 칸이 없거나(예전 웹) 모양이 틀리면 None 이고 ready 는 받는다
    #[test]
    fn ready_tells_which_session_the_page_picked() {
        let ready = |json: &str| match serde_json::from_str::<FromPage>(json) {
            Ok(FromPage::Ready { empty, session, .. }) => (empty, session),
            _ => panic!("ready 알림을 읽지 못함: {json}"),
        };
        assert_eq!(ready(r#"{"type":"ready","empty":false,"session":"S-1"}"#), (false, Some(Some("S-1".to_string()))));
        assert_eq!(ready(r#"{"type":"ready","empty":false,"session":null}"#), (false, Some(None)));
        assert_eq!(ready(r#"{"type":"ready","empty":false}"#), (false, None), "예전 웹");
        assert_eq!(ready(r#"{"type":"ready","empty":true,"session":null}"#), (true, Some(None)));
        assert_eq!(ready(r#"{"type":"ready","session":7}"#), (false, None), "모양이 틀린 세션 칸은 없는 것으로 본다");
        let first = |json: &str| match serde_json::from_str::<FromPage>(json) {
            Ok(FromPage::Ready { empty, session, first }) => (empty, session, first),
            _ => panic!("ready 알림을 읽지 못함: {json}"),
        };
        assert_eq!(first(r#"{"type":"ready","empty":false,"session":null,"first":true}"#), (false, Some(None), Some(true)));
        assert_eq!(first(r#"{"type":"ready","empty":true,"session":null,"first":false}"#), (true, Some(None), Some(false)));
        assert_eq!(first(r#"{"type":"ready","empty":false,"session":"S-1"}"#), (false, Some(Some("S-1".to_string())), None), "예전 웹");
        assert_eq!(first(r#"{"type":"ready","empty":false,"session":"S-1","first":"yes"}"#), (false, Some(Some("S-1".to_string())), None), "모양이 틀린 첫 ready 칸은 없는 것으로 본다");
        assert_eq!(first(r#"{"type":"ready","first":null}"#), (false, None, None));
    }

    /// ready 뒤 앱이 고른 세션을 다시 보낼지: 웹이 실제로 고른 세션(ready 의 세션 칸)과 앱이 고른 세션이 다를 때만 보낸다.
    /// 칸이 없는 예전 웹이면 주소에 적어 연 세션과 견준다(지금까지와 같음). 같은 세션은 한 화면에 한 번만 다시 보낸다
    #[test]
    fn the_session_is_sent_again_only_when_the_page_did_not_pick_it() {
        let s1 = Some("S-1");
        // 세션 칸에 값이 있음: 앱과 같으면 보내지 않고, 앱에 세션이 없거나 다른 세션이면 보낸다
        assert!(!page_needs_session(Some(s1), s1, s1, None));
        assert!(page_needs_session(Some(s1), s1, None, None));
        assert!(page_needs_session(Some(s1), s1, Some("S-2"), None));
        // 세션 칸이 null(주소의 세션을 받지 못함): 앱에 세션이 있으면 보내고, 없으면 보내지 않는다. 주소에 적어 연 세션과는 견주지 않는다
        assert!(page_needs_session(Some(None), s1, s1, None));
        assert!(!page_needs_session(Some(None), None, None, None));
        assert!(!page_needs_session(Some(None), s1, None, None));
        // 세션 칸이 없음(예전 웹): 주소에 적어 연 세션과 견준다
        assert!(!page_needs_session(None, s1, s1, None));
        assert!(page_needs_session(None, s1, None, None));
        assert!(page_needs_session(None, None, s1, None));
        assert!(!page_needs_session(None, None, None, None));
        // 이 화면에 같은 세션을 이미 다시 보냈으면(또 받지 못함) 되풀이하지 않는다. 다른 세션이면 보낸다
        assert!(!page_needs_session(Some(None), s1, s1, Some(s1)));
        assert!(page_needs_session(Some(None), s1, s1, Some(Some("S-2"))));
        assert!(page_needs_session(Some(Some("S-2")), s1, s1, Some(None)));
        assert!(!page_needs_session(Some(Some("S-2")), s1, None, Some(None)));
        // 예전 웹은 지금까지처럼 다시 보낸 적과 관계없이 견준다
        assert!(page_needs_session(None, None, s1, Some(s1)));
    }

    /// 같은 세션은 화면을 한 번 읽을 때마다 한 번만 다시 보낸다. 실제 ready 알림을 읽어, 앱이 화면을 열 때와 ready 를 받을 때 쓰는 기록에 그대로 넣는다
    /// (첫 ready 면 기록을 비우고, 다시 보내면 적어 둔다). 웹뷰가 스스로 다시 읽혀 앱이 화면을 다시 열지 않았어도 새로 읽은 화면에는 다시 보내고,
    /// 같은 화면의 다음 ready 에는 되풀이하지 않는다. 첫 ready 칸이 없는 웹은 화면을 다시 열 때만 기록을 비운다
    #[test]
    fn the_session_is_sent_again_once_per_page_read() {
        let ready = |json: &str| serde_json::from_str::<FromPage>(json).unwrap_or_else(|_| panic!("ready 알림을 읽지 못함: {json}"));
        let resend = |id: Option<&str>| Some(serde_json::json!({ "type": "session", "id": id }));
        let s1 = Some("S-1");
        let mut page = PageSession::default();
        // 앱이 S-1 을 넘겨 화면을 연다 → 첫 ready 에 세션을 받지 못했다고 알림 → 다시 보낸다
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":true}"#), s1), resend(s1));
        // 같은 화면이 ready 를 또 보낸다(열지 못한 버전을 [다시 시도]로 연 때): 또 받지 못했어도 되풀이하지 않는다
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":false}"#), s1), None, "같은 화면에는 한 번만 다시 보낸다");
        // 웹뷰가 스스로 다시 읽혔다(앱은 화면을 다시 열지 않아 기록이 남아 있음): 새 화면의 첫 ready 라 다시 보낸다
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":true}"#), s1), resend(s1), "새로 읽은 화면에는 다시 보낸다");
        // 새로 읽은 화면이 세션을 골랐으면 보내지 않고 기록은 비운다(그 화면의 다음 ready 가 세션을 고르지 못했다고 알리면 한 번은 다시 보낸다)
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), s1), None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":false}"#), s1), resend(s1));
        // 볼 버전이 없다는 ready 에는 보내지 않는다. 첫 ready 라 기록은 비운다(그 화면의 다음 ready 에는 한 번 다시 보낸다)
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":true,"session":null,"first":true}"#), s1), None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":false}"#), s1), resend(s1));
        // 세션 칸은 있고 첫 ready 칸이 없는 웹: 같은 화면에는 한 번만 보내고, 화면을 다시 열면 기록을 비워 다시 보낸다
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null}"#), s1), resend(s1));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null}"#), s1), None);
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null}"#), s1), resend(s1), "다시 연 화면에는 다시 보낸다");
        // 세션 칸도 없는 예전 웹: 다시 보낸 기록과 관계없이 주소에 적어 연 세션과 견준다(연 뒤 앱에서 세션을 바꾸거나 뺐을 때만 보낸다)
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false}"#), s1), None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false}"#), None), resend(None));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false}"#), None), resend(None));
        page.open(None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false}"#), None), None, "다시 연 화면은 그때 주소에 적은 세션과 견준다");
        // ready 가 아닌 알림은 기록을 바꾸지 않는다
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"mode","mode":"comment"}"#), s1), None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":false}"#), s1), resend(s1));
        // 기록 잇기: 같은 화면의 다음 ready 는 기록을 그대로 두고(세션 없음을 다시 보낸 기록도), 첫 ready 는 비운다
        assert_eq!(resent_after_ready(None, Some(Some("S-1".into()))), Some(Some("S-1".into())));
        assert_eq!(resent_after_ready(Some(false), Some(None)), Some(None));
        assert_eq!(resent_after_ready(Some(true), Some(Some("S-1".into()))), None);
    }

    /// 앱이 화면을 연 뒤 ready 전에 세션을 바꾸거나 뺀 때: 첫 ready 가 주소의 세션을 골랐다고 알리면 앱의 세션을 다시 보내고, 같은 화면의 다음 ready
    /// (받아 오기와 [다시 시도]의 열기가 겹침)가 다시 보낸 세션을 실으면 보내지 않는다(웹은 ready 를 보낸 화면에서 주소의 세션을 다시 고르지 않는다).
    /// 다시 보낸 명령이 닿기 전의 ready 가 옛 세션을 실어도 같은 세션은 한 번만 보낸다(명령이 닿으면 웹이 그 세션을 고른다)
    #[test]
    fn a_session_changed_before_ready_is_sent_once() {
        let ready = |json: &str| serde_json::from_str::<FromPage>(json).unwrap_or_else(|_| panic!("ready 알림을 읽지 못함: {json}"));
        let resend = |id: Option<&str>| Some(serde_json::json!({ "type": "session", "id": id }));
        let mut page = PageSession::default();
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), Some("S-2")), resend(Some("S-2")));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-2","first":false}"#), Some("S-2")), None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":false}"#), Some("S-2")), None);
        // 앱이 세션을 뺀 때도 같다: 세션 없음을 한 번 보내고, 다음 ready 가 세션 없음을 실으면 보내지 않는다
        page.open(Some("S-1".into()));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), None), resend(None));
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":false}"#), None), None);
        assert_eq!(page.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":false}"#), None), None);
    }

    /// 앱의 지금 값 → 화면 열기(열 주소) → 실제 ready 알림 → 보낼 명령을 잇는다. 앱의 화면 열기와 ready 처리는 이 기록이 준 주소를 열고
    /// 준 명령을 차례로 보내기만 한다. 열 주소에는 지금 버전·보기·세션을 적고, ready 를 받으면 뜨는 사이 앱에서 바꾼 것만 세션 → 버전 → 보기 → 모드 차례로 보낸다
    #[test]
    fn the_page_opens_with_the_app_picks_and_ready_sends_what_changed() {
        use serde_json::{Value, json};
        let ready = |json: &str| serde_json::from_str::<FromPage>(json).unwrap_or_else(|_| panic!("ready 알림을 읽지 못함: {json}"));
        let on = |version: &str, s: Option<&Session>, internal: bool, mode: ReviewMode| PagePicks::new(Some(version), s, internal, mode, "light");
        let none: Vec<Value> = Vec::new();
        let s1 = session("S-1", vec![]);
        let mut link = PageLink::default();
        // 볼 버전이 없으면 열지 않는다
        assert_eq!(link.open("notice", &PagePicks::new(None, Some(&s1), false, ReviewMode::Demo, "light")), None);
        // 지금 버전·보기·세션으로 연다. 뜨는 사이 바꾼 것이 없고 웹이 주소의 세션을 골랐으면 보낼 것이 없다
        assert_eq!(link.open("notice", &on("v0.1", Some(&s1), false, ReviewMode::Demo)).as_deref(), Some("/p/notice/?embed=1&v=v0.1&view=external&theme=light&s=S-1"));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), &on("v0.1", Some(&s1), false, ReviewMode::Demo)), none);
        // 고른 세션이 없으면 주소에 세션을 적지 않는다. 코멘트 모드로 열었으면 ready 에 모드를 맞춘다
        assert_eq!(link.open("notice", &on("work", None, true, ReviewMode::Comment)).as_deref(), Some("/p/notice/?embed=1&v=work&view=internal&theme=light"));
        // 앱의 색상 테마를 주소에 실어 첫 화면부터 같은 색으로 연다
        assert_eq!(link.open("notice", &PagePicks::new(Some("work"), None, true, ReviewMode::Comment, "dark")).as_deref(), Some("/p/notice/?embed=1&v=work&view=internal&theme=dark"));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":true}"#), &on("work", None, true, ReviewMode::Comment)), vec![json!({ "type": "mode", "mode": "comment" })]);
        // 뜨는 사이 앱에서 버전(작업본)·보기(내부용)·모드(백엔드)를 바꿨고 웹은 주소의 세션을 받지 못했다: 세션을 다시 보낸 뒤 버전 → 보기 → 모드
        link.open("notice", &on("v0.1", Some(&s1), false, ReviewMode::Demo));
        assert_eq!(
            link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":true}"#), &on("work", Some(&s1), true, ReviewMode::Backend)),
            vec![json!({ "type": "session", "id": "S-1" }), json!({ "type": "version", "id": "work" }), json!({ "type": "view", "view": "internal" }), json!({ "type": "mode", "mode": "backend" })]
        );
        // 세션 없이 연 화면이 뜨는 사이 버전만 바꿨다: 연 버전과 견줘 버전 명령 하나만 보낸다
        link.open("notice", &on("v0.1", None, false, ReviewMode::Demo));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":true}"#), &on("work", None, false, ReviewMode::Demo)), vec![json!({ "type": "version", "id": "work" })]);
        // 다른 버전(v0.1)의 세션을 넘겨 작업본을 열었다: 웹이 세션의 버전으로 옮겨 가므로 작업본으로 되돌린다(세션은 읽기 전용으로 남는다)
        assert_eq!(link.open("notice", &on("work", Some(&s1), false, ReviewMode::Demo)).as_deref(), Some("/p/notice/?embed=1&v=work&view=external&theme=light&s=S-1"));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), &on("work", Some(&s1), false, ReviewMode::Demo)), vec![json!({ "type": "version", "id": "work" })]);
        // 볼 버전이 없다는 ready 에는 보내지 않고(첫 ready 라 다시 보낸 기록은 비운다), 그 화면의 다음 ready 에 맞춘다
        link.open("notice", &on("v0.1", Some(&s1), false, ReviewMode::Demo));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":true,"session":null,"first":true}"#), &on("v0.1", Some(&s1), false, ReviewMode::Comment)), none);
        assert_eq!(
            link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null,"first":false}"#), &on("v0.1", Some(&s1), false, ReviewMode::Comment)),
            vec![json!({ "type": "session", "id": "S-1" }), json!({ "type": "mode", "mode": "comment" })]
        );
        // ready 가 아닌 알림에는 보내지 않는다
        assert_eq!(link.on_ready(&ready(r#"{"type":"mode","mode":"comment"}"#), &on("work", None, true, ReviewMode::Comment)), none);
    }

    /// 화면을 다시 열면(`PageLink::open`) 주소에 적은 세션을 그때 것으로 바꾸고 다시 보낸 세션 기록을 비운다. 같은 화면에는 같은 세션을 한 번만 다시 보내지만
    /// 다시 연 화면에는 다시 보낸다. 앱의 지금 세션(ready 를 받을 때의 값)과 웹이 고른 세션이 다르면 앱의 세션을 보낸다(세션을 바꾸거나 뺀 때)
    #[test]
    fn reopening_the_page_resets_what_was_sent_and_the_app_session_decides() {
        use serde_json::{Value, json};
        let ready = |json: &str| serde_json::from_str::<FromPage>(json).unwrap_or_else(|_| panic!("ready 알림을 읽지 못함: {json}"));
        let on = |s: Option<&Session>| PagePicks::new(Some("v0.1"), s, false, ReviewMode::Demo, "light");
        let sent = |id: Option<&str>| vec![json!({ "type": "session", "id": id })];
        let none: Vec<Value> = Vec::new();
        let (s1, s2) = (session("S-1", vec![]), session("S-2", vec![]));
        let mut link = PageLink::default();
        // 첫 ready 칸이 없는 웹: 다시 보낸 기록은 화면을 다시 열 때만 비운다
        link.open("notice", &on(Some(&s1)));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null}"#), &on(Some(&s1))), sent(Some("S-1")));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null}"#), &on(Some(&s1))), none, "같은 화면에는 한 번만 다시 보낸다");
        link.open("notice", &on(Some(&s1)));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":null}"#), &on(Some(&s1))), sent(Some("S-1")), "다시 연 화면에는 다시 보낸다");
        // 세션 칸도 없는 예전 웹: 주소에 적어 연 세션과 견준다(다시 열면 그때 적은 세션과)
        link.open("notice", &on(None));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false}"#), &on(None)), none);
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false}"#), &on(Some(&s1))), sent(Some("S-1")), "연 뒤 앱에서 고른 세션을 보낸다");
        link.open("notice", &on(Some(&s1)));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false}"#), &on(Some(&s1))), none, "다시 연 화면은 그때 주소에 적은 세션과 견준다");
        // 연 뒤 ready 전에 앱이 세션을 바꿨다(S-1 → S-2): 첫 ready 가 주소의 세션을 실으면 앱의 세션을 다시 보내고, 같은 화면의 다음 ready 가 그 세션을 실으면 보내지 않는다
        link.open("notice", &on(Some(&s1)));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), &on(Some(&s2))), sent(Some("S-2")));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-2","first":false}"#), &on(Some(&s2))), none);
        // 앱이 세션을 뺐다: 세션 없음을 한 번 보낸다
        link.open("notice", &on(Some(&s1)));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":true}"#), &on(None)), sent(None));
        assert_eq!(link.on_ready(&ready(r#"{"type":"ready","empty":false,"session":"S-1","first":false}"#), &on(None)), none);
    }

    /// 웹 검토 화면 파일(없으면 맞춰 보기를 건너뛴다. core 의 같은 시험과 같은 방식)
    fn web_file(name: &str) -> Option<String> {
        let path = format!("{}/../../shell/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).ok();
        if text.is_none() {
            eprintln!("웹 검토 화면 파일이 없어 맞춰 보기를 건너뜀: {path}");
        }
        text
    }

    #[test]
    fn our_side_writes_as_us_and_customers_as_customers() {
        // 발언자 기본값은 core 의 default_speaker(웹 검토 화면과 같은 기준)를 따른다: 내부용 보기 권한이 있으면 '우리'
        assert_eq!(SPEAKERS[default_speaker_index(true)], "우리");
        assert_eq!(SPEAKERS[default_speaker_index(false)], "고객");
        // 화면이 채운 글을 넣으면 화면이 알린 발언자를 따른다(웹은 내부용 보기 권한이 있을 때 '우리'를 보낸다). 권한이 없으면 늘 고객
        let with = |speaker: &str| PageDraft { text: "응답 필드 추가 필요".into(), kind: "의견".into(), speaker: speaker.into() };
        assert_eq!(SPEAKERS[draft_speaker(true, &with("우리"))], "우리");
        assert_eq!(SPEAKERS[draft_speaker(true, &with("고객"))], "고객");
        assert_eq!(SPEAKERS[draft_speaker(true, &with(""))], "우리", "알리지 않으면 기본값");
        assert_eq!(SPEAKERS[draft_speaker(true, &with("발주처"))], "우리", "모르는 발언자는 버린다");
        assert_eq!(SPEAKERS[draft_speaker(false, &with("우리"))], "고객");
        // 웹이 보내는 미리 채운 글의 발언자를 읽는다
        match serde_json::from_str::<FromPage>(r#"{"type":"target","target":{"type":"api-field","id":"IF-01:response.total"},"draft":{"text":"불일치 수정 필요","kind":"결정 필요","speaker":"우리"}}"#) {
            Ok(FromPage::Target { draft: Some(d), .. }) => assert_eq!((d.speaker_index(), d.kind_index()), (Some(1), Some(2))),
            _ => panic!("미리 채운 글의 발언자를 읽지 못함"),
        }
    }

    fn facts(can_write: bool, session: Option<(&'static str, bool)>, owner: bool) -> CommentFacts<'static> {
        CommentFacts { can_write, has_versions: true, internal: true, owner, session, session_version: "v0.2", work_version: false, open_here: false }
    }

    /// 코멘트를 달 수 없을 때의 안내는 웹 검토 화면(shell.js commentHint)과 같은 문구·차례다. 위치 낱말만 다르다(데스크톱은 왼쪽 패널, 웹은 위쪽 막대)
    #[test]
    fn comment_hints_match_the_web_review_page() {
        // 달 수 있으면 안내가 없다
        assert_eq!(comment_hint(&facts(true, Some(("open", true)), false)), None);
        // 차례: 권한 → 버전 → 확정·폐기 → (다른 버전의 세션) → 작업본 → 진행 중 세션 고르기 → 세션 없음
        let no_permission = comment_hint(&facts(false, Some(("open", true)), true)).unwrap();
        assert_eq!(no_permission, "관리자에게 코멘트 권한을 요청하세요.");
        let no_versions = |internal: bool| comment_hint(&CommentFacts { has_versions: false, internal, ..facts(true, None, false) }).unwrap();
        assert_eq!((no_versions(true).as_str(), no_versions(false).as_str()), ("코멘트를 남기려면 설계 버전을 먼저 만드세요.", "설계가 공유되면 코멘트를 남길 수 있습니다."));
        let shared_owner = comment_hint(&facts(true, Some(("shared", true)), true)).unwrap();
        let shared_member = comment_hint(&facts(true, Some(("shared", true)), false)).unwrap();
        let discarded = comment_hint(&facts(true, Some(("discarded", true)), false)).unwrap();
        assert_eq!(shared_owner, "확정해 공유한 세션입니다. 읽기 전용입니다. [새 세션]을 여세요.");
        assert_eq!(shared_member, "확정해 공유한 세션입니다. 읽기 전용입니다. 담당자에게 새 세션을 요청하세요.");
        assert!(discarded.starts_with("폐기한 세션입니다. 읽기 전용입니다."));
        // 작업본을 보며 다른 버전의 확정 세션을 읽기 전용으로 보는 중: 기준 버전을 적고, 작업본으로는 세션을 열 수 없으니 고정 버전부터 고르라고 알린다(웹과 같은 글)
        let on_work = comment_hint(&CommentFacts { work_version: true, ..facts(true, Some(("shared", false)), true) }).unwrap();
        assert_eq!(on_work, "확정해 공유한 세션(기준 v0.2)입니다. 읽기 전용입니다. 왼쪽 [버전]에서 고정된 버전을 고른 뒤 [새 세션]을 여세요.");
        let member_elsewhere = comment_hint(&facts(true, Some(("shared", false)), false)).unwrap();
        assert_eq!(member_elsewhere, "확정해 공유한 세션(기준 v0.2)입니다. 읽기 전용입니다. 담당자에게 새 세션을 요청하세요.");
        assert_eq!(comment_hint(&facts(true, Some(("open", false)), true)).as_deref(), Some(OTHER_VERSION_HINT));
        let work = comment_hint(&CommentFacts { work_version: true, ..facts(true, None, true) }).unwrap();
        let pick = comment_hint(&CommentFacts { open_here: true, ..facts(true, None, true) }).unwrap();
        let none_owner = comment_hint(&facts(true, None, true)).unwrap();
        let none_member = comment_hint(&facts(true, None, false)).unwrap();
        assert_eq!(none_owner, "코멘트를 남기려면 [새 세션]을 여세요.");
        assert_eq!(none_member, "진행 중인 세션이 없습니다. 담당자에게 새 세션을 요청하세요.");
        let Some(js) = web_file("shell.js") else { return };
        // 웹의 문구와 글자 그대로 견준다(웹은 위쪽 막대라 '위의', 템플릿의 ASK_OWNER 는 풀어서)
        // 웹은 다음 할 일(${next})을 작업본인지에 따라 고른다. 고정 버전을 보는 경우의 문구로 풀어 견준다
        let web = js
            .replace("${ASK_OWNER}", "담당자에게 새 세션을 요청하세요")
            .replace("${what}", "확정해 공유한 세션입니다")
            .replace("${next}", "[새 세션]을 여세요")
            .replace("${PICKERS_AT}", "위의");
        for text in [&no_permission, &no_versions(true), &no_versions(false), &shared_owner, &shared_member, &none_owner, &none_member] {
            assert!(web.contains(text.as_str()), "shell.js commentHint 에 없는 문구: {text}");
        }
        for text in [&work, &pick] {
            let as_web = text.replace("왼쪽 [", "위의 [");
            assert!(web.contains(&as_web), "shell.js commentHint 에 없는 문구: {as_web}");
        }
        assert!(js.contains("`폐기한 세션${base}입니다`"), "shell.js 의 폐기 세션 문구가 다름");
        // 다른 버전의 세션이면 기준 버전을 적고, 작업본에서는 고정 버전부터 고르라고 한다
        assert!(js.contains("`(기준 ${S.session.versionId})`") && js.contains("`확정해 공유한 세션${base}입니다`"), "shell.js 의 기준 버전 표기가 다름");
        let work_next = on_work.split("읽기 전용입니다. ").nth(1).unwrap().trim_end_matches('.').replace("왼쪽 [", "위의 [");
        assert!(web.contains(&format!("`{work_next}`")), "shell.js commentHint 에 없는 문구: {work_next}");
    }

    #[test]
    fn deleting_warns_like_the_web_review_page() {
        assert_eq!(delete_warning("C-003"), "C-003 코멘트를 지웁니다. 되돌릴 수 없습니다. 세션 기록에 지운 사람과 글 앞부분이 남습니다.");
        let Some(js) = web_file("shell.js") else { return };
        assert!(js.contains("${c.id} 코멘트를 지웁니다. 되돌릴 수 없습니다. 세션 기록에 지운 사람과 글 앞부분이 남습니다."), "shell.js 의 삭제 확인 문구와 다름");
    }

    /// 인터페이스의 기존 코드 위치는 새 초안의 `asIs.internal`(file·line·handler)에서 먼저 읽고, 예전 원본의 file·source 도 읽는다
    #[test]
    fn interface_as_is_reads_the_internal_location_first() {
        let new_draft = serde_json::json!({ "method": "GET", "path": "/api/customers", "disposition": "현행 유지", "internal": { "file": "src/main/java/com/acme/order/web/CustomerController.java", "line": 11, "handler": "list" } });
        assert_eq!(as_is_summary(&new_draft).as_deref(), Some("GET /api/customers (src/main/java/com/acme/order/web/CustomerController.java:11 · list) · 현행 유지"));
        let older = serde_json::json!({ "method": "POST", "path": "/api/orders", "file": "routes/orders.js", "line": 0 });
        assert_eq!(as_is_summary(&older).as_deref(), Some("POST /api/orders (routes/orders.js)"));
        let oldest = serde_json::json!({ "method": "GET", "path": "/x", "source": "legacy/x.php" });
        assert_eq!(as_is_summary(&oldest).as_deref(), Some("GET /x (legacy/x.php)"));
        // 회의용 보기의 원본(서버가 위치를 뺀 것)은 방식·경로만 남는다. 글 한 줄은 그대로, 빈 것은 그리지 않는다
        assert_eq!(as_is_summary(&serde_json::json!({ "method": "GET", "path": "/api/customers", "disposition": "현행 유지" })).as_deref(), Some("GET /api/customers · 현행 유지"));
        assert_eq!(as_is_summary(&serde_json::json!("GET /old (old.jsp)")).as_deref(), Some("GET /old (old.jsp)"));
        assert_eq!(as_is_summary(&serde_json::json!({})), None);
        assert_eq!(as_is_summary(&serde_json::json!("  ")), None);
    }

    #[test]
    fn the_meeting_view_band_has_no_tool_names() {
        for text in [backend_texts(false).0, backend_texts(false).1] {
            for tool in ["X-Ray", "매트릭스", "인스펙터", "Drift"] {
                assert!(!text.contains(tool), "{text}");
            }
        }
        assert!(backend_texts(false).1.contains("백엔드 API 보기"));
        assert!(!backend_texts(true).1.contains("X-Ray"));
    }

    #[test]
    fn long_notices_stay_longer() {
        assert_eq!(toast_duration("짧은 알림"), Duration::from_secs(4));
        assert_eq!(toast_duration(&"가".repeat(41)), Duration::from_secs(6));
    }

    #[test]
    fn an_empty_review_page_tells_who_does_what() {
        let all: Vec<String> = ["analysis", "work", "repos"].map(String::from).to_vec();
        let guide = |source: &str, ready: bool, here: bool, can_work: bool, internal: bool, menus: &[String]| {
            no_version_guide(&EmptyFacts { design_source: source, design_ready: ready, can_set_folder_here: here, can_work, internal, menus })
        };
        // 설계 원본이 없으면 화면마다 같은 처방(app::missing_design_hint). 이 컴퓨터 서버의 시스템 관리자는 [분석 · 설계]에서 정한다
        let (text, go) = guide("none", false, true, true, true, &all);
        assert_eq!(text, crate::app::missing_design_hint(true));
        assert!(text.contains("[분석 · 설계]에서 설계 작업 폴더를 정하십시오") && go == Some(("analysis", "분석 · 설계로".to_string())));
        // 원격 서버이거나 시스템 관리자가 아니면 관리자에게 요청한다(분석 화면은 열 수 있으면 열어 둔다)
        let (text, go) = guide("none", false, false, true, true, &all);
        assert!(text.contains("관리자에게") && go.as_ref().map(|g| g.0) == Some("analysis"));
        // 그 메뉴를 열 수 없으면 단추를 두지 않는다
        let (_, go) = guide("none", false, true, true, true, &[]);
        assert!(go.is_none());
        // Git 설계 저장소가 아직 준비되지 않았으면 [저장소]에서 확인한다
        let (text, go) = guide("git", false, true, true, true, &all);
        assert!(text.contains("[저장소]에서 동기화 상태와 경고를 확인하십시오") && go == Some(("repos", "저장소로".to_string())));
        // 설계 작업 화면도 같은 말로 안내한다
        assert_eq!(text, crate::work_page::design_repo_unready_hint());
        let (text, go) = guide("folder", true, true, true, true, &all);
        assert!(text.contains("[설계 작업]에서 화면을 확인한 뒤 첫 버전을 만드십시오") && go == Some(("work", "설계 작업으로".to_string())));
        let (text, go) = guide("folder", true, true, false, false, &all);
        assert!(text.contains("담당자가") && go.is_none() && !text.contains("설계 작업"));
        let (text, go) = guide("git", true, true, false, true, &all);
        assert!(text.contains("담당자가 [설계 작업]에서 첫 버전을 만들면") && go.is_none());
    }

    fn comment(id: &str, target: &str, kind: &str, speaker: &str, internal: bool, text: &str) -> Comment {
        serde_json::from_value(serde_json::json!({ "id": id, "target": { "type": "element", "id": target }, "kind": kind, "speaker": speaker, "internal": internal, "text": text })).unwrap()
    }

    /// 회의용 보기(고객과 함께 보는 화면)에는 내부 메모와 공유 제외 코멘트가 보이지 않는다(웹 검토 화면과 같다). 표에서는 숨긴 것을 알린다
    #[test]
    fn the_meeting_view_hides_internal_memos_and_excluded_comments() {
        let shared = comment("C-001", "E1", "의견", "고객", false, "합계 금액을 보여 주세요");
        let memo = comment("C-002", "E1", "의견", "우리", true, "다음 협의에서 다시 봄");
        let mut excluded = comment("C-003", "E2", "질문", "고객", false, "범위 밖 이야기");
        excluded.include = false;
        let all = [shared.clone(), memo.clone(), excluded.clone()];
        let shown = |internal_view: bool| all.iter().filter(|c| shown_in_view(internal_view, c)).map(|c| c.id.as_str()).collect::<Vec<_>>();
        assert_eq!(shown(true), ["C-001", "C-002", "C-003"], "내부용 보기에서는 모두 보인다");
        assert_eq!(shown(false), ["C-001"]);
        assert_eq!(hidden_in_meeting_note(&all).as_deref(), Some("내부 메모 1건 · 공유 제외 코멘트 1건은 회의용 보기에서 숨겼습니다. 확정 전에 내부용 보기로 바꿔 함께 검토하십시오."));
        assert_eq!(hidden_in_meeting_note(std::slice::from_ref(&excluded)).as_deref(), Some("공유 제외 코멘트 1건은 회의용 보기에서 숨겼습니다. 확정 전에 내부용 보기로 바꿔 함께 검토하십시오."));
        assert_eq!(hidden_in_meeting_note(std::slice::from_ref(&shared)), None);
        // 검토 표의 건수도 웹과 같은 셈이다: 회의용 보기는 보이는 코멘트만 세고 숨긴 수를 따로 적는다
        assert_eq!(super::confirm::review_counts(true, &all), ("코멘트 3건 · 공유 대상 2건 · 제외 1건".to_string(), "이 세션에는 코멘트가 없습니다."));
        assert_eq!(super::confirm::review_counts(false, &all).0, "코멘트 1건 · 회의용 보기에서 숨김 2건");
        assert_eq!(super::confirm::review_counts(false, &[memo, excluded]), ("코멘트 0건 · 회의용 보기에서 숨김 2건".to_string(), "회의용 보기에 보일 코멘트가 없습니다."));
        assert_eq!(super::confirm::review_counts(false, &[shared]).0, "코멘트 1건");
        let Some(js) = web_file("shell.js") else { return };
        assert!(js.contains("회의용 보기에서 숨김 ${hiddenInternal + hiddenExcluded}건") && js.contains("'회의용 보기에 보일 코멘트가 없습니다.'"), "shell.js 검토 표의 건수 문구가 다름");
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

    /// [근거로 계약 편집]은 확정 세션의 공유 대상 API 코멘트에만 내고, 가운데 화면에는 코멘트의 대상에 근거(세션·코멘트 번호와 보일 글)를 붙여 보낸다
    #[test]
    fn contract_basis_comes_only_from_confirmed_api_comments() {
        let api = |id: &str, kind: &str, include: bool, internal: bool| -> Comment {
            serde_json::from_value(serde_json::json!({ "id": id, "target": { "type": kind, "id": "IF-CU-01:response.totalAmount", "label": "GET /api/customers" }, "kind": "의견", "speaker": "고객", "include": include, "internal": internal, "text": "합계 금액을 응답에 넣어 주세요" })).unwrap()
        };
        assert!(basis_ready("shared", &api("C-001", "api-field", true, false)));
        assert!(!basis_ready("open", &api("C-001", "api-field", true, false)), "확정 전 세션");
        assert!(!basis_ready("shared", &api("C-002", "api-field", false, false)), "공유 제외");
        assert!(!basis_ready("shared", &api("C-003", "api-field", true, true)), "내부 메모");
        assert!(!basis_ready("shared", &api("C-004", "element", true, false)), "화면 요소는 계약이 아님");
        let mut s = session("S-20261129-02", vec![]);
        s.status = "shared".into();
        let sent = basis_target(&s, &api("C-001", "interface", true, false));
        assert_eq!(sent["type"], "interface");
        assert_eq!(sent["id"], "IF-CU-01:response.totalAmount");
        assert_eq!(sent["basis"], serde_json::json!({ "session": "S-20261129-02", "comment": "C-001", "speaker": "고객", "text": "합계 금액을 응답에 넣어 주세요", "version": "v0.1" }));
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
        PageDraft { text: text.into(), kind: kind.into(), ..Default::default() }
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
        let odd = PageDraft { text: "   \n ".into(), kind: "합의함".into(), ..Default::default() };
        assert_eq!((odd.kind_index(), odd.usable_text()), (None, None));
        let long = PageDraft { text: "가".repeat(4001), kind: "질문".into(), ..Default::default() };
        assert_eq!((long.kind_index(), long.usable_text()), (Some(3), None));
        let edge = PageDraft { text: "가".repeat(4000), kind: String::new(), ..Default::default() };
        assert_eq!(edge.usable_text().map(|t| t.chars().count()), Some(4000));
    }
}
