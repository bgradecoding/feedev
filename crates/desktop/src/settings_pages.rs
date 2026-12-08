//! 통합 환경설정 편집기(Zed Settings Editor · Antigravity 2.0 Global/Agent Settings 참고).
//!
//! 구성:
//!   - 좌측 카테고리 내비게이션 + 실시간 키워드 검색 필터
//!   - 1. 외관 · 화면 (`appearance`): 테마(시스템/라이트/다크), UI·고정폭 글꼴 크기, 사이드바·스크롤바
//!   - 2. 모델 · 공급자 (`models`): 즐겨찾기 모델(★), 기본 추론 강도, 로컬 서버 자동 탐지, 공급자 연결·키체인·추천 모델 카탈로그
//!   - 3. 코드 에이전트 (`agents`): CLI 6종 자동 스캔, 추천 별칭 프리셋, 추론 강도, LLM 라우팅, 시험 실행
//!   - 4. 실행 정책 · 보안 (`policy`): 자동 체크포인트, 자동 정합성 검사, 도구 권한 범위, 실행 제한 시간, 독립 리뷰 승인·키체인 보안
//!   - 5. 작업 공간 · 경로 (`workspaces`): 프로젝트별 로컬 폴더 매핑 관리(열기·해제) 및 앱 데이터 경로
//!   - 6. 내 계정 · 단축키 (`account`): 계정 정보·비밀번호 변경 및 전역/검토 단축키 안내

use std::{collections::HashMap, path::PathBuf, time::Duration};

use feedev_core::{
    User,
    llm::{self, Connection, ModelInfo, PRESETS, ReasoningEffort},
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _,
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
    agents::{self, AGENTS, AgentDef, Detected},
    client::Api,
    llm_client::{self, Runtime, RuntimeState},
    local_server::{self, app_dir},
    local_settings::{
        self, AgentSettings, CodeToolPolicy, FavoriteModel, KeySource, LocalSettings, ScrollbarPreference, SecretStore, ThemePreference,
    },
    pages::AccountView,
    ui::{self, accent_chip, chip, error_banner, field, info_banner, list_row, note, shortcut_badge},
};

fn value(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_string()
}
fn set(input: &Entity<InputState>, text: impl Into<String>, window: &mut Window, cx: &mut App) {
    let text: String = text.into();
    input.update(cx, |state, cx| state.set_value(text, window, cx));
}
fn form_box(cx: &App) -> Div {
    v_flex().max_w(px(760.)).gap_3().p_4().border_1().border_color(cx.theme().border).rounded(cx.theme().radius)
}
fn section_card(title: &str, subtitle: &str, cx: &App) -> Div {
    v_flex()
        .max_w(px(860.))
        .gap_3()
        .p_4()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius)
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_base().font_semibold().child(title.to_string()))
                .children((!subtitle.is_empty()).then(|| div().text_xs().text_color(cx.theme().muted_foreground).child(subtitle.to_string()))),
        )
}
fn setting_row(title: &str, desc: &str, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_4()
        .items_center()
        .justify_between()
        .py_2()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(title.to_string()))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(desc.to_string())),
        )
        .child(div().flex_shrink_0().child(control))
}
fn new_id() -> String {
    let mut bytes = [0u8; 6];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn lines_box(text: &str, cx: &App) -> Div {
    let lines: Vec<&str> = text.lines().collect();
    let shown = &lines[lines.len().saturating_sub(40)..];
    v_flex().p_2().rounded(px(4.)).bg(cx.theme().accent).children(shown.iter().map(|line| div().min_h(px(8.)).text_xs().child(line.to_string())))
}

// 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
#[allow(dead_code)]
fn reveal_folder(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}

// 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Appearance,
    Models,
    Agents,
    Policy,
    Workspaces,
    Account,
}

#[allow(dead_code)]
impl SettingsTab {
    pub const ALL: &[Self] = &[
        Self::Appearance,
        Self::Models,
        Self::Agents,
        Self::Policy,
        Self::Workspaces,
        Self::Account,
    ];

    pub fn from_route(id: &str) -> Self {
        match id {
            "settings-appearance" => Self::Appearance,
            "local-llm" | "settings-models" => Self::Models,
            "local-agents" | "settings-agents" => Self::Agents,
            "settings-policy" => Self::Policy,
            "settings-workspaces" => Self::Workspaces,
            "account" | "settings-account" => Self::Account,
            _ => Self::Models,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "외관 · 화면",
            Self::Models => "모델 · 공급자",
            Self::Agents => "코드 에이전트",
            Self::Policy => "실행 정책 · 보안",
            Self::Workspaces => "작업 공간 · 경로",
            Self::Account => "내 계정 · 단축키",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Appearance => IconName::Palette,
            Self::Models => IconName::Bot,
            Self::Agents => IconName::SquareTerminal,
            Self::Policy => IconName::Inspector,
            Self::Workspaces => IconName::FolderOpen,
            Self::Account => IconName::CircleUser,
        }
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::Appearance => "외관 화면 테마 다크 라이트 시스템 글꼴 폰트 크기 사이드바 스크롤바 appearance theme dark light font",
            Self::Models => "모델 공급자 llm api 키체인 클로드 오픈ai 제미나이 올라마 로컬 즐겨찾기 추론 강도 anthropic openai gemini ollama lmstudio openrouter",
            Self::Agents => "코드 에이전트 cli claude codex opencode gemini cline aider 라우팅 시험 실행 별칭",
            Self::Policy => "실행 정책 보안 체크포인트 자동 검사 샌드박스 권한 bash 시간 제한 타임아웃 독립 리뷰 승인 키체인",
            Self::Workspaces => "작업 공간 로컬 경로 폴더 데이터 서버 주소 저장소 해제 열기 connections.json",
            Self::Account => "내 계정 비밀번호 이메일 서버 단축키 키바인딩 커맨드 팔레트 password shortcut",
        }
    }

    fn matches(self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty() || self.label().to_lowercase().contains(&q) || self.keywords().contains(&q)
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum SettingsChanged {
    AppearanceUpdated,
    ModelsOrPolicyUpdated,
}

/// Zed 스타일 통합 환경설정 뷰 (좌측 카테고리 레일 + 검색 + 우측 세부 설정)
// 통합 환경설정(`UnifiedSettingsView`)에서 쓴다. 그 화면은 아직 앱 틀(app.rs)에 잇지 않았다
#[allow(dead_code)]
pub struct UnifiedSettingsView {
    tab: SettingsTab,
    search: Entity<InputState>,
    settings: LocalSettings,
    llm_view: Entity<LlmSettingsView>,
    agent_view: Entity<AgentSettingsView>,
    account_view: Entity<AccountView>,
    server_url: String,
    notice: Option<String>,
    error: Option<String>,
}

impl EventEmitter<SettingsChanged> for UnifiedSettingsView {}

#[allow(dead_code)]
impl UnifiedSettingsView {
    pub fn new(initial_tab: SettingsTab, api: Api, user: User, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("설정 검색 (예: 다크, 키체인, 타임아웃, Ollama)…"));
        let server_url = api.server.to_string();
        let llm_view = cx.new(|cx| LlmSettingsView::new(window, cx));
        let agent_view = cx.new(|cx| AgentSettingsView::new(window, cx));
        // 처음 비밀번호를 바꾸게 하는 안내는 앱 틀의 [내 계정]이 맡는다(로그인 직후 그 화면으로 보낸다)
        let account_view = cx.new(|cx| AccountView::new(api, user, false, window, cx));
        Self {
            tab: initial_tab,
            search,
            settings: local_settings::load(),
            llm_view,
            agent_view,
            account_view,
            server_url,
            notice: None,
            error: None,
        }
    }

    pub fn select_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.settings = local_settings::load();
        self.notice = None;
        self.error = None;
        if tab == SettingsTab::Agents {
            self.agent_view.update(cx, |v, cx| v.reload_from_disk(cx));
        } else if tab == SettingsTab::Models {
            self.llm_view.update(cx, |v, cx| v.reload_from_disk(cx));
        }
        cx.notify();
    }

    fn save_settings(&mut self, appearance_changed: bool, window: &mut Window, cx: &mut Context<Self>) {
        match local_settings::save(&self.settings) {
            Ok(()) => {
                self.error = None;
                if appearance_changed {
                    local_settings::apply_appearance(&self.settings, Some(window.appearance()), cx);
                    cx.emit(SettingsChanged::AppearanceUpdated);
                } else {
                    cx.emit(SettingsChanged::ModelsOrPolicyUpdated);
                }
            }
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn appearance_pane(&self, cx: &mut Context<Self>) -> Div {
        let ui_cfg = &self.settings.ui;

        let themes = h_flex().gap_1().children(ThemePreference::ALL.iter().copied().map(| mode | {
            Button::new(("pref-theme", mode as usize))
                .small()
                .label(mode.label())
                .selected(ui_cfg.theme == mode)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.ui.theme = mode;
                    this.save_settings(true, window, cx);
                }))
        }));

        let font_sizes = h_flex().gap_1().children([0u32, 14, 15, 16, 17, 18].into_iter().map(|sz| {
            let label = if sz == 0 { "기본(16px)".to_string() } else { format!("{sz}px") };
            Button::new(("pref-font", sz as usize))
                .xsmall()
                .label(label)
                .selected(ui_cfg.font_size == sz)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.ui.font_size = sz;
                    this.save_settings(true, window, cx);
                }))
        }));

        let mono_sizes = h_flex().gap_1().children([0u32, 12, 13, 14, 15].into_iter().map(|sz| {
            let label = if sz == 0 { "기본(13px)".to_string() } else { format!("{sz}px") };
            Button::new(("pref-mono", sz as usize))
                .xsmall()
                .label(label)
                .selected(ui_cfg.mono_font_size == sz)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.ui.mono_font_size = sz;
                    this.save_settings(true, window, cx);
                }))
        }));

        let scrollbars = h_flex().gap_1().children(ScrollbarPreference::ALL.iter().copied().enumerate().map(|(ix, sb)| {
            Button::new(("pref-sb", ix))
                .xsmall()
                .label(sb.label())
                .selected(ui_cfg.scrollbar == sb)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.ui.scrollbar = sb;
                    this.save_settings(true, window, cx);
                }))
        }));

        let sidebar_switch = Switch::new("pref-sidebar-collapsed")
            .checked(ui_cfg.sidebar_collapsed)
            .on_change(cx.listener(|this, v: &bool, window, cx| {
                this.settings.ui.sidebar_collapsed = *v;
                this.save_settings(true, window, cx);
            }));

        v_flex()
            .gap_4()
            .child(div().text_xl().font_semibold().child("외관 · 화면"))
            .child(note("테마와 글꼴 크기, 내비게이션 레이아웃을 이 컴퓨터 환경에 맞춰 즉시 적용합니다.", cx))
            .child(
                section_card("테마 · 타이포그래피", "다크·라이트 모드와 화면·로그 글꼴 크기를 조정합니다.", cx)
                    .child(setting_row("색상 테마 모드", "운영체제 외관을 따르거나 라이트/다크 모드로 고정합니다.", themes, cx))
                    .child(setting_row("기본 UI 글꼴 크기", "메뉴, 문서 요약, 설정 항목의 기본 글자 크기입니다.", font_sizes, cx))
                    .child(setting_row("고정폭(코드·로그) 글꼴 크기", "에이전트 실행 로그, 명령줄 미리보기, Diff 의 글자 크기입니다.", mono_sizes, cx)),
            )
            .child(
                section_card("레이아웃 · 스크롤", "작업 공간 확보를 위한 사이드바 축소와 스크롤바 표시 정책입니다.", cx)
                    .child(setting_row("좌측 사이드바 아이콘 레일 축소", "사이드바를 48px 아이콘 막대로 접어 검토·작업 영역을 넓힙니다 (단축키 ⌘B).", sidebar_switch, cx))
                    .child(setting_row("스크롤바 표시 방식", "긴 목록과 로그 창에서 스크롤바가 나타나는 시점을 정합니다.", scrollbars, cx)),
            )
    }

    fn policy_pane(&self, cx: &mut Context<Self>) -> Div {
        let pol = &self.settings.policy;
        let store = SecretStore::current();

        let cp_switch = Switch::new("pol-checkpoint").checked(pol.auto_checkpoint).on_change(cx.listener(|this, v: &bool, window, cx| {
            this.settings.policy.auto_checkpoint = *v;
            this.save_settings(false, window, cx);
        }));
        let check_switch = Switch::new("pol-autocheck").checked(pol.auto_check_after_work).on_change(cx.listener(|this, v: &bool, window, cx| {
            this.settings.policy.auto_check_after_work = *v;
            this.save_settings(false, window, cx);
        }));

        let code_policies = v_flex().gap_1().items_end().children(CodeToolPolicy::ALL.iter().copied().enumerate().map(|(ix, cp)| {
            Button::new(("pol-codetool", ix))
                .xsmall()
                .label(cp.label())
                .selected(pol.code_tool_policy == cp)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.policy.code_tool_policy = cp;
                    this.save_settings(false, window, cx);
                }))
        }));

        let timeouts = h_flex().gap_1().children([15u32, 30, 40, 60, 90].into_iter().map(|mins| {
            let label = if mins == 40 { "40분(기본)".to_string() } else { format!("{mins}분") };
            Button::new(("pol-timeout", mins as usize))
                .xsmall()
                .label(label)
                .selected(pol.effective_timeout_mins() == u64::from(mins))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.policy.agent_timeout_mins = mins;
                    this.save_settings(false, window, cx);
                }))
        }));

        let cross_switch = Switch::new("pol-cross-family")
            .checked(pol.prefer_cross_family_reviewer)
            .on_change(cx.listener(|this, v: &bool, window, cx| {
                this.settings.policy.prefer_cross_family_reviewer = *v;
                this.save_settings(false, window, cx);
            }));

        let strict_rev_switch = Switch::new("pol-strict-local-rev")
            .checked(pol.strict_local_review_approval)
            .on_change(cx.listener(|this, v: &bool, window, cx| {
                this.settings.policy.strict_local_review_approval = *v;
                this.save_settings(false, window, cx);
            }));

        v_flex()
            .gap_4()
            .child(div().text_xl().font_semibold().child("실행 정책 · 보안"))
            .child(note("Antigravity 에이전트 보안 정책을 참고해 체크포인트 보호, 에이전트 도구 권한 범위, 교차 모델 리뷰 관문을 제어합니다.", cx))
            .child(
                section_card("에이전트 안전장치 · 자동 검증", "코드 에이전트가 파일을 수정하기 전후에 작동하는 안전망입니다.", cx)
                    .child(setting_row("실행 전 자동 체크포인트 생성", "에이전트 실행 직전 design/ 원본을 .feedev/checkpoint/ 에 스냅샷해 언제든 한 번에 롤백할 수 있게 합니다.", cp_switch, cx))
                    .child(setting_row("작업 종료 후 자동 정합성 검사", "에이전트가 멈추거나 완료되면 즉시 정적 설계 검사(design check)를 돌려 누락·규칙 위반을 확인합니다.", check_switch, cx))
                    .child(setting_row("에이전트 1회 최대 실행 시간", "지정한 시간을 넘겨 응답이 멈춘 에이전트 프로세스 그룹을 자동 종료합니다.", timeouts, cx)),
            )
            .child(
                section_card("도구 권한 · 샌드박스 범위", "설계 작업(design/)은 항상 쉘·네트워크 도구가 차단되며, 코드 구현(develop) 단계의 쉘 허용 여부를 선택합니다.", cx)
                    .child(setting_row("코드 구현(develop) 도구 허용 정책", "'엄격 제한'을 고르면 에이전트의 직접 Bash 실행을 막고 앱의 검증 실행기로만 테스트를 돌립니다.", code_policies, cx))
                    .child(setting_row("설계 작업(work) 고정 보호", "versions/ 및 data/ 수정 금지, Bash·WebFetch·서브에이전트 호출 차단", chip("항상 적용됨", cx), cx)),
            )
            .child(
                section_card("교차 모델 독립 리뷰 · 자격 증명 보안", "외부 모델 전송 전 민감정보 차단과 API 키 보관 정책입니다.", cx)
                    .child(setting_row("교차 공급자 계열 리뷰어 자동 우선 선택", "Claude 로 작성했으면 OpenAI·Gemini·로컬 모델을 먼저 골라 자기 합리화 편향을 줄입니다.", cross_switch, cx))
                    .child(setting_row("로컬 리뷰 시에도 승인 문구 입력 요구", "외부 클라우드뿐 아니라 로컬 Ollama/CLI 독립 리뷰 실행 전에도 담당자 승인 문구를 남깁니다.", strict_rev_switch, cx))
                    .child(setting_row("전송 판정(P0 비밀키·개인정보 차단)", "독립 리뷰 전 비밀키·전화번호·주민번호 패턴 검출 시 전송을 강제 차단하고 SHA-256 지문을 기록합니다.", accent_chip("강제 활성화", cx), cx))
                    .child(setting_row("API 키 자격 증명 보관소", "평문 설정 파일(connections.json)에는 API 키를 절대 기록하지 않습니다.", chip(store.describe(), cx), cx)),
            )
    }

    fn workspaces_pane(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let data_dir = app_dir();
        let data_dir_open = data_dir.clone();

        let mut entries: Vec<(&'static str, String, String)> = Vec::new();
        for (k, v) in &self.settings.workspaces {
            entries.push(("설계 작업 공간", k.clone(), v.clone()));
        }
        for (k, v) in &self.settings.code_workspaces {
            entries.push(("개발 코드 저장소", k.clone(), v.clone()));
        }
        for (k, v) in &self.settings.as_is_workspaces {
            entries.push(("AS-IS 분석 폴더", k.clone(), v.clone()));
        }

        let mut mapping_card = section_card(
            "프로젝트별 연결된 로컬 폴더",
            "이 컴퓨터에서 에이전트 실행·정적 역공학·코드 검증에 쓰는 프로젝트별 폴더 매핑입니다.",
            cx,
        );
        if entries.is_empty() {
            mapping_card = mapping_card.child(note("아직 연결된 로컬 작업 폴더가 없습니다. 프로젝트의 [설계 작업], [분석 · 설계], [구현 · 추적]에서 폴더를 고르면 여기에 표시됩니다.", cx));
        } else {
            for (ix, (kind, key, path_str)) in entries.into_iter().enumerate() {
                let p = PathBuf::from(&path_str);
                let exists = p.is_dir();
                let p_open = p.clone();
                let key_rm = key.clone();
                let pretty_key = key.replace('|', "  ▸  ");
                mapping_card = mapping_card.child(
                    list_row(cx)
                        .child(chip(kind, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().font_semibold().truncate().child(pretty_key))
                                .child(div().text_xs().text_color(muted).truncate().child(path_str)),
                        )
                        .child(chip(if exists { "폴더 확인됨" } else { "경로 없음" }, cx))
                        .children(exists.then(|| {
                            Button::new(("ws-reveal", ix))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::FolderOpen).size_3p5())
                                .label("열기")
                                .on_click(move |_, _, _| reveal_folder(&p_open))
                        }))
                        .child(
                            Button::new(("ws-unlink", ix))
                                .xsmall()
                                .ghost()
                                .label("해제")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    match kind {
                                        "설계 작업 공간" => {
                                            this.settings.workspaces.remove(&key_rm);
                                        }
                                        "개발 코드 저장소" => {
                                            this.settings.code_workspaces.remove(&key_rm);
                                        }
                                        _ => {
                                            this.settings.as_is_workspaces.remove(&key_rm);
                                        }
                                    }
                                    this.save_settings(false, window, cx);
                                })),
                        ),
                );
            }
        }

        v_flex()
            .gap_4()
            .child(div().text_xl().font_semibold().child("작업 공간 · 경로"))
            .child(mapping_card)
            .child(
                section_card("앱 데이터 · 로컬 서버 경로", "FEEDEV 데스크톱이 이 컴퓨터에서 사용하는 보관 폴더와 기본 서버 주소입니다.", cx)
                    .child(setting_row(
                        "앱 데이터 폴더",
                        &data_dir.display().to_string(),
                        Button::new("open-app-dir")
                            .xsmall()
                            .icon(Icon::new(IconName::FolderOpen).size_3p5())
                            .label("폴더 열기")
                            .on_click(move |_, _, _| reveal_folder(&data_dir_open)),
                        cx,
                    ))
                    .child(setting_row("로컬 설정 파일", &data_dir.join("connections.json").display().to_string(), chip("권한 0600 보호", cx), cx))
                    .child(setting_row("현재 연결된 서버", &self.server_url, chip(if self.server_url == local_server::url() { "내장 로컬 서버" } else { "원격 서버" }, cx), cx)),
            )
    }

    fn account_and_shortcuts_pane(&self, cx: &mut Context<Self>) -> Div {
        let shortcuts: &[(&str, &str, &str)] = &[
            ("전역 탐색", "커맨드 팔레트 열기 (메뉴·프로젝트·모델·테마 빠른 실행)", "⌘K"),
            ("전역 탐색", "통합 환경설정 열기", "⌘,"),
            ("전역 탐색", "좌측 사이드바 아이콘 레일 접기 / 펼치기", "⌘B"),
            ("AI 모델", "즐겨찾기(★) 모델 순서대로 빠른 전환", "⌥M"),
            ("설계 검토", "화면 시연 모드 전환", "1"),
            ("설계 검토", "코멘트 작성·핀 선택 모드 전환", "2"),
            ("설계 검토", "백엔드 API X-Ray · 실호출 모드 전환", "3 / B"),
            ("설계 검토", "좌측(버전·화면·문서) / 우측(코멘트·흐름) 패널 여닫기", "[ / ]"),
            ("설계 검토", "선택한 코멘트 대상 취소", "Esc"),
        ];

        let mut sc_card = section_card("키보드 단축키", "Zed IDE 스타일의 키보드 중심 빠른 화면·모델 전환 단축키입니다.", cx);
        for (cat, desc, key) in shortcuts {
            sc_card = sc_card.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .py_1p5()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(chip(*cat, cx))
                    .child(div().flex_1().text_sm().child((*desc).to_string()))
                    .child(shortcut_badge(*key, cx)),
            );
        }

        v_flex()
            .gap_4()
            .child(self.account_view.clone())
            .child(div().px_6().pb_6().child(sc_card))
    }
}

impl Render for UnifiedSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let query = self.search.read(cx).value().trim().to_string();

        let nav_items = SettingsTab::ALL.iter().copied().enumerate().map(|(ix, tab)| {
            let active = self.tab == tab;
            let hit = !query.is_empty() && tab.matches(&query);
            h_flex()
                .id(("settings-cat", ix))
                .gap_2()
                .items_center()
                .px_3()
                .py_2()
                .rounded(px(6.))
                .cursor_pointer()
                .when(active, |d| d.bg(accent).font_semibold())
                .hover(|s| s.bg(accent))
                .on_click(cx.listener(move |this, _, _, cx| this.select_tab(tab, cx)))
                .child(Icon::new(tab.icon()).size_4())
                .child(div().flex_1().text_sm().child(tab.label()))
                .children(hit.then(|| accent_chip("일치", cx)))
        });

        let matching_tabs: Vec<SettingsTab> = if query.is_empty() {
            Vec::new()
        } else {
            SettingsTab::ALL.iter().copied().filter(|t| t.matches(&query) && *t != self.tab).collect()
        };

        let left_rail = v_flex()
            .w(px(236.))
            .h_full()
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .border_r_1()
            .border_color(border)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .child(div().text_base().font_semibold().child("환경설정"))
                    .child(shortcut_badge("⌘,", cx)),
            )
            .child(Input::new(&self.search))
            .child(v_flex().gap_1().pt_1().children(nav_items))
            .child(div().flex_1())
            .child(
                v_flex()
                    .gap_1()
                    .p_2p5()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().secondary)
                    .child(div().text_xs().font_semibold().child("현재 기본 AI 구성"))
                    .child(div().text_xs().text_color(muted).truncate().child(self.settings.active_ai_summary())),
            );

        let body: AnyElement = match self.tab {
            SettingsTab::Models => self.llm_view.clone().into_any_element(),
            SettingsTab::Agents => self.agent_view.clone().into_any_element(),
            SettingsTab::Account => div().id("settings-account-scroll").size_full().overflow_y_scroll().child(self.account_and_shortcuts_pane(cx)).into_any_element(),
            SettingsTab::Appearance => div().id("settings-app-scroll").size_full().overflow_y_scroll().p_6().child(self.appearance_pane(cx)).into_any_element(),
            SettingsTab::Policy => div().id("settings-pol-scroll").size_full().overflow_y_scroll().p_6().child(self.policy_pane(cx)).into_any_element(),
            SettingsTab::Workspaces => div().id("settings-ws-scroll").size_full().overflow_y_scroll().p_6().child(self.workspaces_pane(cx)).into_any_element(),
        };

        let mut right_col = v_flex().flex_1().min_w_0().h_full();
        if let Some(err) = &self.error {
            right_col = right_col.child(div().px_6().pt_4().child(error_banner(err, cx)));
        }
        if let Some(msg) = &self.notice {
            right_col = right_col.child(div().px_6().pt_4().child(info_banner(msg.clone(), cx)));
        }
        if !matching_tabs.is_empty() {
            let mut jump = h_flex().gap_1p5().items_center().flex_wrap().px_6().pt_3().child(div().text_xs().text_color(muted).child(format!("'{query}' 관련 다른 카테고리:")));
            for (ix, t) in matching_tabs.into_iter().enumerate() {
                jump = jump.child(
                    Button::new(("settings-jump", ix))
                        .xsmall()
                        .label(t.label())
                        .on_click(cx.listener(move |this, _, _, cx| this.select_tab(t, cx))),
                );
            }
            right_col = right_col.child(jump);
        }

        h_flex().size_full().items_start().child(left_rail).child(right_col.child(div().flex_1().min_h_0().child(body)))
    }
}

// ---- 체크 결과 표시 ----------------------------------------------------------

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

// ---- 모델 · 공급자 연결 설정 --------------------------------------------------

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
            model: input("추천 모델 칩을 누르거나 [모델 불러오기] 또는 직접 입력", window, cx),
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

    /// 설정 파일을 다시 읽는다(통합 환경설정에서 탭을 옮길 때)
    #[allow(dead_code)]
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        self.settings = local_settings::load();
        self.refresh(cx);
        cx.notify();
    }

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
                    return;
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
        let suggested_model = if !p.default_model.is_empty() {
            p.default_model
        } else {
            llm::known_models_for(p.id).first().map(|m| m.id).unwrap_or("")
        };
        set(&self.label, "", window, cx);
        set(&self.base_url, p.base_url, window, cx);
        set(&self.key, "", window, cx);
        set(&self.model, suggested_model, window, cx);
        set(&self.context, if p.default_context > 0 { p.default_context.to_string() } else { String::new() }, window, cx);
        set(&self.timeout, "", window, cx);
        cx.notify();
    }

    fn edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conn) = self.settings.connection(&id).cloned() else { return };
        self.form_open = true;
        self.preset = PRESETS.iter().position(|p| p.id == conn.preset).unwrap_or(0);
        self.models = self.settings.cached_models.get(&id).cloned();
        self.editing = Some(id);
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
        let editing_id = self.editing.clone();
        let key = self.key_job(&conn, cx);
        self.busy = true;
        self.error = None;
        ui::run(cx, move || llm_client::list_models(&conn, &key()?), move |this, res, _| {
            this.busy = false;
            match res {
                Ok(models) => {
                    if let Some(cid) = &editing_id {
                        // 지금 파일의 설정에 더한다(이 화면을 연 뒤 다른 화면이 적은 것을 덮지 않게)
                        if let Ok(saved) = local_settings::update(|s| {
                            s.cached_models.insert(cid.clone(), models.clone());
                        }) {
                            this.settings = saved;
                        }
                    }
                    this.models = Some(models);
                }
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
        let fetched = self.models.clone();
        let saving = conn.clone();
        self.busy = true;
        self.error = None;
        let id = conn.id.clone();
        ui::run_in(
            window,
            cx,
            move || {
                if !typed.is_empty() {
                    SecretStore::current().set(&id, &typed)?;
                }
                // 지금 파일의 설정에 이 연결을 더한다(이 화면을 연 뒤 다른 화면이 적은 것을 덮지 않게)
                local_settings::update(|settings| {
                    if let Some(fetched) = fetched {
                        settings.cached_models.insert(saving.id.clone(), fetched);
                    }
                    match settings.llm.iter_mut().find(|c| c.id == saving.id) {
                        Some(existing) => *existing = saving.clone(),
                        None => settings.llm.push(saving.clone()),
                    }
                    if settings.default_llm.is_empty() {
                        settings.default_llm = saving.id.clone();
                    }
                })
            },
            move |this, res, window, cx| {
                this.busy = false;
                set(&this.key, "", window, cx);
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

    // 이 화면의 저장은 지금 파일의 설정에 바꾼 것만 더한다(`local_settings::update`: 이 화면을 연 뒤 다른 메뉴에서 도는 설계 작업 등이 적은 것을 덮지 않게)
    fn make_default(&mut self, id: String, cx: &mut Context<Self>) {
        // 파일에 그 연결이 있을 때만 기본으로 정한다(없는 연결을 가리키지 않게). 목록은 저장한 설정으로 맞춘다
        let mut found = false;
        match local_settings::update(|s| found = s.set_default_llm(&id)) {
            Ok(saved) => {
                self.settings = saved;
                if !found {
                    self.error = Some("그 연결은 이미 지워져 기본으로 정하지 못했습니다.".into());
                }
            }
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn set_default_effort(&mut self, eff: ReasoningEffort, cx: &mut Context<Self>) {
        match local_settings::update(|s| s.default_effort = eff) {
            Ok(saved) => self.settings = saved,
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn remove_favorite(&mut self, ix: usize, cx: &mut Context<Self>) {
        // 보이던 목록의 그 즐겨찾기를 지금 파일에서 뺀다(그 사이 모델 선택기에서 더한 것은 그대로 둔다)
        let Some(fav) = self.settings.favorite_models.get(ix).cloned() else { return };
        if let Ok(saved) = local_settings::update(|s| {
            if let Some(pos) = s.favorite_models.iter().position(|f| *f == fav) {
                s.favorite_models.remove(pos);
            }
        }) {
            self.settings = saved;
        }
        cx.notify();
    }

    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        self.confirm = None;
        self.error = None;
        ui::run(
            cx,
            // 키를 먼저 지우고, 지운 뒤에만 설정에서 연결을 뺀다(키를 지우지 못하면 설정을 그대로 둔다)
            move || Ok(local_settings::remove_connection(&id)),
            |this, res, cx| match res {
                Ok(Ok(settings)) => {
                    this.settings = settings;
                    this.notice = Some("연결과 그 키를 지웠습니다.".into());
                    this.refresh(cx);
                }
                Ok(Err(failed)) => {
                    // 지우지 못했으면 지금 파일의 설정으로 목록을 맞춘다
                    this.settings = local_settings::load();
                    this.notice = None;
                    this.error = Some(failed.message);
                    // 키를 지웠을 때만 키 자리를 다시 읽는다. 키를 지우지 못했으면 바뀐 것이 없다(다시 읽으면 키체인이 접근을 또 묻고, 거부하면 남은 키를 '키 없음'으로 보인다)
                    if failed.key_removed {
                        this.refresh(cx);
                    }
                }
                Err(err) => this.error = Some(err),
            },
        );
    }

    fn defaults_and_favorites_box(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let efforts = h_flex().gap_1().children(ReasoningEffort::ALL.iter().copied().enumerate().map(|(ix, eff)| {
            Button::new(("global-effort", ix))
                .xsmall()
                .label(eff.label())
                .selected(self.settings.default_effort == eff)
                .on_click(cx.listener(move |this, _, _, cx| this.set_default_effort(eff, cx)))
        }));

        let mut fav_section = v_flex().gap_1p5().pt_2().border_t_1().border_color(cx.theme().border).child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().text_sm().font_medium().child(format!("즐겨찾기 모델 ({}개)", self.settings.favorite_models.len())))
                .child(shortcut_badge("⌥M 빠른 순환", cx)),
        );
        if self.settings.favorite_models.is_empty() {
            fav_section = fav_section.child(div().text_xs().text_color(muted).child("설계 작업·구현 화면의 모델 선택기나 에이전트 설정에서 ★ 아이콘을 누르면 즐겨찾기에 등록됩니다."));
        } else {
            let mut chips_row = h_flex().gap_1p5().flex_wrap();
            for (ix, fav) in self.settings.favorite_models.iter().enumerate() {
                let prefix = if !fav.agent_id.is_empty() { format!("{} · ", fav.agent_id) } else { String::new() };
                chips_row = chips_row.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .px_2()
                        .py_0p5()
                        .rounded(px(6.))
                        .bg(cx.theme().secondary)
                        .border_1()
                        .border_color(cx.theme().border)
                        .child(Icon::new(IconName::StarFill).size_3())
                        .child(div().text_xs().child(format!("{prefix}{}", fav.model)))
                        .child(
                            Button::new(("rm-fav", ix))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::Close).size_3())
                                .on_click(cx.listener(move |this, _, _, cx| this.remove_favorite(ix, cx))),
                        ),
                );
            }
            fav_section = fav_section.child(chips_row);
        }

        section_card("모델 선택 기본값 · 즐겨찾기", "새 작업 세션을 열 때 적용할 기본 추론 강도와 ★ 즐겨찾기 모델 목록입니다.", cx)
            .child(setting_row("기본 추론(생각하기) 강도", "추론 지원 모델(Claude, Codex o3/GPT-5 등)에서 에이전트가 기본으로 사용할 사고 깊이입니다.", efforts, cx))
            .child(fav_section)
    }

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
                .child(div().w(px(110.)).text_sm().font_semibold().child(rt.label))
                .child(if running { accent_chip(state, cx) } else { chip(state, cx) })
                .child(div().flex_1().min_w_0().text_xs().text_color(cx.theme().muted_foreground).child(hint))
                .children(running.then(|| Button::new(("rt-use", ix)).xsmall().primary().label("이 서버로 연결 만들기").on_click(cx.listener(move |this, _, window, cx| this.open_form(preset, window, cx)))))
        });
        section_card("로컬 모델 런타임 자동 감지", "이 컴퓨터에 떠 있는 Ollama·LM Studio 서버를 찾아 API 키 없이 즉시 연결합니다.", cx)
            .child(ui::row().child(Button::new("rt-rescan").xsmall().ghost().icon(Icon::new(IconName::RefreshCw).size_3p5()).label("다시 찾기").on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))))
            .children(rows)
    }

    fn connection_row(&self, ix: usize, c: &Connection, store: &SecretStore, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let preset = c.preset().map_or("", |p| p.label);
        let key = key_place(self.keys.get(&c.id), store, c.preset().is_some_and(|p| p.needs_key));
        let cached_cnt = self.settings.cached_models.get(&c.id).map(Vec::len).unwrap_or(0);
        let model = if c.model.is_empty() { "모델을 정하지 않음".to_string() } else { c.model.clone() };
        let mut info = v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(div().text_sm().font_semibold().child(c.label.clone()))
                    .child(chip(preset, cx))
                    .children((self.settings.default_llm == c.id).then(|| accent_chip("기본", cx)))
                    .child(chip(if c.is_local() { "로컬·내부망" } else { "외부 클라우드" }, cx))
                    .child(chip(key, cx))
                    .children((cached_cnt > 0).then(|| chip(format!("모델 캐시 {cached_cnt}개"), cx))),
            )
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
        let muted = cx.theme().muted_foreground;

        let cloud_presets = h_flex().gap_1().flex_wrap().children(PRESETS.iter().enumerate().filter(|(_, pr)| !pr.local).map(|(ix, preset)| {
            Button::new(("preset-cloud", ix)).xsmall().label(preset.label).selected(ix == self.preset).disabled(self.editing.is_some() && ix != self.preset).on_click(cx.listener(move |this, _, window, cx| this.open_form(ix, window, cx)))
        }));
        let local_presets = h_flex().gap_1().flex_wrap().children(PRESETS.iter().enumerate().filter(|(_, pr)| pr.local).map(|(ix, preset)| {
            Button::new(("preset-local", ix)).xsmall().label(preset.label).selected(ix == self.preset).disabled(self.editing.is_some() && ix != self.preset).on_click(cx.listener(move |this, _, window, cx| this.open_form(ix, window, cx)))
        }));

        let key_label = match (self.editing.is_some(), p.needs_key) {
            (true, _) => "API 키(바꿀 때만 적습니다)",
            (false, true) => "API 키",
            (false, false) => "API 키(필요한 서버일 때만)",
        };
        let mut form = form_box(cx)
            .child(div().font_semibold().child(if self.editing.is_some() { "연결 고치기" } else { "새 공급자 연결" }))
            .child(field("클라우드 공급자", cloud_presets, cx))
            .child(field("로컬 · 사내 게이트웨이", local_presets, cx))
            .child(note(p.note, cx))
            .child(field("표시 이름", Input::new(&self.label), cx))
            .child(field("API 주소", Input::new(&self.base_url), cx))
            .child(field(key_label, Input::new(&self.key), cx))
            .child(field("기본 모델 ID", Input::new(&self.model), cx));

        // 공급자별 추천 카탈로그 빠른 선택 (모델 불러오기 전에도 즉시 표시)
        let curated = llm::known_models_for(p.id);
        if !curated.is_empty() {
            let cur_model = value(&self.model, cx);
            let chips = h_flex().gap_1p5().flex_wrap().children(curated.into_iter().enumerate().map(|(ix, km)| {
                let mid = km.id.to_string();
                let ctx_badge = llm::format_context(km.context);
                let label = format!("{} · {} · {ctx_badge}", km.label, km.tier.label());
                Button::new(("curated-km", ix))
                    .xsmall()
                    .label(label)
                    .selected(cur_model == km.id)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        set(&this.model, mid.clone(), window, cx);
                        cx.notify();
                    }))
            }));
            form = form.child(field("추천 모델 빠른 선택", chips, cx));
        }

        // 서버에서 불러온 모델 탐색기
        if let Some(models) = &self.models {
            let filter = value(&self.model, cx).to_lowercase();
            let exact = models.iter().any(|m| m.id.to_lowercase() == filter);
            let shown: Vec<&ModelInfo> = models.iter().filter(|m| filter.is_empty() || exact || m.id.to_lowercase().contains(&filter) || m.label.to_lowercase().contains(&filter)).take(50).collect();
            let rows = shown.iter().enumerate().map(|(ix, m)| {
                let id = m.id.clone();
                let detail = [m.label.clone(), m.context.map(llm::format_context).unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                h_flex()
                    .id(("model", ix))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().accent))
                    .child(div().text_sm().font_medium().child(m.id.clone()))
                    .child(div().text_xs().text_color(muted).child(detail))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        set(&this.model, id.clone(), window, cx);
                        cx.notify();
                    }))
            });
            form = form.child(v_flex().gap_1().child(note(format!("서버에서 불러온 모델 {}개 (저장 시 전체 모델 선택기에도 캐시됩니다).", models.len()), cx)).child(div().id("model-list").max_h(px(220.)).overflow_y_scroll().p_1().border_1().border_color(cx.theme().border).rounded(px(4.)).children(rows)));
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
                .child(Button::new("llm-models").icon(Icon::new(IconName::RefreshCw).size_3p5()).label("모델 불러오기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.fetch_models(cx))))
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

/// 연결 줄에 적는 키의 자리. 넣어 둔 키는 실제로 둔 보관소(운영체제의 키 보관소, `FEEDEV_SECRET_STORE=file` 이면 파일)를 머리말과 같은 이름으로 적는다
fn key_place(source: Option<&KeySource>, store: &SecretStore, needs_key: bool) -> String {
    match source {
        Some(KeySource::Stored) => format!("{}에 저장됨", store.describe()),
        Some(KeySource::Env(name)) => format!("환경 변수 {name}"),
        _ if needs_key => "키 없음".to_string(),
        _ => "키 불필요".to_string(),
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
        format!("연결됨({seconds:.1}초{model}{tokens}). 다만 답의 글이 비어 있습니다{}", if reply.truncated { "(길이 한도에 걸림)" } else { "" })
    } else {
        format!("연결됨({seconds:.1}초{model}{tokens}). 답: {answer}")
    }
}

impl Render for LlmSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = SecretStore::current();
        let rows: Vec<Div> = self.settings.llm.iter().enumerate().map(|(ix, c)| self.connection_row(ix, c, &store, cx)).collect();
        let mut page = ui::page("local-llm", crate::app::LOCAL_LLM_LABEL, cx)
            .child(note(format!("이 컴퓨터에서 쓰는 모델 연결과 기본 추론 설정입니다. 서버에 올라가지 않으며, API 키는 {}에 안전하게 보관합니다.", store.describe()), cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| info_banner(n.clone(), cx)))
            .child(self.defaults_and_favorites_box(cx))
            .child(self.runtimes_box(cx));

        let mut conn_card = section_card(
            &format!("저장된 공급자 연결 ({}개)", self.settings.llm.len()),
            "독립 리뷰와 에이전트 라우팅(Claude Code·Codex 로컬/게이트웨이 실행)에 함께 쓰입니다.",
            cx,
        )
        .child(
            ui::row().children((!self.form_open).then(|| {
                Button::new("llm-new")
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Plus).size_3p5())
                    .label("새 공급자 연결")
                    .on_click(cx.listener(|this, _, window, cx| this.open_form(0, window, cx)))
            })),
        );
        if self.settings.llm.is_empty() && !self.form_open {
            conn_card = conn_card.child(note("아직 저장된 연결이 없습니다. 위 로컬 모델 서버에서 바로 만들거나 [새 공급자 연결]을 누르십시오.", cx));
        } else {
            conn_card = conn_card.children(rows);
        }
        page = page.child(conn_card);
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
    scans: u64,
    /// 설정을 펼친 에이전트
    open: Option<&'static str>,
    path: Entity<InputState>,
    model: Entity<InputState>,
    extra: Entity<InputState>,
    /// 펼친 에이전트를 돌릴 연결(비어 있으면 에이전트 자신의 로그인)
    llm: String,
    effort: ReasoningEffort,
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
            model: input("비우면 에이전트의 기본 모델 (아래 추천 별칭 클릭 가능)", window, cx),
            extra: input("덧붙일 명령 인자(선택)", window, cx),
            llm: String::new(),
            effort: ReasoningEffort::Default,
            trials: HashMap::new(),
            error: None,
            notice: None,
        };
        this.scan(cx);
        this
    }

    /// 설정 파일을 다시 읽는다(통합 환경설정에서 탭을 옮길 때)
    #[allow(dead_code)]
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        self.settings = local_settings::load();
        self.scan(cx);
        cx.notify();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        let (dirs, settings) = (self.dirs.clone(), self.settings.clone());
        self.scanning = true;
        self.scans += 1;
        let this_scan = self.scans;
        ui::run(cx, move || Ok(AGENTS.iter().map(|def| (def.id, agents::detect(def, &settings.agent(def.id), &dirs))).collect::<HashMap<_, _>>()), move |this, res: Result<_, String>, cx| {
            let _ = &cx;
            if this_scan != this.scans {
                return;
            }
            this.scanning = false;
            if let Ok(found) = res {
                this.found = found;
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
        self.llm = if self.settings.connection(&saved.llm).is_some() { saved.llm } else { String::new() };
        self.effort = saved.effort;
        set(&self.path, saved.path, window, cx);
        set(&self.model, saved.model, window, cx);
        set(&self.extra, saved.extra_args, window, cx);
        cx.notify();
    }

    fn form_settings(&self, cx: &App) -> AgentSettings {
        AgentSettings {
            path: value(&self.path, cx),
            model: value(&self.model, cx),
            extra_args: value(&self.extra, cx),
            llm: self.llm.clone(),
            effort: self.effort,
        }
    }

    // 이 화면의 저장은 지금 파일의 설정에 바꾼 것만 더한다(`local_settings::update`: 이 화면을 연 뒤 다른 메뉴에서 도는 설계 작업 등이 적은 것을 덮지 않게)
    fn toggle_star_for(&mut self, agent_id: &'static str, model: String, cx: &mut Context<Self>) {
        let fav = FavoriteModel {
            agent_id: agent_id.to_string(),
            llm_id: self.llm.clone(),
            model: model.clone(),
            effort: self.effort,
        };
        let mut added = false;
        if let Ok(saved) = local_settings::update(|s| added = s.toggle_favorite(fav)) {
            self.settings = saved;
            self.notice = Some(if added {
                format!("'{model}' 을(를) 즐겨찾기(★)에 추가했습니다.")
            } else {
                format!("'{model}' 을(를) 즐겨찾기에서 뺐습니다.")
            });
        }
        cx.notify();
    }

    fn save(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        let wanted = self.form_settings(cx);
        if let Err(err) = agents::split_args(&wanted.extra_args) {
            self.error = Some(err);
            return cx.notify();
        }
        match local_settings::update(|s| {
            s.agents.insert(def.id.to_string(), wanted);
        }) {
            Ok(saved) => {
                self.settings = saved;
                self.error = None;
                self.notice = Some(format!("{} 기본 설정을 저장했습니다.", def.label));
                self.scan(cx);
            }
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn make_default(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
        match local_settings::update(|s| s.default_agent = def.id.to_string()) {
            Ok(saved) => self.settings = saved,
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn trial(&mut self, def: &'static AgentDef, cx: &mut Context<Self>) {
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
                (None, true) => format!("설치되어 있지 않습니다. 설치 명령: {}", def.install),
            },
        };
        let saved = self.settings.agent(def.id);
        let routed = self.settings.connection(&saved.llm).map(|c| format!("연결: {}", c.label));
        let model_chip = (!saved.model.trim().is_empty()).then(|| format!("모델: {}", saved.model.trim()));
        let effort_chip = (saved.effort != ReasoningEffort::Default).then(|| format!("추론: {}", saved.effort.label()));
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
                    .child(if installed { accent_chip("설치됨", cx) } else { chip("없음", cx) })
                    .children((self.settings.default_agent == def.id).then(|| accent_chip("기본", cx)))
                    .children(model_chip.map(|m| chip(m, cx)))
                    .children(effort_chip.map(|e| chip(e, cx)))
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
            actions = actions.child(Button::new(("a-open", ix)).xsmall().ghost().label(if self.open == Some(def.id) { "접기" } else { "자리 지정" }).on_click(cx.listener(move |this, _, window, cx| this.toggle(def, window, cx))));
        }
        actions = actions.child(Button::new(("a-docs", ix)).xsmall().ghost().label("문서").on_click(move |_, _, cx| cx.open_url(url)));
        list_row(cx).items_start().child(info).child(actions)
    }

    fn agent_form(&self, def: &'static AgentDef, cx: &mut Context<Self>) -> Div {
        let usable: Vec<&Connection> = self.settings.llm.iter().filter(|c| agents::can_route(def, c)).collect();
        let mut form = v_flex()
            .mt_2()
            .gap_3()
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(note(def.note, cx))
            .child(field("실행 파일의 자리", Input::new(&self.path), cx));

        if !def.model_flag.is_empty() {
            let cur_model = value(&self.model, cx);
            let is_fav = !cur_model.is_empty() && self.settings.is_favorite(def.id, &self.llm, &cur_model);
            let cur_for_star = cur_model.clone();
            let aid = def.id;
            form = form.child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(div().flex_1().child(field("기본 모델", Input::new(&self.model), cx)))
                    .children((!cur_model.is_empty()).then(|| {
                        Button::new("agent-star-model")
                            .small()
                            .ghost()
                            .icon(Icon::new(if is_fav { IconName::StarFill } else { IconName::Star }).size_4())
                            .label(if is_fav { "즐겨찾기됨" } else { "즐겨찾기 추가" })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_star_for(aid, cur_for_star.clone(), cx)))
                    })),
            );
            let presets = agents::presets_for_agent(def.id);
            if !presets.is_empty() {
                let chips = h_flex().gap_1().flex_wrap().children(presets.into_iter().enumerate().map(|(ix, pr)| {
                    let mid = pr.model.to_string();
                    Button::new(("ag-preset", ix))
                        .xsmall()
                        .label(format!("{} ({})", pr.label, pr.tier.label()))
                        .selected(cur_model == pr.model)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            set(&this.model, mid.clone(), window, cx);
                            cx.notify();
                        }))
                }));
                form = form.child(field("추천 모델 빠른 선택", chips, cx));
            }
        }

        if matches!(def.id, "claude" | "codex") {
            let efforts = h_flex().gap_1().children(ReasoningEffort::ALL.iter().copied().enumerate().map(|(ix, eff)| {
                Button::new(("ag-eff", ix))
                    .xsmall()
                    .label(eff.label())
                    .selected(self.effort == eff)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.effort = eff;
                        cx.notify();
                    }))
            }));
            form = form.child(field("기본 추론 강도", efforts, cx));
        }

        form = form.child(field("덧붙일 인자", Input::new(&self.extra), cx));
        if def.routing != agents::Routing::None {
            let mut picker = h_flex().gap_1().flex_wrap().child(Button::new("route-own").small().label("에이전트 자체 로그인").selected(self.llm.is_empty()).on_click(cx.listener(|this, _, _, cx| {
                this.llm.clear();
                cx.notify();
            })));
            for (ix, conn) in usable.iter().enumerate() {
                let id = conn.id.clone();
                let label = if conn.model.is_empty() { conn.label.clone() } else { format!("{} ({})", conn.label, conn.model) };
                picker = picker.child(Button::new(("route", ix)).small().label(label).selected(self.llm == conn.id).on_click(cx.listener(move |this, _, _, cx| {
                    this.llm = id.clone();
                    cx.notify();
                })));
            }
            form = form.child(field("돌릴 LLM 연결 라우팅", picker, cx));
            if usable.is_empty() {
                let what = if def.routing == agents::Routing::CodexOss { "이 컴퓨터의 Ollama 또는 LM Studio" } else { "Anthropic, 호환 서버, 또는 Ollama" };
                form = form.child(note(format!("[{}]에 {what} 연결을 넣어 두면 이 에이전트를 그 연결로 돌릴 수 있습니다.", crate::app::LOCAL_LLM_LABEL), cx));
            }
        }
        form.child(
            h_flex()
                .gap_2()
                .child(Button::new("a-save").primary().small().label("저장").on_click(cx.listener(move |this, _, _, cx| this.save(def, cx))))
                .child(Button::new("a-cancel").ghost().small().label("닫기").on_click(cx.listener(|this, _, _, cx| {
                    this.open = None;
                    cx.notify();
                }))),
        )
    }
}

impl Render for AgentSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<Div> = AGENTS.iter().enumerate().map(|(ix, def)| self.agent_row(ix, def, cx)).collect();
        ui::page("local-agents", crate::app::LOCAL_AGENTS_LABEL, cx)
            .child(note("이 컴퓨터에 설치된 CLI 코드 에이전트를 찾고 기본 모델·추론 강도·라우팅을 정합니다. 작업 중에는 [설계 작업]이나 [구현 · 추적]의 인라인 모델 선택기에서 세션별로 바로 바꿀 수도 있습니다.", cx))
            .children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .children(self.notice.as_ref().map(|n| info_banner(n.clone(), cx)))
            .child(
                section_card("설치된 코드 에이전트 (6종)", "시험 실행은 빈 임시 폴더에서 파일 수정 없이 짧은 연결 질의만 수행합니다.", cx)
                    .child(ui::row().child(Button::new("a-rescan").xsmall().ghost().icon(Icon::new(IconName::RefreshCw).size_3p5()).label(if self.scanning { "찾는 중…" } else { "다시 스캔" }).disabled(self.scanning).on_click(cx.listener(|this, _, _, cx| this.scan(cx)))))
                    .children(rows),
            )
    }
}

// ---- 이 컴퓨터의 AI 준비 상태 -------------------------------------------------
// 개요와 분석 화면에 보인다. 설정 파일과 실행 파일만 본다(키 보관소와 모델에는 아무것도 묻지 않는다)

/// 쓸 수 있는 코드 에이전트 하나
#[derive(Debug, Clone, PartialEq)]
pub struct ReadyAgent {
    pub label: &'static str,
    /// `--version` 의 첫 줄
    pub version: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiReadiness {
    /// 설치되어 돌아가는 코드 에이전트. 기본 에이전트가 앞
    pub agents: Vec<ReadyAgent>,
    /// 기본(없으면 첫) LLM 연결의 이름과, 밖으로 보내는 연결인지
    pub llm: Option<(String, bool)>,
    pub llm_count: usize,
    /// `git --version` 의 첫 줄. 쓸 수 있는 git 이 없으면 비어 있다
    pub git: Option<String>,
    /// 화면 검증(브라우저 검증)에 쓰는 크롬
    pub chrome: Option<PathBuf>,
}

/// 설치되어 돌아가는 코드 에이전트를 찾는다(에이전트마다 `--version` 만 묻는다)
pub fn usable_agents(settings: &LocalSettings, dirs: &[PathBuf]) -> Vec<ReadyAgent> {
    let mut found: Vec<ReadyAgent> = AGENTS
        .iter()
        .filter_map(|def| {
            let detected = agents::detect(def, &settings.agent(def.id), dirs);
            (detected.path.is_some() && detected.problem.is_empty()).then(|| ReadyAgent { label: def.label, version: detected.version, is_default: settings.default_agent == def.id })
        })
        .collect();
    found.sort_by_key(|a| !a.is_default);
    found
}

/// macOS의 /usr/bin/git 은 개발 도구가 없으면 설치 창만 띄우는 자리표시라서, 개발 도구가 있을 때만 쓸 수 있는 것으로 본다
fn git_usable(path: &std::path::Path) -> bool {
    if cfg!(target_os = "macos") && path == std::path::Path::new("/usr/bin/git") {
        return std::path::Path::new("/Library/Developer/CommandLineTools/usr/bin/git").exists() || std::path::Path::new("/Applications/Xcode.app").exists();
    }
    true
}

/// 이 컴퓨터에서 쓸 수 있는 git 실행 파일. macOS의 설치 창 자리표시는 고르지 않는다
pub fn usable_git(dirs: &[PathBuf]) -> Option<PathBuf> {
    agents::find_binary("git", dirs).filter(|path| git_usable(path))
}

fn default_llm(settings: &LocalSettings) -> Option<(String, bool)> {
    settings.connection(&settings.default_llm).or(settings.llm.first()).map(|c| (c.label.clone(), !c.is_local()))
}

pub fn check_ai_readiness() -> AiReadiness {
    let settings = local_settings::load();
    let dirs = agents::search_dirs();
    let git = usable_git(&dirs).and_then(|path| {
        let out = agents::run(&path, &["--version".to_string()], &[], &std::env::temp_dir(), &dirs, Duration::from_secs(10));
        out.ok.then(|| out.output.lines().next().unwrap_or("git").trim().to_string())
    });
    AiReadiness { agents: usable_agents(&settings, &dirs), llm: default_llm(&settings), llm_count: settings.llm.len(), git, chrome: feedev_core::design::browser::find_chrome() }
}

#[cfg(test)]
mod readiness_tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{Connection, LocalSettings, default_llm, usable_agents};

    #[test]
    fn default_llm_prefers_the_chosen_connection() {
        let conn = |id: &str, label: &str, base_url: &str| Connection { id: id.into(), preset: "openai-compatible".into(), label: label.into(), base_url: base_url.into(), model: String::new(), context_window: 0, timeout_secs: 0 };
        let mut settings = LocalSettings::default();
        assert_eq!(default_llm(&settings), None);
        settings.llm = vec![conn("a", "사내 GPU", "http://localhost:11434"), conn("b", "밖의 모델", "https://api.example.com/v1")];
        assert_eq!(default_llm(&settings), Some(("사내 GPU".into(), false)));
        settings.default_llm = "b".into();
        assert_eq!(default_llm(&settings), Some(("밖의 모델".into(), true)));
    }

    #[test]
    fn no_agents_when_none_are_installed() {
        let empty = std::env::temp_dir().join(format!("feedev-no-agents-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&empty);
        assert!(usable_agents(&LocalSettings::default(), &[empty.clone()]).is_empty());
        let _ = std::fs::remove_dir_all(&empty);
    }
}

#[cfg(test)]
mod llm_connection_tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{KeySource, SecretStore, key_place};

    /// 연결 줄의 키 자리는 실제 보관소를 따른다: 파일 보관소(`FEEDEV_SECRET_STORE=file`)인데 '키체인'이라고 하지 않고, 머리말과 같은 이름을 쓴다
    #[test]
    fn the_key_chip_names_the_store_that_holds_the_key() {
        let file = SecretStore::File(std::env::temp_dir().join("feedev-key-place").join("secrets.json"));
        let in_file = key_place(Some(&KeySource::Stored), &file, true);
        assert_eq!(in_file, "이 계정만 읽을 수 있는 파일에 저장됨");
        assert!(!in_file.contains("키체인"), "{in_file}");
        assert!(in_file.starts_with(file.describe()), "머리말(API 키는 …에 안전하게 보관합니다)과 같은 이름: {in_file}");
        let keychain = SecretStore::Keychain;
        assert_eq!(key_place(Some(&KeySource::Stored), &keychain, true), format!("{}에 저장됨", keychain.describe()));
        #[cfg(target_os = "macos")]
        assert_eq!(key_place(Some(&KeySource::Stored), &keychain, false), "macOS 키체인에 저장됨");
        // 넣어 둔 키가 없을 때는 보관소와 상관없다
        assert_eq!(key_place(Some(&KeySource::Env("OPENAI_API_KEY")), &file, true), "환경 변수 OPENAI_API_KEY");
        assert_eq!(key_place(Some(&KeySource::None), &file, true), "키 없음");
        assert_eq!(key_place(None, &keychain, false), "키 불필요");
    }
}
