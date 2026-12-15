//! Zed IDE · Antigravity 스타일 인라인 에이전트·모델·추론 강도 선택기.
//!
//! 특징:
//!   1. 에이전트 선택 + 모델 선택 드롭다운 패널 + 추론 강도(`기본/낮음/보통/높음`)를 한 줄 막대에 통합
//!   2. 공급자별 그룹화: `★ 즐겨찾기`, `에이전트 추천 별칭`, `연결된 로컬/클라우드 공급자(라우팅)`
//!   3. 세션 오버라이드(`이 작업만 적용`) vs `[기본값으로 저장]` / `[원래대로]` 즉시 전환(Zed Agent Panel 방식)
//!   4. `★` 즐겨찾기 토글 및 `⌥M` 빠른 순환, 공급자 모델 실시간 불러오기 캐시 연동

use feedev_core::llm::{self, Connection, ModelTier, ReasoningEffort};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    agents::{self, AgentDef, Detected},
    llm_client,
    local_settings::{self, AgentSettings, FavoriteModel, LocalSettings, SecretStore},
    ui::{self, accent_chip, chip, note, shortcut_badge},
};

#[derive(Clone, Debug)]
pub enum ModelPickerEvent {
    Changed,
}

/// 작업 실행 시 실제로 쓸 에이전트·모델·라우팅 결정본
#[derive(Clone, Debug)]
pub struct ResolvedAgentSelection {
    pub agent_id: &'static str,
    pub agent_def: &'static AgentDef,
    pub program: std::path::PathBuf,
    pub settings: AgentSettings,
    pub connection: Option<Connection>,
    pub display_model: String,
}

#[derive(Clone)]
struct PickerCandidate {
    llm_id: String,
    provider_group: String,
    is_local: bool,
    model_id: String,
    label: String,
    tier: Option<ModelTier>,
    context: Option<u64>,
    reasoning: bool,
    summary: String,
}

pub struct ModelPicker {
    settings: LocalSettings,
    found: Vec<(&'static str, Detected)>,
    scanned: bool,
    /// `work` 용이면 `work_args` 가 있는 에이전트만, `code` 용이면 전체 에이전트 스캔
    require_work_args: bool,
    selected_agent: Option<&'static str>,
    /// 현재 화면(세션)에서 선택한 모델·연결·추론 강도
    model: String,
    llm_id: String,
    effort: ReasoningEffort,
    /// 모델 선택 패널 펼침 여부
    open: bool,
    fetching_conn: Option<String>,
    filter: Entity<InputState>,
    status_note: Option<String>,
    _sub: Subscription,
}

impl EventEmitter<ModelPickerEvent> for ModelPicker {}

impl ModelPicker {
    pub fn new(require_work_args: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = local_settings::load();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("모델·공급자·등급(빠름/심층/로컬) 검색 또는 모델 이름 직접 입력 후 Enter…"));
        let _sub = cx.subscribe_in(&filter, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let typed = this.filter.read(cx).value().trim().to_string();
                if !typed.is_empty() {
                    this.apply_choice(this.llm_id.clone(), typed, None, window, cx);
                }
            }
        });
        let mut this = Self {
            settings,
            found: Vec::new(),
            scanned: false,
            require_work_args,
            selected_agent: None,
            model: String::new(),
            llm_id: String::new(),
            effort: ReasoningEffort::Default,
            open: false,
            fetching_conn: None,
            filter,
            status_note: None,
            _sub,
        };
        this.scan(cx);
        this
    }

    pub fn scan(&mut self, cx: &mut Context<Self>) {
        let require_work = self.require_work_args;
        ui::run(
            cx,
            move || {
                let settings = local_settings::load();
                let dirs = agents::search_dirs();
                let found: Vec<(&'static str, Detected)> = agents::AGENTS
                    .iter()
                    .filter(|def| !require_work || !def.work_args.is_empty())
                    .map(|def| (def.id, agents::detect(def, &settings.agent(def.id), &dirs)))
                    .collect();
                Ok((found, settings))
            },
            |this, res, cx| {
                if let Ok((found, settings)) = res {
                    this.settings = settings;
                    let usable = |id: &str| found.iter().any(|(a, d)| *a == id && d.path.is_some() && d.problem.is_empty());
                    let prev_valid = this.selected_agent.filter(|id| usable(id));
                    let next_agent = prev_valid
                        .or_else(|| found.iter().map(|(id, _)| *id).find(|id| *id == this.settings.default_agent && usable(id)))
                        .or_else(|| found.iter().map(|(id, _)| *id).find(|id| usable(id)));
                    let changed_agent = next_agent != this.selected_agent;
                    this.found = found;
                    if changed_agent {
                        this.selected_agent = next_agent;
                        this.sync_from_saved_agent();
                    } else if !this.llm_id.is_empty() && this.settings.connection(&this.llm_id).is_none() {
                        this.llm_id.clear();
                    }
                    this.scanned = true;
                    cx.emit(ModelPickerEvent::Changed);
                } else {
                    this.scanned = true;
                }
            },
        );
    }

    /// 설정 화면에서 돌아왔을 때 최신 `LocalSettings` 를 다시 읽는다
    pub fn reload_settings(&mut self, cx: &mut Context<Self>) {
        let was_overridden = self.is_overridden();
        self.settings = local_settings::load();
        if !was_overridden {
            self.sync_from_saved_agent();
        }
        cx.notify();
    }

    fn sync_from_saved_agent(&mut self) {
        if let Some(id) = self.selected_agent {
            let saved = self.settings.agent(id);
            self.model = saved.model.trim().to_string();
            self.llm_id = if self.settings.connection(&saved.llm).is_some() { saved.llm } else { String::new() };
            self.effort = if saved.effort != ReasoningEffort::Default { saved.effort } else { self.settings.default_effort };
        }
    }

    pub fn selected_agent(&self) -> Option<&'static str> {
        self.selected_agent
    }

    /// 이 컴퓨터의 에이전트를 한 번 다 찾았는지(그 전에는 '없음' 안내를 보이지 않는다)
    pub fn scanned(&self) -> bool {
        self.scanned
    }

    pub fn select_agent(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.selected_agent == Some(id) {
            return;
        }
        self.selected_agent = Some(id);
        self.sync_from_saved_agent();
        self.open = false;
        self.status_note = None;
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
    }

    /// 저장된 에이전트 기본 설정과 지금 화면의 선택이 다른지(이 작업만 적용 표시 기준)
    pub fn is_overridden(&self) -> bool {
        let Some(id) = self.selected_agent else { return false };
        let saved = self.settings.agent(id);
        let saved_llm = if self.settings.connection(&saved.llm).is_some() { saved.llm.as_str() } else { "" };
        let saved_effort = if saved.effort != ReasoningEffort::Default { saved.effort } else { self.settings.default_effort };
        saved.model.trim() != self.model.trim() || saved_llm != self.llm_id || saved_effort != self.effort
    }

    /// 지금 고른 에이전트·모델·라우팅·추론 강도를 `connections.json` 기본값으로 저장한다
    pub fn save_as_default(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_agent else { return };
        let mut settings = local_settings::load();
        let mut entry = settings.agent(id);
        entry.model = self.model.trim().to_string();
        entry.llm = self.llm_id.clone();
        entry.effort = self.effort;
        settings.agents.insert(id.to_string(), entry);
        if settings.default_agent.is_empty() {
            settings.default_agent = id.to_string();
        }
        if let Err(err) = local_settings::save(&settings) {
            self.status_note = Some(err);
        } else {
            self.settings = settings;
            self.status_note = Some("현재 모델·추론 강도를 이 에이전트의 기본값으로 저장했습니다.".into());
        }
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
    }

    pub fn reset_to_default(&mut self, cx: &mut Context<Self>) {
        self.settings = local_settings::load();
        self.sync_from_saved_agent();
        self.status_note = None;
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
    }

    /// 즐겨찾기(`★`) 모델을 다음 항목으로 순환한다(`⌥M` 단축키 및 버튼 공용)
    pub fn cycle_favorite(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let agent_id = self.selected_agent?;
        self.settings = local_settings::load();
        let next = self.settings.next_favorite_for_agent(agent_id, &self.llm_id, &self.model)?;
        if !next.llm_id.is_empty() && self.settings.connection(&next.llm_id).is_none() {
            return None;
        }
        if let Some(def) = agents::agent(agent_id)
            && let Some(conn) = self.settings.connection(&next.llm_id)
            && !agents::can_route(def, conn)
        {
            return None;
        }
        self.llm_id = next.llm_id.clone();
        self.model = next.model.clone();
        if next.effort != ReasoningEffort::Default {
            self.effort = next.effort;
        }
        let summary = self.active_model_label();
        self.status_note = Some(format!("즐겨찾기 모델 전환: {summary}"));
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
        Some(summary)
    }

    fn toggle_star(&mut self, llm_id: String, model: String, cx: &mut Context<Self>) {
        let Some(agent_id) = self.selected_agent else { return };
        let mut settings = local_settings::load();
        let added = settings.toggle_favorite(FavoriteModel {
            agent_id: agent_id.to_string(),
            llm_id,
            model: model.clone(),
            effort: self.effort,
        });
        if local_settings::save(&settings).is_ok() {
            self.settings = settings;
            self.status_note = Some(if added {
                format!("'{}' 모델을 즐겨찾기(★)에 추가했습니다 (⌥M 으로 빠른 순환).", model)
            } else {
                format!("'{}' 모델을 즐겨찾기에서 뺐습니다.", model)
            });
        }
        cx.notify();
    }

    fn apply_choice(&mut self, llm_id: String, model: String, effort: Option<ReasoningEffort>, window: &mut Window, cx: &mut Context<Self>) {
        self.llm_id = llm_id;
        self.model = model.trim().to_string();
        if let Some(eff) = effort {
            self.effort = eff;
        }
        self.open = false;
        self.status_note = None;
        self.filter.update(cx, |s, cx| s.set_value("", window, cx));
        cx.emit(ModelPickerEvent::Changed);
        cx.notify();
    }

    fn fetch_provider_models(&mut self, conn_id: String, cx: &mut Context<Self>) {
        let Some(conn) = self.settings.connection(&conn_id).cloned() else { return };
        self.fetching_conn = Some(conn_id.clone());
        self.status_note = None;
        ui::run(
            cx,
            move || {
                let (key, _) = local_settings::key_for(&SecretStore::current(), &conn)?;
                llm_client::list_models(&conn, &key)
            },
            move |this, res, cx| {
                this.fetching_conn = None;
                match res {
                    Ok(models) => {
                        let count = models.len();
                        let mut settings = local_settings::load();
                        settings.cached_models.insert(conn_id.clone(), models);
                        let _ = local_settings::save(&settings);
                        this.settings = settings;
                        this.status_note = Some(format!("공급자에서 모델 {count}개를 불러와 목록에 반영했습니다."));
                    }
                    Err(err) => this.status_note = Some(format!("모델 목록 조회 실패: {err}")),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// 고른 에이전트 · 모델 · 추론 강도를 한 줄로(선택기를 바꿀 수 없을 때 그 자리에 보인다)
    pub fn summary(&self) -> String {
        let Some(def) = self.selected_agent.and_then(agents::agent) else { return "에이전트 없음".into() };
        let effort = if self.effort == ReasoningEffort::Default { String::new() } else { format!(" · 추론 {}", self.effort.label()) };
        format!("{} · {}{effort}", def.label, self.active_model_label())
    }

    pub fn active_model_label(&self) -> String {
        let conn = self.settings.connection(&self.llm_id);
        let eff_model = if !self.model.trim().is_empty() {
            self.model.trim().to_string()
        } else if let Some(c) = conn {
            if c.model.trim().is_empty() { "공급자 기본 모델".to_string() } else { c.model.clone() }
        } else {
            "에이전트 기본 모델".to_string()
        };
        match conn {
            Some(c) => format!("{eff_model} · {}", c.label),
            None => eff_model,
        }
    }

    /// 실행 직전 호출: 현재 선택된 에이전트 실행 파일·설정·라우팅 연결을 검증해 돌려준다
    pub fn resolve_for_run(&self) -> Result<ResolvedAgentSelection, String> {
        let agent_id = self
            .selected_agent
            .ok_or_else(|| format!("실행할 코드 에이전트를 찾지 못했습니다. 왼쪽 아래 [사용자 이름 · 설정] → [{}]에서 확인하십시오", crate::app::LOCAL_AGENTS_LABEL))?;
        let def = agents::agent(agent_id).ok_or_else(|| format!("알 수 없는 에이전트: {agent_id}"))?;
        let program = self
            .found
            .iter()
            .find(|(id, _)| *id == agent_id)
            .and_then(|(_, d)| d.path.clone())
            .ok_or_else(|| format!("{} 의 실행 파일을 찾지 못했습니다", def.label))?;
        let latest = local_settings::load();
        let mut agent_cfg = latest.agent(agent_id);
        agent_cfg.model = self.model.trim().to_string();
        agent_cfg.llm = self.llm_id.clone();
        agent_cfg.effort = self.effort;
        let connection = if self.llm_id.is_empty() { None } else { latest.connection(&self.llm_id).cloned() };
        let display_model = if !agent_cfg.model.is_empty() {
            agent_cfg.model.clone()
        } else {
            connection.as_ref().map(|c| c.model.clone()).unwrap_or_default()
        };
        Ok(ResolvedAgentSelection {
            agent_id,
            agent_def: def,
            program,
            settings: agent_cfg,
            connection,
            display_model,
        })
    }

    fn candidates_for(&self, def: &'static AgentDef) -> Vec<PickerCandidate> {
        let mut out = Vec::new();

        // 1) 에이전트 자체 추천 프리셋
        for p in agents::presets_for_agent(def.id) {
            out.push(PickerCandidate {
                llm_id: String::new(),
                provider_group: format!("{} 기본 로그인 · 추천 모델", def.label),
                is_local: p.model.starts_with("ollama"),
                model_id: p.model.to_string(),
                label: p.label.to_string(),
                tier: Some(p.tier),
                context: llm::known_model(p.model).map(|k| k.context),
                reasoning: p.reasoning,
                summary: p.summary.to_string(),
            });
        }

        // 2) 이 에이전트에 라우팅 가능한 연결(Anthropic, Ollama, LM Studio, 사내 게이트웨이 등)
        for conn in self.settings.llm.iter().filter(|c| agents::can_route(def, c)) {
            let group = format!(
                "{} ({})",
                conn.label,
                if conn.is_local() { "로컬·내부망" } else { "외부 연결" }
            );
            let mut seen = std::collections::HashSet::new();
            if !conn.model.trim().is_empty() && seen.insert(conn.model.trim().to_string()) {
                let km = llm::known_model(&conn.model);
                out.push(PickerCandidate {
                    llm_id: conn.id.clone(),
                    provider_group: group.clone(),
                    is_local: conn.is_local(),
                    model_id: conn.model.trim().to_string(),
                    label: km.map(|k| k.label.to_string()).unwrap_or_else(|| format!("{} (연결 기본)", conn.model.trim())),
                    tier: km.map(|k| k.tier),
                    context: km.map(|k| k.context),
                    reasoning: km.is_some_and(|k| k.reasoning),
                    summary: km.map(|k| k.summary.to_string()).unwrap_or_else(|| conn.base_url.clone()),
                });
            }
            if let Some(cached) = self.settings.cached_models.get(&conn.id) {
                for m in cached.iter().take(25) {
                    if seen.insert(m.id.clone()) {
                        let km = llm::known_model(&m.id);
                        out.push(PickerCandidate {
                            llm_id: conn.id.clone(),
                            provider_group: group.clone(),
                            is_local: conn.is_local(),
                            model_id: m.id.clone(),
                            label: if !m.label.is_empty() { m.label.clone() } else { km.map(|k| k.label.to_string()).unwrap_or_else(|| m.id.clone()) },
                            tier: km.map(|k| k.tier),
                            context: m.context.or_else(|| km.map(|k| k.context)),
                            reasoning: km.is_some_and(|k| k.reasoning),
                            summary: km.map(|k| k.summary.to_string()).unwrap_or_else(|| "서버에서 불러온 모델".into()),
                        });
                    }
                }
            }
            for km in llm::known_models_for(&conn.preset) {
                if seen.insert(km.id.to_string()) {
                    out.push(PickerCandidate {
                        llm_id: conn.id.clone(),
                        provider_group: group.clone(),
                        is_local: conn.is_local(),
                        model_id: km.id.to_string(),
                        label: km.label.to_string(),
                        tier: Some(km.tier),
                        context: Some(km.context),
                        reasoning: km.reasoning,
                        summary: km.summary.to_string(),
                    });
                }
            }
        }
        out
    }

    fn candidate_row(&self, ix: usize, id_prefix: &'static str, c: &PickerCandidate, active_agent: &'static str, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let is_selected = self.llm_id == c.llm_id && self.model.trim() == c.model_id;
        let is_fav = self.settings.is_favorite(active_agent, &c.llm_id, &c.model_id);
        let (llm_pick, model_pick) = (c.llm_id.clone(), c.model_id.clone());
        let (llm_star, model_star) = (c.llm_id.clone(), c.model_id.clone());

        let mut badges = h_flex().gap_1().items_center().flex_wrap();
        if let Some(tier) = c.tier {
            badges = badges.child(chip(tier.label(), cx));
        }
        if c.reasoning {
            badges = badges.child(chip("추론", cx));
        }
        if let Some(ctx_tokens) = c.context {
            let txt = llm::format_context(ctx_tokens);
            if !txt.is_empty() {
                badges = badges.child(chip(txt, cx));
            }
        }
        badges = badges.child(chip(if c.is_local { "로컬" } else { "클라우드" }, cx));

        h_flex()
            .gap_2()
            .items_center()
            .px_2p5()
            .py_1p5()
            .rounded(px(6.))
            .when(is_selected, |d| d.bg(accent))
            .hover(|s| s.bg(accent))
            .child(
                Button::new(ElementId::Name(format!("{id_prefix}-star-{ix}").into()))
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(if is_fav { IconName::StarFill } else { IconName::Star }).size_3p5())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_star(llm_star.clone(), model_star.clone(), cx))),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("{id_prefix}-pick-{ix}").into()))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| this.apply_choice(llm_pick.clone(), model_pick.clone(), None, window, cx)))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(div().text_sm().font_semibold().child(c.label.clone()))
                            .children((c.label != c.model_id).then(|| div().text_xs().text_color(muted).child(c.model_id.clone())))
                            .children(is_selected.then(|| accent_chip("선택됨", cx))),
                    )
                    .children((!c.summary.is_empty()).then(|| div().text_xs().text_color(muted).truncate().child(c.summary.clone()))),
            )
            .child(badges)
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut root = v_flex().gap_2();
        let Some(agent_id) = self.selected_agent else {
            let message = if self.scanned {
                format!("사용할 수 있는 에이전트가 없습니다. 설정의 [{}]에서 설치와 연결을 확인하세요.", crate::app::LOCAL_AGENTS_LABEL)
            } else {
                "코드 에이전트 확인 중…".into()
            };
            return root.child(note(message, cx));
        };
        let Some(def) = agents::agent(agent_id) else { return root };

        // 실행 화면에서는 쓸 수 있는 에이전트만 고른다. 설치와 연결 진단은 설정에 둔다.
        let choices: Vec<_> = self.found.iter()
            .filter(|(_, detected)| detected.path.is_some() && detected.problem.is_empty())
            .filter_map(|(id, _)| agents::agent(id))
            .collect();
        let picker = cx.weak_entity();
        let agent_menu = Button::new("mp-agent")
            .small()
            .label(def.label)
            .dropdown_caret(true)
            .tooltip("실행 에이전트 선택")
            .dropdown_menu(move |mut menu, _, _| {
                for agent in &choices {
                    let id = agent.id;
                    let picker = picker.clone();
                    menu = menu.item(PopupMenuItem::new(agent.label).checked(id == agent_id).on_click(move |_, _, cx| {
                        let _ = picker.update(cx, |this, cx| {
                            if this.found.iter().any(|(a, d)| *a == id && d.path.is_some() && d.problem.is_empty()) {
                                this.select_agent(id, cx);
                            }
                        });
                    }));
                }
                menu
            });

        let overridden = self.is_overridden();
        let fav_count = self
            .settings
            .favorite_models
            .iter()
            .filter(|f| f.agent_id == agent_id || f.agent_id.is_empty())
            .count();

        let mut model_bar = h_flex().gap_2().flex_wrap().items_center()
            .child(div().text_xs().text_color(muted).child("에이전트"))
            .child(agent_menu);
        if !def.model_flag.is_empty() || def.routing != agents::Routing::None {
            let active_label = self.active_model_label();
            model_bar = model_bar
                .child(div().pl_2().text_xs().text_color(muted).child("모델"))
                .child(
                    Button::new("mp-toggle")
                        .small()
                        .icon(Icon::new(if self.open { IconName::ChevronUp } else { IconName::ChevronsUpDown }).size_3p5())
                        .label(active_label)
                        .selected(self.open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open = !this.open;
                            cx.notify();
                        })),
                );
            if fav_count > 0 {
                model_bar = model_bar.child(
                    Button::new("mp-cycle-fav")
                        .xsmall()
                        .ghost()
                        .icon(Icon::new(IconName::StarFill).size_3p5())
                        .label(format!("순환 ({fav_count})"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.cycle_favorite(cx);
                        })),
                ).child(shortcut_badge("⌥M", cx));
            }
        } else {
            model_bar = model_bar.child(note(format!("{} 은 자체 로그인·모델 설정을 사용합니다.", def.label), cx));
        }

        // 추론 강도 선택기 (Claude Code / Codex 지원)
        if matches!(def.id, "claude" | "codex") {
            let effort = self.effort;
            let picker = cx.weak_entity();
            model_bar = model_bar
                .child(div().pl_2().text_xs().text_color(muted).child("추론 강도"))
                .child(Button::new("mp-effort").small().label(effort.label()).dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
                    for value in ReasoningEffort::ALL.iter().copied() {
                        let picker = picker.clone();
                        menu = menu.item(PopupMenuItem::new(value.label()).checked(effort == value).on_click(move |_, _, cx| {
                            let _ = picker.update(cx, |this, cx| {
                                if this.selected_agent == Some(agent_id) && this.effort != value {
                                    this.effort = value;
                                    cx.emit(ModelPickerEvent::Changed);
                                    cx.notify();
                                }
                            });
                        }));
                    }
                    menu
                }));
        }

        // 기본값과 다른 설정 + [기본값으로 저장] / [원래대로]
        if overridden {
            model_bar = model_bar
                .child(accent_chip("이 작업만 적용", cx))
                .child(
                    Button::new("mp-save-default")
                        .xsmall()
                        .ghost()
                        .label("기본값으로 저장")
                        .on_click(cx.listener(|this, _, _, cx| this.save_as_default(cx))),
                )
                .child(
                    Button::new("mp-reset-default")
                        .xsmall()
                        .ghost()
                        .label("원래대로")
                        .on_click(cx.listener(|this, _, _, cx| this.reset_to_default(cx))),
                );
        }
        root = root.child(model_bar);

        if let Some(msg) = &self.status_note {
            root = root.child(div().text_xs().text_color(muted).child(msg.clone()));
        }

        // 3. 펼쳐진 모델 탐색기 패널
        if self.open {
            let query = self.filter.read(cx).value().trim().to_lowercase();
            let typed_raw = self.filter.read(cx).value().trim().to_string();
            let all_candidates = self.candidates_for(def);

            let matches_query = |c: &PickerCandidate| {
                query.is_empty()
                    || c.model_id.to_lowercase().contains(&query)
                    || c.label.to_lowercase().contains(&query)
                    || c.provider_group.to_lowercase().contains(&query)
                    || c.summary.to_lowercase().contains(&query)
                    || (query == "로컬" && c.is_local)
                    || (query == "추론" && c.reasoning)
                    || c.tier.is_some_and(|t| t.label().contains(&query))
            };

            let mut panel = v_flex()
                .gap_2()
                .p_3()
                .rounded(cx.theme().radius)
                .bg(cx.theme().background)
                .border_1()
                .border_color(border)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&self.filter)))
                        .children((!typed_raw.is_empty()).then(|| {
                            let custom = typed_raw.clone();
                            let cur_llm = self.llm_id.clone();
                            Button::new("mp-apply-custom")
                                .xsmall()
                                .primary()
                                .label(format!("'{custom}' 직접 적용"))
                                .on_click(cx.listener(move |this, _, window, cx| this.apply_choice(cur_llm.clone(), custom.clone(), None, window, cx)))
                        }))
                        .child(
                            Button::new("mp-default-clear")
                                .xsmall()
                                .ghost()
                                .label("에이전트 기본 모델")
                                .selected(self.model.is_empty() && self.llm_id.is_empty())
                                .on_click(cx.listener(|this, _, window, cx| this.apply_choice(String::new(), String::new(), None, window, cx))),
                        ),
                );

            let mut list_box = v_flex().gap_1();

            // 즐겨찾기 그룹
            let fav_rows: Vec<&PickerCandidate> = all_candidates
                .iter()
                .filter(|c| self.settings.is_favorite(agent_id, &c.llm_id, &c.model_id) && matches_query(c))
                .collect();
            if !fav_rows.is_empty() {
                list_box = list_box.child(div().pt_1().px_1().text_xs().font_semibold().text_color(muted).child("★ 즐겨찾기 모델"));
                for (ix, c) in fav_rows.into_iter().enumerate() {
                    list_box = list_box.child(self.candidate_row(ix, "mp-fav", c, agent_id, cx));
                }
            }

            // 공급자별 그룹핑
            let mut groups: Vec<(String, Option<String>, Vec<&PickerCandidate>)> = Vec::new();
            for c in all_candidates.iter().filter(|c| matches_query(c)) {
                match groups.iter_mut().find(|(g, _, _)| *g == c.provider_group) {
                    Some((_, _, vec)) => vec.push(c),
                    None => groups.push((c.provider_group.clone(), (!c.llm_id.is_empty()).then(|| c.llm_id.clone()), vec![c])),
                }
            }

            let mut row_counter = 0usize;
            for (g_ix, (group_title, conn_id_opt, items)) in groups.into_iter().enumerate() {
                let mut header = h_flex()
                    .pt_2()
                    .px_1()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().text_xs().font_semibold().text_color(muted).child(group_title));
                if let Some(cid) = conn_id_opt {
                    let loading = self.fetching_conn.as_deref() == Some(cid.as_str());
                    header = header.child(
                        Button::new(("mp-fetch-conn", g_ix))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::RefreshCw).size_3())
                            .label(if loading { "불러오는 중…" } else { "서버 모델 갱신" })
                            .disabled(loading)
                            .on_click(cx.listener(move |this, _, _, cx| this.fetch_provider_models(cid.clone(), cx))),
                    );
                }
                list_box = list_box.child(header);
                for c in items {
                    list_box = list_box.child(self.candidate_row(row_counter, "mp-cand", c, agent_id, cx));
                    row_counter += 1;
                }
            }

            if row_counter == 0 {
                list_box = list_box.child(note("검색어와 일치하는 모델이 없습니다. 상단 [직접 적용] 버튼이나 Enter 로 원하는 모델 이름을 바로 지정할 수 있습니다.", cx));
            }

            panel = panel.child(div().id("mp-scroll").max_h(px(300.)).overflow_y_scroll().child(list_box));
            root = root.child(panel);
        }

        root
    }
}
