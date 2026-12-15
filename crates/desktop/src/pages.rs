//! 관리와 열람 화면: 계정, 구성원, 확정된 피드백, 자료실, 프로젝트 설정.

use std::path::Path;

use feedev_core::{CreateUser, FileEntry, InboxItem, Member, ProjectDetail, ProjectSettings, Role, SetMember, UpdateProject, UpdateUser, User, perm};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    analysis_page::OpenMenu,
    app::{menu_label, missing_design_hint},
    client::Api,
    ui::{self, chip, error_banner, field, list_row, note},
};

fn value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_string()
}
fn clear(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| state.set_value("", window, cx));
}
fn form_box(cx: &App) -> Div {
    v_flex().max_w(px(560.)).gap_3().p_4().border_1().border_color(cx.theme().border).rounded(cx.theme().radius)
}

/// 프로젝트의 이름·설계 원본·권한이 바뀌었다. 앱 틀이 프로젝트 정보를 다시 받는다
pub struct ProjectChanged;

/// 그 폴더가 기존 코드 저장소로 보이면 그 근거(예: `pom.xml`)를 돌려준다. 서버와 같은 기준이다:
/// 폴더 바로 아래에 빌드 파일이 있거나 `src/`와 `.git`이 함께 있는데, `design/`과 `versions/`가 모두 없다.
pub fn code_folder_signal(dir: &Path) -> Option<String> {
    feedev_core::design::code_folder_signal(dir)
}

/// 이 컴퓨터의 서버에서 설계 작업 폴더로 적은 곳을 미리 본다. 비어 있으면 문제없다(새로 만들거나 Git 저장소를 쓴다)
pub fn design_folder_problem(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let dir = Path::new(path);
    if !dir.is_absolute() {
        return Some("설계 작업 폴더는 전체 경로로 적으십시오(예: /Users/나/설계/주문관리). [폴더 고르기]로 골라도 됩니다.".into());
    }
    if !dir.is_dir() {
        return Some("그 폴더가 없습니다. [폴더 고르기]로 이미 있는 폴더를 고르십시오.".into());
    }
    code_folder_signal(dir).map(|signal| {
        format!("이 폴더는 기존 코드 저장소로 보입니다({signal}). 설계 작업 폴더는 기존 코드와 다른 빈 폴더로 정하십시오. 기존 코드는 [{}]에서 AS-IS 폴더로 연결합니다.", crate::app::menu_label("analysis"))
    })
}

/// 프로젝트 이름·설명은 고객 화면과 설계 문서에 보인다. 내부 표기가 있으면 서버(프로젝트를 만들 때의 기본 검사)와 같은 문구로 그 까닭을 돌려준다
pub fn customer_text_problem(value: &str, what: &str) -> Option<String> {
    feedev_core::design::check::CheckPolicy::default().visible_text_hit(value).map(|hit| format!("{what}에 내부 표기 '{hit}' 가 있습니다. 이 글은 고객 화면과 설계 문서에 보이므로 다른 말로 쓰십시오"))
}

/// 서버가 받지 않은 까닭이 어느 칸 때문인지(그 칸 아래에 보인다)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectTextField {
    Name,
    Description,
}

pub fn project_text_field(err: &str) -> Option<ProjectTextField> {
    if err.starts_with("프로젝트 이름에 ") || err.starts_with("프로젝트 이름 값이") {
        Some(ProjectTextField::Name)
    } else if err.starts_with("프로젝트 설명에 ") {
        Some(ProjectTextField::Description)
    } else {
        None
    }
}

/// 확정된 피드백을 읽을 설계 원본이 없을 때: 할 일과 갈 메뉴. 설계 원본이 있으면 `None`
pub fn feedback_blocker(design_source: &str, design_ready: bool, can_set_folder_here: bool) -> Option<(String, &'static str)> {
    match (design_source, design_ready) {
        ("none", _) => Some((missing_design_hint(can_set_folder_here), "analysis")),
        ("git", false) => Some((format!("설계 원본 준비 안 됨 — [{}]에서 설계 저장소를 받아 왔는지 확인하십시오. 받아 오면 확정된 피드백이 여기에 보입니다.", menu_label("repos")), "repos")),
        _ => None,
    }
}

/// 서버가 설계 원본이 없다고 답했을 때(409 문구) 할 일과 갈 메뉴. Git 설계 저장소를 아직 받지 못했거나 받은 저장소에
/// design/·versions/가 없으면 [저장소]로, 설계 원본이 아예 없으면 [분석 · 설계]로 보낸다. 다른 오류면 `None`
fn blocker_from_error(err: &str, can_set_folder_here: bool) -> Option<(String, &'static str)> {
    if err.contains("설계 저장소를 아직 받아 오지 못했습니다") || err.contains("design/·versions/") {
        feedback_blocker("git", false, can_set_folder_here)
    } else if err.contains("아직 설계 원본이 없습니다") || err.contains("설계 원본이 아직 없습니다") {
        feedback_blocker("none", false, can_set_folder_here)
    } else {
        None
    }
}

// ---- 계정(시스템 관리자) ------------------------------------------------------

pub struct UsersView {
    api: Api,
    me: String,
    users: Vec<User>,
    email: Entity<InputState>,
    name: Entity<InputState>,
    password: Entity<InputState>,
    system_admin: bool,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
}

impl UsersView {
    pub fn new(api: Api, me: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self {
            api,
            me,
            users: Vec::new(),
            email: cx.new(|cx| InputState::new(window, cx).placeholder("이메일")),
            name: cx.new(|cx| InputState::new(window, cx).placeholder("이름")),
            password: cx.new(|cx| InputState::new(window, cx).placeholder("처음 비밀번호(10자 이상)").masked(true)),
            system_admin: false,
            error: None,
            notice: None,
            busy: false,
        };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        ui::run(cx, move || api.users(), |this, res, _| match res {
            Ok(users) => this.users = users,
            Err(err) => this.error = Some(err),
        });
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = CreateUser { email: value(&self.email, cx), name: value(&self.name, cx), password: self.password.read(cx).value().to_string(), system_admin: self.system_admin };
        let api = self.api.clone();
        self.busy = true;
        self.error = None;
        self.notice = None;
        ui::run_in(window, cx, move || api.create_user(&body), |this, res, window, cx| {
            this.busy = false;
            clear(&this.password, window, cx);
            match res {
                Ok(user) => {
                    clear(&this.email, window, cx);
                    clear(&this.name, window, cx);
                    this.system_admin = false;
                    this.notice = Some(format!("{} 계정을 만들었습니다. 처음 비밀번호를 본인에게 따로 전하십시오. 그 비밀번호로 처음 들어오면 앱이 새 비밀번호로 바꾸게 합니다.", user.email));
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn update(&mut self, id: String, body: UpdateUser, cx: &mut Context<Self>) {
        let api = self.api.clone();
        self.error = None;
        ui::run(cx, move || api.update_user(&id, &body), |this, res, cx| match res {
            Ok(_) => this.load(cx),
            Err(err) => this.error = Some(err),
        });
    }
}

impl Render for UsersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.users.iter().enumerate().map(|(ix, u)| {
            let own = u.id == self.me;
            let (id_active, id_admin) = (u.id.clone(), u.id.clone());
            let (active, admin) = (u.active, u.system_admin);
            list_row(cx)
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().font_semibold().child(u.name.clone())).child(div().text_xs().text_color(cx.theme().muted_foreground).child(u.email.clone())))
                .children(u.system_admin.then(|| chip("시스템 관리자", cx)))
                .children((!u.active).then(|| chip("멈춤", cx)))
                .children(own.then(|| chip("나", cx)))
                // 자기 계정의 권한을 빼거나 멈추는 것은 서버도 거절한다
                .children((!own).then(|| {
                    h_flex()
                        .gap_1()
                        .child(Button::new(("u-admin", ix)).xsmall().ghost().label(if admin { "관리자 해제" } else { "관리자 지정" }).on_click(cx.listener(move |this, _, _, cx| this.update(id_admin.clone(), UpdateUser { system_admin: Some(!admin), ..Default::default() }, cx))))
                        .child(Button::new(("u-active", ix)).xsmall().ghost().label(if active { "계정 멈춤" } else { "다시 켜기" }).on_click(cx.listener(move |this, _, _, cx| this.update(id_active.clone(), UpdateUser { active: Some(!active), ..Default::default() }, cx))))
                }))
        });
        ui::page("users", "계정 관리", cx)
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)))
            .child(
                form_box(cx)
                    .child(div().font_semibold().child("새 계정"))
                    .child(field("이메일", Input::new(&self.email), cx))
                    .child(field("이름", Input::new(&self.name), cx))
                    .child(field("처음 비밀번호", Input::new(&self.password), cx))
                    .child(Switch::new("system-admin").label("시스템 관리자(계정과 프로젝트를 만듦)").checked(self.system_admin).on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.system_admin = *v;
                        cx.notify();
                    })))
                    .child(ui::row().child(Button::new("create-user").primary().label("만들기").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.create(window, cx))))),
            )
            .child(note(format!("계정 {}개. 프로젝트의 역할은 각 프로젝트의 [구성원]에서 정합니다.", self.users.len()), cx))
            .child(v_flex().max_w(px(820.)).children(rows))
    }
}

// ---- 내 계정 ---------------------------------------------------------------

/// 처음 비밀번호(시스템 관리자가 만들어 주거나 다시 정해 준 비밀번호)로 들어왔을 때의 안내. 바꿀 때까지 다른 메뉴를 누르면 이 안내로 돌아온다
pub const FIRST_PASSWORD_NOTICE: &str = "처음 비밀번호입니다. 새 비밀번호로 바꾸십시오";

/// 내 비밀번호를 바꿨다. 앱 틀이 내 정보를 다시 받고 다른 메뉴를 열게 한다
pub struct PasswordChanged;

/// 비밀번호를 바꾸기 전에 고칠 것(서버와 같은 10자 규칙, 두 번 적은 값, 지금 비밀번호와 같은 값)
pub fn password_change_problem(current: &str, new: &str, confirm: &str) -> Option<&'static str> {
    if current.is_empty() {
        return Some("지금 비밀번호를 적으십시오");
    }
    if new.chars().count() < 10 {
        return Some("새 비밀번호는 10자 이상이어야 합니다");
    }
    if new != confirm {
        return Some("두 번 적은 새 비밀번호가 서로 다릅니다");
    }
    if new == current {
        return Some("지금 비밀번호와 다른 새 비밀번호를 적으십시오");
    }
    None
}

pub struct AccountView {
    api: Api,
    me: User,
    current: Entity<InputState>,
    new: Entity<InputState>,
    confirm: Entity<InputState>,
    /// 처음 비밀번호로 들어와 바꾸기 전이다(안내를 맨 위에 보인다)
    first_password: bool,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
}

impl EventEmitter<PasswordChanged> for AccountView {}

impl AccountView {
    /// `first_password`: 처음 비밀번호로 들어왔다(바꿀 때까지 앱 틀이 이 화면만 연다)
    pub fn new(api: Api, me: User, first_password: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let masked = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(true));
        let current = masked(if first_password { "받은 처음 비밀번호" } else { "지금 비밀번호" }, window, cx);
        Self { current, new: masked("새 비밀번호(10자 이상)", window, cx), confirm: masked("새 비밀번호를 한 번 더", window, cx), api, me, first_password, error: None, notice: None, busy: false }
    }

    fn change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let (current, new, confirm) = (read(&self.current), read(&self.new), read(&self.confirm));
        self.notice = None;
        if let Some(problem) = password_change_problem(&current, &new, &confirm) {
            self.error = Some(problem.into());
            return cx.notify();
        }
        let (api, id) = (self.api.clone(), self.me.id.clone());
        self.busy = true;
        self.error = None;
        ui::run_in(window, cx, move || api.update_user(&id, &UpdateUser { password: Some(new), current_password: Some(current), ..Default::default() }), |this, res, window, cx| {
            this.busy = false;
            // 성공하든 실패하든 적어 둔 비밀번호는 지운다
            for input in [&this.current, &this.new, &this.confirm] {
                clear(input, window, cx);
            }
            match res {
                Ok(_) => {
                    let first = std::mem::take(&mut this.first_password);
                    this.notice = Some(if first { "비밀번호를 바꿨습니다. 이제 다른 메뉴를 열 수 있습니다. 다른 기기에 열려 있던 로그인은 모두 닫혔습니다.".into() } else { "비밀번호를 바꿨습니다. 다른 기기에 열려 있던 로그인은 모두 닫혔습니다.".into() });
                    cx.emit(PasswordChanged);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }
}

impl Render for AccountView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::page("account", "내 계정", cx)
            .child(ui::row().child(div().font_semibold().child(self.me.name.clone())).child(chip(self.me.email.clone(), cx)).children(self.me.system_admin.then(|| chip("시스템 관리자", cx))))
            .children(self.first_password.then(|| {
                v_flex()
                    .max_w(px(560.))
                    .gap_1()
                    .p_3()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().warning)
                    .child(div().text_sm().font_semibold().child(FIRST_PASSWORD_NOTICE))
                    .child(note("시스템 관리자가 만들어 준 비밀번호로 들어왔습니다. 받은 비밀번호를 '지금 비밀번호'에 적고 새 비밀번호를 정하면 다른 메뉴를 열 수 있습니다.", cx))
            }))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)))
            .child(
                form_box(cx)
                    .child(div().font_semibold().child("비밀번호 바꾸기"))
                    .child(field("지금 비밀번호", Input::new(&self.current), cx))
                    .child(field("새 비밀번호", Input::new(&self.new), cx))
                    .child(field("새 비밀번호 확인", Input::new(&self.confirm), cx))
                    .child(ui::row().child(Button::new("change-password").primary().label("바꾸기").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.change(window, cx))))),
            )
    }
}

// ---- 구성원 ----------------------------------------------------------------

pub struct MembersView {
    api: Api,
    slug: String,
    /// 로그인한 사람의 계정 번호. 내 줄의 역할 바꾸기와 빼기는 한 번 더 묻는다
    me: String,
    /// 시스템 관리자는 계정이 없는 사람을 이 자리에서 만들어 넣는다
    system_admin: bool,
    members: Vec<Member>,
    roles: Vec<Role>,
    /// 시스템 관리자일 때만 불러 둔 계정 목록(적은 이메일에 계정이 있는지 본다)
    users: Option<Vec<User>>,
    email: Entity<InputState>,
    new_name: Entity<InputState>,
    new_password: Entity<InputState>,
    /// 고른 역할. 처음에는 '개발자'(관리자는 사람이 직접 고른다)
    role: Option<usize>,
    /// 한 번 더 묻는 중인 내 줄의 동작: `role:<역할 번호>` 또는 `remove`
    confirm: Option<String>,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProjectChanged> for MembersView {}

/// 그 역할로 바꾸면 잃는 권한의 이름
fn lost_permissions(from: Option<&Role>, to: Option<&Role>) -> Vec<&'static str> {
    let has = |role: Option<&Role>, p: &str| role.is_some_and(|r| r.permissions.iter().any(|x| x == p));
    [(perm::MEMBER_MANAGE, "구성원 관리"), (perm::PROJECT_SETTINGS, "프로젝트 설정"), (perm::SESSION_MANAGE, "세션 확정·공유"), (perm::DESIGN_INTERNAL, "내부용 보기")]
        .into_iter()
        .filter(|(p, _)| has(from, p) && !has(to, p))
        .map(|(_, name)| name)
        .collect()
}

impl MembersView {
    pub fn new(api: Api, project: ProjectDetail, me: String, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let email = cx.new(|cx| InputState::new(window, cx).placeholder("넣을 사람의 이메일"));
        // 적는 동안 그 이메일에 계정이 있는지 다시 본다(계정 만들기 칸을 보이거나 감춘다)
        let _subscriptions = vec![cx.subscribe(&email, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        let this = Self {
            api,
            slug: project.summary.slug,
            me,
            system_admin,
            members: Vec::new(),
            roles: Vec::new(),
            users: None,
            email,
            new_name: cx.new(|cx| InputState::new(window, cx).placeholder("이름")),
            new_password: cx.new(|cx| InputState::new(window, cx).placeholder("처음 비밀번호(10자 이상)").masked(true)),
            role: None,
            confirm: None,
            error: None,
            notice: None,
            busy: false,
            _subscriptions,
        };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug, system_admin) = (self.api.clone(), self.slug.clone(), self.system_admin);
        ui::run(cx, move || Ok((api.members(&slug)?, api.roles()?, if system_admin { api.users().ok() } else { None })), |this, res, _| match res {
            Ok((members, roles, users)) => {
                this.members = members;
                if this.role.is_none_or(|ix| ix >= roles.len()) {
                    this.role = roles.iter().position(|r| r.id == "developer");
                }
                this.roles = roles;
                this.users = users;
            }
            Err(err) => this.error = Some(err),
        });
    }

    /// 넣거나 역할을 바꾼다. 내 역할을 바꿨으면 앱 틀이 권한과 메뉴를 다시 받게 한다
    fn set(&mut self, email: String, role_id: String, added: bool, own: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.confirm = None;
        ui::run_in(window, cx, move || api.set_member(&slug, &SetMember { email, role_id }), move |this, res, window, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    if added {
                        clear(&this.email, window, cx);
                    }
                    if own {
                        cx.emit(ProjectChanged);
                    }
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn remove(&mut self, user_id: String, own: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.error = None;
        self.notice = None;
        self.confirm = None;
        ui::run(cx, move || api.remove_member(&slug, &user_id), move |this, res, cx| match res {
            Ok(_) => {
                if own {
                    cx.emit(ProjectChanged);
                }
                this.load(cx);
            }
            Err(err) => this.error = Some(err),
        });
    }

    /// 시스템 관리자: 계정이 없는 사람을 이 자리에서 만들고 바로 구성원으로 넣는다
    fn create_and_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(role) = self.role.and_then(|ix| self.roles.get(ix)).map(|r| r.id.clone()) else { return };
        let (email, name, password) = (value(&self.email, cx), value(&self.new_name, cx), self.new_password.read(cx).value().to_string());
        let problem = if name.is_empty() {
            Some("새 계정의 이름을 적으십시오")
        } else if password.chars().count() < 10 {
            Some("처음 비밀번호는 10자 이상이어야 합니다")
        } else {
            None
        };
        if let Some(problem) = problem {
            self.error = Some(problem.into());
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        self.notice = None;
        ui::run_in(
            window,
            cx,
            move || {
                api.create_user(&CreateUser { email: email.clone(), name, password, system_admin: false })?;
                api.set_member(&slug, &SetMember { email: email.clone(), role_id: role })?;
                Ok(email)
            },
            |this, res, window, cx| {
                this.busy = false;
                // 성공하든 실패하든 적어 둔 비밀번호는 지운다
                clear(&this.new_password, window, cx);
                match res {
                    Ok(email) => {
                        clear(&this.email, window, cx);
                        clear(&this.new_name, window, cx);
                        this.notice = Some(format!("{email} 계정을 만들고 구성원으로 넣었습니다. 처음 비밀번호를 본인에게 따로 전하십시오. 그 비밀번호로 처음 들어오면 앱이 [내 계정]에서 새 비밀번호로 바꾸게 합니다."));
                    }
                    // 계정만 만들어졌을 수 있다. 목록을 다시 받아 [넣기]로 이어 갈 수 있게 한다
                    Err(err) => this.error = Some(err),
                }
                this.load(cx);
            },
        );
    }

    fn ask(&mut self, key: String, cx: &mut Context<Self>) {
        self.confirm = Some(key);
        self.error = None;
        cx.notify();
    }
}

impl Render for MembersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let role_buttons = h_flex().gap_1().flex_wrap().children(self.roles.iter().enumerate().map(|(ix, r)| {
            Button::new(("role", ix)).small().label(r.name.clone()).selected(Some(ix) == self.role).on_click(cx.listener(move |this, _, _, cx| {
                this.role = Some(ix);
                cx.notify();
            }))
        }));
        let chosen = self.role.and_then(|ix| self.roles.get(ix)).cloned();
        let email = value(&self.email, cx);
        let my_email = self.members.iter().find(|m| m.user_id == self.me).map(|m| m.email.clone());
        let adding_me = my_email.as_ref().is_some_and(|mine| mine.eq_ignore_ascii_case(&email));
        // 시스템 관리자가 적은 이메일에 계정이 없으면, 이 자리에서 계정을 만들어 넣는다
        let needs_account = self.system_admin && email.contains('@') && self.users.as_ref().is_some_and(|users| !users.iter().any(|u| u.email.eq_ignore_ascii_case(&email)));
        let danger = cx.theme().danger;
        let rows: Vec<Div> = self
            .members
            .iter()
            .enumerate()
            .map(|(ix, m)| {
                let own = m.user_id == self.me;
                let info = v_flex().flex_1().min_w_0().child(div().text_sm().font_semibold().child(m.name.clone())).child(div().text_xs().text_color(cx.theme().muted_foreground).child(m.email.clone()));
                let row = list_row(cx).child(info).child(chip(m.role_name.clone(), cx)).children((!m.active).then(|| chip("계정 멈춤", cx))).children(own.then(|| chip("나", cx)));
                // 내 줄에서 한 번 더 묻는 중이면 무엇을 잃는지 보이고 확인을 받는다
                if let (true, Some(key)) = (own, self.confirm.as_ref()) {
                    let current = self.roles.iter().find(|r| r.id == m.role_id);
                    let (warning, label, action): (String, String, Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>) = if key == "remove" {
                        let user_id = m.user_id.clone();
                        (
                            "나를 이 프로젝트에서 빼면 이 프로젝트를 더 열 수 없고(시스템 관리자는 예외), 다른 관리자만 다시 넣을 수 있습니다.".into(),
                            "정말 나를 빼기".into(),
                            Box::new(move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| this.remove(user_id.clone(), true, cx)),
                        )
                    } else {
                        let target = self.roles.iter().find(|r| Some(r.id.as_str()) == key.strip_prefix("role:")).cloned();
                        let name = target.as_ref().map(|r| r.name.clone()).unwrap_or_default();
                        let lost = lost_permissions(current, target.as_ref());
                        let warning = if lost.is_empty() {
                            format!("내 역할을 '{name}'(으)로 바꿉니다.")
                        } else {
                            format!("내 역할을 '{name}'(으)로 바꾸면 이 프로젝트에서 {} 권한을 잃습니다. 다른 관리자만 되돌릴 수 있습니다.", lost.join(" · "))
                        };
                        let (email, role_id) = (m.email.clone(), target.map(|r| r.id).unwrap_or_default());
                        (warning, format!("정말 '{name}'(으)로 바꾸기"), Box::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| this.set(email.clone(), role_id.clone(), false, true, window, cx)))
                    };
                    return v_flex().child(row).child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .px_3()
                            .py_2()
                            .child(div().flex_1().min_w_0().text_sm().text_color(danger).child(warning))
                            .child(Button::new(("m-confirm", ix)).xsmall().danger().label(label).disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| action(this, window, cx))))
                            .child(Button::new(("m-cancel", ix)).xsmall().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            }))),
                    );
                }
                // 역할 바꾸기: 지금 역할이 아닌 것들을 단추로 둔다. 내 줄은 누르면 한 번 더 묻는다
                let changes = self.roles.iter().enumerate().filter(|(_, r)| r.id != m.role_id).map(|(rix, r)| {
                    let (email, role_id) = (m.email.clone(), r.id.clone());
                    Button::new(ElementId::Name(format!("m-role-{ix}-{rix}").into())).xsmall().ghost().label(format!("{}(으)로", r.name)).on_click(cx.listener(move |this, _, window, cx| {
                        if own {
                            this.ask(format!("role:{role_id}"), cx);
                        } else {
                            this.set(email.clone(), role_id.clone(), false, false, window, cx);
                        }
                    }))
                });
                let user_id = m.user_id.clone();
                v_flex().child(row.child(h_flex().gap_1().children(changes).child(Button::new(("m-remove", ix)).xsmall().ghost().label("빼기").on_click(cx.listener(move |this, _, _, cx| {
                    if own {
                        this.ask("remove".into(), cx);
                    } else {
                        this.remove(user_id.clone(), false, cx);
                    }
                })))))
            })
            .collect();
        let mut form = form_box(cx).child(div().font_semibold().child("구성원 넣기")).child(field("이메일", Input::new(&self.email), cx)).child(field("역할", role_buttons, cx));
        if let Some(r) = &chosen {
            form = form.child(note(r.description.clone(), cx));
            if r.id == "admin" {
                form = form.child(div().text_sm().font_semibold().text_color(danger).child("모든 권한을 줍니다: 내부용 보기, 세션 확정·공유, 구성원 관리, 프로젝트 설정"));
            }
            // 이 컴퓨터의 서버는 127.0.0.1에만 뜬다
            if r.id == "customer" && self.api.is_local() {
                form = form.child(error_banner("이 서버는 이 컴퓨터에서만 접속됩니다. 고객 검토는 팀 서버를 쓰십시오.", cx));
            }
        }
        if adding_me {
            form = form.child(note("내 역할은 아래 목록의 내 줄에서 바꾸십시오.", cx));
        } else if needs_account {
            form = form.child(note("이 이메일의 계정이 아직 없습니다. 이름과 처음 비밀번호를 적으면 계정을 만들고 바로 넣습니다.", cx)).child(field("이름", Input::new(&self.new_name), cx)).child(field("처음 비밀번호", Input::new(&self.new_password), cx));
        } else if !self.system_admin {
            form = form.child(note("계정이 없는 사람은 시스템 관리자에게 계정을 먼저 요청하십시오.", cx));
        }
        form = form.child(ui::row().child(Button::new("add-member").primary().label(if needs_account { "계정 만들고 넣기" } else { "넣기" }).loading(self.busy).disabled(self.busy || chosen.is_none() || adding_me).on_click(cx.listener(
            move |this, _, window, cx| {
                if needs_account {
                    return this.create_and_add(window, cx);
                }
                let Some(role) = this.role.and_then(|ix| this.roles.get(ix)).map(|r| r.id.clone()) else { return };
                let email = value(&this.email, cx);
                this.set(email, role, true, false, window, cx);
            },
        ))));
        ui::page("members", menu_label("members"), cx)
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)))
            .child(form)
            .child(note(format!("구성원 {}명", self.members.len()), cx))
            .child(v_flex().max_w(px(820.)).children(rows))
    }
}

// ---- 확정된 피드백 -----------------------------------------------------------

pub struct FeedbackView {
    items: Vec<InboxItem>,
    open: Option<usize>,
    error: Option<String>,
    loaded: bool,
    /// 설계 원본이 없어 확정된 피드백을 읽을 수 없을 때: 할 일과 갈 메뉴(이 사람의 메뉴에 있는 것만)
    blocked: Option<(String, Vec<&'static str>)>,
}

impl EventEmitter<OpenMenu> for FeedbackView {}

/// 확정된 피드백이 있으면 마지막 항목을 열고, 빈 목록은 선택 없이 표시한다.
fn initial_feedback_index(item_count: usize) -> Option<usize> {
    item_count.checked_sub(1)
}

/// 서버가 확정된 피드백을 줄 수 없다고 답했을 때(409) 보일 처방과 갈 메뉴. 설계 원본이 아예 없으면 개요와 같은 처방(`none_hint`: 원격 서버의 관리자는
/// [저장소] · [프로젝트 설정])을 쓰고, Git 설계 저장소를 아직 받지 못했으면 [저장소]로 보낸다. 갈 메뉴는 이 사람의 메뉴에 있는 것만 둔다. 다른 오류면 `None`
pub fn feedback_block(err: &str, can_set_folder_here: bool, none_hint: &(String, Vec<&'static str>), menu: &[String]) -> Option<(String, Vec<&'static str>)> {
    let (hint, go) = blocker_from_error(err, can_set_folder_here)?;
    let (hint, go) = if go == "analysis" && !can_set_folder_here { none_hint.clone() } else { (hint, vec![go]) };
    Some((hint, go.into_iter().filter(|id| menu.iter().any(|m| m == id)).collect()))
}

impl FeedbackView {
    /// `system_admin`: 시스템 관리자(이 컴퓨터의 서버이면 [분석 · 설계]에서 설계 작업 폴더를 정할 수 있고, 원격 서버이면 [프로젝트 설정]에서 서버 컴퓨터의 폴더를 정할 수 있다)
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, cx: &mut Context<Self>) -> Self {
        let can_set_folder_here = api.is_local() && system_admin;
        // 갈 메뉴는 이 사람의 메뉴에 있을 때만 단추로 둔다
        let ready: Vec<String> = project.menu.iter().filter(|m| m.stage == "ready").map(|m| m.id.clone()).collect();
        let none_hint = crate::app::design_source_hint(api.is_local(), system_admin, &project);
        let slug = project.summary.slug;
        // 설계 원본 상태는 열 때마다 서버에 묻는다. 앱이 들고 있는 프로젝트 정보는 그 사이([저장소]에서 넣거나 서버가 받아 오기를 마침) 바뀌었을 수 있다
        ui::run(cx, move || api.inbox(&slug), move |this: &mut Self, res, _| {
            this.loaded = true;
            match res {
                Ok(items) => {
                    this.open = initial_feedback_index(items.len());
                    this.items = items;
                }
                // 설계 원본이 없거나 설계 저장소가 준비되지 않았으면, 서버 문구 대신 같은 처방과 갈 메뉴를 보인다
                Err(err) => match feedback_block(&err, can_set_folder_here, &none_hint, &ready) {
                    Some(block) => this.blocked = Some(block),
                    None => this.error = Some(err),
                },
            }
        });
        Self { items: Vec::new(), open: None, error: None, loaded: false, blocked: None }
    }
}

impl Render for FeedbackView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = cx.theme().accent;
        if let Some((hint, go)) = &self.blocked {
            let mut row = ui::row();
            for (ix, menu) in go.iter().copied().enumerate() {
                let b = Button::new(("feedback-go", ix)).small().label(format!("{} 열기", menu_label(menu))).on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenMenu(menu))));
                row = row.child(if ix == 0 { b.primary() } else { b });
            }
            return ui::page("feedback", menu_label("feedback"), cx).child(div().text_sm().text_color(cx.theme().danger).child(hint.clone())).children((!go.is_empty()).then_some(row)).into_any_element();
        }
        let list = self.items.iter().enumerate().map(|(ix, item)| {
            let current = self.open == Some(ix);
            let title = if item.withdrawn { format!("{} · 폐기됨", item.session_id) } else { format!("{} · {}", item.session_id, item.title) };
            let detail = if item.withdrawn { format!("기준 {}", item.version_id) } else { format!("기준 {} · 코멘트 {}건 · {}", item.version_id, item.count, if item.has_response { "처리 결과 있음" } else { "반영 전" }) };
            div()
                .id(("inbox", ix))
                .px_3()
                .py_2()
                .rounded(px(4.))
                .cursor_pointer()
                .when(current, |d| d.bg(accent))
                .hover(|s| s.bg(accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open = Some(ix);
                    cx.notify();
                }))
                .child(div().text_sm().font_semibold().child(title))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(detail))
        });
        let body = self.open.and_then(|ix| self.items.get(ix)).map(|item| item.markdown.clone()).unwrap_or_default();
        let empty = self.loaded && self.items.is_empty() && self.error.is_none();
        h_flex()
            .size_full()
            .items_start()
            .child(
                div()
                    .id("inbox-list")
                    .w(px(320.))
                    .h_full()
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .p_3()
                    .child(div().text_xl().font_semibold().pb_2().child(menu_label("feedback")))
                    .children(self.error.as_ref().map(|e| error_banner(e, cx)))
                    .children(empty.then(|| note("확정해 공유한 피드백이 아직 없습니다", cx)))
                    .children(list)
                    .child(div().pt_3().child(note(format!("반영은 [{}]에서 합니다: 에이전트에게 맡기고, 새 버전을 만들고, 코멘트별 처리 결과를 적습니다", menu_label("work")), cx))),
            )
            // 작업자가 읽는 글을 그대로 보인다. 줄을 지키려고 줄마다 나눠 놓는다
            .child(div().id("inbox-body").flex_1().min_w_0().h_full().overflow_y_scroll().p_6().children(body.split('\n').map(|line| {
                let heading = line.starts_with('#');
                div().min_h(px(8.)).text_sm().when(heading, |d| d.font_semibold().pt_2()).child(line.trim_start_matches('#').trim_start().to_string())
            })))
            .into_any_element()
    }
}

// ---- 자료실 ----------------------------------------------------------------

const CATEGORIES: &[(&str, &str)] = &[("rfp", "RFP"), ("requirement", "요구사항"), ("as-is", "AS-IS 자료"), ("etc", "그 밖")];

fn category_label(id: &str) -> &'static str {
    CATEGORIES.iter().find(|(k, _)| *k == id).map(|(_, label)| *label).unwrap_or("그 밖")
}

fn size_label(bytes: i64) -> String {
    match bytes {
        b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / 1024. / 1024.),
        b if b >= 1024 => format!("{:.0} KB", b as f64 / 1024.),
        b => format!("{b} B"),
    }
}

pub struct FilesView {
    api: Api,
    slug: String,
    can_write: bool,
    files: Vec<FileEntry>,
    category: usize,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
}

impl FilesView {
    pub fn new(api: Api, project: ProjectDetail, cx: &mut Context<Self>) -> Self {
        let this = Self { api, slug: project.summary.slug, can_write: feedev_core::has(&project.permissions, perm::FILES_WRITE), files: Vec::new(), category: 0, error: None, notice: None, busy: false };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.files(&slug), |this, res, _| match res {
            Ok(files) => this.files = files,
            Err(err) => this.error = Some(err),
        });
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("올리기".into()) });
        let (api, slug, category) = (self.api.clone(), self.slug.clone(), CATEGORIES[self.category].0);
        self.error = None;
        self.notice = None;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            this.update(cx, |this, cx| {
                this.busy = true;
                cx.notify();
            })
            .ok();
            let job = cx.background_executor().spawn(async move {
                let mut done = 0;
                for path in paths {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let bytes = std::fs::read(&path).map_err(|_| format!("{name} 파일을 읽지 못했습니다"))?;
                    api.upload(&slug, &name, category, &bytes)?;
                    done += 1;
                }
                Ok::<usize, String>(done)
            });
            let res = job.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(n) => this.notice = Some(format!("{n}개를 올렸습니다")),
                    Err(err) => this.error = Some(err),
                }
                this.load(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn download(&mut self, file: FileEntry, cx: &mut Context<Self>) {
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        // 저장할 이름은 서버가 준 이름에서 경로 글자를 뺀 것만 권한다. 어디에 둘지는 사용자가 고른다
        let suggested: String = file.name.chars().filter(|c| !matches!(c, '/' | '\\' | '\0')).collect();
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.error = None;
        self.notice = None;
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let job = cx.background_executor().spawn(async move {
                let bytes = api.download(&slug, &file.id)?;
                std::fs::write(&path, bytes).map_err(|_| "파일을 저장하지 못했습니다".to_string())?;
                Ok::<String, String>(path.display().to_string())
            });
            let res = job.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(path) => this.notice = Some(format!("저장했습니다: {path}")),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.error = None;
        ui::run(cx, move || api.delete_file(&slug, &id), |this, res, cx| match res {
            Ok(_) => this.load(cx),
            Err(err) => this.error = Some(err),
        });
    }
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let categories = h_flex().gap_1().flex_wrap().children(CATEGORIES.iter().enumerate().map(|(ix, (_, label))| {
            Button::new(("category", ix)).small().label(*label).selected(ix == self.category).on_click(cx.listener(move |this, _, _, cx| {
                this.category = ix;
                cx.notify();
            }))
        }));
        let rows = self.files.iter().enumerate().map(|(ix, f)| {
            let (for_download, id) = (f.clone(), f.id.clone());
            let when = f.uploaded_at.get(..10).unwrap_or("").to_string();
            list_row(cx)
                .child(chip(category_label(&f.category), cx))
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().font_semibold().truncate().child(f.name.clone())).child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("{} · {} · {}", size_label(f.size), f.uploaded_by, when))))
                .child(Button::new(("f-down", ix)).xsmall().ghost().label("내려받기").on_click(cx.listener(move |this, _, _, cx| this.download(for_download.clone(), cx))))
                .children(self.can_write.then(|| Button::new(("f-del", ix)).xsmall().ghost().label("지우기").on_click(cx.listener(move |this, _, _, cx| this.delete(id.clone(), cx)))))
        });
        ui::page("files", menu_label("files"), cx)
            .child(note("분석과 설계의 입력이 되는 자료(RFP, 요구사항, AS-IS 시스템의 코드와 문서)를 모아 두는 곳입니다. 고객에게는 보이지 않습니다.", cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)))
            .children(self.can_write.then(|| form_box(cx).child(field("올릴 자료의 구분", categories, cx)).child(ui::row().child(Button::new("upload").primary().label(if self.busy { "올리는 중" } else { "파일 골라 올리기" }).loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.upload(cx)))).child(note("한 파일 256MB까지. 폴더는 압축해서 올립니다.", cx)))))
            .child(note(format!("자료 {}개", self.files.len()), cx))
            .child(v_flex().max_w(px(900.)).children(rows))
    }
}

// ---- 프로젝트 설정 -----------------------------------------------------------

pub struct SettingsView {
    api: Api,
    slug: String,
    system_admin: bool,
    /// 지금 설계 원본이 오는 곳: `git` · `folder` · `none`
    design_source: String,
    initial_root_path: String,
    available_versions: Vec<String>,
    root_path: Entity<InputState>,
    /// 적거나 고른 설계 작업 폴더의 문제(기존 코드 폴더 등). 있으면 [저장]을 막는다
    root_warning: Option<String>,
    /// 지금 설계 작업 폴더에 있는 버전(폴더 프로젝트일 때). 폴더를 바꾸면 이 프로젝트에서 보이지 않게 된다
    folder_versions: Vec<String>,
    /// 폴더를 바꾸기 전에 한 번 더 묻는 중
    confirm_root: bool,
    name: Entity<InputState>,
    description: Entity<InputState>,
    /// 서버가 이름·설명의 내부 표기 때문에 받지 않았을 때 그 칸 아래에 보일 문구(칸을 고치면 지운다)
    name_error: Option<String>,
    description_error: Option<String>,
    customer_versions: Entity<InputState>,
    show_work: bool,
    archived: bool,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProjectChanged> for SettingsView {}

impl SettingsView {
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = project.settings.unwrap_or_default();
        let initial_root = project.root_path.unwrap_or_default();
        let slug = project.summary.slug.clone();
        let root_path = cx.new(|cx| InputState::new(window, cx).placeholder(format!("비우면 [{}]에서 연결한 Git 설계 저장소를 씁니다", crate::app::menu_label("repos"))).default_value(initial_root.clone()));
        let name = cx.new(|cx| InputState::new(window, cx).default_value(project.summary.name));
        let description = cx.new(|cx| InputState::new(window, cx).default_value(project.summary.description));
        // 폴더를 고치면 다시 검사하고, 앞서 받은 확인은 버린다. 이름·설명을 고치면 서버가 막은 문구를 지운다
        let _subscriptions = vec![
            cx.subscribe(&root_path, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.confirm_root = false;
                    this.check_root(cx);
                }
            }),
            cx.subscribe(&name, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.name_error.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&description, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.description_error.take().is_some() {
                    cx.notify();
                }
            }),
        ];
        let this = Self {
            api,
            slug,
            system_admin,
            design_source: project.design_source,
            initial_root_path: initial_root,
            available_versions: Vec::new(),
            root_path,
            root_warning: None,
            folder_versions: Vec::new(),
            confirm_root: false,
            name,
            description,
            name_error: None,
            description_error: None,
            customer_versions: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 모든 고정 버전 공개 (예: v0.1, v0.2)").default_value(settings.customer_versions.join(", "))),
            show_work: settings.show_work,
            archived: project.summary.archived,
            error: None,
            notice: None,
            busy: false,
            _subscriptions,
        };
        this.refresh(window, cx);
        this
    }

    /// 최신 서버 설정과 지금 설계 원본의 버전(고객 공개 버전 빠른 선택에 쓴다)을 받는다. 탭을 다시 열 때와 저장한 뒤에 부른다(앞서 저장한 값이 덮어쓰이지 않게)
    fn refresh(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run_in(window, cx, move || Ok((api.project(&slug)?, api.design_status(&slug).ok())), |this, res, window, cx| {
            if let Ok((fresh, status)) = res {
                let st = fresh.settings.unwrap_or_default();
                let root = fresh.root_path.unwrap_or_default();
                this.initial_root_path = root.clone();
                this.root_path.update(cx, |s, cx| s.set_value(root, window, cx));
                this.name.update(cx, |s, cx| s.set_value(fresh.summary.name, window, cx));
                this.description.update(cx, |s, cx| s.set_value(fresh.summary.description, window, cx));
                this.customer_versions.update(cx, |s, cx| s.set_value(st.customer_versions.join(", "), window, cx));
                this.show_work = st.show_work;
                this.archived = fresh.summary.archived;
                this.design_source = fresh.design_source;
                if let Some(s) = &status {
                    this.available_versions = s.versions.iter().map(|v| v.id.clone()).collect();
                }
                this.folder_versions = status.filter(|s| s.source == "folder").map(|s| s.versions.iter().map(|v| v.id.clone()).collect()).unwrap_or_default();
                this.confirm_root = false;
                this.check_root(cx);
            }
        });
    }

    /// 바꾸려는 설계 작업 폴더를 미리 본다(이 컴퓨터의 서버일 때만: 그 폴더를 이 컴퓨터에서 볼 수 있다)
    fn check_root(&mut self, cx: &mut Context<Self>) {
        let next = value(&self.root_path, cx);
        self.root_warning = if self.system_admin && self.api.is_local() && next != self.initial_root_path { design_folder_problem(&next) } else { None };
        cx.notify();
    }

    fn selected_customer_versions(&self, cx: &App) -> Vec<String> {
        value(&self.customer_versions, cx)
            .split(',')
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    }

    fn toggle_customer_version(&mut self, ver: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut cur = self.selected_customer_versions(cx);
        if let Some(pos) = cur.iter().position(|v| v == &ver) {
            cur.remove(pos);
        } else {
            cur.push(ver);
        }
        self.customer_versions.update(cx, |s, cx| s.set_value(cur.join(", "), window, cx));
        cx.notify();
    }

    fn pick_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("이 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                this.root_path.update(cx, |state, cx| state.set_value(path.to_string_lossy().into_owned(), window, cx));
                this.confirm_root = false;
                this.check_root(cx);
            })
            .ok();
        })
        .detach();
    }

    /// 저장한다. 설계 작업 폴더를 바꾸는데 지금 폴더에 버전이 있으면 먼저 확인을 받는다(`confirmed`)
    fn save(&mut self, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let versions = self.selected_customer_versions(cx);
        let next_root = value(&self.root_path, cx);
        let root_changes = self.system_admin && next_root != self.initial_root_path;
        if root_changes && let Some(warning) = &self.root_warning {
            self.error = Some(warning.clone());
            return cx.notify();
        }
        if root_changes && !confirmed && self.design_source == "folder" && !self.folder_versions.is_empty() {
            self.confirm_root = true;
            self.error = None;
            self.notice = None;
            return cx.notify();
        }
        let body = UpdateProject {
            name: Some(value(&self.name, cx)),
            description: Some(value(&self.description, cx)),
            root_path: root_changes.then(|| next_root.clone()),
            archived: Some(self.archived),
            settings: Some(ProjectSettings { show_work: self.show_work, customer_versions: versions }),
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.name_error = None;
        self.description_error = None;
        self.confirm_root = false;
        ui::run_in(window, cx, move || api.update_project(&slug, &body), move |this, res, window, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    if root_changes {
                        this.initial_root_path = next_root;
                    }
                    this.notice = Some(if root_changes { "프로젝트 설정을 저장했습니다. 바뀐 설계 작업 폴더를 바로 씁니다.".into() } else { "프로젝트 설정을 저장했습니다.".into() });
                    // 앱 틀(왼쪽 메뉴의 이름, 설계 원본)과 이 화면을 다시 열지 않아도 바로 바뀌게 한다
                    cx.emit(ProjectChanged);
                    this.refresh(window, cx);
                }
                // 이름·설명의 내부 표기 때문이면 그 칸 아래에 보인다
                Err(err) => match project_text_field(&err) {
                    Some(ProjectTextField::Name) => this.name_error = Some(err),
                    Some(ProjectTextField::Description) => this.description_error = Some(err),
                    None => this.error = Some(err),
                },
            }
        });
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        let (border, radius, muted) = (cx.theme().border, cx.theme().radius, cx.theme().muted_foreground);
        let repos = crate::app::menu_label("repos");
        // 묶음 카드: 제목과 한 줄 설명
        let card = |title: &str, subtitle: &str| {
            v_flex()
                .max_w(px(720.))
                .gap_3()
                .p_4()
                .border_1()
                .border_color(border)
                .rounded(radius)
                .child(v_flex().gap_0p5().child(div().font_semibold().child(title.to_string())).child(div().text_xs().text_color(muted).child(subtitle.to_string())))
        };
        let root_field = if self.system_admin {
            let mut f = v_flex().gap_2().child(field("설계 작업 폴더(새 설계가 저장될 폴더, 기존 코드 폴더와 다른 곳 · 서버 컴퓨터 · 시스템 관리자)", Input::new(&self.root_path), cx));
            if self.api.is_local() {
                f = f.child(
                    ui::row()
                        .child(Button::new("settings-pick-root").xsmall().label("폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_root(window, cx))))
                        .child(Button::new("settings-clear-root").xsmall().ghost().label("비우기 (Git 저장소 모드 전환)").on_click(cx.listener(|this, _, window, cx| {
                            this.root_path.update(cx, |state, cx| state.set_value("", window, cx));
                            this.confirm_root = false;
                            this.check_root(cx);
                        }))),
                );
            }
            if let Some(warning) = &self.root_warning {
                f = f.child(error_banner(warning, cx));
            }
            match self.design_source.as_str() {
                "git" => f.child(note(format!("지금 설계 원본은 [{repos}]의 Git 설계 저장소입니다. 설계 저장소가 연결되어 있는 동안에는 이 폴더를 읽지 않습니다."), cx)),
                "none" => f.child(note(format!("설계 원본이 아직 없습니다. 여기서 설계 작업 폴더를 정하거나 [{repos}]에서 Git 설계 저장소를 연결하십시오."), cx)),
                _ => f,
            }
        } else {
            let shown = if !self.initial_root_path.is_empty() {
                self.initial_root_path.clone()
            } else if self.design_source == "git" {
                format!("(비움 · [{repos}]의 Git 설계 저장소를 씀)")
            } else {
                format!("(비움) {}", crate::app::missing_design_hint(false))
            };
            field("설계 작업 폴더(서버 컴퓨터)", div().text_sm().child(shown), cx)
        };
        let confirm = self.confirm_root.then(|| {
            v_flex()
                .gap_2()
                .p_3()
                .border_1()
                .border_color(danger)
                .rounded(radius)
                .child(div().text_sm().text_color(danger).child(format!(
                    "지금 설계 작업 폴더에 버전 {}개({})가 있습니다. 폴더를 바꾸면 이 버전들은 이 프로젝트의 검토와 설계 작업에서 보이지 않습니다. 예전 폴더의 versions/에는 그대로 남고, 폴더를 되돌리면 다시 보입니다.",
                    self.folder_versions.len(),
                    self.folder_versions.join(", ")
                )))
                .child(
                    ui::row()
                        .child(Button::new("settings-confirm-root").small().danger().label("정말 바꾸고 저장").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx))))
                        .child(Button::new("settings-cancel-root").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_root = false;
                            cx.notify();
                        }))),
                )
        });

        // 고객에게 보일 버전 빠른 선택: 지금 설계 원본의 버전을 눌러 넣고 뺀다(아래 칸과 같은 값)
        let cur_vers = self.selected_customer_versions(cx);
        let mut ver_picker = h_flex().gap_1().flex_wrap().items_center();
        if !self.available_versions.is_empty() {
            ver_picker = ver_picker.child(
                Button::new("cv-all")
                    .xsmall()
                    .label("모든 버전 공개")
                    .selected(cur_vers.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.customer_versions.update(cx, |s, cx| s.set_value("", window, cx));
                        cx.notify();
                    })),
            );
            for (ix, v) in self.available_versions.iter().enumerate() {
                let vid = v.clone();
                let picked = cur_vers.iter().any(|x| x == v);
                ver_picker = ver_picker.child(
                    Button::new(("cv-chip", ix))
                        .xsmall()
                        .label(vid.clone())
                        .selected(picked)
                        .on_click(cx.listener(move |this, _, window, cx| this.toggle_customer_version(vid.clone(), window, cx))),
                );
            }
        }

        ui::page("settings", menu_label("settings"), cx)
            .child(note(
                format!(
                    "이 프로젝트에 속한 팀원과 고객 화면에 공통으로 적용되는 서버 측 프로젝트 정책입니다. 이 컴퓨터의 AI 설정은 왼쪽 아래 [사용자 이름 · 설정]의 [{}]·[{}]에 있습니다.",
                    crate::app::LOCAL_LLM_LABEL,
                    crate::app::LOCAL_AGENTS_LABEL
                ),
                cx,
            ))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| ui::info_banner(n.clone(), cx)))
            .child(
                card("기본 정보 · 프로젝트 상태", "프로젝트 표시 이름, 설명, 목록 보관 여부를 관리합니다.")
                    .child(field("이름 · 고객 화면과 설계 문서에 보입니다", Input::new(&self.name), cx))
                    .children(self.name_error.as_ref().map(|e| div().text_sm().text_color(danger).child(e.clone())))
                    .child(field("설명 · 고객 화면과 설계 문서에 보입니다", Input::new(&self.description), cx))
                    .children(self.description_error.as_ref().map(|e| div().text_sm().text_color(danger).child(e.clone())))
                    .child(Switch::new("archived").label("프로젝트 보관 (활성 목록 뒤로 보내고 웹 포털 기본 목록에서 숨김)").checked(self.archived).on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.archived = *v;
                        cx.notify();
                    }))),
            )
            .child(card("설계 원본 소스", &format!("서버 컴퓨터의 설계 작업 폴더를 직접 쓸지, [{repos}]에 연결한 Git 설계 저장소를 설계 원본으로 쓸지 정합니다.")).child(root_field).children(confirm))
            .child(
                card("검토 공개 범위", "작업본은 내부용으로만 볼 수 있습니다.")
                    .child(Switch::new("show-work").label("내부용 보기에 작업본 표시").checked(self.show_work).on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.show_work = *v;
                        cx.notify();
                    })))
                    .children((!self.available_versions.is_empty()).then(|| field("고객 공개 버전 빠른 선택", ver_picker, cx)))
                    .child(field("고객에게 보일 버전 목록 (쉼표 구분, 비우면 전체 공개)", Input::new(&self.customer_versions), cx))
                    .child(note("고객 역할에는 여기 지정한 버전과 그 버전의 피드백 세션만 보입니다. 가린 버전은 직접 주소로도 열 수 없습니다.", cx)),
            )
            .child(
                ui::row().child(
                    Button::new("save-settings")
                        .primary()
                        .label("프로젝트 설정 저장")
                        .loading(self.busy)
                        .disabled(self.busy || self.confirm_root || self.root_warning.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.save(false, window, cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{ProjectTextField, blocker_from_error, code_folder_signal, customer_text_problem, design_folder_problem, feedback_block, feedback_blocker, initial_feedback_index, lost_permissions, password_change_problem, project_text_field};

    /// 처음 비밀번호를 바꿀 때: 서버와 같은 10자 규칙, 두 번 적은 값, 받은 비밀번호와 다른 새 비밀번호
    #[test]
    fn a_new_password_is_checked_before_sending() {
        let (first, new) = ("처음비밀번호0123", "새로정한비밀번호01");
        assert!(first.chars().count() >= 10 && new.chars().count() >= 10);
        assert_eq!(password_change_problem("", new, new), Some("지금 비밀번호를 적으십시오"));
        assert_eq!(password_change_problem(first, "짧은비번", "짧은비번"), Some("새 비밀번호는 10자 이상이어야 합니다"));
        assert_eq!(password_change_problem(first, new, "새로정한비밀번호02"), Some("두 번 적은 새 비밀번호가 서로 다릅니다"));
        assert_eq!(password_change_problem(first, first, first), Some("지금 비밀번호와 다른 새 비밀번호를 적으십시오"));
        assert_eq!(password_change_problem(first, new, new), None);
    }

    fn fresh(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-folder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn code_folders_are_not_design_folders() {
        let maven = fresh("maven");
        std::fs::write(maven.join("pom.xml"), "<project/>").unwrap();
        assert_eq!(code_folder_signal(&maven).as_deref(), Some("pom.xml"));
        let message = design_folder_problem(maven.to_str().unwrap()).unwrap();
        assert!(message.contains("기존 코드 저장소로 보입니다(pom.xml)"), "{message}");
        assert!(message.contains("AS-IS 폴더로 연결"), "{message}");

        let dotnet = fresh("dotnet");
        std::fs::write(dotnet.join("Shop.sln"), "").unwrap();
        assert_eq!(code_folder_signal(&dotnet).as_deref(), Some("Shop.sln"));

        let git_src = fresh("gitsrc");
        std::fs::create_dir_all(git_src.join("src")).unwrap();
        std::fs::create_dir_all(git_src.join(".git")).unwrap();
        assert_eq!(code_folder_signal(&git_src).as_deref(), Some("src/와 .git"));
        // src/ 만 있으면 코드 저장소로 보지 않는다
        std::fs::remove_dir_all(git_src.join(".git")).unwrap();
        assert_eq!(code_folder_signal(&git_src), None);

        for dir in [maven, dotnet, git_src] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn design_folders_and_empty_folders_pass() {
        // 설계 폴더(design/ 이나 versions/ 가 있음)는 빌드 파일이 함께 있어도 받는다
        let design = fresh("design");
        std::fs::write(design.join("package.json"), "{}").unwrap();
        std::fs::create_dir_all(design.join("design")).unwrap();
        assert_eq!(design_folder_problem(design.to_str().unwrap()), None);
        let versions = fresh("versions");
        std::fs::write(versions.join("Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(versions.join("versions")).unwrap();
        assert_eq!(design_folder_problem(versions.to_str().unwrap()), None);
        let empty = fresh("empty");
        assert_eq!(design_folder_problem(empty.to_str().unwrap()), None);
        // 비워 두면 문제없다(새로 만들거나 Git 저장소를 쓴다)
        assert_eq!(design_folder_problem("  "), None);
        for dir in [design, versions, empty] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn wrong_folder_paths_are_explained() {
        assert!(design_folder_problem("relative/path").unwrap().contains("전체 경로"));
        assert!(design_folder_problem("/no/such/feedev/folder/anywhere").unwrap().contains("그 폴더가 없습니다"));
    }

    #[test]
    fn names_and_descriptions_are_checked_like_the_server() {
        // 서버(api.rs customer_text)와 같은 문구라 서버가 막은 문구도 같은 칸 아래에 놓인다
        let hit = customer_text_problem("AI 상담 플랫폼", "프로젝트 이름").unwrap();
        assert_eq!(hit, "프로젝트 이름에 내부 표기 'AI' 가 있습니다. 이 글은 고객 화면과 설계 문서에 보이므로 다른 말로 쓰십시오");
        assert_eq!(project_text_field(&hit), Some(ProjectTextField::Name));
        assert!(customer_text_problem("주문 관리 리빌드", "프로젝트 이름").is_none());
        let desc = customer_text_problem("PR #12 반영본", "프로젝트 설명").unwrap();
        assert_eq!(project_text_field(&desc), Some(ProjectTextField::Description));
        assert_eq!(project_text_field("프로젝트 이름 값이 필요합니다"), Some(ProjectTextField::Name));
        assert_eq!(project_text_field("권한이 없습니다"), None);
    }

    #[test]
    fn feedback_without_a_design_source_points_to_the_next_step() {
        let (hint, go) = feedback_blocker("none", false, true).unwrap();
        assert!(hint.contains("[분석 · 설계]에서 설계 작업 폴더를 정하십시오") && go == "analysis", "{hint}");
        assert!(feedback_blocker("none", false, false).unwrap().0.contains("관리자에게"));
        let (hint, go) = feedback_blocker("git", false, true).unwrap();
        assert!(hint.contains("설계 원본 준비 안 됨 — [저장소]") && go == "repos", "{hint}");
        assert!(feedback_blocker("git", true, true).is_none());
        assert!(feedback_blocker("folder", true, false).is_none());
        // 서버의 409 문구(이 컴퓨터 서버 · 원격 · 아직 받지 않은 Git · design/ 없는 Git)를 알아보고 맞는 메뉴로 보낸다
        let (hint, go) = blocker_from_error("이 프로젝트에는 아직 설계 원본이 없습니다. [분석 · 설계]에서 설계 작업 폴더를 정하십시오", true).unwrap();
        assert!(hint.contains("[분석 · 설계]") && go == "analysis", "{hint}");
        assert!(blocker_from_error("이 프로젝트에는 아직 설계 원본이 없습니다. 관리자에게 설계 폴더 지정이나 설계 저장소 연결을 요청하십시오", false).unwrap().0.contains("관리자에게"));
        let (hint, go) = blocker_from_error("설계 저장소를 아직 받아 오지 못했습니다. [저장소] 메뉴에서 동기화 상태를 확인하십시오", true).unwrap();
        assert!(hint.contains("[저장소]") && go == "repos", "Git 설계 저장소 문제는 [분석 · 설계]가 아니라 [저장소]로 보낸다: {hint}");
        assert_eq!(blocker_from_error("설계 원본 저장소에 design/·versions/가 없습니다. [저장소]의 경고를 확인하십시오", true).map(|b| b.1), Some("repos"));
        assert!(blocker_from_error("권한이 없습니다", true).is_none());
    }

    #[test]
    fn feedback_opens_the_last_item_only_when_available() {
        assert_eq!(initial_feedback_index(0), None);
        assert_eq!(initial_feedback_index(1), Some(0));
        assert_eq!(initial_feedback_index(3), Some(2));
    }

    /// desktop-shell-3 · journey-5: [확정된 피드백]은 열 때마다 서버에 묻고(앱이 든 프로젝트 정보는 그 사이 바뀌었을 수 있다), 막히면 개요와 같은 처방을 보인다
    #[test]
    fn feedback_asks_the_server_and_points_where_this_person_can_act() {
        let menu: Vec<String> = ["overview", "analysis", "review", "work", "feedback", "repos", "settings"].iter().map(|m| m.to_string()).collect();
        let remote_admin = ("설계 원본이 아직 없습니다. [저장소]에서 Git 설계 저장소를 쓰임 '설계 원본'으로 연결하거나, [프로젝트 설정]에서 서버 컴퓨터의 설계 작업 폴더를 정하십시오.".to_string(), vec!["repos", "settings"]);
        // 원격 서버의 관리자: '관리자에게 요청하십시오'가 아니라 [저장소] · [프로젝트 설정]
        let (hint, go) = feedback_block("이 프로젝트에는 아직 설계 원본이 없습니다. 관리자에게 설계 폴더 지정이나 설계 저장소 연결을 요청하십시오", false, &remote_admin, &menu).unwrap();
        assert_eq!((hint.as_str(), go), (remote_admin.0.as_str(), vec!["repos", "settings"]));
        // 이 컴퓨터 서버의 시스템 관리자는 [분석 · 설계]에서 폴더를 정한다
        let (hint, go) = feedback_block("이 프로젝트에는 아직 설계 원본이 없습니다. [분석 · 설계]에서 설계 작업 폴더를 정하십시오", true, &remote_admin, &menu).unwrap();
        assert!(hint.contains("[분석 · 설계]") && go == ["analysis"], "{hint}");
        // Git 설계 저장소를 아직 받지 못했으면 [저장소]로. 이 사람의 메뉴에 없는 곳은 단추로 두지 않는다
        let (_, go) = feedback_block("설계 저장소를 아직 받아 오지 못했습니다. [저장소] 메뉴에서 동기화 상태를 확인하십시오", false, &remote_admin, &menu).unwrap();
        assert_eq!(go, ["repos"]);
        let no_repos: Vec<String> = ["overview", "feedback"].iter().map(|m| m.to_string()).collect();
        assert!(feedback_block("설계 저장소를 아직 받아 오지 못했습니다. [저장소] 메뉴에서 동기화 상태를 확인하십시오", false, &remote_admin, &no_repos).unwrap().1.is_empty());
        assert_eq!(feedback_block("권한이 없습니다", false, &remote_admin, &menu), None);
    }

    #[test]
    fn lowering_my_role_names_what_i_lose() {
        let roles = feedev_core::builtin_roles();
        let role = |id: &str| roles.iter().find(|r| r.id == id);
        let lost = lost_permissions(role("admin"), role("developer"));
        assert!(lost.contains(&"구성원 관리") && lost.contains(&"프로젝트 설정"), "{lost:?}");
        assert!(lost_permissions(role("developer"), role("admin")).is_empty());
        assert!(lost_permissions(role("developer"), role("customer")).contains(&"내부용 보기"));
    }
}
