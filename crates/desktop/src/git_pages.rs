//! Git 화면: 프로젝트의 저장소와 연결, 시스템의 Git 호스트.

use std::time::Duration;

use feedev_core::{AddProjectRepo, CreateGitConnection, CreateGitHost, DesignStatus, GIT_PROVIDERS, GitConnection, GitHost, ProjectDetail, ProjectRepo, REPO_ROLES, RemoteRepoSummary, perm};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    client::Api,
    pages::ProjectChanged,
    ui::{self, chip, error_banner, field, list_row, note},
};

fn value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_string()
}
fn clear(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| state.set_value("", window, cx));
}
fn form_box(cx: &App) -> Div {
    v_flex().max_w(px(640.)).gap_3().p_4().border_1().border_color(cx.theme().border).rounded(cx.theme().radius)
}
fn label_of(pairs: &[(&'static str, &'static str)], id: &str) -> &'static str {
    pairs.iter().find(|(key, _)| *key == id).map(|(_, label)| *label).unwrap_or("")
}
/// `2026-11-22T04:26:01+00:00` → `2026-11-22 04:26` (서버 시각, UTC)
fn short_time(iso: &Option<String>) -> String {
    iso.as_deref().and_then(|t| t.get(..16)).map(|t| t.replace('T', " ")).unwrap_or_default()
}
/// 브라우저로 열어도 되는 주소만 연다
fn open_web(url: &str, cx: &mut App) {
    if url.starts_with("https://") || url.starts_with("http://") {
        cx.open_url(url);
    }
}

/// 설계 원본 저장소들의 상태(번호, 받는 중 · 준비됨 · 오류). 바뀌면(예: 받아 오기를 마침) 앱 틀이 프로젝트 정보를 다시 받게 알린다
fn design_repo_states(repos: &[ProjectRepo]) -> Vec<(String, String)> {
    repos.iter().filter(|r| r.role == "design").map(|r| (r.id.clone(), r.state.clone())).collect()
}

/// 저장소 넣기에서 쓰임을 보이는 차례. 레거시 현대화에서 가장 먼저 넣는 기존 코드가 앞이고, 설계 원본은 맨 뒤다
const ROLE_ORDER: [&str; 3] = ["as-is", "code", "design"];

/// 이 저장소를 설계 원본으로 넣으면 검토에서 빠지는 것(지금 설계 원본이 폴더이거나 버전이 있을 때). 없으면 `None`
fn design_switch_warning(status: Option<&DesignStatus>) -> Option<String> {
    let status = status?;
    if status.source == "git" || (status.source != "folder" && status.versions.is_empty()) {
        return None;
    }
    let ids: Vec<&str> = status.versions.iter().map(|v| v.id.as_str()).collect();
    Some(if ids.is_empty() {
        "설계 원본이 이 저장소로 바뀌고, 지금 설계 작업 폴더의 작업본(design/)이 검토에서 빠집니다. 폴더는 그대로 남고, 이 저장소를 빼면 다시 보입니다.".into()
    } else {
        format!("설계 원본이 이 저장소로 바뀌고 지금 버전 {}개({})가 검토에서 빠집니다. 지금 폴더는 그대로 남고, 이 저장소를 빼면 다시 보입니다.", ids.len(), ids.join(", "))
    })
}

// ---- 프로젝트의 저장소 --------------------------------------------------------

pub struct ReposView {
    api: Api,
    slug: String,
    can_manage: bool,
    can_sync: bool,
    hosts: Vec<GitHost>,
    connections: Vec<GitConnection>,
    repos: Vec<ProjectRepo>,
    /// 지금 설계 원본(폴더·버전). 설계 원본으로 넣기 전에 무엇이 검토에서 빠지는지 알린다
    design: Option<DesignStatus>,
    loaded: bool,
    // 연결 넣기
    host: usize,
    conn_label: Entity<InputState>,
    conn_email: Entity<InputState>,
    conn_token: Entity<InputState>,
    /// 토큰을 바꾸는 중인 연결과 새 토큰을 적는 칸
    rotating: Option<String>,
    new_token: Entity<InputState>,
    // 저장소 넣기
    connection: usize,
    /// 고른 쓰임(`REPO_ROLES`의 키). 처음에는 고르지 않은 상태라 [넣고 받아 오기]가 꺼져 있다
    role: Option<&'static str>,
    repo_path: Entity<InputState>,
    repo_branch: Entity<InputState>,
    repo_subdir: Entity<InputState>,
    /// 고른 연결의 토큰으로 볼 수 있는 저장소(찾기를 눌렀을 때)
    found: Option<Vec<RemoteRepoSummary>>,
    /// 빼기를 한 번 누른 저장소·연결(한 번 더 물어본다)
    confirm: Option<String>,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
    _poll: Task<()>,
}

/// 저장소를 넣거나 빼거나 받아 와 설계 원본이 바뀌면 보낸다. 앱 틀이 프로젝트 정보(설계 원본 · 준비 상태)를 다시 받아 개요 안내와 [확정된 피드백]이 새 상태를 쓴다
impl EventEmitter<ProjectChanged> for ReposView {}

impl ReposView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 받는 중인 저장소가 있으면 끝날 때까지 2초마다 상태를 다시 묻는다
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let alive = this.update(cx, |this: &mut Self, cx| {
                    if this.repos.iter().any(|r| r.state == "syncing") {
                        this.load(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let this = Self {
            api,
            slug: project.summary.slug.clone(),
            can_manage: feedev_core::has(&project.permissions, perm::REPO_MANAGE),
            can_sync: feedev_core::has(&project.permissions, perm::REPO_SYNC),
            hosts: Vec::new(),
            connections: Vec::new(),
            repos: Vec::new(),
            design: None,
            loaded: false,
            host: 0,
            conn_label: cx.new(|cx| InputState::new(window, cx).placeholder("알아볼 이름. 예: 설계 저장소 토큰")),
            conn_email: cx.new(|cx| InputState::new(window, cx).placeholder("Atlassian 계정 이메일")),
            conn_token: cx.new(|cx| InputState::new(window, cx).placeholder("발급받은 토큰").masked(true)),
            rotating: None,
            new_token: cx.new(|cx| InputState::new(window, cx).placeholder("새 토큰").masked(true)),
            connection: 0,
            role: None,
            repo_path: cx.new(|cx| InputState::new(window, cx).placeholder("소유자/이름. 예: acme/design")),
            repo_branch: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 저장소의 기본 가지")),
            repo_subdir: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 저장소 맨 위")),
            found: None,
            confirm: None,
            error: None,
            notice: None,
            busy: false,
            _poll: poll,
        };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug, need_hosts) = (self.api.clone(), self.slug.clone(), self.hosts.is_empty());
        ui::run(cx, move || Ok((api.project_git(&slug)?, if need_hosts { Some(api.git_hosts()?) } else { None }, api.design_status(&slug).ok())), |this, res, cx| match res {
            Ok((git, hosts, design)) => {
                // 다시 받는 사이 설계 원본 저장소의 상태가 바뀌었으면(받아 오기를 마침 · 오류) 앱 틀에 알린다
                let design_moved = this.loaded && design_repo_states(&this.repos) != design_repo_states(&git.repos);
                this.loaded = true;
                this.connections = git.connections;
                this.repos = git.repos;
                this.design = design;
                this.connection = this.connection.min(this.connections.len().saturating_sub(1));
                if let Some(hosts) = hosts {
                    this.hosts = hosts;
                }
                if design_moved {
                    cx.emit(ProjectChanged);
                }
            }
            Err(err) => this.error = Some(err),
        });
    }

    fn start(&mut self) {
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.confirm = None;
    }

    fn add_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.get(self.host).cloned() else { return };
        let body = CreateGitConnection {
            host_id: host.id,
            label: value(&self.conn_label, cx),
            username: if host.provider == "bitbucket" { value(&self.conn_email, cx) } else { String::new() },
            token: self.conn_token.read(cx).value().trim().to_string(),
        };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run_in(window, cx, move || api.create_git_connection(&slug, &body), |this, res, window, cx| {
            this.busy = false;
            // 성공하든 실패하든 적어 둔 토큰은 지운다
            clear(&this.conn_token, window, cx);
            match res {
                Ok(made) => {
                    clear(&this.conn_label, window, cx);
                    clear(&this.conn_email, window, cx);
                    let account = made.get("account").and_then(|a| a.as_str()).unwrap_or("");
                    this.notice = Some(if account.is_empty() { "연결을 넣었습니다. 이 토큰으로는 계정을 확인하지 못했습니다. 저장소를 넣을 때 접근을 확인합니다.".into() } else { format!("연결을 넣었습니다. 확인된 계정: {account}") });
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn rotate(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let token = self.new_token.read(cx).value().trim().to_string();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run_in(window, cx, move || api.rotate_git_token(&slug, &id, &token), |this, res, window, cx| {
            this.busy = false;
            clear(&this.new_token, window, cx);
            match res {
                Ok(_) => {
                    this.rotating = None;
                    this.notice = Some("토큰을 바꿨습니다. 오류 상태인 저장소는 [동기화]를 눌러 다시 받으십시오.".into());
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn remove_connection(&mut self, id: String, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run(cx, move || api.delete_git_connection(&slug, &id), |this, res, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    this.load(cx);
                    cx.emit(ProjectChanged);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn find_repos(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.connections.get(self.connection).map(|c| c.id.clone()) else { return };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run(cx, move || api.git_connection_repos(&slug, &id), |this, res, _| {
            this.busy = false;
            match res {
                Ok(list) => this.found = Some(list),
                Err(err) => this.error = Some(err),
            }
        });
    }

    /// 저장소를 넣는다. 설계 원본으로 넣는데 지금 설계 폴더나 버전이 검토에서 빠지면 먼저 한 번 더 묻는다(`confirmed`)
    fn add_repo(&mut self, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connections.get(self.connection).map(|c| c.id.clone()) else { return };
        let Some(role) = self.role else { return };
        if role == "design" && !confirmed && design_switch_warning(self.design.as_ref()).is_some() {
            self.ask("add-design".into(), cx);
            return;
        }
        let body = AddProjectRepo { connection_id: connection, path: value(&self.repo_path, cx), role: role.into(), branch: value(&self.repo_branch, cx), subdir: if role == "design" { value(&self.repo_subdir, cx) } else { String::new() } };
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run_in(window, cx, move || api.add_repo(&slug, &body), |this, res, window, cx| {
            this.busy = false;
            match res {
                Ok(repo) => {
                    for input in [&this.repo_path, &this.repo_branch, &this.repo_subdir] {
                        clear(input, window, cx);
                    }
                    this.found = None;
                    this.notice = Some(format!("{} 저장소를 넣었습니다. 받아 오는 중입니다.", repo.path));
                    this.load(cx);
                    // 설계 원본으로 넣었으면 서버의 설계 원본이 바로 이 저장소로 바뀐다
                    cx.emit(ProjectChanged);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn sync(&mut self, id: String, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run(cx, move || api.sync_repo(&slug, &id), |this, res, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    this.load(cx);
                    cx.emit(ProjectChanged);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn remove_repo(&mut self, id: String, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.start();
        ui::run(cx, move || api.remove_repo(&slug, &id), |this, res, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    this.load(cx);
                    cx.emit(ProjectChanged);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn ask(&mut self, key: String, cx: &mut Context<Self>) {
        self.confirm = Some(key);
        cx.notify();
    }

    // ---- 그리기

    fn repo_row(&self, ix: usize, r: &ProjectRepo, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let state = match r.state.as_str() {
            "syncing" => "받아 오는 중",
            "ready" => "준비됨",
            _ => "오류",
        };
        let commit = if r.head_commit.is_empty() { String::new() } else { format!("{} {} · {}", r.head_commit.get(..8).unwrap_or(&r.head_commit), r.head_subject, short_time(&r.head_at)) };
        let place = if r.subdir.is_empty() { format!("{} · 가지 {}", r.host_name, r.branch) } else { format!("{} · 가지 {} · 폴더 {}", r.host_name, r.branch, r.subdir) };
        let mut info = v_flex().flex_1().min_w_0().gap_1().child(h_flex().gap_2().items_center().child(chip(label_of(REPO_ROLES, &r.role), cx)).child(div().text_sm().font_semibold().truncate().child(r.path.clone())).child(chip(state, cx))).child(div().text_xs().text_color(muted).child(place));
        if !commit.is_empty() {
            info = info.child(div().text_xs().text_color(muted).truncate().child(commit));
        }
        if !r.synced_at.is_none() {
            info = info.child(div().text_xs().text_color(muted).child(format!("마지막으로 받은 때 {} (UTC)", short_time(&r.synced_at))));
        }
        if !r.error.is_empty() {
            info = info.child(div().text_xs().text_color(cx.theme().danger).child(r.error.clone()));
        }
        let mut actions = h_flex().gap_1().flex_shrink_0();
        if self.can_sync {
            let id = r.id.clone();
            actions = actions.child(Button::new(("r-sync", ix)).xsmall().label("동기화").disabled(self.busy || r.state == "syncing").on_click(cx.listener(move |this, _, _, cx| this.sync(id.clone(), cx))));
        }
        if !r.web_url.is_empty() {
            let url = r.web_url.clone();
            actions = actions.child(Button::new(("r-web", ix)).xsmall().ghost().label("호스트에서 열기").on_click(move |_, _, cx| open_web(&url, cx)));
        }
        if self.can_manage {
            let (id, key) = (r.id.clone(), format!("repo:{}", r.id));
            actions = if self.confirm.as_ref() == Some(&key) {
                actions.child(Button::new(("r-del-ok", ix)).xsmall().danger().label("정말 빼기").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.remove_repo(id.clone(), cx))))
            } else {
                actions.child(Button::new(("r-del", ix)).xsmall().ghost().label("빼기").disabled(r.state == "syncing").on_click(cx.listener(move |this, _, _, cx| this.ask(key.clone(), cx))))
            };
        }
        list_row(cx).items_start().child(info).child(actions)
    }

    fn add_repo_form(&self, cx: &mut Context<Self>) -> Div {
        let connections = h_flex().gap_1().flex_wrap().children(self.connections.iter().enumerate().map(|(ix, c)| {
            Button::new(("pick-conn", ix)).small().label(format!("{} · {}", c.host_name, c.label)).selected(ix == self.connection).on_click(cx.listener(move |this, _, _, cx| {
                this.connection = ix;
                this.found = None;
                cx.notify();
            }))
        }));
        // 쓰임은 사람이 고른다(기본값 없음). 기존 코드가 앞, 설계 원본이 맨 뒤
        let roles = h_flex().gap_1().flex_wrap().children(ROLE_ORDER.iter().enumerate().map(|(ix, key)| {
            let key: &'static str = *key;
            Button::new(("pick-role", ix)).small().label(label_of(REPO_ROLES, key)).selected(self.role == Some(key)).on_click(cx.listener(move |this, _, _, cx| {
                this.role = Some(key);
                if this.confirm.as_deref() == Some("add-design") {
                    this.confirm = None;
                }
                cx.notify();
            }))
        }));
        let role_note = match self.role {
            None => "쓰임을 먼저 고르십시오. 기존 시스템(레거시)의 코드는 'AS-IS 코드'로 넣습니다.",
            Some("design") => "설계 원본: 버전(versions/)과 작업본(design/)이 있는 저장소. 프로젝트에 하나만 둡니다. 넣으면 설계 검토가 이 저장소를 읽습니다(설계 작업 폴더보다 먼저). 기존 코드 저장소는 여기에 넣지 마십시오.",
            Some("as-is") => "AS-IS 코드: 분석할 기존 시스템의 코드. 지금 모습만 받습니다(이력 없이). [분석 · 설계]에서 골라 분석합니다.",
            Some(_) => "개발 코드: 새로 만드는 코드의 저장소. 지금 모습만 받습니다(이력 없이).",
        };
        let mut form = form_box(cx).child(div().font_semibold().child("저장소 넣기")).child(field("연결", connections, cx)).child(field("쓰임", roles, cx)).child(note(role_note, cx)).child(field("저장소", Input::new(&self.repo_path), cx));
        // 찾은 저장소: 적어 둔 글자로 거른다. 누르면 그 경로가 들어간다
        if let Some(found) = &self.found {
            let filter = value(&self.repo_path, cx).to_lowercase();
            let shown: Vec<&RemoteRepoSummary> = found.iter().filter(|r| filter.is_empty() || r.path.to_lowercase().contains(&filter)).take(30).collect();
            let rows = shown.iter().enumerate().map(|(ix, r)| {
                let path = r.path.clone();
                div()
                    .id(("found", ix))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().accent))
                    .text_sm()
                    .child(if r.private { r.path.clone() } else { format!("{} · 공개", r.path) })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let path = path.clone();
                        this.repo_path.update(cx, |state, cx| state.set_value(path, window, cx));
                        this.found = None;
                        cx.notify();
                    }))
            });
            form = form.child(v_flex().child(note(format!("이 토큰으로 볼 수 있는 저장소 {}개(최근에 바뀐 순서, 100개까지). 경로를 적으면 걸러집니다.", found.len()), cx)).child(div().id("found-list").max_h(px(220.)).overflow_y_scroll().children(rows)));
        }
        form = form.child(field("가지", Input::new(&self.repo_branch), cx));
        if self.role == Some("design") {
            form = form.child(field("저장소 안의 폴더", Input::new(&self.repo_subdir), cx));
        }
        // 설계 원본으로 넣으면 지금 설계 폴더·버전이 검토에서 빠진다: 한 번 더 묻는다
        if self.confirm.as_deref() == Some("add-design")
            && let Some(warning) = design_switch_warning(self.design.as_ref())
        {
            let danger = cx.theme().danger;
            return form.child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .border_color(danger)
                    .rounded(cx.theme().radius)
                    .child(div().text_sm().text_color(danger).child(warning))
                    .child(
                        ui::row()
                            .child(Button::new("add-design-ok").small().danger().label("정말 설계 원본으로 넣기").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.add_repo(true, window, cx))))
                            .child(Button::new("add-design-no").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            }))),
                    ),
            );
        }
        form.child(
            ui::row()
                .child(Button::new("add-repo").primary().label("넣고 받아 오기").loading(self.busy).disabled(self.busy || self.role.is_none()).on_click(cx.listener(|this, _, window, cx| this.add_repo(false, window, cx))))
                .child(Button::new("find-repos").label("이 연결의 저장소 찾기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.find_repos(cx)))),
        )
    }

    fn connections_section(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let rows = self.connections.iter().enumerate().map(|(ix, c)| {
            let (id, key) = (c.id.clone(), format!("conn:{}", c.id));
            let account = if c.account.is_empty() { "계정 확인 안 됨".to_string() } else { format!("계정 {}", c.account) };
            let hint = if c.token_hint.is_empty() { String::new() } else { format!(" · 토큰 끝 {}", c.token_hint) };
            let remove = if self.confirm.as_ref() == Some(&key) {
                Button::new(("c-del-ok", ix)).xsmall().danger().label("정말 지우기").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.remove_connection(id.clone(), cx)))
            } else {
                Button::new(("c-del", ix)).xsmall().ghost().label("지우기").on_click(cx.listener(move |this, _, _, cx| this.ask(key.clone(), cx)))
            };
            let info = v_flex().flex_1().min_w_0().gap_1().child(div().text_sm().font_semibold().child(format!("{} · {}", c.host_name, c.label))).child(div().text_xs().text_color(muted).child(format!("{account}{hint} · 저장소 {}개", c.repo_count)));
            // 토큰 바꾸기: 저장소를 빼지 않고 새 토큰만 넣는다
            if self.rotating.as_ref() == Some(&c.id) {
                let id = c.id.clone();
                return list_row(cx).items_start().child(info.child(Input::new(&self.new_token)).child(
                    ui::row()
                        .child(Button::new(("c-rot-ok", ix)).xsmall().primary().label("바꾸기").disabled(self.busy).on_click(cx.listener(move |this, _, window, cx| this.rotate(id.clone(), window, cx))))
                        .child(Button::new(("c-rot-no", ix)).xsmall().ghost().label("그만두기").on_click(cx.listener(|this, _, window, cx| {
                            this.rotating = None;
                            clear(&this.new_token, window, cx);
                            cx.notify();
                        }))),
                ));
            }
            let id = c.id.clone();
            let rotate = Button::new(("c-rot", ix)).xsmall().ghost().label("토큰 바꾸기").on_click(cx.listener(move |this, _, _, cx| {
                this.rotating = Some(id.clone());
                this.confirm = None;
                cx.notify();
            }));
            list_row(cx).child(info).child(rotate).child(remove)
        });
        let hosts = h_flex().gap_1().flex_wrap().children(self.hosts.iter().enumerate().map(|(ix, h)| {
            Button::new(("pick-host", ix)).small().label(h.name.clone()).selected(ix == self.host).on_click(cx.listener(move |this, _, _, cx| {
                this.host = ix;
                cx.notify();
            }))
        }));
        let provider = self.hosts.get(self.host).map(|h| h.provider.as_str()).unwrap_or("");
        let token_note = match provider {
            "github" => "GitHub: 세분화된 개인 접근 토큰. 저장소 권한 Contents(읽기·쓰기), Pull requests(읽기·쓰기). 받기만 할 저장소는 Contents 읽기로 충분합니다.",
            "gitlab" => "GitLab: 프로젝트 접근 토큰이나 개인 접근 토큰. 범위 api(병합 요청까지) 또는 read_repository(받기만).",
            "bitbucket" => "Bitbucket: API 토큰은 계정 이메일과 함께 넣습니다(범위 read·write:repository, read·write:pullrequest). 저장소·프로젝트·작업공간 접근 토큰은 이메일 없이 넣습니다.",
            _ => "",
        };
        let mut form = form_box(cx).child(div().font_semibold().child("연결 넣기")).child(field("호스트", hosts, cx)).child(field("이름", Input::new(&self.conn_label), cx));
        if provider == "bitbucket" {
            form = form.child(field("계정 이메일(API 토큰일 때만)", Input::new(&self.conn_email), cx));
        }
        form = form
            .child(field("토큰", Input::new(&self.conn_token), cx))
            .child(note(token_note, cx))
            .child(note("토큰은 서버가 암호화해 두고 다시 보여 주지 않습니다. 넣기 전에 호스트에 물어 살아 있는 토큰인지 확인합니다.", cx))
            .child(ui::row().child(Button::new("add-conn").primary().label("연결 넣기").loading(self.busy).disabled(self.busy || self.hosts.is_empty()).on_click(cx.listener(|this, _, window, cx| this.add_connection(window, cx)))));
        v_flex().gap_3().child(div().font_semibold().child("연결(토큰)")).child(v_flex().max_w(px(900.)).children(rows)).child(form)
    }
}

impl Render for ReposView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_design = self.repos.iter().any(|r| r.role == "design");
        let rows: Vec<Div> = self.repos.iter().enumerate().map(|(ix, r)| self.repo_row(ix, r, cx)).collect();
        let mut page = ui::page("repos", crate::app::menu_label("repos"), cx)
            .child(note("프로젝트의 Git 저장소입니다. 서버가 받아 둔 사본으로 설계 검토와 분석을 합니다. 받아 둔 사본은 서버가 고치지 않습니다.", cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)));
        if self.loaded && !has_design {
            let folder = self.design.as_ref().is_some_and(|d| d.source == "folder");
            page = page.child(note(
                match (folder, self.can_manage) {
                    (true, _) => "이 프로젝트의 설계 원본은 설계 작업 폴더입니다. 기존 시스템(레거시)의 코드 저장소는 쓰임을 'AS-IS 코드'로, 새로 만드는 코드는 '개발 코드'로 넣으십시오.",
                    (false, true) => "설계 원본 저장소가 아직 없습니다. 기존 시스템(레거시)의 코드 저장소는 쓰임을 'AS-IS 코드'로 넣으십시오. 버전(versions/)과 작업본(design/)이 있는 설계 저장소만 '설계 원본'으로 넣습니다.",
                    (false, false) => "설계 원본 저장소가 아직 없습니다. 프로젝트 관리자가 연결해야 합니다.",
                },
                cx,
            ));
        }
        page = page.child(v_flex().max_w(px(900.)).children(rows));
        if self.can_manage {
            if !self.connections.is_empty() {
                page = page.child(self.add_repo_form(cx));
            }
            page = page.child(self.connections_section(cx));
        }
        page
    }
}

// ---- 시스템의 Git 호스트 ------------------------------------------------------

pub struct GitHostsView {
    api: Api,
    hosts: Vec<GitHost>,
    provider: usize,
    name: Entity<InputState>,
    base_url: Entity<InputState>,
    api_url: Entity<InputState>,
    confirm: Option<String>,
    error: Option<String>,
    busy: bool,
}

impl GitHostsView {
    pub fn new(api: Api, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self {
            api,
            hosts: Vec::new(),
            provider: 1,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("예: 사내 GitLab")),
            base_url: cx.new(|cx| InputState::new(window, cx).placeholder("https://gitlab.example.com")),
            api_url: cx.new(|cx| InputState::new(window, cx).placeholder("비우면 종류에 맞는 기본 자리")),
            confirm: None,
            error: None,
            busy: false,
        };
        this.load(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        ui::run(cx, move || api.git_hosts(), |this, res, _| match res {
            Ok(hosts) => this.hosts = hosts,
            Err(err) => this.error = Some(err),
        });
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = CreateGitHost { provider: GIT_PROVIDERS[self.provider].0.into(), name: value(&self.name, cx), base_url: value(&self.base_url, cx), api_url: value(&self.api_url, cx) };
        let api = self.api.clone();
        self.busy = true;
        self.error = None;
        ui::run_in(window, cx, move || api.create_git_host(&body), |this, res, window, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    for input in [&this.name, &this.base_url, &this.api_url] {
                        clear(input, window, cx);
                    }
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        let api = self.api.clone();
        self.error = None;
        self.confirm = None;
        ui::run(cx, move || api.delete_git_host(&id), |this, res, cx| match res {
            Ok(_) => this.load(cx),
            Err(err) => this.error = Some(err),
        });
    }
}

impl Render for GitHostsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let rows = self.hosts.iter().enumerate().map(|(ix, h)| {
            let id = h.id.clone();
            let confirming = self.confirm.as_ref() == Some(&h.id);
            list_row(cx)
                .child(chip(label_of(GIT_PROVIDERS, &h.provider), cx))
                .child(v_flex().flex_1().min_w_0().child(div().text_sm().font_semibold().child(h.name.clone())).child(div().text_xs().text_color(muted).child(format!("{} · API {}", h.base_url, h.api_url))))
                .children(h.builtin.then(|| chip("기본", cx)))
                .children((!h.builtin).then(|| {
                    if confirming {
                        Button::new(("h-del-ok", ix)).xsmall().danger().label("정말 지우기").on_click(cx.listener(move |this, _, _, cx| this.remove(id.clone(), cx)))
                    } else {
                        Button::new(("h-del", ix)).xsmall().ghost().label("지우기").on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm = Some(id.clone());
                            cx.notify();
                        }))
                    }
                }))
        });
        let providers = h_flex().gap_1().children(GIT_PROVIDERS.iter().enumerate().map(|(ix, (_, label))| {
            Button::new(("provider", ix)).small().label(*label).selected(ix == self.provider).on_click(cx.listener(move |this, _, _, cx| {
                this.provider = ix;
                cx.notify();
            }))
        }));
        ui::page("git-hosts", "Git 호스트", cx)
            .child(note("프로젝트에서 연결할 수 있는 Git 호스트입니다. 프로젝트 관리자는 여기 있는 호스트 가운데서 골라 토큰만 넣습니다. 서버가 이 주소로 요청을 보내므로, 믿을 수 있는 주소만 넣으십시오.", cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .child(v_flex().max_w(px(900.)).children(rows))
            .child(
                form_box(cx)
                    .child(div().font_semibold().child("직접 운영하는 호스트 넣기"))
                    .child(field("종류", providers, cx))
                    .child(field("이름", Input::new(&self.name), cx))
                    .child(field("주소", Input::new(&self.base_url), cx))
                    .child(field("API 주소", Input::new(&self.api_url), cx))
                    .child(note("GitHub Enterprise는 <주소>/api/v3, GitLab은 <주소>/api/v4 를 기본으로 씁니다. https 주소만 받습니다. Bitbucket Data Center는 아직 지원하지 않습니다.", cx))
                    .child(ui::row().child(Button::new("create-host").primary().label("넣기").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.create(window, cx))))),
            )
    }
}

#[cfg(test)]
mod tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{DesignStatus, REPO_ROLES, ROLE_ORDER, design_repo_states, design_switch_warning, label_of};

    /// desktop-shell-3: 설계 원본 저장소의 받아 오기가 끝나면(상태가 바뀌면) 앱 틀에 알릴 수 있게 그 상태를 견준다
    #[test]
    fn a_finished_design_repo_sync_is_noticed() {
        let repo = |id: &str, role: &str, state: &str| -> feedev_core::ProjectRepo {
            serde_json::from_value(serde_json::json!({ "id": id, "connectionId": "c1", "connectionLabel": "", "hostName": "", "role": role, "path": "acme/design", "branch": "main", "subdir": "", "webUrl": "", "state": state, "error": "", "headCommit": "", "headSubject": "", "headAt": null, "syncedAt": null })).unwrap()
        };
        let syncing = [repo("r1", "design", "syncing"), repo("r2", "as-is", "syncing")];
        let ready = [repo("r1", "design", "ready"), repo("r2", "as-is", "syncing")];
        assert_ne!(design_repo_states(&syncing), design_repo_states(&ready), "설계 원본 저장소를 받아 왔다");
        // 다른 쓰임의 저장소만 바뀌면 프로젝트의 설계 원본은 그대로다
        let other = [repo("r1", "design", "syncing"), repo("r2", "as-is", "ready")];
        assert_eq!(design_repo_states(&syncing), design_repo_states(&other));
        assert!(design_repo_states(&[]).is_empty());
    }

    fn status(source: &str, versions: &[&str]) -> DesignStatus {
        let versions: Vec<serde_json::Value> = versions.iter().map(|id| serde_json::json!({ "id": id })).collect();
        serde_json::from_value(serde_json::json!({ "source": source, "canWork": true, "hasDesign": true, "versions": versions, "showWork": false, "canInit": false })).unwrap()
    }

    #[test]
    fn warns_before_a_repo_replaces_the_design_folder() {
        assert_eq!(design_switch_warning(None), None);
        assert_eq!(design_switch_warning(Some(&status("none", &[]))), None);
        // 이미 Git 설계 저장소를 쓰면 서버가 둘째 설계 저장소를 받지 않는다
        assert_eq!(design_switch_warning(Some(&status("git", &["v0.1"]))), None);
        let warning = design_switch_warning(Some(&status("folder", &["v0.1", "v0.2"]))).unwrap();
        assert!(warning.contains("버전 2개(v0.1, v0.2)가 검토에서 빠집니다"), "{warning}");
        assert!(design_switch_warning(Some(&status("folder", &[]))).unwrap().contains("작업본(design/)"));
    }

    #[test]
    fn legacy_code_comes_first_and_every_role_is_listed() {
        assert_eq!(ROLE_ORDER[0], "as-is");
        assert_eq!(ROLE_ORDER[ROLE_ORDER.len() - 1], "design");
        assert_eq!(ROLE_ORDER.len(), REPO_ROLES.len());
        for key in ROLE_ORDER {
            assert!(!label_of(REPO_ROLES, key).is_empty(), "{key}");
        }
    }
}
