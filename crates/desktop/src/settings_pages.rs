//! 이 컴퓨터의 연결 설정 화면: LLM 연결, 코드 에이전트 연결.
//! 여기서 정한 것은 서버에 올라가지 않는다(`local_settings.rs`).

use std::{collections::HashMap, path::PathBuf, time::Duration};

use feedev_core::llm::{self, Connection, ModelInfo, PRESETS};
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
    agents::{self, AGENTS, AgentDef, Detected},
    llm_client::{self, Runtime, RuntimeState},
    local_server::app_dir,
    local_settings::{self, AgentSettings, KeySource, LocalSettings, SecretStore},
    ui::{self, chip, error_banner, field, list_row, note},
};

fn value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_string()
}
fn set(input: &Entity<InputState>, text: impl Into<String>, window: &mut Window, cx: &mut App) {
    let text: String = text.into();
    input.update(cx, |state, cx| state.set_value(text, window, cx));
}
fn form_box(cx: &App) -> Div {
    v_flex().max_w(px(680.)).gap_3().p_4().border_1().border_color(cx.theme().border).rounded(cx.theme().radius)
}
fn new_id() -> String {
    let mut bytes = [0u8; 6];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// 여러 줄의 글을 줄을 지켜 보인다(도구의 출력, 모델의 답)
fn lines_box(text: &str, cx: &App) -> Div {
    let lines: Vec<&str> = text.lines().collect();
    let shown = &lines[lines.len().saturating_sub(40)..];
    v_flex().p_2().rounded(px(4.)).bg(cx.theme().accent).children(shown.iter().map(|line| div().min_h(px(8.)).text_xs().child(line.to_string())))
}

#[derive(Clone)]
enum Check {
    Running,
    Ok(String),
    Failed(String),
}

fn check_view(check: &Check, cx: &App) -> Div {
    match check {
        Check::Running => note("확인하는 중입니다. 로컬 모델은 처음 올릴 때 오래 걸립니다.", cx),
        Check::Ok(text) => div().text_sm().child(text.clone()),
        Check::Failed(text) => div().text_sm().text_color(cx.theme().danger).child(text.clone()),
    }
}

// ---- LLM 연결 --------------------------------------------------------------

pub struct LlmSettingsView {
    settings: LocalSettings,
    /// 연결마다 키가 어디에 있는지
    keys: HashMap<String, KeySource>,
    runtimes: Vec<Runtime>,
    /// 몇 번째 조회인지. 먼저 보낸 조회의 답이 늦게 와서 새 답을 덮어쓰지 않게 한다
    refreshes: u64,
    // 넣거나 고치는 폼
    form_open: bool,
    editing: Option<String>,
    preset: usize,
    label: Entity<InputState>,
    base_url: Entity<InputState>,
    key: Entity<InputState>,
    model: Entity<InputState>,
    context: Entity<InputState>,
    timeout: Entity<InputState>,
    models: Option<Vec<ModelInfo>>,
    form_check: Option<Check>,
    checks: HashMap<String, Check>,
    confirm: Option<String>,
    error: Option<String>,
    notice: Option<String>,
    busy: bool,
}

impl LlmSettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut this = Self {
            settings: local_settings::load(),
            keys: HashMap::new(),
            runtimes: Vec::new(),
            refreshes: 0,
            form_open: false,
            editing: None,
            preset: 0,
            label: input("알아볼 이름. 예: 사내 GPU 서버", window, cx),
            base_url: input("예: http://localhost:11434", window, cx),
            key: cx.new(|cx| InputState::new(window, cx).placeholder("API 키").masked(true)),
            model: input("모델 이름. [모델 불러오기]로 고르거나 직접 적습니다", window, cx),
            context: input("비우면 모델의 기본값", window, cx),
            timeout: input("비우면 기본값(로컬 300초, 그 밖 120초)", window, cx),
            models: None,
            form_check: None,
            checks: HashMap::new(),
            confirm: None,
            error: None,
            notice: None,
            busy: false,
        };
        this.refresh(cx);
        // 개발 중 확인용: FEEDEV_DEV_LLM=공급자|주소|모델|키 로 연결을 만들어 저장하고 확인까지 한다. 배포용 빌드에는 들어가지 않는다
        #[cfg(debug_assertions)]
        if let Ok(spec) = std::env::var("FEEDEV_DEV_LLM") {
            let parts: Vec<String> = spec.split('|').map(str::to_string).collect();
            if let (Some(ix), 4) = (PRESETS.iter().position(|p| p.id == parts[0]), parts.len()) {
                cx.defer_in(window, move |this, window, cx| {
                    this.open_form(ix, window, cx);
                    set(&this.base_url, parts[1].clone(), window, cx);
                    set(&this.model, parts[2].clone(), window, cx);
                    set(&this.key, parts[3].clone(), window, cx);
                    this.save(window, cx);
                });
            }
        }
        this
    }

    /// 키가 어디에 있는지와 이 컴퓨터의 로컬 모델 서버를 뒤에서 알아본다(키 보관소와 네트워크를 건드린다)
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let connections = self.settings.llm.clone();
        self.refreshes += 1;
        let this_refresh = self.refreshes;
        ui::run(
            cx,
            move || {
                let store = SecretStore::current();
                let keys = connections.iter().map(|c| (c.id.clone(), local_settings::key_for(&store, c).map(|(_, source)| source).unwrap_or(KeySource::None))).collect::<HashMap<_, _>>();
                Ok((keys, llm_client::detect_runtimes(&agents::search_dirs())))
            },
            move |this, res: Result<_, String>, _| {
                if this_refresh != this.refreshes {
                    return; // 그 사이에 새로 조회했다. 이 답은 버린다
                }
                if let Ok((keys, runtimes)) = res {
                    #[cfg(debug_assertions)]
                    if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
                        eprintln!("[dev] LLM 화면: 연결 {}개 · 키 {:?} · 로컬 서버 {:?}", this.settings.llm.len(), keys.values().collect::<Vec<_>>(), runtimes.iter().map(|r| (r.label, &r.state)).collect::<Vec<_>>());
                    }
                    this.keys = keys;
                    this.runtimes = runtimes;
                }
            },
        );
    }

    fn open_form(&mut self, preset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let p = &PRESETS[preset];
        self.form_open = true;
        self.editing = None;
        self.preset = preset;
        self.models = None;
        self.form_check = None;
        self.error = None;
        self.notice = None;
        set(&self.label, "", window, cx);
        set(&self.base_url, p.base_url, window, cx);
        set(&self.key, "", window, cx);
        set(&self.model, p.default_model, window, cx);
        set(&self.context, if p.default_context > 0 { p.default_context.to_string() } else { String::new() }, window, cx);
        set(&self.timeout, "", window, cx);
        cx.notify();
    }

    fn edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conn) = self.settings.connection(&id).cloned() else { return };
        self.form_open = true;
        self.preset = PRESETS.iter().position(|p| p.id == conn.preset).unwrap_or(0);
        self.editing = Some(id);
        self.models = None;
        self.form_check = None;
        self.error = None;
        self.notice = None;
        set(&self.label, conn.label, window, cx);
        set(&self.base_url, conn.base_url, window, cx);
        set(&self.key, "", window, cx);
        set(&self.model, conn.model, window, cx);
        set(&self.context, if conn.context_window > 0 { conn.context_window.to_string() } else { String::new() }, window, cx);
        set(&self.timeout, if conn.timeout_secs > 0 { conn.timeout_secs.to_string() } else { String::new() }, window, cx);
        cx.notify();
    }

    /// 폼에 적은 것으로 연결을 만든다. 주소는 그 방식이 쓰는 꼴로 다듬는다
    fn form_connection(&self, cx: &App) -> Result<Connection, String> {
        let p = &PRESETS[self.preset];
        let number = |input: &Entity<InputState>, what: &str| -> Result<u32, String> {
            let text = value(input, cx);
            if text.is_empty() { Ok(0) } else { text.replace(',', "").parse().map_err(|_| format!("{what}은(는) 숫자로 적으십시오")) }
        };
        let label = value(&self.label, cx);
        Ok(Connection {
            id: self.editing.clone().unwrap_or_else(new_id),
            preset: p.id.to_string(),
            label: if label.is_empty() { p.label.to_string() } else { label.chars().take(60).collect() },
            base_url: llm::clean_base_url(p.wire, &value(&self.base_url, cx))?,
            model: value(&self.model, cx),
            context_window: number(&self.context, "한 번에 읽는 양")?,
            timeout_secs: number(&self.timeout, "대기 시간")?,
        })
    }

    /// 확인에 쓸 키: 폼에 적었으면 그것, 아니면 넣어 둔 키(고치는 중일 때)나 환경 변수
    fn key_job(&self, conn: &Connection, cx: &App) -> impl FnOnce() -> Result<String, String> + Send + 'static {
        let typed = self.key.read(cx).value().trim().to_string();
        let conn = conn.clone();
        move || {
            if !typed.is_empty() {
                return Ok(typed);
            }
            local_settings::key_for(&SecretStore::current(), &conn).map(|(key, _)| key)
        }
    }

    fn fetch_models(&mut self, cx: &mut Context<Self>) {
        let conn = match self.form_connection(cx) {
            Ok(conn) => conn,
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        let key = self.key_job(&conn, cx);
        self.busy = true;
        self.error = None;
        ui::run(cx, move || llm_client::list_models(&conn, &key()?), |this, res, _| {
            this.busy = false;
            match res {
                Ok(models) => this.models = Some(models),
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn check_form(&mut self, cx: &mut Context<Self>) {
        let conn = match self.form_connection(cx) {
            Ok(conn) => conn,
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        let key = self.key_job(&conn, cx);
        self.error = None;
        self.form_check = Some(Check::Running);
        ui::run(cx, move || llm_client::test(&conn, &key()?).map(describe_outcome), |this, res, _| this.form_check = Some(res.map_or_else(Check::Failed, Check::Ok)));
    }

    fn check(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(conn) = self.settings.connection(&id).cloned() else { return };
        self.checks.insert(id.clone(), Check::Running);
        ui::run(
            cx,
            move || {
                let (key, _) = local_settings::key_for(&SecretStore::current(), &conn)?;
                llm_client::test(&conn, &key).map(describe_outcome)
            },
            move |this, res, _| {
                #[cfg(debug_assertions)]
                if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
                    eprintln!("[dev] 연결 확인: {res:?}");
                }
                this.checks.insert(id, res.map_or_else(Check::Failed, Check::Ok));
            },
        );
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conn = match self.form_connection(cx) {
            Ok(conn) => conn,
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        let p = &PRESETS[self.preset];
        let typed = self.key.read(cx).value().trim().to_string();
        let had_key = matches!(self.keys.get(&conn.id), Some(KeySource::Stored | KeySource::Env(_)));
        if p.needs_key && typed.is_empty() && !had_key {
            self.error = Some(format!("{} 은(는) API 키가 있어야 합니다", p.label));
            return cx.notify();
        }
        if typed.len() > 2000 || typed.chars().any(|c| c.is_control() || c.is_whitespace()) {
            self.error = Some("API 키 형식이 맞지 않습니다. 발급받은 키를 그대로 붙여 넣으십시오".into());
            return cx.notify();
        }
        let mut settings = self.settings.clone();
        match settings.llm.iter_mut().find(|c| c.id == conn.id) {
            Some(existing) => *existing = conn.clone(),
            None => settings.llm.push(conn.clone()),
        }
        if settings.default_llm.is_empty() {
            settings.default_llm = conn.id.clone();
        }
        self.busy = true;
        self.error = None;
        let id = conn.id.clone();
        ui::run_in(
            window,
            cx,
            move || {
                // 키를 먼저 넣는다. 키를 못 넣으면 연결도 남기지 않는다
                if !typed.is_empty() {
                    SecretStore::current().set(&id, &typed)?;
                }
                local_settings::save(&settings)?;
                Ok(settings)
            },
            move |this, res, window, cx| {
                this.busy = false;
                set(&this.key, "", window, cx); // 성공하든 실패하든 적어 둔 키는 지운다
                match res {
                    Ok(settings) => {
                        this.settings = settings;
                        this.form_open = false;
                        this.editing = None;
                        this.notice = Some(format!("'{}' 연결을 저장했습니다. [확인]으로 답이 오는지 보십시오.", conn.label));
                        this.refresh(cx);
                        #[cfg(debug_assertions)]
                        if std::env::var_os("FEEDEV_DEV_LLM").is_some() {
                            eprintln!("[dev] 연결 저장: {} · {} · {}", conn.preset, conn.base_url, conn.model);
                            this.check(conn.id.clone(), cx);
                        }
                    }
                    Err(err) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[dev] 연결 저장 실패: {err}");
                        this.error = Some(err)
                    }
                }
            },
        );
    }

    fn make_default(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings.default_llm = id;
        if let Err(err) = local_settings::save(&self.settings) {
            self.error = Some(err);
        }
        cx.notify();
    }

    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        let mut settings = self.settings.clone();
        settings.llm.retain(|c| c.id != id);
        if settings.default_llm == id {
            settings.default_llm = settings.llm.first().map(|c| c.id.clone()).unwrap_or_default();
        }
        // 이 연결로 돌리던 에이전트는 자기 로그인으로 돌아간다
        for agent in settings.agents.values_mut() {
            if agent.llm == id {
                agent.llm.clear();
            }
        }
        self.confirm = None;
        self.error = None;
        ui::run(
            cx,
            move || {
                local_settings::save(&settings)?;
                SecretStore::current().delete(&id)?;
                Ok(settings)
            },
            |this, res, cx| match res {
                Ok(settings) => {
                    this.settings = settings;
                    this.notice = Some("연결과 그 키를 지웠습니다.".into());
                    this.refresh(cx);
                }
                Err(err) => this.error = Some(err),
            },
        );
    }

    // ---- 그리기

    fn runtimes_box(&self, cx: &mut Context<Self>) -> Div {
        let rows = self.runtimes.iter().enumerate().map(|(ix, rt)| {
            let preset = PRESETS.iter().position(|p| p.id == rt.preset).unwrap_or(0);
            let (state, hint) = match &rt.state {
                RuntimeState::Running(models) => ("켜져 있음", format!("{} · 받아 둔 모델 {models}개", rt.base_url)),
                RuntimeState::Installed => ("꺼져 있음", "설치되어 있습니다. 앱을 켠 뒤 [다시 찾기]를 누르십시오.".to_string()),
                RuntimeState::Missing => ("없음", if rt.preset == "ollama" { "ollama.com 에서 받습니다.".to_string() } else { "lmstudio.ai 에서 받습니다.".to_string() }),
            };
            let running = matches!(rt.state, RuntimeState::Running(_));
            list_row(cx)
                .child(div().w(px(90.)).text_sm().font_semibold().child(rt.label))
                .child(chip(state, cx))
                .child(div().flex_1().min_w_0().text_xs().text_color(cx.theme().muted_foreground).child(hint))
                .children(running.then(|| Button::new(("rt-use", ix)).xsmall().label("이 서버로 연결 만들기").on_click(cx.listener(move |this, _, window, cx| this.open_form(preset, window, cx)))))
        });
        v_flex()
            .max_w(px(900.))
            .gap_1()
            .child(h_flex().gap_2().items_center().child(div().font_semibold().child("이 컴퓨터의 로컬 모델 서버")).child(Button::new("rt-rescan").xsmall().ghost().label("다시 찾기").on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))))
            .children(rows)
    }

    fn connection_row(&self, ix: usize, c: &Connection, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let preset = c.preset().map_or("", |p| p.label);
        let key = match self.keys.get(&c.id) {
            Some(KeySource::Stored) => "키 저장됨".to_string(),
            Some(KeySource::Env(name)) => format!("환경 변수 {name}"),
            _ if c.preset().is_some_and(|p| p.needs_key) => "키 없음".to_string(),
            _ => "키 없이 사용".to_string(),
        };
        let model = if c.model.is_empty() { "모델을 정하지 않음".to_string() } else { c.model.clone() };
        let mut info = v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(h_flex().gap_2().items_center().flex_wrap().child(div().text_sm().font_semibold().child(c.label.clone())).child(chip(preset, cx)).children((self.settings.default_llm == c.id).then(|| chip("기본", cx))).child(chip(if c.is_local() { "이 컴퓨터·안쪽 망" } else { "밖으로 보냄" }, cx)).child(chip(key, cx)))
            .child(div().text_xs().text_color(muted).truncate().child(format!("{model} · {}", c.base_url)));
        if let Some(check) = self.checks.get(&c.id) {
            info = info.child(check_view(check, cx));
        }
        let (id_check, id_default, id_edit, id_del, key_confirm) = (c.id.clone(), c.id.clone(), c.id.clone(), c.id.clone(), format!("llm:{}", c.id));
        let mut actions = h_flex().gap_1().flex_shrink_0().child(Button::new(("c-check", ix)).xsmall().label("확인").disabled(matches!(self.checks.get(&c.id), Some(Check::Running))).on_click(cx.listener(move |this, _, _, cx| this.check(id_check.clone(), cx))));
        if self.settings.default_llm != c.id {
            actions = actions.child(Button::new(("c-default", ix)).xsmall().ghost().label("기본으로").on_click(cx.listener(move |this, _, _, cx| this.make_default(id_default.clone(), cx))));
        }
        actions = actions.child(Button::new(("c-edit", ix)).xsmall().ghost().label("고치기").on_click(cx.listener(move |this, _, window, cx| this.edit(id_edit.clone(), window, cx))));
        actions = if self.confirm.as_ref() == Some(&key_confirm) {
            actions.child(Button::new(("c-del-ok", ix)).xsmall().danger().label("정말 지우기").on_click(cx.listener(move |this, _, _, cx| this.remove(id_del.clone(), cx))))
        } else {
            actions.child(Button::new(("c-del", ix)).xsmall().ghost().label("지우기").on_click(cx.listener(move |this, _, _, cx| {
                this.confirm = Some(key_confirm.clone());
                cx.notify();
            })))
        };
        list_row(cx).items_start().child(info).child(actions)
    }

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let p = &PRESETS[self.preset];
        let presets = h_flex().gap_1().flex_wrap().children(PRESETS.iter().enumerate().map(|(ix, preset)| {
            // 고치는 중에는 공급자를 바꾸지 않는다(주소와 키가 그 공급자의 것이다)
            Button::new(("preset", ix)).small().label(preset.label).selected(ix == self.preset).disabled(self.editing.is_some() && ix != self.preset).on_click(cx.listener(move |this, _, window, cx| this.open_form(ix, window, cx)))
        }));
        let key_label = match (self.editing.is_some(), p.needs_key) {
            (true, _) => "API 키(바꿀 때만 적습니다)",
            (false, true) => "API 키",
            (false, false) => "API 키(필요한 서버일 때만)",
        };
        let mut form = form_box(cx)
            .child(div().font_semibold().child(if self.editing.is_some() { "연결 고치기" } else { "새 연결" }))
            .child(field("공급자", presets, cx))
            .child(note(p.note, cx))
            .child(field("이름", Input::new(&self.label), cx))
            .child(field("주소", Input::new(&self.base_url), cx))
            .child(field(key_label, Input::new(&self.key), cx))
            .child(field("모델", Input::new(&self.model), cx));
        // 받아 온 모델: 적어 둔 글자로 거른다. 누르면 그 이름이 들어간다
        if let Some(models) = &self.models {
            let filter = value(&self.model, cx).to_lowercase();
            let exact = models.iter().any(|m| m.id.to_lowercase() == filter);
            let shown: Vec<&ModelInfo> = models.iter().filter(|m| filter.is_empty() || exact || m.id.to_lowercase().contains(&filter) || m.label.to_lowercase().contains(&filter)).take(40).collect();
            let rows = shown.iter().enumerate().map(|(ix, m)| {
                let id = m.id.clone();
                let detail = [m.label.clone(), m.context.map(|c| format!("{c} 토큰")).unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                h_flex()
                    .id(("model", ix))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().accent))
                    .child(div().text_sm().child(m.id.clone()))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(detail))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        set(&this.model, id.clone(), window, cx);
                        cx.notify();
                    }))
            });
            form = form.child(v_flex().child(note(format!("모델 {}개. 이름을 적으면 걸러집니다.", models.len()), cx)).child(div().id("model-list").max_h(px(220.)).overflow_y_scroll().children(rows)));
        }
        if p.wire == llm::Wire::Ollama {
            form = form.child(field("한 번에 읽는 양(토큰)", Input::new(&self.context), cx)).child(note("Ollama는 기본값이 작아서 긴 글의 앞부분이 소리 없이 잘립니다. 메모리가 허락하는 만큼 크게 잡으십시오.", cx));
        }
        form = form.child(field("답을 기다리는 시간(초)", Input::new(&self.timeout), cx));
        if let Some(check) = &self.form_check {
            form = form.child(check_view(check, cx));
        }
        form.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(Button::new("llm-save").primary().label("저장").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.save(window, cx))))
                .child(Button::new("llm-models").label("모델 불러오기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.fetch_models(cx))))
                .child(Button::new("llm-check").label("연결 확인").disabled(matches!(self.form_check, Some(Check::Running))).on_click(cx.listener(|this, _, _, cx| this.check_form(cx))))
                .child(Button::new("llm-cancel").ghost().label("닫기").on_click(cx.listener(|this, _, window, cx| {
                    this.form_open = false;
                    this.editing = None;
                    set(&this.key, "", window, cx);
                    cx.notify();
                }))),
        )
    }
}

fn describe_outcome(outcome: llm_client::TestOutcome) -> String {
    let reply = outcome.reply;
    let seconds = outcome.millis as f64 / 1000.0;
    let answer: String = reply.text.trim().chars().take(120).collect();
    let tokens = match (reply.input_tokens, reply.output_tokens) {
        (Some(input), Some(output)) => format!(" · 토큰 {input}+{output}"),
        _ => String::new(),
    };
    let model = if reply.model.is_empty() { String::new() } else { format!(" · {}", reply.model) };
    if answer.is_empty() {
        // 연결은 됐지만 글이 없다: 생각만 하다 한도에 걸렸거나, 빈 답을 준 것이다
        format!("연결됨({seconds:.1}초{model}{tokens}). 다만 답의 글이 비어 있습니다{}", if reply.truncated { "(길이 한도에 걸림)" } else { "" })
    } else {
        format!("연결됨({seconds:.1}초{model}{tokens}). 답: {answer}")
    }
}

impl Render for LlmSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = SecretStore::current();
        let rows: Vec<Div> = self.settings.llm.iter().enumerate().map(|(ix, c)| self.connection_row(ix, c, cx)).collect();
        let mut page = ui::page("local-llm", "LLM 연결", cx)
            .child(note(format!("이 컴퓨터에서 쓰는 모델 연결입니다. 설정은 이 컴퓨터에만 두고 서버에 올리지 않습니다. API 키는 {}에 둡니다.", store.describe()), cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)))
            .child(self.runtimes_box(cx));
        page = page.child(h_flex().gap_2().items_center().child(div().font_semibold().child(format!("연결 {}개", self.settings.llm.len()))).children((!self.form_open).then(|| Button::new("llm-new").small().label("새 연결").on_click(cx.listener(|this, _, window, cx| this.open_form(0, window, cx))))));
        if self.settings.llm.is_empty() && !self.form_open {
            page = page.child(note("아직 연결이 없습니다. 로컬 모델 서버가 켜져 있으면 위에서 바로 만들 수 있고, [새 연결]로 다른 공급자를 넣을 수 있습니다.", cx));
        }
        page = page.child(v_flex().max_w(px(900.)).children(rows));
        if self.form_open {
            page = page.child(self.form(cx));
        }
        page
    }
}

// ---- 코드 에이전트 연결 ------------------------------------------------------

#[derive(Clone)]
enum Trial {
    Running,
    Done { ok: bool, command: String, text: String },
}

pub struct AgentSettingsView {
    settings: LocalSettings,
    dirs: Vec<PathBuf>,
    found: HashMap<&'static str, Detected>,
    scanning: bool,
    /// 몇 번째로 찾는 중인지. 먼저 시작한 찾기의 답이 늦게 와서 새 답을 덮어쓰지 않게 한다
    scans: u64,
    /// 설정을 펼친 에이전트
    open: Option<&'static str>,
    path: Entity<InputState>,
    model: Entity<InputState>,
    extra: Entity<InputState>,
    /// 펼친 에이전트를 돌릴 연결(비어 있으면 에이전트 자신의 로그인)
    llm: String,
    trials: HashMap<&'static str, Trial>,
    error: Option<String>,
    notice: Option<String>,
}

impl AgentSettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut this = Self {
            settings: local_settings::load(),
            dirs: agents::search_dirs(),
            found: HashMap::new(),
            scanning: false,
            scans: 0,
            open: None,
            path: input("비우면 알아서 찾습니다", window, cx),
            model: input("비우면 에이전트의 기본 모델", window, cx),
            extra: input("덧붙일 명령 인자(선택)", window, cx),
            llm: String::new(),
            trials: HashMap::new(),
            error: None,
            notice: None,
        };
        this.scan(cx);
        this
    }

    /// 에이전트마다 실행 파일을 찾고 버전을 물어본다
    fn scan(&mut self, cx: &mut Context<Self>) {
        let (dirs, settings) = (self.dirs.clone(), self.settings.clone());
        self.scanning = true;
        self.scans += 1;
        let this_scan = self.scans;
        ui::run(cx, move || Ok(AGENTS.iter().map(|def| (def.id, agents::detect(def, &settings.agent(def.id), &dirs))).collect::<HashMap<_, _>>()), move |this, res: Result<_, String>, cx| {
            let _ = &cx;
            if this_scan != this.scans {
                return; // 그 사이에 다시 찾기 시작했다. 이 답은 버린다
            }
            this.scanning = false;
            if let Ok(found) = res {
                this.found = found;
                // 개발 중 확인용: 찾은 것을 찍고, FEEDEV_DEV_TRIAL=<에이전트> 면 시험 실행까지 한다. 배포용 빌드에는 들어가지 않는다
                #[cfg(debug_assertions)]
                if std::env::var_os("FEEDEV_DEV_OPEN").is_some() {
                    for def in AGENTS {
                        let f = &this.found[def.id];
                        eprintln!("[dev] 에이전트 {}: {:?} · {} {}", def.id, f.path, f.version, f.problem);
                    }
                    if let Some(def) = std::env::var("FEEDEV_DEV_TRIAL").ok().and_then(|id| agents::agent(&id)).filter(|def| !this.trials.contains_key(def.id)) {
                        this.trial(def, cx);
                    }
                }
            }
        });
    }

    fn toggle(&mut self, def: &'static AgentDef, window: &mut Window, cx: &mut Context<Self>) {
        if self.open == Some(def.id) {
            self.open = None;
            return cx.notify();
        }
        let saved = self.settings.agent(def.id);
        self.open = Some(def.id);
        self.error = None;
        // 지운 연결을 가리키고 있으면 에이전트 자신의 로그인으로 돌린다
        self.llm = if self.settings.connection(&saved.llm).is_some() { saved.llm } else { String::new() };
        set(&self.path, saved.path, window, cx);
        set(&self.model, saved.model, window, cx);
        set(&self.extra, saved.extra_args, window, cx);
        cx.notify();
    }

    fn form_settings(&self, cx: &App) -> AgentSettings {
        AgentSettings { path: value(&self.path, cx), model: value(&self.model, cx), extra_args: value(&self.extra, cx), llm: self.llm.clone() }
    }

    fn save(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        let wanted = self.form_settings(cx);
        if let Err(err) = agents::split_args(&wanted.extra_args) {
            self.error = Some(err);
            return cx.notify();
        }
        self.settings.agents.insert(def.id.to_string(), wanted);
        match local_settings::save(&self.settings) {
            Ok(()) => {
                self.error = None;
                self.notice = Some(format!("{} 설정을 저장했습니다.", def.label));
                self.scan(cx); // 실행 파일의 자리를 바꿨을 수 있다
            }
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn make_default(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        self.settings.default_agent = def.id.to_string();
        if let Err(err) = local_settings::save(&self.settings) {
            self.error = Some(err);
        }
        cx.notify();
    }

    /// 시험 실행: 빈 임시 폴더에서 짧은 질문 하나를 시킨다. 에이전트의 계정으로 모델에 요청 한 번이 나간다
    fn trial(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        // 펼쳐 둔 에이전트는 폼에 적은 그대로, 아니면 저장한 설정으로 돌린다
        let settings = if self.open == Some(def.id) { self.form_settings(cx) } else { self.settings.agent(def.id) };
        let detected = self.found.get(def.id).cloned().unwrap_or_default();
        let connection = self.settings.connection(&settings.llm).cloned();
        let dirs = self.dirs.clone();
        self.trials.insert(def.id, Trial::Running);
        self.error = None;
        ui::run(
            cx,
            move || {
                let key = match &connection {
                    Some(conn) => local_settings::key_for(&SecretStore::current(), conn)?.0,
                    None => String::new(),
                };
                let llm = connection.as_ref().map(|conn| (conn, key.as_str()));
                // 자리를 직접 적었으면 그 자리에서 다시 찾는다
                let detected = if settings.path.trim().is_empty() { detected } else { agents::detect(def, &settings, &dirs) };
                let (plan, output) = agents::trial(def, &settings, &detected, llm, &dirs, &app_dir().join("trial"), Duration::from_secs(180))?;
                Ok((plan.display, output))
            },
            move |this, res, _| {
                let trial = match res {
                    Ok((command, output)) => {
                        let seconds = output.millis as f64 / 1000.0;
                        let head = match (output.ok, output.timed_out, output.code) {
                            (true, _, _) => format!("답을 받았습니다({seconds:.1}초)."),
                            (false, true, _) => format!("{seconds:.0}초 안에 끝나지 않아 멈췄습니다."),
                            (false, false, Some(code)) => match agents::last_error(&output.output) {
                                Some(reason) => format!("오류로 끝났습니다(종료 코드 {code}, {seconds:.1}초). 에이전트가 말한 까닭: {reason}"),
                                None => format!("오류로 끝났습니다(종료 코드 {code}, {seconds:.1}초). 에이전트의 로그인 상태와 모델 이름을 확인하십시오."),
                            },
                            (false, false, None) => "실행하지 못했습니다.".to_string(),
                        };
                        Trial::Done { ok: output.ok, command, text: if output.output.is_empty() { head } else { format!("{head}\n{}", output.output) } }
                    }
                    Err(err) => Trial::Done { ok: false, command: String::new(), text: err },
                };
                #[cfg(debug_assertions)]
                if let (true, Trial::Done { ok, command, text }) = (std::env::var_os("FEEDEV_DEV_OPEN").is_some(), &trial) {
                    eprintln!("[dev] 시험 실행 {}: 성공 {ok} · 명령 [{command}] · 출력 [{}]", def.id, text.replace('\n', " / "));
                }
                this.trials.insert(def.id, trial);
            },
        );
        cx.notify();
    }

    fn agent_row(&self, ix: usize, def: &'static AgentDef, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let found = self.found.get(def.id);
        let installed = found.is_some_and(|f| f.path.is_some());
        let status = match found {
            None => "찾는 중입니다".to_string(),
            Some(f) => match (&f.path, f.problem.is_empty()) {
                (Some(path), true) => format!("{} · {}", f.version, path.display()),
                (Some(path), false) => format!("{} · {}", path.display(), f.problem),
                (None, false) => f.problem.clone(),
                (None, true) => format!("설치되어 있지 않습니다. 설치: {}", def.install),
            },
        };
        let saved = self.settings.agent(def.id);
        let routed = self.settings.connection(&saved.llm).map(|c| format!("연결: {}", c.label));
        let mut info = v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(div().text_sm().font_semibold().child(def.label))
                    .child(div().text_xs().text_color(muted).child(def.maker))
                    .child(chip(if installed { "설치됨" } else { "없음" }, cx))
                    .children((self.settings.default_agent == def.id).then(|| chip("기본", cx)))
                    .child(chip(if def.verified { "명령을 이 컴퓨터에서 확인" } else { "명령은 공개 문서 기준" }, cx))
                    .children(routed.map(|r| chip(r, cx))),
            )
            .child(div().text_xs().text_color(muted).child(status));
        match self.trials.get(def.id) {
            Some(Trial::Running) => info = info.child(note("시험 실행 중입니다. 에이전트가 모델의 답을 기다립니다.", cx)),
            Some(Trial::Done { ok, command, text }) => {
                if !command.is_empty() {
                    info = info.child(div().text_xs().text_color(muted).child(format!("실행한 명령: {command}")));
                }
                info = info.child(if *ok { lines_box(text, cx) } else { lines_box(text, cx).text_color(cx.theme().danger) });
            }
            None => {}
        }
        if self.open == Some(def.id) {
            info = info.child(self.agent_form(def, cx));
        }
        let url = def.docs;
        let mut actions = h_flex().gap_1().flex_shrink_0();
        if installed {
            actions = actions
                .child(Button::new(("a-trial", ix)).xsmall().label("시험 실행").disabled(matches!(self.trials.get(def.id), Some(Trial::Running))).on_click(cx.listener(move |this, _, _, cx| this.trial(def, cx))))
                .child(Button::new(("a-open", ix)).xsmall().ghost().label(if self.open == Some(def.id) { "접기" } else { "설정" }).on_click(cx.listener(move |this, _, window, cx| this.toggle(def, window, cx))));
            if self.settings.default_agent != def.id {
                actions = actions.child(Button::new(("a-default", ix)).xsmall().ghost().label("기본으로").on_click(cx.listener(move |this, _, _, cx| this.make_default(def, cx))));
            }
        } else {
            // 다른 자리에 깔아 둔 것을 가리킬 수 있게 설정은 열어 둔다
            actions = actions.child(Button::new(("a-open", ix)).xsmall().ghost().label(if self.open == Some(def.id) { "접기" } else { "자리 지정" }).on_click(cx.listener(move |this, _, window, cx| this.toggle(def, window, cx))));
        }
        actions = actions.child(Button::new(("a-docs", ix)).xsmall().ghost().label("문서").on_click(move |_, _, cx| cx.open_url(url)));
        list_row(cx).items_start().child(info).child(actions)
    }

    fn agent_form(&self, def: &'static AgentDef, cx: &mut Context<Self>) -> Div {
        let usable: Vec<&Connection> = self.settings.llm.iter().filter(|c| agents::can_route(def, c)).collect();
        let mut form = v_flex().mt_2().gap_3().p_3().border_1().border_color(cx.theme().border).rounded(cx.theme().radius).child(note(def.note, cx)).child(field("실행 파일의 자리", Input::new(&self.path), cx));
        if !def.model_flag.is_empty() {
            form = form.child(field("모델", Input::new(&self.model), cx));
        }
        form = form.child(field("덧붙일 인자", Input::new(&self.extra), cx));
        if def.routing != agents::Routing::None {
            let mut picker = h_flex().gap_1().flex_wrap().child(Button::new("route-own").small().label("에이전트의 로그인 사용").selected(self.llm.is_empty()).on_click(cx.listener(|this, _, _, cx| {
                this.llm.clear();
                cx.notify();
            })));
            for (ix, conn) in usable.iter().enumerate() {
                let id = conn.id.clone();
                picker = picker.child(Button::new(("route", ix)).small().label(conn.label.clone()).selected(self.llm == conn.id).on_click(cx.listener(move |this, _, _, cx| {
                    this.llm = id.clone();
                    cx.notify();
                })));
            }
            form = form.child(field("돌릴 LLM 연결", picker, cx));
            if usable.is_empty() {
                form = form.child(note("이 에이전트로 돌릴 수 있는 연결이 없습니다. [LLM 연결]에서 먼저 만드십시오.", cx));
            }
        }
        // 지금 적은 대로 돌리면 어떤 명령이 되는지 미리 보인다(키는 적지 않는다)
        let wanted = self.form_settings(cx);
        let connection = self.settings.connection(&wanted.llm);
        let preview = match agents::plan_run(def, &wanted, "(질문)", connection.map(|c| (c, "(키)"))) {
            Ok(plan) => format!("실행할 명령: {}", plan.display),
            Err(err) => err,
        };
        form.child(div().text_xs().text_color(cx.theme().muted_foreground).child(preview)).child(ui::row().child(Button::new("agent-save").small().primary().label("저장").on_click(cx.listener(move |this, _, _, cx| this.save(def, cx)))))
    }
}

impl Render for AgentSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<Div> = AGENTS.iter().enumerate().map(|(ix, def)| self.agent_row(ix, def, cx)).collect();
        ui::page("local-agents", "코드 에이전트 연결", cx)
            .child(note("이 컴퓨터에 설치된 코드 에이전트입니다. 설정은 이 컴퓨터에만 둡니다. 에이전트는 각자의 로그인으로 돌고, LLM 연결을 고르면 그 모델로 돕니다.", cx))
            .child(note("[시험 실행]은 빈 임시 폴더에서, 파일을 고치지 않는 설정으로, 짧은 질문 하나를 보냅니다. 에이전트의 계정으로 모델에 요청 한 번이 나갑니다.", cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| note(n.clone(), cx)))
            .child(ui::row().child(Button::new("agents-rescan").small().label(if self.scanning { "찾는 중" } else { "다시 찾기" }).disabled(self.scanning).on_click(cx.listener(|this, _, _, cx| this.scan(cx)))))
            .child(v_flex().max_w(px(960.)).children(rows))
    }
}
