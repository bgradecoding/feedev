//! 로그인 → 프로젝트 고르기 → 프로젝트 안의 메뉴. 메뉴는 서버가 역할에 맞춰 내려 준 것을 그대로 그린다.

use std::path::PathBuf;

use feedev_core::{AnalysisReportRecord, CreateProject, DesignStatus, Me, MenuItem, ProjectDetail, SetupRequest, review::ReviewState, sysperm};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use serde::{Deserialize, Serialize};

use crate::{
    analysis_page::{AnalysisView, OpenMenu},
    client::{self, Api},
    develop_page::DevelopView,
    git_pages::{GitHostsView, ReposView},
    infra_page::{DevEnvView, InfraView},
    local_server, local_settings,
    pages::{AccountView, FeedbackView, FilesView, MembersView, SettingsView, UsersView},
    review::ReviewView,
    settings_pages::{AgentSettingsView, LlmSettingsView},
    ui::{self, chip, error_banner, field, note},
    work_page::WorkView,
};

// ---- 이 컴퓨터에 기억해 두는 것(서버 주소와 이메일. 비밀번호와 토큰은 두지 않는다) ---------------

#[derive(Serialize, Deserialize, Default)]
struct Remembered {
    server: String,
    email: String,
}

fn remembered_path() -> Option<PathBuf> {
    Some(local_server::app_dir().join("login.json"))
}
fn load_remembered() -> Remembered {
    remembered_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
fn save_remembered(value: &Remembered) {
    if let Some(path) = remembered_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(value).unwrap_or_default());
    }
}

// ---- 맨 바깥 ---------------------------------------------------------------

enum Screen {
    Login(Entity<LoginView>),
    Main(Entity<MainView>),
}

pub struct AppView {
    screen: Screen,
    _subscription: Subscription,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (screen, _subscription) = Self::login_screen(window, cx);
        Self { screen, _subscription }
    }

    fn login_screen(window: &mut Window, cx: &mut Context<Self>) -> (Screen, Subscription) {
        let login = cx.new(|cx| LoginView::new(window, cx));
        let sub = cx.subscribe_in(&login, window, |this, _, event: &LoggedIn, window, cx| {
            let (api, me) = (event.api.clone(), event.me.clone());
            let main = cx.new(|cx| MainView::new(api, me, window, cx));
            this._subscription = cx.subscribe_in(&main, window, |this, _, _: &LoggedOut, window, cx| {
                let (screen, sub) = Self::login_screen(window, cx);
                this.screen = screen;
                this._subscription = sub;
                cx.notify();
            });
            this.screen = Screen::Main(main);
            cx.notify();
        });
        (Screen::Login(login), sub)
    }
}

impl Render for AppView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.screen {
            Screen::Login(view) => view.clone().into_any_element(),
            Screen::Main(view) => view.clone().into_any_element(),
        };
        div().size_full().bg(cx.theme().background).text_color(cx.theme().foreground).child(body)
    }
}

// ---- 로그인 ---------------------------------------------------------------

pub struct LoggedIn {
    api: Api,
    me: Me,
}

/// 이 컴퓨터의 서버가 어떤 상태인지
enum Local {
    /// 쓰지 않는다(다른 서버 주소를 적었거나, 앱에 서버가 들어 있지 않다)
    Off,
    Starting,
    Ready { started: bool },
    Failed(String),
}

pub struct LoginView {
    server: Entity<InputState>,
    email: Entity<InputState>,
    password: Entity<InputState>,
    // 처음 설정(첫 관리자 계정 만들기)에만 쓰는 칸
    name: Entity<InputState>,
    confirm: Entity<InputState>,
    local: Local,
    /// 서버에 계정이 하나도 없다
    needs_setup: bool,
    /// 처음 설정을 할 수 있는 표. 이 앱이 띄운 서버일 때만 있다
    setup_token: Option<String>,
    busy: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LoggedIn> for LoginView {}

impl LoginView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = load_remembered();
        let server = cx.new(|cx| InputState::new(window, cx).placeholder("https://feedev.example.com").default_value(if saved.server.is_empty() { local_server::url() } else { saved.server }));
        let email = cx.new(|cx| InputState::new(window, cx).placeholder("이메일").default_value(saved.email));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("비밀번호(10자 이상)").masked(true));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("이름"));
        let confirm = cx.new(|cx| InputState::new(window, cx).placeholder("비밀번호를 한 번 더").masked(true));
        let submit_on_enter = |this: &mut Self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(window, cx);
            }
        };
        let _subscriptions = vec![cx.subscribe_in(&email, window, submit_on_enter), cx.subscribe_in(&password, window, submit_on_enter), cx.subscribe_in(&confirm, window, submit_on_enter)];
        // 개발 중에 화면을 손으로 거치지 않고 확인할 때만 쓴다. 배포용 빌드에는 들어가지 않는다
        #[cfg(debug_assertions)]
        for (input, key) in [(&server, "FEEDEV_DEV_SERVER"), (&email, "FEEDEV_DEV_EMAIL"), (&password, "FEEDEV_DEV_PASSWORD"), (&confirm, "FEEDEV_DEV_PASSWORD"), (&name, "FEEDEV_DEV_SETUP_NAME")] {
            if let Ok(v) = std::env::var(key) {
                input.update(cx, |state, cx| state.set_value(v, window, cx));
            }
        }
        let mut this = Self { server, email, password, name, confirm, local: Local::Off, needs_setup: false, setup_token: None, busy: false, error: None, _subscriptions };
        this.prepare_local(window, cx);
        this
    }

    /// 서버 주소가 이 컴퓨터를 가리키면, 서버가 떠 있는지 보고 없으면 앱에 든 서버를 띄운다.
    fn prepare_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server = self.server.read(cx).value().to_string();
        if client::clean_server(&server).ok().as_deref() != Some(local_server::url().as_str()) {
            self.local = Local::Off;
            return self.dev_submit(window, cx);
        }
        self.local = Local::Starting;
        self.error = None;
        ui::run_in(window, cx, local_server::ensure, |this, res, window, cx| {
            match res {
                Ok(Some(ready)) => {
                    this.needs_setup = ready.status.needs_setup;
                    this.setup_token = ready.setup_token;
                    this.local = Local::Ready { started: ready.started };
                }
                Ok(None) => this.local = Local::Off,
                Err(err) => this.local = Local::Failed(err),
            }
            this.dev_submit(window, cx);
        });
    }

    /// 개발 중 확인용: 비밀번호를 환경 변수로 줬으면 서버가 준비된 뒤 바로 제출한다. 배포용 빌드에서는 아무 일도 하지 않는다
    fn dev_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if std::env::var_os("FEEDEV_DEV_PASSWORD").is_some() && !matches!(self.local, Local::Starting | Local::Failed(_)) {
            eprintln!("[dev] 로그인 화면: 처음 설정 {} · 표 {}", self.needs_setup, self.setup_token.is_some());
            cx.defer_in(window, |this, window, cx| this.submit(window, cx));
        }
        let _ = (window, cx);
    }

    fn in_setup(&self) -> bool {
        self.needs_setup && self.setup_token.is_some()
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || matches!(self.local, Local::Starting) {
            return;
        }
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let (server, email, password) = (value(&self.server), value(&self.email), value(&self.password));
        if email.trim().is_empty() || password.is_empty() {
            self.error = Some("이메일과 비밀번호를 적으십시오".into());
            return cx.notify();
        }
        // 처음 설정: 첫 관리자 계정을 만들고 그대로 들어간다
        let setup = match (self.in_setup(), &self.setup_token) {
            (true, Some(token)) => {
                if password != value(&self.confirm) {
                    self.error = Some("두 번 적은 비밀번호가 서로 다릅니다".into());
                    return cx.notify();
                }
                Some(SetupRequest { token: token.clone(), email: email.clone(), name: value(&self.name), password: password.clone() })
            }
            _ => None,
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        ui::run_in(
            window,
            cx,
            move || {
                let (api, _) = match setup {
                    Some(body) => client::setup(&server, &body)?,
                    None => client::login(&server, &email, &password)?,
                };
                let me = api.me()?;
                save_remembered(&Remembered { server: api.server.to_string(), email: me.user.email.clone() });
                Ok((api, me))
            },
            |this, res, window, cx| {
                this.busy = false;
                // 성공하든 실패하든 적어 둔 비밀번호는 지운다
                for input in [&this.password, &this.confirm] {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                match res {
                    Ok((api, me)) => cx.emit(LoggedIn { api, me }),
                    Err(err) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[dev] 로그인 실패: {err}");
                        this.error = Some(err)
                    }
                }
            },
        );
    }
}

impl Render for LoginView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let starting = matches!(self.local, Local::Starting);
        let mut form = v_flex().w(px(400.)).gap_4().child(div().text_2xl().font_bold().child("FEEDEV"));
        if self.in_setup() {
            form = form
                .child(note("처음 사용입니다. 이 컴퓨터의 FEEDEV를 관리할 계정을 만드십시오. 이 계정으로 프로젝트와 다른 사람의 계정을 만듭니다.", cx))
                .child(field("이름", Input::new(&self.name), cx))
                .child(field("이메일", Input::new(&self.email), cx))
                .child(field("비밀번호", Input::new(&self.password), cx))
                .child(field("비밀번호 확인", Input::new(&self.confirm), cx));
        } else {
            form = form
                .child(note("프로젝트의 설계를 함께 보고 검토하는 도구", cx))
                .child(field("서버 주소", Input::new(&self.server), cx))
                .child(field("이메일", Input::new(&self.email), cx))
                .child(field("비밀번호", Input::new(&self.password), cx));
        }
        match &self.local {
            Local::Starting => form = form.child(note("이 컴퓨터의 서버를 준비하는 중입니다. 처음에는 조금 걸립니다.", cx)),
            Local::Ready { started: true } if !self.in_setup() => form = form.child(note("이 컴퓨터의 서버를 띄웠습니다. 앱을 닫으면 함께 꺼집니다.", cx)),
            Local::Failed(err) => {
                form = form.child(error_banner(err, cx)).child(ui::row().child(Button::new("retry-local").small().label("다시 시도").on_click(cx.listener(|this, _, window, cx| {
                    this.prepare_local(window, cx);
                    cx.notify();
                }))));
            }
            _ => {}
        }
        if self.needs_setup && self.setup_token.is_none() && !starting {
            form = form.child(note("이 서버에는 아직 계정이 없습니다. 서버에서 관리자 계정을 먼저 만들어야 합니다(feedev-server user-add --system-admin).", cx));
        }
        let label = match (self.busy, self.in_setup()) {
            (true, _) => "확인하는 중",
            (false, true) => "계정 만들고 시작",
            (false, false) => "로그인",
        };
        form.children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .child(Button::new("login").primary().label(label).loading(self.busy).disabled(self.busy || starting).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
            .when(!self.in_setup(), |form| {
                // 서버 주소를 고친 뒤에 이 컴퓨터의 서버를 다시 살펴보게 한다
                form.child(ui::row().child(Button::new("recheck").xsmall().ghost().label("서버 주소를 바꿨으면 여기를 눌러 다시 확인").on_click(cx.listener(|this, _, window, cx| {
                    this.needs_setup = false;
                    this.setup_token = None;
                    this.prepare_local(window, cx);
                    cx.notify();
                }))))
            })
            .map(|form| v_flex().size_full().items_center().justify_center().child(form))
    }
}

// ---- 로그인한 뒤 ------------------------------------------------------------

pub struct LoggedOut;

enum Page {
    Projects,
    Users(Entity<UsersView>),
    Account(Entity<AccountView>),
    /// 이 컴퓨터의 연결 설정(서버와 무관하다)
    LocalLlm(Entity<LlmSettingsView>),
    LocalAgents(Entity<AgentSettingsView>),
    GitHosts(Entity<GitHostsView>),
    Repos(Entity<ReposView>),
    Overview,
    Review(Entity<ReviewView>),
    Feedback(Entity<FeedbackView>),
    Work(Entity<WorkView>),
    Files(Entity<FilesView>),
    Analysis(Entity<AnalysisView>),
    Develop(Entity<DevelopView>),
    Infra(Entity<InfraView>),
    DevEnv(Entity<DevEnvView>),
    Members(Entity<MembersView>),
    Settings(Entity<SettingsView>),
    /// 다음 단계에서 만들 기능
    Planned(MenuItem),
}

struct NewProject {
    show_options: bool,
    slug: Entity<InputState>,
    name: Entity<InputState>,
    root: Entity<InputState>,
    description: Entity<InputState>,
}

#[derive(Default)]
struct OverviewStats {
    loaded_for: String,
    design: Option<DesignStatus>,
    latest_analysis: Option<AnalysisReportRecord>,
    review: Option<ReviewState>,
    tasks_total: usize,
    tasks_done: usize,
    tasks_review: usize,
    test_runs_total: usize,
    test_runs_passed: usize,
    asis_repos: usize,
    code_repos: usize,
    as_is_folder: Option<PathBuf>,
    code_folder: Option<PathBuf>,
}

pub struct MainView {
    settings_open: bool,
    overview_details: bool,
    api: Api,
    me: Me,
    project: Option<ProjectDetail>,
    overview: OverviewStats,
    /// 지금 열린 메뉴의 번호
    active: String,
    page: Page,
    _page_sub: Option<Subscription>,
    error: Option<String>,
    busy: bool,
    new_project: Option<NewProject>,
}

impl EventEmitter<LoggedOut> for MainView {}

impl MainView {
    fn new(api: Api, me: Me, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 개발 중 확인용: FEEDEV_DEV_OPEN=<프로젝트>:<메뉴> 로 그 화면을 바로 연다. 배포용 빌드에는 들어가지 않는다
        #[cfg(debug_assertions)]
        if let Ok(open) = std::env::var("FEEDEV_DEV_OPEN") {
            let (slug, menu) = open.split_once(':').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((open.clone(), "overview".into()));
            // 프로젝트 이름을 비우면(`:git-hosts`) 프로젝트 밖의 메뉴를 연다
            if slug.is_empty() {
                let menu = menu.clone();
                cx.defer_in(window, move |this, window, cx| {
                    this.open_menu(&menu, window, cx);
                    eprintln!("[dev] 열림: {}", this.active);
                });
            }
            let api2 = api.clone();
            ui::run_in(window, cx, move || if slug.is_empty() { Err("프로젝트 밖의 메뉴".to_string()) } else { api2.project(&slug) }, move |this, res, window, cx| match res {
                Ok(project) => {
                    this.project = Some(project);
                    this.open_menu(&menu, window, cx);
                    eprintln!("[dev] 열림: {} / 메뉴 {:?}", this.active, this.project.as_ref().map(|p| p.menu.iter().map(|m| m.id.clone()).collect::<Vec<_>>()));
                }
                Err(err) if err == "프로젝트 밖의 메뉴" => {}
                Err(err) => eprintln!("[dev] 프로젝트를 열지 못함: {err}"),
            });
        }
        let _ = (&window, &cx);
        Self { settings_open: false, overview_details: false, api, me, project: None, overview: OverviewStats::default(), active: "projects".into(), page: Page::Projects, _page_sub: None, error: None, busy: false, new_project: None }
    }

    fn load_overview(&mut self, slug: String, cx: &mut Context<Self>) {
        let api = self.api.clone();
        ui::run(
            cx,
            move || {
                let design = api.design_status(&slug).ok();
                let latest_analysis = api.list_analysis(&slug).ok().and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) });
                let review = api.review_state(&slug).ok();
                let tasks = api.list_tasks(&slug).unwrap_or_default();
                let test_runs = api.list_test_runs(&slug).unwrap_or_default();
                let git = api.project_git(&slug).ok();
                let cfg = local_settings::load();
                Ok(OverviewStats {
                    loaded_for: slug.clone(),
                    design,
                    latest_analysis,
                    review,
                    tasks_total: tasks.len(),
                    tasks_done: tasks.iter().filter(|t| t.status == "done").count(),
                    tasks_review: tasks.iter().filter(|t| t.status == "review").count(),
                    test_runs_total: test_runs.len(),
                    test_runs_passed: test_runs.iter().filter(|r| r.passed).count(),
                    asis_repos: git.as_ref().map(|g| g.repos.iter().filter(|r| r.role == "as-is").count()).unwrap_or(0),
                    code_repos: git.as_ref().map(|g| g.repos.iter().filter(|r| r.role == "code").count()).unwrap_or(0),
                    as_is_folder: cfg.as_is_workspace_for(&api.server, &slug),
                    code_folder: cfg.code_workspace_for(&api.server, &slug),
                })
            },
            |this, res, _| {
                if let Ok(stats) = res {
                    this.overview = stats;
                }
            },
        );
    }

    fn reload_me(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        ui::run(cx, move || api.me(), |this, res, _| match res {
            Ok(me) => this.me = me,
            Err(err) => this.error = Some(err),
        });
    }

    fn open_project(&mut self, slug: String, window: &mut Window, cx: &mut Context<Self>) {
        let api = self.api.clone();
        self.error = None;
        ui::run_in(window, cx, move || api.project(&slug), |this, res, window, cx| match res {
            Ok(project) => {
                this.project = Some(project);
                this.open_menu("overview", window, cx);
            }
            Err(err) => this.error = Some(err),
        });
    }

    fn close_project(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.overview_details = false;
        self.project = None;
        self.page = Page::Projects;
        self.active = "projects".into();
        self.reload_me(cx);
        cx.notify();
    }

    /// 메뉴를 연다. 화면을 만들기 전에 그 메뉴가 이 사람의 메뉴에 있는지 다시 본다(서버도 요청마다 권한을 본다).
    /// 이 컴퓨터의 연결 설정을 연다. 프로젝트 안팎 어디서나 열 수 있고, 서버가 준 메뉴와 무관하다
    fn open_local(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.error = None;
        self.page = match id {
            "local-agents" => Page::LocalAgents(cx.new(|cx| AgentSettingsView::new(window, cx))),
            _ => Page::LocalLlm(cx.new(|cx| LlmSettingsView::new(window, cx))),
        };
        self.active = id.to_string();
        cx.notify();
    }

    fn open_menu(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        if id.starts_with("local-") {
            return self.open_local(id, window, cx);
        }
        self.error = None;
        self._page_sub = None;
        let api = self.api.clone();
        if let Some(project) = self.project.clone() {
            let Some(item) = project.menu.iter().find(|m| m.id == id).cloned() else { return };
            let slug = project.summary.slug.clone();
            self.page = if item.stage != "ready" {
                Page::Planned(item)
            } else {
                match id {
                    "review" => Page::Review(cx.new(|cx| ReviewView::new(api, project, window, cx))),
                    "feedback" => Page::Feedback(cx.new(|cx| FeedbackView::new(api, project, cx))),
                    "work" => Page::Work(cx.new(|cx| WorkView::new(api, project, window, cx))),
                    "files" => Page::Files(cx.new(|cx| FilesView::new(api, project, cx))),
                    "repos" => Page::Repos(cx.new(|cx| ReposView::new(api, project, window, cx))),
                    "analysis" => {
                        let view = cx.new(|cx| AnalysisView::new(api, project, cx));
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| {
                            this.open_menu(ev.0, window, cx);
                        }));
                        Page::Analysis(view)
                    }
                    "develop" => Page::Develop(cx.new(|cx| DevelopView::new(api, project, window, cx))),
                    "infra" => Page::Infra(cx.new(|cx| InfraView::new(api, project, window, cx))),
                    "devenv" => Page::DevEnv(cx.new(|cx| DevEnvView::new(api, project, window, cx))),
                    "members" => Page::Members(cx.new(|cx| MembersView::new(api, project, window, cx))),
                    "settings" => Page::Settings(cx.new(|cx| SettingsView::new(api, project, self.me.user.system_admin, window, cx))),
                    _ => {
                        self.load_overview(slug, cx);
                        Page::Overview
                    }
                }
            };
        } else {
            if !self.me.menu.iter().any(|m| m.id == id) {
                return;
            }
            self.page = match id {
                "users" => Page::Users(cx.new(|cx| UsersView::new(api, self.me.user.id.clone(), window, cx))),
                "git-hosts" => Page::GitHosts(cx.new(|cx| GitHostsView::new(api, window, cx))),
                _ => Page::Projects,
            };
        }
        self.active = id.to_string();
        cx.notify();
    }

    /// 내 계정(비밀번호 바꾸기). 프로젝트 안팎 어디서나 연다
    fn open_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        let (api, me) = (self.api.clone(), self.me.user.clone());
        self.error = None;
        self.page = Page::Account(cx.new(|cx| AccountView::new(api, me, window, cx)));
        self.active = "account".into();
        cx.notify();
    }

    /// 이 컴퓨터의 서버에 붙어 있을 때: 설계 저장소 폴더를 창에서 고른다
    fn pick_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("이 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                if let Some(form) = &this.new_project {
                    form.root.update(cx, |state, cx| state.set_value(path.to_string_lossy().into_owned(), window, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn logout(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        cx.background_executor().spawn(async move { api.logout() }).detach();
        cx.emit(LoggedOut);
    }

    fn toggle_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_project = match self.new_project {
            Some(_) => None,
            None => Some(NewProject {
                show_options: false,
                slug: cx.new(|cx| InputState::new(window, cx).placeholder("영문 소문자·숫자·붙임표. 예: booking")),
                name: cx.new(|cx| InputState::new(window, cx).placeholder("프로젝트 이름")),
                root: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 프로젝트의 [저장소]에서 Git 저장소를 연결")),
                description: cx.new(|cx| InputState::new(window, cx).placeholder("설명(선택)")),
            }),
        };
        cx.notify();
    }

    fn create_project(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.new_project else { return };
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let body = CreateProject { slug: value(&form.slug), name: value(&form.name), root_path: value(&form.root), description: value(&form.description) };
        let api = self.api.clone();
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.create_project(&body).and_then(|_| api.me()), |this, res, _| {
            this.busy = false;
            match res {
                Ok(me) => {
                    this.me = me;
                    this.new_project = None;
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    // ---- 그리기

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |menu: &MenuItem, active: &str, cx: &mut Context<Self>| {
            let id = menu.id.clone();
            let label = if menu.stage == "ready" { menu.label.clone() } else { format!("{} · 준비 중", menu.label) };
            SidebarMenuItem::new(label).icon(icon_of(&menu.id)).active(menu.id == active).on_click(cx.listener(move |this, _, window, cx| this.open_menu(&id, window, cx)))
        };
        let menu: &[MenuItem] = self.project.as_ref().map(|p| p.menu.as_slice()).unwrap_or(&self.me.menu);
        // 묶음 제목이 처음 나온 순서대로 묶는다
        let mut sections: Vec<(String, Vec<SidebarMenuItem>)> = Vec::new();
        let is_setting = |m: &MenuItem| matches!(m.id.as_str(), "members" | "users" | "git-hosts" | "settings");
        for m in menu.iter().filter(|m| !is_setting(m)) {
            let built = item(m, &self.active, cx);
            match sections.iter_mut().find(|(name, _)| *name == m.section) {
                Some((_, list)) => list.push(built),
                None => sections.push((m.section.clone(), vec![built])),
            }
        }
        let title = self.project.as_ref().map(|p| p.summary.name.clone()).unwrap_or_else(|| "FEEDEV".into());
        let subtitle = self.project.as_ref().map(|p| format!("내 역할: {}", p.summary.role_name)).unwrap_or_else(|| "프로젝트 고르기".into());
        let mut sidebar = Sidebar::new("main-sidebar").w(px(220.)).header(SidebarHeader::new().child(v_flex().flex_1().overflow_hidden().child(div().font_semibold().child(title)).child(div().text_xs().text_color(cx.theme().muted_foreground).child(subtitle))));
        if self.project.is_some() {
            sidebar = sidebar.child(SidebarGroup::new("").child(SidebarMenu::new().children([SidebarMenuItem::new("프로젝트 목록으로").icon(IconName::ChevronLeft).on_click(cx.listener(|this, _, _, cx| this.close_project(cx)))])));
        }
        for (name, items) in sections {
            sidebar = sidebar.child(SidebarGroup::new(name).child(SidebarMenu::new().children(items)));
        }
        // 이 컴퓨터의 설정: 서버가 준 메뉴가 아니라 앱이 늘 보인다
        let local = [("local-llm", "LLM 연결", IconName::Bot), ("local-agents", "코드 에이전트 연결", IconName::SquareTerminal)].map(|(id, label, icon)| {
            Button::new(id).ghost().small().icon(icon).label(label).on_click(cx.listener(move |this, _, window, cx| this.open_local(id, window, cx)))
        });
        sidebar.footer(
            SidebarFooter::new().child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .when(self.settings_open, |panel| panel
                        .children(menu.iter().filter(|m| is_setting(m)).map(|m| {
                            let id = m.id.clone();
                            Button::new(SharedString::from(id.clone())).ghost().small().icon(icon_of(&id)).label(m.label.clone()).on_click(cx.listener(move |this, _, window, cx| this.open_menu(&id, window, cx)))
                        }))
                        .children(local)
                        .child(ui::row()
                            .child(Button::new("account").ghost().small().label("내 계정").on_click(cx.listener(|this, _, window, cx| this.open_account(window, cx))))
                            .child(Button::new("logout").ghost().small().label("로그아웃").on_click(cx.listener(|this, _, _, cx| this.logout(cx))))))
                    .child(Button::new("user-settings").ghost().icon(IconName::Settings).label(format!("{} · 설정", self.me.user.name)).on_click(cx.listener(|this, _, _, cx| {
                        this.settings_open = !this.settings_open;
                        cx.notify();
                    }))),
            ),
        )
    }

    fn projects_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_create = feedev_core::has(&self.me.system_permissions, sysperm::PROJECTS);
        let mut page = ui::page("projects", "프로젝트", cx);
        if can_create {
            let button = Button::new("new-project").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.toggle_new_project(window, cx)));
            page = page.child(ui::row().child(if self.new_project.is_some() { button.ghost().label("취소") } else { button.primary().label("새 프로젝트") }));
        }
        if let Some(form) = &self.new_project {
            page = page.child(
                v_flex()
                    .max_w(px(560.))
                    .gap_3()
                    .p_4()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(field("이름", Input::new(&form.name), cx))
                    .child(field("프로젝트 주소", Input::new(&form.slug), cx))
                    .child(ui::row().child(Button::new("project-options").ghost().small().label(if form.show_options { "폴더·설명 접기" } else { "폴더·설명 추가" }).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(form) = &mut this.new_project { form.show_options = !form.show_options; }
                        cx.notify();
                    }))))
                    .when(form.show_options, |panel| panel
                        .child(field("설계 폴더 (서버 경로)", Input::new(&form.root), cx))
                        .children(self.api.is_local().then(|| ui::row().child(Button::new("pick-root").small().label("폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_root(window, cx))))))
                        .child(field("설명", Input::new(&form.description), cx)))
                    .child(ui::row().child(Button::new("create-project").primary().label("만들기").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.create_project(cx))))),
            );
        }
        if self.me.projects.is_empty() && self.new_project.is_none() {
            page = page.child(note(if can_create { "첫 프로젝트를 만들어 시작하세요." } else { "참여 중인 프로젝트가 없습니다. 관리자에게 초대를 요청하세요." }, cx));
        }
        let list = self.me.projects.iter().enumerate().map(|(ix, p)| {
            let slug = p.slug.clone();
            div()
                .id(("project", ix))
                .max_w(px(720.))
                .p_4()
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .hover(|s| s.bg(cx.theme().accent))
                .on_click(cx.listener(move |this, _, window, cx| this.open_project(slug.clone(), window, cx)))
                .child(h_flex().gap_2().items_center().child(div().font_semibold().child(p.name.clone())).child(chip(p.role_name.clone(), cx)).children(p.archived.then(|| chip("보관됨", cx))))
                .child(note(if p.description.is_empty() { p.slug.clone() } else { format!("{} · {}", p.slug, p.description) }, cx))
        });
        page.children(list).into_any_element()
    }

    fn overview_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = &self.project else { return div().into_any_element() };
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let radius = cx.theme().radius;
        let has_menu = |id: &str| p.menu.iter().any(|m| m.id == id && m.stage == "ready");
        let ov = (self.overview.loaded_for == p.summary.slug).then_some(&self.overview);

        let stage_card = |step_no: &'static str, title: &'static str, summary: String, badges: Vec<String>, btn_id: &'static str, btn_label: &'static str, menu_id: &'static str, primary: bool, cx: &mut Context<Self>| {
            let mut c = v_flex()
                .flex_1()
                .min_w(px(300.))
                .gap_2()
                .p_4()
                .rounded(radius)
                .border_1()
                .border_color(border)
                .child(h_flex().gap_2().items_center().child(chip(step_no, cx)).child(div().font_semibold().child(title)))
                .child(div().text_sm().text_color(muted).child(summary));
            if !badges.is_empty() {
                c = c.child(h_flex().gap_1().flex_wrap().children(badges.into_iter().map(|b| chip(b, cx))));
            }
            if has_menu(menu_id) {
                let b = Button::new(btn_id).small().label(btn_label).on_click(cx.listener(move |this, _, window, cx| this.open_menu(menu_id, window, cx)));
                c = c.child(ui::row().child(if primary { b.primary() } else { b }));
            }
            c
        };

        let mut page = ui::page("overview", p.summary.name.clone(), cx)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(chip(format!("내 역할: {}", p.summary.role_name), cx))
                    .child(chip(p.summary.slug.clone(), cx))
                    .child(chip(
                        match (p.design_source.as_str(), p.design_ready) {
                            ("git", true) => "설계 원본: Git 저장소",
                            ("git", false) => "설계 원본: Git 동기화 필요",
                            ("folder", _) => "설계 원본: 로컬 폴더",
                            _ => "설계 원본: 미생성",
                        },
                        cx,
                    ))
                    .children(ov.and_then(|o| o.as_is_folder.as_ref()).map(|f| chip(format!("AS-IS 폴더: {}", f.file_name().and_then(|n| n.to_str()).unwrap_or("연결됨")), cx)))
                    .children(ov.and_then(|o| o.code_folder.as_ref()).map(|f| chip(format!("개발 코드: {}", f.file_name().and_then(|n| n.to_str()).unwrap_or("연결됨")), cx))),
            )
            .children((!p.summary.description.is_empty()).then(|| div().text_sm().child(p.summary.description.clone())));

        let has_design_live = ov.and_then(|o| o.design.as_ref()).map(|d| d.has_design).unwrap_or(p.design_ready);
        if !has_design_live && has_menu("analysis") {
            page = page.child(
                v_flex()
                    .gap_2()
                    .p_4()
                    .rounded(radius)
                    .border_1()
                    .border_color(cx.theme().primary)
                    .child(div().font_semibold().child("기존 코드로 설계 초안 만들기"))
                    .child(note("분석할 폴더나 Git 저장소를 선택하세요.", cx))
                    .child(ui::row().child(Button::new("start-rebuild-guide").small().primary().label("기존 코드 분석").on_click(cx.listener(|this, _, window, cx| this.open_menu("analysis", window, cx))))),
            );
        }

        // 4단계 리빌드 파이프라인 카드
        let (s1_sum, s1_badges) = match ov.and_then(|o| o.latest_analysis.as_ref()) {
            Some(rep) => {
                let p0 = rep.as_is.rebuild_risks.iter().filter(|r| r.severity == "P0").count();
                let mut b = vec![
                    format!("파일 {}개", rep.as_is.files_scanned),
                    format!("API {}건", rep.as_is.endpoints.len()),
                    format!("테이블 {}건", rep.as_is.entities.len()),
                    format!("도메인 {}개", rep.as_is.domains.len()),
                ];
                if p0 > 0 {
                    b.push(format!("P0 위험 {p0}건"));
                }
                (rep.summary.clone(), b)
            }
            None => (
                "분석 결과 없음".into(),
                ov.filter(|o| o.asis_repos > 0).map(|o| vec![format!("AS-IS Git {}개", o.asis_repos)]).unwrap_or_default(),
            ),
        };

        let (s2_sum, s2_badges) = match ov.and_then(|o| o.review.as_ref()) {
            Some(rv) => {
                let vers = rv.versions.iter().filter(|v| !v.work).count();
                let open_s = rv.sessions.iter().filter(|s| s.status == "open").count();
                let shared_s = rv.sessions.iter().filter(|s| s.status == "shared").count();
                let latest = rv.versions.iter().rev().find(|v| !v.work).or(rv.versions.last()).map(|v| v.id.clone()).unwrap_or_else(|| "없음".into());
                let mut b = vec![format!("최신 {latest}"), format!("고정 버전 {vers}개"), format!("진행 세션 {open_s} · 확정 {shared_s}")];
                if let Some(m) = &rv.meeting_session {
                    b.push(format!("회의 세션 {m}"));
                }
                ("검토 현황".into(), b)
            }
            None => ("검토 정보 없음".into(), Vec::new()),
        };

        let (s3_sum, s3_badges) = match ov.and_then(|o| o.design.as_ref()) {
            Some(ds) => {
                let state_txt = if !ds.has_design {
                    "작업본 없음"
                } else if ds.same_as.is_some() {
                    "작업본이 발행 버전과 일치합니다."
                } else {
                    "발행 전 변경 사항을 확인하세요."
                };
                let mut b = vec![format!("원본: {}", ds.source), format!("버전 {}개", ds.versions.len())];
                if let Some(same) = &ds.same_as {
                    b.push(format!("작업본 = {same}"));
                } else if ds.has_design {
                    b.push("미발행 변경 있음".into());
                }
                (state_txt.into(), b)
            }
            None => ("작업본 정보 없음".into(), Vec::new()),
        };

        let (s4_sum, s4_badges) = match ov {
            Some(o) if o.tasks_total > 0 || o.test_runs_total > 0 => (
                "구현 현황".into(),
                vec![
                    format!("태스크 완료 {}/{}", o.tasks_done, o.tasks_total),
                    format!("리뷰 대기 {}건", o.tasks_review),
                    format!("자동 시험 통과 {}/{}", o.test_runs_passed, o.test_runs_total),
                ],
            ),
            _ => (
                "구현 기록 없음".into(),
                ov.filter(|o| o.code_repos > 0).map(|o| vec![format!("코드 Git {}개", o.code_repos)]).unwrap_or_default(),
            ),
        };

        let row1 = h_flex()
            .gap_3()
            .flex_wrap()
            .items_stretch()
            .child(stage_card("1단계", "코드 분석", s1_sum, s1_badges, "go-analysis", "분석 · 설계 열기", "analysis", false, cx))
            .child(stage_card("2단계", "설계 검토 · 피드백 확정", s2_sum, s2_badges, "go-review", "설계 검토 열기", "review", has_design_live, cx));
        let row2 = h_flex()
            .gap_3()
            .flex_wrap()
            .items_stretch()
            .child(stage_card("3단계", "설계 작업 · 버전 · 독립 리뷰", s3_sum, s3_badges, "go-work", "설계 작업 열기", "work", false, cx))
            .child(stage_card("4단계", "리빌드 구현 · 동등성 추적", s4_sum, s4_badges, "go-develop", "구현 · 추적 열기", "develop", false, cx));

        let mut quick = ui::row().flex_wrap();
        if has_menu("feedback") {
            quick = quick.child(Button::new("go-feedback").small().ghost().label("피드백 수신함").on_click(cx.listener(|this, _, window, cx| this.open_menu("feedback", window, cx))));
        }
        if has_menu("files") {
            quick = quick.child(Button::new("go-files").small().ghost().label("자료실").on_click(cx.listener(|this, _, window, cx| this.open_menu("files", window, cx))));
        }
        if has_menu("repos") {
            quick = quick.child(Button::new("go-repos").small().ghost().label("저장소").on_click(cx.listener(|this, _, window, cx| this.open_menu("repos", window, cx))));
        }
        if has_menu("infra") {
            quick = quick.child(Button::new("go-infra").small().ghost().label("인프라(IaC·로컬 AWS)").on_click(cx.listener(|this, _, window, cx| this.open_menu("infra", window, cx))));
        }
        if has_menu("devenv") {
            quick = quick.child(Button::new("go-devenv").small().ghost().label("개발환경(Compose·시드)").on_click(cx.listener(|this, _, window, cx| this.open_menu("devenv", window, cx))));
        }
        let slug_reload = p.summary.slug.clone();
        quick = quick.child(Button::new("reload-overview").small().ghost().label("현황 새로고침").on_click(cx.listener(move |this, _, _, cx| this.load_overview(slug_reload.clone(), cx))));

        if has_design_live && has_menu("review") {
            page = page.child(ui::row().child(Button::new("review-current").primary().label("설계 검토").on_click(cx.listener(|this, _, window, cx| this.open_menu("review", window, cx)))));
        }
        if let Some(o) = ov {
            let risks = o.latest_analysis.as_ref().map_or(0, |rep| rep.as_is.rebuild_risks.iter().filter(|r| r.severity == "P0").count());
            let failed = o.test_runs_total - o.test_runs_passed;
            let mut attention = Vec::new();
            if risks > 0 { attention.push(format!("P0 위험 {risks}건")); }
            if o.tasks_review > 0 { attention.push(format!("리뷰 대기 {}건", o.tasks_review)); }
            if failed > 0 { attention.push(format!("시험 실패 {failed}건")); }
            if o.design.as_ref().is_some_and(|d| d.has_design && d.same_as.is_none()) { attention.push("미발행 변경 있음".into()); }
            if !attention.is_empty() {
                page = page.child(ui::row().flex_wrap().child(div().font_semibold().child("확인 필요")).children(attention.into_iter().map(|s| chip(s, cx))));
            }
        }
        page.child(ui::row().child(Button::new("overview-details").small().ghost().label(if self.overview_details { "단계별 현황 접기" } else { "단계별 현황 보기" }).on_click(cx.listener(|this, _, _, cx| {
            this.overview_details = !this.overview_details;
            cx.notify();
        }))))
        .when(self.overview_details, |page| page.child(row1).child(row2).child(quick)).into_any_element()
    }
}

fn icon_of(menu_id: &str) -> IconName {
    match menu_id {
        "projects" => IconName::Folder,
        "users" => IconName::CircleUser,
        "git-hosts" => IconName::Globe,
        "repos" => IconName::Folder,
        "overview" => IconName::LayoutDashboard,
        "review" => IconName::Frame,
        "feedback" => IconName::Inbox,
        "files" => IconName::File,
        "members" => IconName::User,
        "settings" => IconName::Settings,
        "analysis" => IconName::Search,
        "develop" => IconName::SquareTerminal,
        "infra" => IconName::Globe,
        "devenv" => IconName::SquareTerminal,
        "work" => IconName::Bot,
        _ => IconName::Dash,
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.page {
            Page::Projects => self.projects_page(cx),
            Page::Overview => self.overview_page(cx),
            Page::Users(v) => v.clone().into_any_element(),
            Page::Account(v) => v.clone().into_any_element(),
            Page::LocalLlm(v) => v.clone().into_any_element(),
            Page::LocalAgents(v) => v.clone().into_any_element(),
            Page::GitHosts(v) => v.clone().into_any_element(),
            Page::Repos(v) => v.clone().into_any_element(),
            Page::Review(v) => v.clone().into_any_element(),
            Page::Feedback(v) => v.clone().into_any_element(),
            Page::Work(v) => v.clone().into_any_element(),
            Page::Files(v) => v.clone().into_any_element(),
            Page::Analysis(v) => v.clone().into_any_element(),
            Page::Develop(v) => v.clone().into_any_element(),
            Page::Infra(v) => v.clone().into_any_element(),
            Page::DevEnv(v) => v.clone().into_any_element(),
            Page::Members(v) => v.clone().into_any_element(),
            Page::Settings(v) => v.clone().into_any_element(),
            Page::Planned(item) => ui::page("planned", item.label.clone(), cx)
                .child(note("다음 단계에서 만드는 기능입니다. 지금은 쓸 수 없습니다.", cx))

                .into_any_element(),
        };
        h_flex().size_full().items_start().child(self.sidebar(cx)).child(v_flex().flex_1().min_w_0().h_full().children(self.error.as_ref().map(|e| div().p_3().child(error_banner(e, cx)))).child(div().flex_1().min_h_0().child(content)))
    }
}
