//! 관리와 열람 화면: 계정, 구성원, 확정된 피드백, 자료실, 프로젝트 설정.

use feedev_core::{CreateUser, FileEntry, InboxItem, Member, ProjectDetail, ProjectSettings, Role, SetMember, UpdateProject, UpdateUser, User, perm};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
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
                    this.notice = Some(format!("{} 계정을 만들었습니다. 처음 비밀번호를 본인에게 따로 전하십시오.", user.email));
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

pub struct AccountView {
    api: Api,
    me: User,
    current: Entity<InputState>,
    new: Entity<InputState>,
    confirm: Entity<InputState>,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
}

impl AccountView {
    pub fn new(api: Api, me: User, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let masked = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(true));
        Self { current: masked("지금 비밀번호", window, cx), new: masked("새 비밀번호(10자 이상)", window, cx), confirm: masked("새 비밀번호를 한 번 더", window, cx), api, me, error: None, notice: None, busy: false }
    }

    fn change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let (current, new, confirm) = (read(&self.current), read(&self.new), read(&self.confirm));
        self.notice = None;
        if new != confirm {
            self.error = Some("두 번 적은 새 비밀번호가 서로 다릅니다".into());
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
                Ok(_) => this.notice = Some("비밀번호를 바꿨습니다. 다른 기기에 열려 있던 로그인은 모두 닫혔습니다.".into()),
                Err(err) => this.error = Some(err),
            }
        });
    }
}

impl Render for AccountView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::page("account", "내 계정", cx)
            .child(ui::row().child(div().font_semibold().child(self.me.name.clone())).child(chip(self.me.email.clone(), cx)).children(self.me.system_admin.then(|| chip("시스템 관리자", cx))))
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
    members: Vec<Member>,
    roles: Vec<Role>,
    email: Entity<InputState>,
    role: usize,
    error: Option<String>,
    busy: bool,
}

impl MembersView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self { api, slug: project.summary.slug, members: Vec::new(), roles: Vec::new(), email: cx.new(|cx| InputState::new(window, cx).placeholder("넣을 사람의 이메일")), role: 0, error: None, busy: false };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || Ok((api.members(&slug)?, api.roles()?)), |this, res, _| match res {
            Ok((members, roles)) => {
                this.members = members;
                this.roles = roles;
                this.role = this.role.min(this.roles.len().saturating_sub(1));
            }
            Err(err) => this.error = Some(err),
        });
    }

    fn set(&mut self, email: String, role_id: String, added: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run_in(window, cx, move || api.set_member(&slug, &SetMember { email, role_id }), move |this, res, window, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    if added {
                        clear(&this.email, window, cx);
                    }
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn remove(&mut self, user_id: String, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.error = None;
        ui::run(cx, move || api.remove_member(&slug, &user_id), |this, res, cx| match res {
            Ok(_) => this.load(cx),
            Err(err) => this.error = Some(err),
        });
    }
}

impl Render for MembersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let role_buttons = h_flex().gap_1().flex_wrap().children(self.roles.iter().enumerate().map(|(ix, r)| {
            Button::new(("role", ix)).small().label(r.name.clone()).selected(ix == self.role).on_click(cx.listener(move |this, _, _, cx| {
                this.role = ix;
                cx.notify();
            }))
        }));
        let chosen = self.roles.get(self.role).cloned();
        let rows = self.members.iter().enumerate().map(|(ix, m)| {
            let user_id = m.user_id.clone();
            // 역할 바꾸기: 지금 역할이 아닌 것들을 버튼으로 둔다
            let changes = self.roles.iter().enumerate().filter(|(_, r)| r.id != m.role_id).map(|(rix, r)| {
                let (email, role_id) = (m.email.clone(), r.id.clone());
                Button::new(ElementId::Name(format!("m-role-{ix}-{rix}").into())).xsmall().ghost().label(format!("{}(으)로", r.name)).on_click(cx.listener(move |this, _, window, cx| this.set(email.clone(), role_id.clone(), false, window, cx)))
            });
            list_row(cx)
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().font_semibold().child(m.name.clone())).child(div().text_xs().text_color(cx.theme().muted_foreground).child(m.email.clone())))
                .child(chip(m.role_name.clone(), cx))
                .children((!m.active).then(|| chip("계정 멈춤", cx)))
                .child(h_flex().gap_1().children(changes).child(Button::new(("m-remove", ix)).xsmall().ghost().label("빼기").on_click(cx.listener(move |this, _, _, cx| this.remove(user_id.clone(), cx)))))
        });
        ui::page("members", "구성원", cx)
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .child(
                form_box(cx)
                    .child(div().font_semibold().child("구성원 넣기"))
                    .child(field("이메일", Input::new(&self.email), cx))
                    .child(field("역할", role_buttons, cx))
                    .children(chosen.as_ref().map(|r| note(r.description.clone(), cx)))
                    .child(note("계정이 없는 사람은 시스템 관리자가 [계정 관리]에서 먼저 만듭니다.", cx))
                    .child(ui::row().child(Button::new("add-member").primary().label("넣기").loading(self.busy).disabled(self.busy || chosen.is_none()).on_click(cx.listener(|this, _, window, cx| {
                        let Some(role) = this.roles.get(this.role).map(|r| r.id.clone()) else { return };
                        let email = value(&this.email, cx);
                        this.set(email, role, true, window, cx);
                    })))),
            )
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
}

impl FeedbackView {
    pub fn new(api: Api, project: ProjectDetail, cx: &mut Context<Self>) -> Self {
        let slug = project.summary.slug;
        ui::run(cx, move || api.inbox(&slug), |this: &mut Self, res, _| {
            this.loaded = true;
            match res {
                Ok(items) => {
                    this.open = (!items.is_empty()).then_some(items.len() - 1);
                    this.items = items;
                }
                Err(err) => this.error = Some(err),
            }
        });
        Self { items: Vec::new(), open: None, error: None, loaded: false }
    }
}

impl Render for FeedbackView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = cx.theme().accent;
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
                    .child(div().text_xl().font_semibold().pb_2().child("확정된 피드백"))
                    .children(self.error.as_ref().map(|e| error_banner(e, cx)))
                    .children(empty.then(|| note("확정해 공유한 피드백이 아직 없습니다", cx)))
                    .children(list)
                    .child(div().pt_3().child(note("반영은 [설계 작업]에서 합니다: 에이전트에게 맡기고, 새 버전을 만들고, 코멘트별 처리 결과를 적습니다", cx))),
            )
            // 작업자가 읽는 글을 그대로 보인다. 줄을 지키려고 줄마다 나눠 놓는다
            .child(div().id("inbox-body").flex_1().min_w_0().h_full().overflow_y_scroll().p_6().children(body.split('\n').map(|line| {
                let heading = line.starts_with('#');
                div().min_h(px(8.)).text_sm().when(heading, |d| d.font_semibold().pt_2()).child(line.trim_start_matches('#').trim_start().to_string())
            })))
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
        ui::page("files", "자료실", cx)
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
    initial_root_path: String,
    available_versions: Vec<String>,
    root_path: Entity<InputState>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    customer_versions: Entity<InputState>,
    show_work: bool,
    archived: bool,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
}

impl SettingsView {
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = project.settings.unwrap_or_default();
        let initial_root = project.root_path.unwrap_or_default();
        let slug = project.summary.slug.clone();
        let this = Self {
            api: api.clone(),
            slug: slug.clone(),
            system_admin,
            initial_root_path: initial_root.clone(),
            available_versions: Vec::new(),
            root_path: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 연결한 Git 저장소를 설계 원본으로 씁니다").default_value(initial_root)),
            name: cx.new(|cx| InputState::new(window, cx).default_value(project.summary.name)),
            description: cx.new(|cx| InputState::new(window, cx).default_value(project.summary.description)),
            customer_versions: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 모든 고정 버전 공개 (예: v0.1, v0.2)").default_value(settings.customer_versions.join(", "))),
            show_work: settings.show_work,
            archived: project.summary.archived,
            error: None,
            notice: None,
            busy: false,
        };
        // 탭을 다시 열 때마다 최신 서버 설정과 발행된 버전 목록을 불러온다
        ui::run_in(
            window,
            cx,
            move || Ok((api.project(&slug)?, api.design_status(&slug).ok())),
            |this, res, window, cx| {
                if let Ok((fresh, ds)) = res {
                    let st = fresh.settings.unwrap_or_default();
                    let root = fresh.root_path.unwrap_or_default();
                    this.initial_root_path = root.clone();
                    this.root_path.update(cx, |s, cx| s.set_value(root, window, cx));
                    this.name.update(cx, |s, cx| s.set_value(fresh.summary.name, window, cx));
                    this.description.update(cx, |s, cx| s.set_value(fresh.summary.description, window, cx));
                    this.customer_versions.update(cx, |s, cx| s.set_value(st.customer_versions.join(", "), window, cx));
                    this.show_work = st.show_work;
                    this.archived = fresh.summary.archived;
                    if let Some(status) = ds {
                        this.available_versions = status.versions.into_iter().map(|v| v.id).collect();
                    }
                    cx.notify();
                }
            },
        );
        this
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
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let versions = self.selected_customer_versions(cx);
        let next_root = value(&self.root_path, cx);
        let root_path = (self.system_admin && next_root != self.initial_root_path).then(|| next_root.clone());
        let body = UpdateProject {
            name: Some(value(&self.name, cx)),
            description: Some(value(&self.description, cx)),
            root_path,
            archived: Some(self.archived),
            settings: Some(ProjectSettings { show_work: self.show_work, customer_versions: versions }),
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        self.notice = None;
        ui::run(cx, move || api.update_project(&slug, &body), move |this, res, _| {
            this.busy = false;
            match res {
                Ok(_) => {
                    if this.system_admin {
                        this.initial_root_path = next_root;
                    }
                    this.notice = Some("프로젝트 설정을 저장했습니다. 이름과 설계 폴더 변경은 프로젝트를 다시 열면 반영됩니다.".into());
                }
                Err(err) => this.error = Some(err),
            }
        });
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let radius = cx.theme().radius;
        let card = |title: &str, subtitle: &str| {
            v_flex()
                .max_w(px(720.))
                .gap_3()
                .p_4()
                .border_1()
                .border_color(border)
                .rounded(radius)
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(div().font_semibold().child(title.to_string()))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(subtitle.to_string())),
                )
        };

        let root_field = if self.system_admin {
            v_flex()
                .gap_2()
                .child(field("설계 저장소 폴더 (서버 컴퓨터 · 시스템 관리자 전용)", Input::new(&self.root_path), cx))
                .children(self.api.is_local().then(|| {
                    ui::row()
                        .child(Button::new("settings-pick-root").xsmall().label("폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_root(window, cx))))
                        .child(Button::new("settings-clear-root").xsmall().ghost().label("비우기 (Git 저장소 모드 전환)").on_click(cx.listener(|this, _, window, cx| {
                            this.root_path.update(cx, |state, cx| state.set_value("", window, cx));
                            cx.notify();
                        })))
                }))
        } else {
            field("설계 저장소 폴더 (서버 컴퓨터)", div().text_sm().child(if self.initial_root_path.is_empty() { "(지정 안 함 · 연결된 Git 저장소 사용)".to_string() } else { self.initial_root_path.clone() }), cx)
        };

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

        ui::page("settings", "프로젝트 설정", cx)
            .child(note("이 프로젝트에 속한 팀원과 고객 화면에 공통으로 적용되는 서버 측 프로젝트 정책입니다. 이 컴퓨터의 AI·외관 설정은 좌측 하단 [환경설정 (⌘,)]에 있습니다.", cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| ui::info_banner(n.clone(), cx)))
            .child(
                card("기본 정보 · 프로젝트 상태", "프로젝트 표시 이름, 설명, 목록 보관 여부를 관리합니다.")
                    .child(field("이름", Input::new(&self.name), cx))
                    .child(field("설명", Input::new(&self.description), cx))
                    .child(Switch::new("archived").label("프로젝트 보관 (활성 목록 뒤로 보내고 웹 포털 기본 목록에서 숨김)").checked(self.archived).on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.archived = *v;
                        cx.notify();
                    }))),
            )
            .child(
                card("설계 원본 소스", "서버 컴퓨터의 로컬 폴더를 직접 쓸지, [Git 저장소]에 연결한 원격 저장소를 설계 원본으로 쓸지 정합니다.")
                    .child(root_field),
            )
            .child(
                card("검토 공개 범위 · 작업본 노출 정책", "내부 팀의 작업본 미리보기와 고객 역할에 노출할 버전을 세밀하게 제한합니다.")
                    .child(Switch::new("show-work").label("작업본(design/)을 내부용 보기에 '작업본' 버전으로 노출").checked(self.show_work).on_change(cx.listener(|this, v: &bool, _, cx| {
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
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
            )
    }
}
