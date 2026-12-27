//! ADE(Application Design Environment) 영역 코드 렌즈:
//! 전체 파일 트리를 늘어놓지 않고, 지금 검토·작업 중인 화면(`UI-*`)이나 설계 항목·문서 한 곳을 중심으로
//! 1) 상태별 HTML 마크업 영역(`<section data-state="...">`),
//! 2) 화면 항목별 마크업(`[data-rid="UI-*-*"]`),
//! 3) 인라인 동작 스크립트(`<script>`),
//! 4) 이 화면이 실제로 쓰는 CSS 규칙(`base.css`)과 시연 데이터 조각(`mock.js`),
//! 5) 이 화면과 연결된 설계 계약 조각(`model.json` 의 `UI·ACT·IF·ENT·RL·FN·RQ·PR` 단일 노드),
//! 6) 문서 절(`##` / `###`) 조각만 뽑아 양방향 그래프 탐색과 부분 병합(splice-back) 저장을 제공한다.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::LazyLock,
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::json_edit;

static DESIGN_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?-u:\b)(?:UI-[A-Z0-9]+-[0-9]{3}(?:-[0-9]{2})?|(?:RQ|FN|RL|PR|IF|ACT|ENT)-[A-Z0-9]+-[0-9]{2}(?:-[0-9]{2})?)(?-u:\b)",
    )
    .expect("설계 번호 정규식")
});

static DEMO_EMIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"Demo\.emit\(\s*['"]([A-Za-z0-9_-]+)['"]\s*\)"#).expect("Demo.emit 정규식")
});

static DEMO_PROP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)Demo\.([A-Za-z_][A-Za-z0-9_]*)(?-u:\b)").expect("Demo 속성 정규식")
});

static GET_BY_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"getElementById\(\s*['"]([^'"]+)['"]\s*\)"#).expect("getElementById 정규식")
});

static CLASS_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.([A-Za-z_-][A-Za-z0-9_-]*)").expect("CSS 클래스 선택자 정규식")
});

/// `Demo` 내장 런타임 메서드(시연 데이터 조각 추출 대상에서 제외)
const DEMO_RUNTIME_METHODS: &[&str] = &[
    "state",
    "save",
    "reset",
    "esc",
    "notice",
    "emit",
    "show",
    "autoState",
    "currentState",
];

/// HTML5 빈 태그(닫는 태그가 없는 요소)
const HTML_VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 현재 ADE 코드 렌즈가 초점을 맞춘 검토 단위
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeAnchor {
    /// 특정 화면과 지금 보고 있는 화면 상태
    Screen {
        screen_id: String,
        active_state: String,
    },
    /// 설계 산문 문서(`design/docs/*.md`)
    Doc {
        doc_path: String,
    },
    /// 화면에 직접 속하지 않은 시스템 단계·단독 API·엔티티 등 단일 설계 항목 중심
    Artifact {
        focus_id: String,
    },
    /// 작업 탭 Diff·검사에서 직접 고른 공통 자산/규칙 파일(`AGENTS.md`, `design/feedev.json`, `design/assets/*`)
    Asset {
        path: String,
    },
}

impl ScopeAnchor {
    pub fn screen_id(&self) -> Option<&str> {
        match self {
            Self::Screen { screen_id, .. } => Some(screen_id.as_str()),
            _ => None,
        }
    }
}

/// 검토·작업 화면에서 코드 렌즈를 열 때 넘기는 맥락 힌트
#[derive(Debug, Clone, Default)]
pub struct ScopeRequest {
    pub screen_id: Option<String>,
    pub screen_state: String,
    pub doc_hint: Option<String>,
    pub step_id: Option<String>,
    pub target_id: Option<String>,
    pub preferred_path: Option<String>,
    pub backend_mode: bool,
}

/// 대상 전환 목록에 올리는 설계 단위 요약(파일 경로 대신 설계 단위로 표시)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeSummary {
    pub anchor: ScopeAnchor,
    pub badge: &'static str,
    pub id_label: String,
    pub title: String,
}

/// 왼쪽 영역 지도에서의 묶음
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SliceGroup {
    /// 화면의 상태·항목 마크업·동작 스크립트 (또는 문서의 각 절)
    Markup,
    /// 이 화면에 실제로 쓰인 스타일 규칙과 시연 데이터 조각
    StyleData,
    /// 이 화면과 연결된 `model.json` 설계 계약 조각
    Contract,
    /// 로컬 AS-IS 폴더에서 찾은 기존 코드 대응 영역(읽기 전용)
    AsIs,
}

impl SliceGroup {
    pub fn label(self, is_doc: bool) -> &'static str {
        match self {
            Self::Markup if is_doc => "이 문서의 절 영역",
            Self::Markup => "화면 마크업 · 동작",
            Self::StyleData => "적용 스타일 · 시연 데이터",
            Self::Contract if is_doc => "문서가 가리키는 설계 계약",
            Self::Contract => "연결된 설계 계약",
            Self::AsIs => "기존 코드 근거 (AS-IS)",
        }
    }
}

/// 추출된 코드 조각의 의미 종류
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceKind {
    HtmlState,
    HtmlElement,
    HtmlFrame,
    HtmlScript,
    CssRule,
    MockData,
    MarkdownSection,
    ModelScreen,
    ModelElement,
    ModelAction,
    ModelInterface,
    ModelEntity,
    ModelRule,
    ModelFunction,
    ModelRequirement,
    ModelProcessStep,
    AssetSection,
    AsIsCode,
}

impl SliceKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::HtmlState => "상태 HTML",
            Self::HtmlElement => "항목 HTML",
            Self::HtmlFrame => "틀 HTML",
            Self::HtmlScript => "동작 JS",
            Self::CssRule => "스타일 CSS",
            Self::MockData => "시연 데이터",
            Self::MarkdownSection => "문서 절",
            Self::ModelScreen => "화면 명세",
            Self::ModelElement => "항목 명세",
            Self::ModelAction => "호출 동작",
            Self::ModelInterface => "API 계약",
            Self::ModelEntity => "데이터 모델",
            Self::ModelRule => "동작 조건",
            Self::ModelFunction => "기능",
            Self::ModelRequirement => "요구사항",
            Self::ModelProcessStep => "프로세스 단계",
            Self::AssetSection => "자산 영역",
            Self::AsIsCode => "AS-IS 코드",
        }
    }
}

/// `model.json` 안에서 부분 병합할 항목의 자리
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelNodeKind {
    Screen,
    ScreenElement,
    Action,
    Interface,
    Entity,
    Rule,
    Function,
    Requirement,
    ProcessStep,
}

/// 편집한 조각을 원본 파일의 정확한 위치로 되돌려 넣는 방법
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlicePatchTarget {
    /// 텍스트 파일(`*.html`, `*.css`, `*.js`, `*.md`)의 바이트 범위와 기준 들여쓰기
    TextSpan {
        path: String,
        start_byte: usize,
        end_byte: usize,
        base_indent: String,
        first_line_indented: bool,
    },
    /// `design/model.json` 안의 단일 설계 항목(서식을 보존하며 해당 노드만 갱신)
    ModelNode {
        kind: ModelNodeKind,
        id: String,
        /// `ScreenElement` 일 때 부모 `screen_id`, `ProcessStep` 일 때 부모 `process_id`
        parent_id: Option<String>,
    },
    /// 읽기 전용 조각(AS-IS 근거 코드 등)
    ReadOnly,
}

/// 현재 조각과 연결된 다른 영역으로 건너가는 그래프 탐색 고리
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceLink {
    /// 관계 이름(예: `"항목 명세"`, `"호출 동작"`, `"호출 API"`, `"역추적 마크업"`)
    pub relation: String,
    /// 버튼에 보일 짧은 이름(예: `"ACT-EX-01 공지 목록 조회"`)
    pub label: String,
    /// 이동할 목표 슬라이스 키
    pub target_key: String,
    /// 다른 화면 영역으로 렌즈를 옮겨야 할 때의 새 앵커
    pub switch_scope: Option<ScopeAnchor>,
}

/// 화면에 표시하고 편집하는 단일 코드 영역 조각
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSlice {
    /// 렌즈 안에서 유일한 식별 키(예: `"html:state:normal"`, `"html:el:UI-EX-010-02"`, `"model:IF-EX-01"`)
    pub key: String,
    pub group: SliceGroup,
    pub kind: SliceKind,
    /// 왼쪽 지도·탐색 막대에 보일 제목
    pub title: String,
    /// 보조 설명(예: `"기본 · 현재 검토 상태"`, `"GET /notices"`)
    pub subtitle: String,
    /// 편집기 문법 강조 언어(`"html"`, `"javascript"`, `"css"`, `"json"`, `"markdown"` 등)
    pub language: &'static str,
    /// 원본 논리 경로(예: `"design/screens/ex-010.html"`, `"design/model.json"`)
    pub origin_path: String,
    /// 원본 파일 안의 1-기반 시작 줄
    pub start_line: usize,
    /// 원본 파일 안의 1-기반 끝 줄
    pub end_line: usize,
    /// 원본 파일의 전체 줄 수
    pub total_lines: usize,
    /// 관련 설계 항목 번호(정합성 검사 오류를 이 조각에 매칭할 때 사용)
    pub design_id: Option<String>,
    /// 화면 상태 조각일 때 상태 id
    pub state_id: Option<String>,
    /// 지금 검토 화면이 바로 보고 있는 활성 영역인지(`★`)
    pub is_review_focus: bool,
    /// 기준 들여쓰기를 걷어낸 깔끔한 조각 본문
    pub code: String,
    /// 이 조각에서 바로 건너갈 수 있는 정방향·역방향 연결 고리
    pub links: Vec<SliceLink>,
    /// 저장할 때 원본 파일에 병합하는 방법
    pub patch: SlicePatchTarget,
}

impl CodeSlice {
    /// 편집기 상단에 보일 원본 위치 요약
    pub fn provenance_label(&self) -> String {
        if self.total_lines > 0 && self.start_line > 0 {
            let span_lines = self.end_line.saturating_sub(self.start_line) + 1;
            if span_lines < self.total_lines {
                return format!(
                    "{} · {}–{}줄 (전체 {}줄 중 {}줄 영역만 표시)",
                    self.origin_path, self.start_line, self.end_line, self.total_lines, span_lines
                );
            }
            return format!("{} · 1–{}줄", self.origin_path, self.total_lines);
        }
        format!("{} · {} 조각", self.origin_path, self.kind.badge())
    }

    pub fn is_editable_target(&self) -> bool {
        !matches!(self.patch, SlicePatchTarget::ReadOnly)
    }
}

/// 한 검토 대상(`ScopeAnchor`)에 대해 추출된 영역 코드 묶음과 탐색 그래프
#[derive(Debug, Clone)]
pub struct ScopedLens {
    pub anchor: ScopeAnchor,
    pub header_badge: &'static str,
    pub header_title: String,
    pub header_subtitle: String,
    /// 연결된 AS-IS 파일 힌트 `(파일 경로, 줄 번호, 설명)` — 데스크톱이 로컬 AS-IS 폴더에서 조각을 덧붙일 때 사용
    pub as_is_hints: Vec<AsIsHint>,
    pub slices: Vec<CodeSlice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsIsHint {
    pub owner_key: String,
    pub owner_label: String,
    pub file: String,
    pub line: Option<usize>,
    pub note: String,
}

impl ScopedLens {
    pub fn find(&self, key: &str) -> Option<&CodeSlice> {
        self.slices.iter().find(|s| s.key == key)
    }
}

/// 검사 오류나 참조 문자열(`"IF-EX-01:response.items"`, `"ACT-EX-01#2"` 등)에서 핵심 설계 항목 ID 를 뽑는다.
pub fn extract_design_id(text: &str) -> Option<String> {
    let base = text.trim();
    if base.is_empty() {
        return None;
    }
    DESIGN_ID_RE.find(base).map(|m| m.as_str().to_string())
}

/// 본문 안에 등장하는 모든 설계 항목 번호를 등장 순서대로 중복 없이 뽑는다.
pub fn extract_all_design_ids(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for m in DESIGN_ID_RE.find_iter(text) {
        let tok = m.as_str().to_string();
        if seen.insert(tok.clone()) {
            out.push(tok);
        }
    }
    out
}

fn normalize_target_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed
        .split([':', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    base.to_string()
}

fn normalize_logical_screen_file(raw: &str) -> String {
    let f = raw.trim().trim_start_matches('/');
    if f.starts_with("design/") {
        f.to_string()
    } else {
        format!("design/{f}")
    }
}

/// `model.json` 과 파일 목록에서 전환 가능한 검토 단위(화면·문서) 목록을 만든다.
pub fn list_available_scopes(model: &Value, available_paths: &[String]) -> Vec<ScopeSummary> {
    let mut out = Vec::new();
    if let Some(screens) = model.get("screens").and_then(Value::as_array) {
        for sc in screens {
            let id = sc.get("id").and_then(Value::as_str).unwrap_or("").trim();
            if id.is_empty() {
                continue;
            }
            let title = sc.get("title").and_then(Value::as_str).unwrap_or(id).trim();
            let first_state = sc
                .get("states")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|st| st.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("normal")
                .to_string();
            out.push(ScopeSummary {
                anchor: ScopeAnchor::Screen {
                    screen_id: id.to_string(),
                    active_state: first_state,
                },
                badge: "화면",
                id_label: id.to_string(),
                title: title.to_string(),
            });
        }
    }
    for path in available_paths {
        if let Some(name) = path.strip_prefix("design/docs/")
            && path.ends_with(".md")
        {
            let stem = name.trim_end_matches(".md");
            out.push(ScopeSummary {
                anchor: ScopeAnchor::Doc {
                    doc_path: path.clone(),
                },
                badge: "문서",
                id_label: stem.chars().take_while(|c| c.is_ascii_digit()).collect(),
                title: stem.to_string(),
            });
        }
    }
    out
}

/// 열린 맥락(`ScopeRequest`)으로부터 가장 알맞은 초기 `ScopeAnchor` 와 우선 선택할 슬라이스 힌트를 정한다.
pub fn resolve_scope_request(
    model: &Value,
    available_paths: &[String],
    req: &ScopeRequest,
) -> (ScopeAnchor, Option<String>) {
    let target = req
        .target_id
        .as_deref()
        .map(normalize_target_id)
        .filter(|s| !s.is_empty());

    // 1. 산문 문서 보기 중이거나 preferred_path 가 design/docs/*.md 일 때
    if let Some(pref) = req.preferred_path.as_deref() {
        let norm = if pref != "AGENTS.md" && !pref.starts_with("design/") {
            format!("design/{}", pref.trim_start_matches('/'))
        } else {
            pref.to_string()
        };
        if norm.starts_with("design/docs/") && available_paths.iter().any(|p| p == &norm) {
            return (ScopeAnchor::Doc { doc_path: norm }, target);
        }
    }
    if let Some(doc) = req.doc_hint.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        let prefix: String = doc.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Some(found) = available_paths.iter().find(|p| {
            p.starts_with("design/docs/")
                && (p.contains(doc)
                    || (!prefix.is_empty()
                        && p.strip_prefix("design/docs/")
                            .is_some_and(|n| n.starts_with(&format!("{prefix}-")))))
        }) {
            return (
                ScopeAnchor::Doc {
                    doc_path: found.clone(),
                },
                target,
            );
        }
    }

    // 2. 프로세스 단계 보기 중일 때: 화면이 연결된 단계면 그 화면 렌즈로, 시스템 단계면 Artifact 렌즈로 연다
    if let Some(step_id) = req.step_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((screen_id, first_state)) = screen_for_step(model, step_id) {
            let focus = target.or_else(|| Some(step_id.to_string()));
            return (
                ScopeAnchor::Screen {
                    screen_id,
                    active_state: first_state,
                },
                focus,
            );
        }
        return (
            ScopeAnchor::Artifact {
                focus_id: step_id.to_string(),
            },
            target.or_else(|| Some(step_id.to_string())),
        );
    }

    // 3. 명시된 screen_id 가 있을 때
    if let Some(sc_id) = req.screen_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && find_screen(model, sc_id).is_some()
    {
        let st = effective_screen_state(model, sc_id, &req.screen_state);
        // 만약 target 이 이 화면과 무관한 다른 화면의 항목이면 그 항목이 속한 화면/아티팩트로 연다
        if let Some(t) = &target
            && let Some(other_sc) = owner_screen_of_id(model, t)
            && other_sc != sc_id
        {
            let other_st = effective_screen_state(model, &other_sc, "");
            return (
                ScopeAnchor::Screen {
                    screen_id: other_sc,
                    active_state: other_st,
                },
                Some(t.clone()),
            );
        }
        return (
            ScopeAnchor::Screen {
                screen_id: sc_id.to_string(),
                active_state: st,
            },
            target,
        );
    }

    // 4. preferred_path 가 특정 화면 HTML 파일일 때
    if let Some(pref) = req.preferred_path.as_deref() {
        let norm = normalize_logical_screen_file(pref);
        if let Some(sc_id) = screen_for_file(model, &norm) {
            let st = effective_screen_state(model, &sc_id, &req.screen_state);
            return (
                ScopeAnchor::Screen {
                    screen_id: sc_id,
                    active_state: st,
                },
                target,
            );
        }
    }

    // 5. target_id(검사 오류나 선택 항목 번호)에서 소유 화면 또는 아티팩트 렌즈를 찾는다
    if let Some(t) = &target {
        if let Some(sc_id) = owner_screen_of_id(model, t) {
            let st = effective_screen_state(model, &sc_id, &req.screen_state);
            return (
                ScopeAnchor::Screen {
                    screen_id: sc_id,
                    active_state: st,
                },
                Some(t.clone()),
            );
        }
        if model_contains_id(model, t) {
            // 하나의 화면에만 연결된 ACT/IF/RL 이면 그 화면 렌즈 안에서 여는 편이 맥락 탐색에 훨씬 유리하다
            let linked_screens = screens_connected_to_id(model, t);
            if linked_screens.len() == 1 {
                let sc_id = linked_screens.into_iter().next().unwrap();
                let st = effective_screen_state(model, &sc_id, &req.screen_state);
                return (
                    ScopeAnchor::Screen {
                        screen_id: sc_id,
                        active_state: st,
                    },
                    Some(t.clone()),
                );
            }
            return (
                ScopeAnchor::Artifact {
                    focus_id: t.clone(),
                },
                Some(t.clone()),
            );
        }
    }

    // 6. 작업 탭 Diff 등에서 공통 자산/규칙 파일을 직접 눌렀을 때
    if let Some(pref) = req.preferred_path.as_deref() {
        let norm = if pref == "AGENTS.md" || pref.starts_with("design/") {
            pref.to_string()
        } else {
            format!("design/{}", pref.trim_start_matches('/'))
        };
        if norm != "design/model.json" && available_paths.iter().any(|p| p == &norm) {
            return (ScopeAnchor::Asset { path: norm }, target);
        }
    }

    // 7. 기본값: 첫 화면 렌즈, 화면이 하나도 없으면 첫 문서 또는 첫 설계 항목
    if let Some(first_sc) = model
        .get("screens")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .and_then(|sc| sc.get("id"))
        .and_then(Value::as_str)
    {
        let st = effective_screen_state(model, first_sc, &req.screen_state);
        return (
            ScopeAnchor::Screen {
                screen_id: first_sc.to_string(),
                active_state: st,
            },
            target,
        );
    }
    if let Some(doc_path) = available_paths
        .iter()
        .find(|p| p.starts_with("design/docs/") && p.ends_with(".md"))
    {
        return (
            ScopeAnchor::Doc {
                doc_path: doc_path.clone(),
            },
            target,
        );
    }
    if let Some(any_id) = first_model_id(model) {
        return (
            ScopeAnchor::Artifact {
                focus_id: any_id.clone(),
            },
            Some(any_id),
        );
    }
    (
        ScopeAnchor::Asset {
            path: "design/model.json".into(),
        },
        target,
    )
}

/// 주어진 `ScopeAnchor` 의 영역들을 구성하는 데 꼭 읽어야 하는 논리 파일 경로 목록만 돌려준다.
/// 프로젝트 전체 파일을 다 읽지 않고 필요한 2~4개 파일만 읽는다.
pub fn paths_needed_for_anchor(
    model: &Value,
    available_paths: &[String],
    anchor: &ScopeAnchor,
) -> Vec<String> {
    let mut need = BTreeSet::new();
    if available_paths.iter().any(|p| p == "design/model.json") {
        need.insert("design/model.json".to_string());
    }
    match anchor {
        ScopeAnchor::Screen { screen_id, .. } => {
            if let Some(sc) = find_screen(model, screen_id)
                && let Some(file) = sc.get("file").and_then(Value::as_str)
            {
                let html_path = normalize_logical_screen_file(file);
                if available_paths.iter().any(|p| p == &html_path) {
                    need.insert(html_path);
                }
            }
            for asset in ["design/assets/base.css", "design/assets/mock.js"] {
                if available_paths.iter().any(|p| p == asset) {
                    need.insert(asset.to_string());
                }
            }
        }
        ScopeAnchor::Doc { doc_path } => {
            if available_paths.iter().any(|p| p == doc_path) {
                need.insert(doc_path.clone());
            }
        }
        ScopeAnchor::Artifact { focus_id } => {
            for sc_id in screens_connected_to_id(model, focus_id).into_iter().take(4) {
                if let Some(sc) = find_screen(model, &sc_id)
                    && let Some(file) = sc.get("file").and_then(Value::as_str)
                {
                    let html_path = normalize_logical_screen_file(file);
                    if available_paths.iter().any(|p| p == &html_path) {
                        need.insert(html_path);
                    }
                }
            }
        }
        ScopeAnchor::Asset { path } => {
            if available_paths.iter().any(|p| p == path) {
                need.insert(path.clone());
            }
        }
    }
    need.into_iter().collect()
}

/// 추출된 `ScopedLens` 안에서 초기 선택할 최적의 슬라이스 키를 고른다.
pub fn pick_initial_slice_key(
    lens: &ScopedLens,
    focus_hint: Option<&str>,
    backend_mode: bool,
) -> Option<String> {
    if lens.slices.is_empty() {
        return None;
    }
    if let Some(raw) = focus_hint.map(str::trim).filter(|s| !s.is_empty()) {
        // 이미 슬라이스 key 모양이면 바로 일치 확인
        if lens.slices.iter().any(|s| s.key == raw) {
            return Some(raw.to_string());
        }
        let norm = normalize_target_id(raw);
        if backend_mode {
            // 백엔드 모드에서 화면 항목을 눌렀으면 연결된 API → 동작 → 항목 명세 순으로 우선 선택
            if let Some(el_spec) = lens
                .slices
                .iter()
                .find(|s| s.kind == SliceKind::ModelElement && s.design_id.as_deref() == Some(&norm))
            {
                if let Some(api_link) = el_spec.links.iter().find(|l| l.target_key.starts_with("model:IF-")) {
                    return Some(api_link.target_key.clone());
                }
                if let Some(act_link) = el_spec.links.iter().find(|l| l.target_key.starts_with("model:ACT-")) {
                    return Some(act_link.target_key.clone());
                }
                return Some(el_spec.key.clone());
            }
            if let Some(found) = lens
                .slices
                .iter()
                .find(|s| s.group == SliceGroup::Contract && s.design_id.as_deref() == Some(&norm))
            {
                return Some(found.key.clone());
            }
        }
        // 일반(시연/코멘트) 모드에서 화면 항목을 눌렀으면 해당 항목의 HTML 마크업 영역을 우선 연다
        if let Some(html_el) = lens
            .slices
            .iter()
            .find(|s| s.kind == SliceKind::HtmlElement && s.design_id.as_deref() == Some(&norm))
        {
            return Some(html_el.key.clone());
        }
        if let Some(by_id) = lens
            .slices
            .iter()
            .find(|s| s.design_id.as_deref() == Some(&norm))
        {
            return Some(by_id.key.clone());
        }
        // 문서 절 번호/제목이나 본문 검색어로 매칭
        if let Some(sec) = lens
            .slices
            .iter()
            .find(|s| s.title.contains(&norm) || s.code.contains(&norm))
        {
            return Some(sec.key.clone());
        }
    }

    if backend_mode {
        if let Some(iface) = lens.slices.iter().find(|s| s.kind == SliceKind::ModelInterface) {
            return Some(iface.key.clone());
        }
        if let Some(act) = lens.slices.iter().find(|s| s.kind == SliceKind::ModelAction) {
            return Some(act.key.clone());
        }
    }

    // 현재 검토 초점(`★`)으로 표시된 상태 영역을 최우선으로 연다
    if let Some(focused) = lens.slices.iter().find(|s| s.is_review_focus) {
        return Some(focused.key.clone());
    }
    lens.slices.first().map(|s| s.key.clone())
}

/// 읽어 온 파일 묶음(`files`: 논리 경로 → UTF-8 내용)으로부터 `ScopedLens` 를 구축한다.
pub fn build_scoped_lens(anchor: &ScopeAnchor, files: &BTreeMap<String, String>) -> ScopedLens {
    let model_raw = files.get("design/model.json").map(String::as_str).unwrap_or("{}");
    let model: Value = serde_json::from_str(model_raw).unwrap_or_else(|_| Value::Object(Map::new()));
    let model_spans = locate_model_node_lines(model_raw);
    let model_total_lines = count_lines(model_raw);

    match anchor {
        ScopeAnchor::Screen {
            screen_id,
            active_state,
        } => build_screen_lens(
            screen_id,
            active_state,
            &model,
            files,
            &model_spans,
            model_total_lines,
        ),
        ScopeAnchor::Doc { doc_path } => build_doc_lens(
            doc_path,
            &model,
            files,
            &model_spans,
            model_total_lines,
        ),
        ScopeAnchor::Artifact { focus_id } => build_artifact_lens(
            focus_id,
            &model,
            files,
            &model_spans,
            model_total_lines,
        ),
        ScopeAnchor::Asset { path } => build_asset_lens(path, files),
    }
}

// -----------------------------------------------------------------------------
// 화면(Screen) 중심 ADE 영역 추출 및 양방향 그래프 연결
// -----------------------------------------------------------------------------

fn build_screen_lens(
    screen_id: &str,
    active_state: &str,
    model: &Value,
    files: &BTreeMap<String, String>,
    model_spans: &BTreeMap<String, (usize, usize)>,
    model_total_lines: usize,
) -> ScopedLens {
    let Some(sc) = find_screen(model, screen_id) else {
        return ScopedLens {
            anchor: ScopeAnchor::Screen {
                screen_id: screen_id.to_string(),
                active_state: active_state.to_string(),
            },
            header_badge: "화면 영역",
            header_title: screen_id.to_string(),
            header_subtitle: "원본(model.json)에서 화면 정의를 찾지 못했습니다".into(),
            as_is_hints: Vec::new(),
            slices: Vec::new(),
        };
    };

    let title = sc.get("title").and_then(Value::as_str).unwrap_or(screen_id);
    let eff_state = effective_screen_state(model, screen_id, active_state);
    let state_labels: BTreeMap<String, String> = sc
        .get("states")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|st| {
                    let id = st.get("id").and_then(Value::as_str)?.trim().to_string();
                    let label = st.get("label").and_then(Value::as_str).unwrap_or(&id).trim().to_string();
                    Some((id, label))
                })
                .collect()
        })
        .unwrap_or_default();
    let active_state_label = state_labels
        .get(&eff_state)
        .cloned()
        .unwrap_or_else(|| eff_state.clone());

    let html_path = sc
        .get("file")
        .and_then(Value::as_str)
        .map(normalize_logical_screen_file)
        .unwrap_or_else(|| format!("design/screens/{}.html", screen_id.to_ascii_lowercase()));

    let mut slices: Vec<CodeSlice> = Vec::new();
    let mut script_emitted_actions: Vec<String> = Vec::new();
    let mut script_demo_props: Vec<String> = Vec::new();
    let mut script_dom_ids: BTreeSet<String> = BTreeSet::new();
    // element_id -> (html dom id, state_id)
    let mut element_dom_info: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();

    if let Some(html) = files.get(&html_path) {
        let parsed = parse_screen_html(html);
        let html_classes = parsed.classes;

        // 1. 상태(<section data-state="...">) 영역들 — 지금 보고 있는 상태를 맨 앞/초점으로 표시
        for st in &parsed.states {
            let label = state_labels
                .get(&st.state_id)
                .cloned()
                .or_else(|| st.aria_label.clone())
                .unwrap_or_else(|| st.state_id.clone());
            let is_active = st.state_id == eff_state;
            let subtitle = if is_active {
                format!("{} ({}) · 현재 검토 상태", label, st.state_id)
            } else {
                format!("{} ({})", label, st.state_id)
            };
            slices.push(CodeSlice {
                key: format!("html:state:{}", st.state_id),
                group: SliceGroup::Markup,
                kind: SliceKind::HtmlState,
                title: format!("상태 · {label}"),
                subtitle,
                language: "html",
                origin_path: html_path.clone(),
                start_line: st.span.start_line,
                end_line: st.span.end_line,
                total_lines: parsed.total_lines,
                design_id: None,
                state_id: Some(st.state_id.clone()),
                is_review_focus: is_active,
                code: st.span.code.clone(),
                links: Vec::new(),
                patch: st.span.to_patch(&html_path),
            });
        }

        // 2. 화면 항목([data-rid="UI-*-*"]) 마크업 영역들
        let el_labels: BTreeMap<&str, &str> = sc
            .get("elements")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| Some((e.get("id")?.as_str()?, e.get("label").and_then(Value::as_str).unwrap_or(""))))
                    .collect()
            })
            .unwrap_or_default();

        for el in &parsed.elements {
            let label = el_labels.get(el.rid.as_str()).copied().unwrap_or("");
            let title_str = if label.is_empty() {
                el.rid.clone()
            } else {
                format!("{} {}", el.rid, label)
            };
            let st_note = el
                .parent_state
                .as_ref()
                .map(|sid| {
                    let sl = state_labels.get(sid).map(String::as_str).unwrap_or(sid.as_str());
                    format!("<{}> · 상태 {sl}", el.tag_name)
                })
                .unwrap_or_else(|| format!("<{}> · 공통 영역", el.tag_name));
            element_dom_info.insert(el.rid.clone(), (el.dom_id.clone(), el.parent_state.clone()));
            slices.push(CodeSlice {
                key: format!("html:el:{}", el.rid),
                group: SliceGroup::Markup,
                kind: SliceKind::HtmlElement,
                title: title_str,
                subtitle: st_note,
                language: "html",
                origin_path: html_path.clone(),
                start_line: el.span.start_line,
                end_line: el.span.end_line,
                total_lines: parsed.total_lines,
                design_id: Some(el.rid.clone()),
                state_id: el.parent_state.clone(),
                is_review_focus: false,
                code: el.span.code.clone(),
                links: Vec::new(),
                patch: el.span.to_patch(&html_path),
            });
        }

        // 3. 공통 상단 틀(상태 섹션 바깥의 헤더/제목 마크업)
        if let Some(frame) = parsed.header_frame {
            slices.push(CodeSlice {
                key: "html:frame".into(),
                group: SliceGroup::Markup,
                kind: SliceKind::HtmlFrame,
                title: "화면 상단 틀 · 제목".into(),
                subtitle: "상태 섹션 바깥의 공통 헤더 마크업".into(),
                language: "html",
                origin_path: html_path.clone(),
                start_line: frame.start_line,
                end_line: frame.end_line,
                total_lines: parsed.total_lines,
                design_id: None,
                state_id: None,
                is_review_focus: false,
                code: frame.code.clone(),
                links: Vec::new(),
                patch: frame.to_patch(&html_path),
            });
        }

        // 4. 인라인 동작 스크립트(<script>)
        for (ix, script) in parsed.scripts.iter().enumerate() {
            for cap in DEMO_EMIT_RE.captures_iter(&script.span.code) {
                let act = cap[1].to_string();
                if !script_emitted_actions.contains(&act) {
                    script_emitted_actions.push(act);
                }
            }
            for cap in DEMO_PROP_RE.captures_iter(&script.span.code) {
                let prop = &cap[1];
                if !DEMO_RUNTIME_METHODS.contains(&prop) && !script_demo_props.iter().any(|p| p == prop) {
                    script_demo_props.push(prop.to_string());
                }
            }
            for cap in GET_BY_ID_RE.captures_iter(&script.span.code) {
                script_dom_ids.insert(cap[1].to_string());
            }
            let key = if ix == 0 {
                "html:script".to_string()
            } else {
                format!("html:script:{}", ix + 1)
            };
            let title_str = if parsed.scripts.len() == 1 {
                "화면 동작 스크립트".to_string()
            } else {
                format!("화면 동작 스크립트 #{}", ix + 1)
            };
            let sub = if script_emitted_actions.is_empty() {
                "인라인 <script> 이벤트 · 렌더링".into()
            } else {
                format!("호출: {}", script_emitted_actions.join(", "))
            };
            slices.push(CodeSlice {
                key,
                group: SliceGroup::Markup,
                kind: SliceKind::HtmlScript,
                title: title_str,
                subtitle: sub,
                language: "javascript",
                origin_path: html_path.clone(),
                start_line: script.span.start_line,
                end_line: script.span.end_line,
                total_lines: parsed.total_lines,
                design_id: None,
                state_id: None,
                is_review_focus: false,
                code: script.span.code.clone(),
                links: Vec::new(),
                patch: script.span.to_patch(&html_path),
            });
        }

        // 5. 이 화면에 실제로 쓰인 CSS 규칙 조각만 추출(`design/assets/base.css`)
        if !html_classes.is_empty()
            && let Some(css) = files.get("design/assets/base.css")
        {
            for (ix, stanza) in extract_matching_css_stanzas(css, &html_classes).into_iter().enumerate() {
                slices.push(CodeSlice {
                    key: format!("css:base:{ix}"),
                    group: SliceGroup::StyleData,
                    kind: SliceKind::CssRule,
                    title: format!("스타일 · {}", stanza.summary),
                    subtitle: format!("base.css 매칭 클래스 ({})", stanza.matched_classes.join(", ")),
                    language: "css",
                    origin_path: "design/assets/base.css".into(),
                    start_line: stanza.span.start_line,
                    end_line: stanza.span.end_line,
                    total_lines: stanza.total_lines,
                    design_id: None,
                    state_id: None,
                    is_review_focus: false,
                    code: stanza.span.code.clone(),
                    links: Vec::new(),
                    patch: stanza.span.to_patch("design/assets/base.css"),
                });
            }
        }

        // 6. 이 화면의 스크립트가 실제로 참조하는 시연 데이터 조각만 추출(`design/assets/mock.js`)
        if !script_demo_props.is_empty()
            && let Some(mock_js) = files.get("design/assets/mock.js")
        {
            for decl in extract_mock_declarations(mock_js, &script_demo_props) {
                slices.push(CodeSlice {
                    key: format!("mock:{}", decl.name),
                    group: SliceGroup::StyleData,
                    kind: SliceKind::MockData,
                    title: format!("시연 데이터 · Demo.{}", decl.name),
                    subtitle: "이 화면 스크립트가 읽는 시연 데이터 조각".into(),
                    language: "javascript",
                    origin_path: "design/assets/mock.js".into(),
                    start_line: decl.span.start_line,
                    end_line: decl.span.end_line,
                    total_lines: decl.total_lines,
                    design_id: None,
                    state_id: None,
                    is_review_focus: false,
                    code: decl.span.code.clone(),
                    links: Vec::new(),
                    patch: decl.span.to_patch("design/assets/mock.js"),
                });
            }
        }
    }

    // 7. 연결된 설계 계약 조각(model.json) 수집 — 이 화면과 이어진 노드만!
    let mut action_ids: Vec<String> = Vec::new();
    let mut function_ids: Vec<String> = Vec::new();
    let mut rule_ids: Vec<String> = Vec::new();
    let mut interface_ids: Vec<String> = Vec::new();
    let mut entity_ids: Vec<String> = Vec::new();
    let mut requirement_ids: Vec<String> = Vec::new();
    let mut step_entries: Vec<(String, Value)> = Vec::new();

    let push_unique = |vec: &mut Vec<String>, val: &str| {
        let v = val.trim();
        if !v.is_empty() && !vec.iter().any(|x| x == v) {
            vec.push(v.to_string());
        }
    };

    if let Some(onload) = sc.get("onLoad").and_then(Value::as_str) {
        push_unique(&mut action_ids, onload);
    }
    for act in &script_emitted_actions {
        push_unique(&mut action_ids, act);
    }

    // 화면 자체 명세 조각 (`elements` 배열은 개별 항목 조각으로 분리해 짧고 명확하게 보여 준다)
    let mut sc_header = sc.clone();
    if let Some(obj) = sc_header.as_object_mut() {
        obj.shift_remove("elements");
    }
    let (sc_start, sc_end) = model_spans.get(screen_id).copied().unwrap_or((1, 1));
    slices.push(CodeSlice {
        key: format!("model:{screen_id}"),
        group: SliceGroup::Contract,
        kind: SliceKind::ModelScreen,
        title: format!("{screen_id} {title}"),
        subtitle: "화면 명세 (상태 · 진입 동작 · 설명)".into(),
        language: "json",
        origin_path: "design/model.json".into(),
        start_line: sc_start,
        end_line: sc_end,
        total_lines: model_total_lines,
        design_id: Some(screen_id.to_string()),
        state_id: None,
        is_review_focus: slices.is_empty(),
        code: pretty_json(&sc_header),
        links: Vec::new(),
        patch: SlicePatchTarget::ModelNode {
            kind: ModelNodeKind::Screen,
            id: screen_id.to_string(),
            parent_id: None,
        },
    });

    // 화면 항목별 명세 조각
    if let Some(elements) = sc.get("elements").and_then(Value::as_array) {
        for el in elements {
            let Some(el_id) = el.get("id").and_then(Value::as_str) else { continue };
            let el_label = el.get("label").and_then(Value::as_str).unwrap_or("");
            let el_kind = el.get("type").and_then(Value::as_str).unwrap_or("항목");
            if let Some(act) = el.get("action").and_then(Value::as_str) {
                push_unique(&mut action_ids, act);
            }
            if let Some(fn_id) = el.get("function").and_then(Value::as_str) {
                push_unique(&mut function_ids, fn_id);
            }
            if let Some(rules) = el.get("rules").and_then(Value::as_array) {
                for r in rules.iter().filter_map(Value::as_str) {
                    push_unique(&mut rule_ids, r);
                }
            }
            let (s_line, e_line) = model_spans.get(el_id).copied().unwrap_or((sc_start, sc_end));
            slices.push(CodeSlice {
                key: format!("model:{el_id}"),
                group: SliceGroup::Contract,
                kind: SliceKind::ModelElement,
                title: format!("{el_id} {el_label}"),
                subtitle: format!("{el_kind} 항목 명세"),
                language: "json",
                origin_path: "design/model.json".into(),
                start_line: s_line,
                end_line: e_line,
                total_lines: model_total_lines,
                design_id: Some(el_id.to_string()),
                state_id: None,
                is_review_focus: false,
                code: pretty_json(el),
                links: Vec::new(),
                patch: SlicePatchTarget::ModelNode {
                    kind: ModelNodeKind::ScreenElement,
                    id: el_id.to_string(),
                    parent_id: Some(screen_id.to_string()),
                },
            });
        }
    }

    // 이 화면이 등장하는 프로세스 단계
    if let Some(procs) = model.get("processes").and_then(Value::as_array) {
        for p in procs {
            let pid = p.get("id").and_then(Value::as_str).unwrap_or("");
            if let Some(steps) = p.get("steps").and_then(Value::as_array) {
                for st in steps {
                    if st.get("screen").and_then(Value::as_str) == Some(screen_id) {
                        if let Some(acts) = st.get("actions").and_then(Value::as_array) {
                            for a in acts.iter().filter_map(Value::as_str) {
                                push_unique(&mut action_ids, a);
                            }
                        }
                        if let Some(fns) = st.get("functions").and_then(Value::as_array) {
                            for f in fns.iter().filter_map(Value::as_str) {
                                push_unique(&mut function_ids, f);
                            }
                        }
                        step_entries.push((pid.to_string(), st.clone()));
                    }
                }
            }
        }
    }

    // 연결된 호출 동작(ACT-*)
    for act_id in &action_ids {
        if let Some(act) = find_in_top_array(model, "actions", act_id) {
            if let Some(if_id) = act.get("interface").and_then(Value::as_str) {
                push_unique(&mut interface_ids, if_id);
            }
            if let Some(fn_id) = act.get("function").and_then(Value::as_str) {
                push_unique(&mut function_ids, fn_id);
            }
            if let Some(steps) = act.get("steps").and_then(Value::as_array) {
                for st in steps {
                    if let Some(rules) = st.get("rules").and_then(Value::as_array) {
                        for r in rules.iter().filter_map(Value::as_str) {
                            push_unique(&mut rule_ids, r);
                        }
                    }
                }
            }
            slices.push(make_top_model_slice(
                ModelNodeKind::Action,
                SliceKind::ModelAction,
                act,
                model_spans,
                model_total_lines,
            ));
        }
    }

    // 연결된 백엔드 인터페이스(IF-*)
    for if_id in &interface_ids {
        if let Some(iface) = find_in_top_array(model, "interfaces", if_id) {
            if let Some(fn_id) = iface.get("function").and_then(Value::as_str) {
                push_unique(&mut function_ids, fn_id);
            }
            if let Some(ents) = iface.get("entities").and_then(Value::as_array) {
                for ent in ents.iter().filter_map(Value::as_str) {
                    push_unique(&mut entity_ids, ent);
                }
            }
            slices.push(make_top_model_slice(
                ModelNodeKind::Interface,
                SliceKind::ModelInterface,
                iface,
                model_spans,
                model_total_lines,
            ));
        }
    }

    // 연결된 엔티티(ENT-*)
    for ent_id in &entity_ids {
        if let Some(ent) = find_in_top_array(model, "entities", ent_id) {
            slices.push(make_top_model_slice(
                ModelNodeKind::Entity,
                SliceKind::ModelEntity,
                ent,
                model_spans,
                model_total_lines,
            ));
        }
    }

    // 연결된 동작 조건(RL-*)
    for rl_id in &rule_ids {
        if let Some(rl) = find_in_top_array(model, "rules", rl_id) {
            slices.push(make_top_model_slice(
                ModelNodeKind::Rule,
                SliceKind::ModelRule,
                rl,
                model_spans,
                model_total_lines,
            ));
        }
    }

    // 연결된 기능(FN-*) 및 요구사항(RQ-*)
    for fn_id in &function_ids {
        if let Some(func) = find_in_top_array(model, "functions", fn_id) {
            if let Some(reqs) = func.get("requirements").and_then(Value::as_array) {
                for rq in reqs.iter().filter_map(Value::as_str) {
                    push_unique(&mut requirement_ids, rq);
                }
            }
            slices.push(make_top_model_slice(
                ModelNodeKind::Function,
                SliceKind::ModelFunction,
                func,
                model_spans,
                model_total_lines,
            ));
        }
    }
    for rq_id in &requirement_ids {
        if let Some(rq) = find_in_top_array(model, "requirements", rq_id) {
            slices.push(make_top_model_slice(
                ModelNodeKind::Requirement,
                SliceKind::ModelRequirement,
                rq,
                model_spans,
                model_total_lines,
            ));
        }
    }

    // 프로세스 단계(PR-*-*)
    for (proc_id, st) in &step_entries {
        if let Some(st_id) = st.get("id").and_then(Value::as_str) {
            let text = st.get("text").and_then(Value::as_str).unwrap_or("");
            let (s_line, e_line) = model_spans.get(st_id).copied().unwrap_or((1, 1));
            slices.push(CodeSlice {
                key: format!("model:{st_id}"),
                group: SliceGroup::Contract,
                kind: SliceKind::ModelProcessStep,
                title: format!("{st_id} {}", clip_chars(text, 24)),
                subtitle: format!("{proc_id} 프로세스 단계"),
                language: "json",
                origin_path: "design/model.json".into(),
                start_line: s_line,
                end_line: e_line,
                total_lines: model_total_lines,
                design_id: Some(st_id.to_string()),
                state_id: None,
                is_review_focus: false,
                code: pretty_json(st),
                links: Vec::new(),
                patch: SlicePatchTarget::ModelNode {
                    kind: ModelNodeKind::ProcessStep,
                    id: st_id.to_string(),
                    parent_id: Some(proc_id.clone()),
                },
            });
        }
    }

    // AS-IS 힌트 수집 (화면의 asIsSource + 연결된 인터페이스의 asIs)
    let as_is_hints = collect_as_is_hints(model, Some(sc), &interface_ids);

    // 8. 양방향 탐색 고리(`SliceLink`) 연결
    populate_graph_links(
        &mut slices,
        model,
        Some(screen_id),
        &element_dom_info,
        &script_emitted_actions,
        &script_dom_ids,
    );

    ScopedLens {
        anchor: ScopeAnchor::Screen {
            screen_id: screen_id.to_string(),
            active_state: eff_state.clone(),
        },
        header_badge: "화면 영역",
        header_title: format!("{screen_id} {title}"),
        header_subtitle: format!("상태: {active_state_label} ({eff_state}) · 연결 영역 {}개", slices.len()),
        as_is_hints,
        slices,
    }
}

// -----------------------------------------------------------------------------
// 문서(Doc) 및 단독 설계 항목(Artifact) 렌즈 구축
// -----------------------------------------------------------------------------

fn build_doc_lens(
    doc_path: &str,
    model: &Value,
    files: &BTreeMap<String, String>,
    model_spans: &BTreeMap<String, (usize, usize)>,
    model_total_lines: usize,
) -> ScopedLens {
    let content = files.get(doc_path).map(String::as_str).unwrap_or("");
    let total_lines = count_lines(content);
    let sections = parse_markdown_sections(content);
    let mut slices = Vec::new();
    let mut doc_title = doc_path
        .strip_prefix("design/docs/")
        .unwrap_or(doc_path)
        .trim_end_matches(".md")
        .to_string();

    let mut mentioned_ids: Vec<String> = Vec::new();
    for (ix, sec) in sections.iter().enumerate() {
        if ix == 0 && sec.level == 1 && !sec.heading.is_empty() {
            doc_title = sec.heading.clone();
        }
        let ids_in_sec = extract_all_design_ids(&sec.span.code);
        for id in &ids_in_sec {
            if !mentioned_ids.contains(id) {
                mentioned_ids.push(id.clone());
            }
        }
        let mut links = Vec::new();
        for id in &ids_in_sec {
            if model_contains_id(model, id) {
                links.push(SliceLink {
                    relation: "참조 항목".into(),
                    label: model_short_label(model, id),
                    target_key: format!("model:{id}"),
                    switch_scope: None,
                });
            }
        }
        slices.push(CodeSlice {
            key: format!("md:sec:{ix}"),
            group: SliceGroup::Markup,
            kind: SliceKind::MarkdownSection,
            title: sec.title_label(),
            subtitle: if sec.level <= 1 {
                "문서 머리말 · 도입".into()
            } else {
                format!("H{} 절 영역", sec.level)
            },
            language: "markdown",
            origin_path: doc_path.to_string(),
            start_line: sec.span.start_line,
            end_line: sec.span.end_line,
            total_lines,
            design_id: ids_in_sec.first().cloned(),
            state_id: None,
            is_review_focus: ix == 0,
            code: sec.span.code.clone(),
            links,
            patch: sec.span.to_patch(doc_path),
        });
    }

    // 문서에 언급된 설계 항목 계약 조각만 추출하고 어느 절에서 참조했는지 역추적 고리를 단다
    for id in &mentioned_ids {
        if let Some(mut node_slice) = build_any_model_slice(model, id, model_spans, model_total_lines) {
            for (ix, sec) in sections.iter().enumerate() {
                if sec.span.code.contains(id.as_str()) {
                    node_slice.links.push(SliceLink {
                        relation: "문서 절".into(),
                        label: sec.title_label(),
                        target_key: format!("md:sec:{ix}"),
                        switch_scope: None,
                    });
                }
            }
            if let Some(owner_sc) = owner_screen_of_id(model, id)
                .or_else(|| {
                    let scs = screens_connected_to_id(model, id);
                    (scs.len() == 1).then(|| scs[0].clone())
                })
            {
                let st = effective_screen_state(model, &owner_sc, "");
                node_slice.links.push(SliceLink {
                    relation: "화면 영역으로".into(),
                    label: format!("↗ {}", model_short_label(model, &owner_sc)),
                    target_key: format!("model:{id}"),
                    switch_scope: Some(ScopeAnchor::Screen {
                        screen_id: owner_sc,
                        active_state: st,
                    }),
                });
            }
            slices.push(node_slice);
        }
    }

    ScopedLens {
        anchor: ScopeAnchor::Doc {
            doc_path: doc_path.to_string(),
        },
        header_badge: "문서 영역",
        header_title: doc_title,
        header_subtitle: format!("절 {}개 · 참조 계약 {}개", sections.len(), mentioned_ids.len()),
        as_is_hints: Vec::new(),
        slices,
    }
}

fn build_artifact_lens(
    focus_id: &str,
    model: &Value,
    files: &BTreeMap<String, String>,
    model_spans: &BTreeMap<String, (usize, usize)>,
    model_total_lines: usize,
) -> ScopedLens {
    let mut ids = Vec::new();
    let push_id = |vec: &mut Vec<String>, id: &str| {
        let s = id.trim();
        if !s.is_empty() && !vec.iter().any(|x| x == s) {
            vec.push(s.to_string());
        }
    };
    push_id(&mut ids, focus_id);
    for neighbor in connected_model_neighbors(model, focus_id) {
        push_id(&mut ids, &neighbor);
    }

    let mut slices = Vec::new();
    let mut iface_ids = Vec::new();
    for id in &ids {
        if id.starts_with("IF-") {
            iface_ids.push(id.clone());
        }
        if let Some(mut sl) = build_any_model_slice(model, id, model_spans, model_total_lines) {
            sl.is_review_focus = id == focus_id;
            slices.push(sl);
        }
    }

    // 연결된 화면이 있으면 해당 화면의 호출 요소·스크립트 조각도 함께 넣어 역추적이 끊기지 않게 한다
    let connected_screens = screens_connected_to_id(model, focus_id);
    for sc_id in connected_screens.iter().take(4) {
        if let Some(sc) = find_screen(model, sc_id)
            && let Some(file) = sc.get("file").and_then(Value::as_str)
        {
            let html_path = normalize_logical_screen_file(file);
            if let Some(html) = files.get(&html_path) {
                let parsed = parse_screen_html(html);
                for script in parsed.scripts {
                    if script.span.code.contains(focus_id)
                        || ids.iter().any(|id| id.starts_with("ACT-") && script.span.code.contains(id.as_str()))
                    {
                        let st = effective_screen_state(model, sc_id, "");
                        slices.push(CodeSlice {
                            key: format!("html:script:{sc_id}"),
                            group: SliceGroup::Markup,
                            kind: SliceKind::HtmlScript,
                            title: format!("{sc_id} 동작 스크립트"),
                            subtitle: format!("{html_path} 의 호출 스크립트"),
                            language: "javascript",
                            origin_path: html_path.clone(),
                            start_line: script.span.start_line,
                            end_line: script.span.end_line,
                            total_lines: parsed.total_lines,
                            design_id: Some(sc_id.clone()),
                            state_id: None,
                            is_review_focus: false,
                            code: script.span.code.clone(),
                            links: vec![SliceLink {
                                relation: "화면 영역으로".into(),
                                label: format!("↗ {}", model_short_label(model, sc_id)),
                                target_key: "html:script".into(),
                                switch_scope: Some(ScopeAnchor::Screen {
                                    screen_id: sc_id.clone(),
                                    active_state: st,
                                }),
                            }],
                            patch: script.span.to_patch(&html_path),
                        });
                    }
                }
            }
        }
    }

    let empty_dom = BTreeMap::new();
    let empty_acts = Vec::new();
    let empty_dom_ids = BTreeSet::new();
    populate_graph_links(&mut slices, model, None, &empty_dom, &empty_acts, &empty_dom_ids);

    // 화면에 속한 항목에는 해당 화면 전체 렌즈로 전환하는 고리를 추가한다
    for sl in &mut slices {
        if let Some(did) = sl.design_id.clone()
            && let Some(sc_id) = owner_screen_of_id(model, &did)
        {
            let st = effective_screen_state(model, &sc_id, "");
            sl.links.push(SliceLink {
                relation: "화면 렌즈".into(),
                label: format!("↗ {} 화면 영역 열기", model_short_label(model, &sc_id)),
                target_key: format!("model:{did}"),
                switch_scope: Some(ScopeAnchor::Screen {
                    screen_id: sc_id,
                    active_state: st,
                }),
            });
        }
    }

    let as_is_hints = collect_as_is_hints(model, None, &iface_ids);
    let title = model_short_label(model, focus_id);

    ScopedLens {
        anchor: ScopeAnchor::Artifact {
            focus_id: focus_id.to_string(),
        },
        header_badge: "설계 항목 영역",
        header_title: title,
        header_subtitle: format!("연결된 설계 영역 {}개", slices.len()),
        as_is_hints,
        slices,
    }
}

fn build_asset_lens(path: &str, files: &BTreeMap<String, String>) -> ScopedLens {
    let content = files.get(path).map(String::as_str).unwrap_or("");
    let total_lines = count_lines(content);
    let mut slices = Vec::new();

    if path.ends_with(".md") {
        for (ix, sec) in parse_markdown_sections(content).into_iter().enumerate() {
            slices.push(CodeSlice {
                key: format!("asset:md:{ix}"),
                group: SliceGroup::Markup,
                kind: SliceKind::MarkdownSection,
                title: sec.title_label(),
                subtitle: format!("{path} 절 영역"),
                language: "markdown",
                origin_path: path.to_string(),
                start_line: sec.span.start_line,
                end_line: sec.span.end_line,
                total_lines,
                design_id: None,
                state_id: None,
                is_review_focus: ix == 0,
                code: sec.span.code.clone(),
                links: Vec::new(),
                patch: sec.span.to_patch(path),
            });
        }
    } else {
        // 빈 줄 단락 또는 파일 단위로 영역 분리
        let lang = super::source::language_for_path(path);
        slices.push(CodeSlice {
            key: format!("asset:file:{path}"),
            group: SliceGroup::StyleData,
            kind: SliceKind::AssetSection,
            title: path.strip_prefix("design/").unwrap_or(path).to_string(),
            subtitle: "공통 설계 자산 영역".into(),
            language: lang,
            origin_path: path.to_string(),
            start_line: 1,
            end_line: total_lines.max(1),
            total_lines,
            design_id: None,
            state_id: None,
            is_review_focus: true,
            code: content.trim_end_matches(['\r', '\n']).to_string(),
            links: Vec::new(),
            patch: SlicePatchTarget::TextSpan {
                path: path.to_string(),
                start_byte: 0,
                end_byte: content.trim_end_matches(['\r', '\n']).len(),
                base_indent: String::new(),
                first_line_indented: false,
            },
        });
    }

    ScopedLens {
        anchor: ScopeAnchor::Asset {
            path: path.to_string(),
        },
        header_badge: "공통 자산 영역",
        header_title: path.strip_prefix("design/").unwrap_or(path).to_string(),
        header_subtitle: format!("영역 {}개", slices.len()),
        as_is_hints: Vec::new(),
        slices,
    }
}

// -----------------------------------------------------------------------------
// 양방향 설계 그래프 탐색 고리 생성기
// -----------------------------------------------------------------------------

fn populate_graph_links(
    slices: &mut [CodeSlice],
    model: &Value,
    current_screen_id: Option<&str>,
    element_dom_info: &BTreeMap<String, (Option<String>, Option<String>)>,
    script_emitted_actions: &[String],
    script_dom_ids: &BTreeSet<String>,
) {
    let existing_keys: BTreeSet<String> = slices.iter().map(|s| s.key.clone()).collect();
    let has_script = existing_keys.contains("html:script");

    let push_link = |links: &mut Vec<SliceLink>, rel: &str, label: String, key: String, scope: Option<ScopeAnchor>| {
        if !links.iter().any(|l| l.target_key == key && l.switch_scope == scope) {
            links.push(SliceLink {
                relation: rel.to_string(),
                label,
                target_key: key,
                switch_scope: scope,
            });
        }
    };

    for i in 0..slices.len() {
        let kind = slices[i].kind;
        let design_id = slices[i].design_id.clone();
        let state_id = slices[i].state_id.clone();
        let mut links = slices[i].links.clone();

        match kind {
            SliceKind::HtmlState => {
                if let Some(sid) = &state_id {
                    // 이 상태 안에 들어 있는 화면 항목 마크업들
                    for (el_id, (_, parent_st)) in element_dom_info {
                        if parent_st.as_deref() == Some(sid.as_str()) {
                            let target = format!("html:el:{el_id}");
                            if existing_keys.contains(&target) {
                                push_link(
                                    &mut links,
                                    "포함 항목",
                                    model_short_label(model, el_id),
                                    target,
                                    None,
                                );
                            }
                        }
                    }
                    if let Some(sc_id) = current_screen_id {
                        let sc_key = format!("model:{sc_id}");
                        if existing_keys.contains(&sc_key) {
                            push_link(&mut links, "화면 명세", sc_id.to_string(), sc_key, None);
                        }
                    }
                    if has_script {
                        push_link(&mut links, "동작 JS", "화면 동작 스크립트".into(), "html:script".into(), None);
                    }
                }
            }
            SliceKind::HtmlElement => {
                if let Some(el_id) = &design_id {
                    let spec_key = format!("model:{el_id}");
                    if existing_keys.contains(&spec_key) {
                        push_link(&mut links, "항목 명세", format!("{el_id} 명세"), spec_key, None);
                    }
                    if let Some(st) = &state_id {
                        let st_key = format!("html:state:{st}");
                        if existing_keys.contains(&st_key) {
                            push_link(&mut links, "소속 상태", format!("상태 ({st})"), st_key, None);
                        }
                    }
                    if let Some(el_val) = find_element(model, el_id) {
                        if let Some(act) = el_val.get("action").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            let act_key = format!("model:{act}");
                            if existing_keys.contains(&act_key) {
                                push_link(&mut links, "호출 동작", model_short_label(model, act), act_key, None);
                            }
                            if let Some(act_val) = find_in_top_array(model, "actions", act)
                                && let Some(if_id) = act_val.get("interface").and_then(Value::as_str).filter(|s| !s.is_empty())
                            {
                                let if_key = format!("model:{if_id}");
                                if existing_keys.contains(&if_key) {
                                    push_link(&mut links, "연결 API", model_short_label(model, if_id), if_key, None);
                                }
                            }
                        }
                        if let Some(rules) = el_val.get("rules").and_then(Value::as_array) {
                            for rl in rules.iter().filter_map(Value::as_str) {
                                let rl_key = format!("model:{rl}");
                                if existing_keys.contains(&rl_key) {
                                    push_link(&mut links, "동작 조건", model_short_label(model, rl), rl_key, None);
                                }
                            }
                        }
                    }
                    if has_script
                        && let Some((Some(dom_id), _)) = element_dom_info.get(el_id)
                        && script_dom_ids.contains(dom_id)
                    {
                        push_link(
                            &mut links,
                            "이벤트 JS",
                            format!("<script> #{dom_id}"),
                            "html:script".into(),
                            None,
                        );
                    }
                }
            }
            SliceKind::HtmlScript => {
                for act in script_emitted_actions {
                    let act_key = format!("model:{act}");
                    if existing_keys.contains(&act_key) {
                        push_link(&mut links, "호출 동작", model_short_label(model, act), act_key, None);
                    }
                }
                for (el_id, (dom_id, _)) in element_dom_info {
                    if let Some(did) = dom_id
                        && script_dom_ids.contains(did)
                    {
                        let el_key = format!("html:el:{el_id}");
                        if existing_keys.contains(&el_key) {
                            push_link(&mut links, "제어 요소", format!("{el_id} (#{did})"), el_key, None);
                        }
                    }
                }
                for key in &existing_keys {
                    if let Some(prop) = key.strip_prefix("mock:") {
                        push_link(&mut links, "시연 데이터", format!("Demo.{prop}"), key.clone(), None);
                    }
                }
            }
            SliceKind::MockData => {
                if has_script {
                    push_link(&mut links, "사용 스크립트", "화면 동작 스크립트".into(), "html:script".into(), None);
                }
            }
            SliceKind::CssRule => {
                if let Some(first_state) = slices.iter().find(|s| s.kind == SliceKind::HtmlState && s.is_review_focus) {
                    push_link(&mut links, "화면 마크업", first_state.title.clone(), first_state.key.clone(), None);
                }
            }
            SliceKind::ModelScreen => {
                if let Some(sc_id) = &design_id
                    && let Some(sc) = find_screen(model, sc_id)
                {
                    if let Some(onload) = sc.get("onLoad").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let k = format!("model:{onload}");
                        if existing_keys.contains(&k) {
                            push_link(&mut links, "진입 동작", model_short_label(model, onload), k, None);
                        }
                    }
                    if let Some(states) = sc.get("states").and_then(Value::as_array) {
                        for st in states {
                            if let Some(sid) = st.get("id").and_then(Value::as_str) {
                                let k = format!("html:state:{sid}");
                                if existing_keys.contains(&k) {
                                    let lbl = st.get("label").and_then(Value::as_str).unwrap_or(sid);
                                    push_link(&mut links, "상태 HTML", format!("{lbl} ({sid})"), k, None);
                                }
                            }
                        }
                    }
                }
            }
            SliceKind::ModelElement => {
                if let Some(el_id) = &design_id {
                    let html_key = format!("html:el:{el_id}");
                    if existing_keys.contains(&html_key) {
                        push_link(&mut links, "항목 HTML", format!("{el_id} 마크업"), html_key, None);
                    }
                    if let Some(el) = find_element(model, el_id) {
                        if let Some(act) = el.get("action").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            let k = format!("model:{act}");
                            if existing_keys.contains(&k) {
                                push_link(&mut links, "호출 동작", model_short_label(model, act), k, None);
                            }
                            if let Some(act_val) = find_in_top_array(model, "actions", act)
                                && let Some(if_id) = act_val.get("interface").and_then(Value::as_str).filter(|s| !s.is_empty())
                            {
                                let if_key = format!("model:{if_id}");
                                if existing_keys.contains(&if_key) {
                                    push_link(&mut links, "연결 API", model_short_label(model, if_id), if_key, None);
                                }
                            }
                        }
                        if let Some(fn_id) = el.get("function").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            let k = format!("model:{fn_id}");
                            if existing_keys.contains(&k) {
                                push_link(&mut links, "기능", model_short_label(model, fn_id), k, None);
                            }
                        }
                        if let Some(rules) = el.get("rules").and_then(Value::as_array) {
                            for rl in rules.iter().filter_map(Value::as_str) {
                                let k = format!("model:{rl}");
                                if existing_keys.contains(&k) {
                                    push_link(&mut links, "동작 조건", model_short_label(model, rl), k, None);
                                }
                            }
                        }
                    }
                }
            }
            SliceKind::ModelAction => {
                if let Some(act_id) = &design_id
                    && let Some(act) = find_in_top_array(model, "actions", act_id)
                {
                    if let Some(if_id) = act.get("interface").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let k = format!("model:{if_id}");
                        if existing_keys.contains(&k) {
                            push_link(&mut links, "호출 API", model_short_label(model, if_id), k, None);
                        }
                    }
                    if let Some(fn_id) = act.get("function").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let k = format!("model:{fn_id}");
                        if existing_keys.contains(&k) {
                            push_link(&mut links, "기능", model_short_label(model, fn_id), k, None);
                        }
                    }
                    if let Some(steps) = act.get("steps").and_then(Value::as_array) {
                        for st in steps {
                            if let Some(rules) = st.get("rules").and_then(Value::as_array) {
                                for rl in rules.iter().filter_map(Value::as_str) {
                                    let k = format!("model:{rl}");
                                    if existing_keys.contains(&k) {
                                        push_link(&mut links, "단계 조건", model_short_label(model, rl), k, None);
                                    }
                                }
                            }
                        }
                    }
                    // 역추적: 이 동작을 부르는 화면 항목·스크립트·다른 화면
                    if has_script && script_emitted_actions.iter().any(|a| a == act_id) {
                        push_link(&mut links, "역추적 JS", "Demo.emit 스크립트".into(), "html:script".into(), None);
                    }
                    for (sc_id, caller_el_id) in elements_calling_action(model, act_id) {
                        if Some(sc_id.as_str()) == current_screen_id {
                            let html_k = format!("html:el:{caller_el_id}");
                            let target_k = if existing_keys.contains(&html_k) {
                                html_k
                            } else {
                                format!("model:{caller_el_id}")
                            };
                            if existing_keys.contains(&target_k) {
                                push_link(
                                    &mut links,
                                    "부르는 항목",
                                    model_short_label(model, &caller_el_id),
                                    target_k,
                                    None,
                                );
                            }
                        } else {
                            let st = effective_screen_state(model, &sc_id, "");
                            push_link(
                                &mut links,
                                "다른 화면",
                                format!("↗ {}", model_short_label(model, &caller_el_id)),
                                format!("html:el:{caller_el_id}"),
                                Some(ScopeAnchor::Screen {
                                    screen_id: sc_id,
                                    active_state: st,
                                }),
                            );
                        }
                    }
                }
            }
            SliceKind::ModelInterface => {
                if let Some(if_id) = &design_id
                    && let Some(iface) = find_in_top_array(model, "interfaces", if_id)
                {
                    if let Some(ents) = iface.get("entities").and_then(Value::as_array) {
                        for ent in ents.iter().filter_map(Value::as_str) {
                            let k = format!("model:{ent}");
                            if existing_keys.contains(&k) {
                                push_link(&mut links, "데이터 모델", model_short_label(model, ent), k, None);
                            }
                        }
                    }
                    if let Some(fn_id) = iface.get("function").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let k = format!("model:{fn_id}");
                        if existing_keys.contains(&k) {
                            push_link(&mut links, "기능", model_short_label(model, fn_id), k, None);
                        }
                    }
                    // 역추적: 이 API 를 부르는 ACT-* 와 화면들
                    if let Some(acts) = model.get("actions").and_then(Value::as_array) {
                        for act in acts {
                            if act.get("interface").and_then(Value::as_str) == Some(if_id.as_str())
                                && let Some(act_id) = act.get("id").and_then(Value::as_str)
                            {
                                let k = format!("model:{act_id}");
                                if existing_keys.contains(&k) {
                                    push_link(&mut links, "호출 동작", model_short_label(model, act_id), k, None);
                                }
                                for sc_id in screens_calling_action(model, act_id) {
                                    if Some(sc_id.as_str()) != current_screen_id {
                                        let st = effective_screen_state(model, &sc_id, "");
                                        push_link(
                                            &mut links,
                                            "호출 화면",
                                            format!("↗ {}", model_short_label(model, &sc_id)),
                                            format!("model:{if_id}"),
                                            Some(ScopeAnchor::Screen {
                                                screen_id: sc_id,
                                                active_state: st,
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            SliceKind::ModelEntity => {
                if let Some(ent_id) = &design_id
                    && let Some(ifaces) = model.get("interfaces").and_then(Value::as_array)
                {
                    for iface in ifaces {
                        let uses = iface
                            .get("entities")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(ent_id.as_str())));
                        if uses && let Some(if_id) = iface.get("id").and_then(Value::as_str) {
                            let k = format!("model:{if_id}");
                            if existing_keys.contains(&k) {
                                push_link(&mut links, "사용 API", model_short_label(model, if_id), k, None);
                            }
                        }
                    }
                }
            }
            SliceKind::ModelRule => {
                if let Some(rl_id) = &design_id {
                    // 이 조건을 따르는 현재 화면의 항목들과 호출 동작들
                    if let Some(sc_id) = current_screen_id
                        && let Some(sc) = find_screen(model, sc_id)
                        && let Some(els) = sc.get("elements").and_then(Value::as_array)
                    {
                        for el in els {
                            let has_rl = el
                                .get("rules")
                                .and_then(Value::as_array)
                                .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(rl_id.as_str())));
                            if has_rl && let Some(el_id) = el.get("id").and_then(Value::as_str) {
                                let html_k = format!("html:el:{el_id}");
                                let target_k = if existing_keys.contains(&html_k) {
                                    html_k
                                } else {
                                    format!("model:{el_id}")
                                };
                                if existing_keys.contains(&target_k) {
                                    push_link(&mut links, "적용 항목", model_short_label(model, el_id), target_k, None);
                                }
                            }
                        }
                    }
                    if let Some(acts) = model.get("actions").and_then(Value::as_array) {
                        for act in acts {
                            let has_rl = act
                                .get("steps")
                                .and_then(Value::as_array)
                                .is_some_and(|steps| {
                                    steps.iter().any(|st| {
                                        st.get("rules")
                                            .and_then(Value::as_array)
                                            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(rl_id.as_str())))
                                    })
                                });
                            if has_rl && let Some(act_id) = act.get("id").and_then(Value::as_str) {
                                let k = format!("model:{act_id}");
                                if existing_keys.contains(&k) {
                                    push_link(&mut links, "적용 동작", model_short_label(model, act_id), k, None);
                                }
                            }
                        }
                    }
                }
            }
            SliceKind::ModelFunction => {
                if let Some(fn_id) = &design_id
                    && let Some(func) = find_in_top_array(model, "functions", fn_id)
                    && let Some(reqs) = func.get("requirements").and_then(Value::as_array)
                {
                    for rq in reqs.iter().filter_map(Value::as_str) {
                        let k = format!("model:{rq}");
                        if existing_keys.contains(&k) {
                            push_link(&mut links, "근거 요구사항", model_short_label(model, rq), k, None);
                        }
                    }
                }
            }
            SliceKind::ModelRequirement => {
                if let Some(rq_id) = &design_id
                    && let Some(funcs) = model.get("functions").and_then(Value::as_array)
                {
                    for func in funcs {
                        let uses = func
                            .get("requirements")
                            .and_then(Value::as_array)
                            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(rq_id.as_str())));
                        if uses && let Some(fn_id) = func.get("id").and_then(Value::as_str) {
                            let k = format!("model:{fn_id}");
                            if existing_keys.contains(&k) {
                                push_link(&mut links, "구현 기능", model_short_label(model, fn_id), k, None);
                            }
                        }
                    }
                }
            }
            SliceKind::ModelProcessStep => {
                if let Some(st_id) = &design_id
                    && let Some((_, st)) = find_process_step(model, st_id)
                {
                    if let Some(sc_id) = st.get("screen").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let k = format!("model:{sc_id}");
                        if existing_keys.contains(&k) {
                            push_link(&mut links, "연결 화면", model_short_label(model, sc_id), k, None);
                        }
                    }
                    if let Some(acts) = st.get("actions").and_then(Value::as_array) {
                        for a in acts.iter().filter_map(Value::as_str) {
                            let k = format!("model:{a}");
                            if existing_keys.contains(&k) {
                                push_link(&mut links, "수행 동작", model_short_label(model, a), k, None);
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        slices[i].links = links;
    }
}

// -----------------------------------------------------------------------------
// 부분 편집 병합(Surgical Splice-Back) 엔진
// -----------------------------------------------------------------------------

/// 편집기에서 수정한 코드 조각(`edited_slice`)을 원본 파일 본문(`original_file`)의 정확한 영역에만 병합한 새 파일 전체 문자열을 돌려준다.
pub fn apply_slice_patch(
    original_file: &str,
    patch: &SlicePatchTarget,
    edited_slice: &str,
) -> Result<String, String> {
    match patch {
        SlicePatchTarget::ReadOnly => Err("읽기 전용 영역이라 저장할 수 없습니다".into()),
        SlicePatchTarget::TextSpan {
            start_byte,
            end_byte,
            base_indent,
            first_line_indented,
            ..
        } => splice_text_span(
            original_file,
            *start_byte..*end_byte,
            base_indent,
            *first_line_indented,
            edited_slice,
        ),
        SlicePatchTarget::ModelNode {
            kind,
            id,
            parent_id,
        } => patch_model_node(
            original_file,
            *kind,
            id,
            parent_id.as_deref(),
            edited_slice,
        ),
    }
}

/// 저장 직전에 다시 읽은 파일에 편집한 영역을 합친 결과
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliceMerge {
    /// 그대로 저장해도 된다
    Ready {
        content: String,
        /// 지금 파일에서 이 영역을 가리키는 키(앞에 다른 영역이 늘거나 줄면 처음과 다르다)
        key: String,
        /// 읽어 둔 뒤 같은 파일의 다른 부분이 바뀌었고, 그 내용을 살려 합쳤다
        others_changed: bool,
    },
    /// 이 영역 자체가 그 사이 바뀌었다. 합치면 그 변경을 지우므로 합치지 않았다(`code` 는 지금 파일의 영역 본문)
    Changed { key: String, code: String },
    /// 지금 파일에서 이 영역을 찾지 못했다
    Missing,
}

/// 읽어 둔 원본(`files`)이 아니라 지금 파일(`latest`)에 편집한 영역을 합친다.
///
/// 읽어 둔 원본에 합쳐 파일 전체를 쓰면 그 사이 다른 사람이 고친 내용이 지워진다.
/// `base` 는 편집을 시작할 때 본 이 영역의 본문이다. 지금 파일의 영역이 이것과 다르면 합치지 않고 알린다.
pub fn merge_slice_into_latest(
    lens: &ScopedLens,
    files: &BTreeMap<String, String>,
    key: &str,
    base: &str,
    edited: &str,
    latest: &str,
) -> Result<SliceMerge, String> {
    let Some(opened) = lens.find(key) else {
        return Ok(SliceMerge::Missing);
    };
    let others_changed = files.get(&opened.origin_path).map(String::as_str) != Some(latest);
    let found = if !others_changed {
        Some(opened.clone())
    } else if let SlicePatchTarget::ModelNode { id, .. } = &opened.patch {
        // 다른 항목이 더는 가리키지 않는 항목은 렌즈에서 빠진다. 원본에서 바로 찾는다
        let model: Value = serde_json::from_str(latest)
            .map_err(|e| format!("원본 model.json 을 읽지 못했습니다: {e}"))?;
        build_any_model_slice(&model, id, &locate_model_node_lines(latest), count_lines(latest))
    } else {
        let mut now = files.clone();
        now.insert(opened.origin_path.clone(), latest.to_string());
        locate_slice(lens, &build_scoped_lens(&lens.anchor, &now), opened, base).cloned()
    };
    let Some(target) = found else {
        return Ok(SliceMerge::Missing);
    };
    let content = apply_slice_patch(latest, &target.patch, edited)?;
    // 같은 내용이 이미 들어가 있으면(앞선 저장의 답만 받지 못했을 때 등) 지울 것이 없다
    if target.code != base && content != latest {
        return Ok(SliceMerge::Changed { key: target.key, code: target.code });
    }
    Ok(SliceMerge::Ready { content, key: target.key, others_changed })
}

/// 렌즈를 다시 만든 뒤, 앞선 렌즈의 `key` 가 가리키던 영역의 새 키
pub fn key_after_rebuild(old: &ScopedLens, now: &ScopedLens, key: &str) -> Option<String> {
    let before = old.find(key)?;
    locate_slice(old, now, before, &before.code).map(|s| s.key.clone())
}

/// `now` 에서 `before`(`old` 의 영역)와 같은 영역을 찾는다. 어느 것인지 확실하지 않으면 찾지 않는다. `base` 는 편집을 시작할 때 본 본문이다
fn locate_slice<'a>(old: &ScopedLens, now: &'a ScopedLens, before: &CodeSlice, base: &str) -> Option<&'a CodeSlice> {
    fn peers<'l>(lens: &'l ScopedLens, of: &CodeSlice) -> Vec<&'l CodeSlice> {
        lens.slices.iter().filter(|s| s.kind == of.kind && s.origin_path == of.origin_path).collect()
    }
    let (was, found) = (peers(old, before), peers(now, before));
    match before.kind {
        // 이 영역들의 키는 '몇 번째'로 붙어, 앞에 다른 영역이 늘거나 줄면 같은 키가 다른 영역을 가리킨다. 본문으로 먼저 찾는다
        SliceKind::HtmlScript | SliceKind::CssRule | SliceKind::MarkdownSection => {
            let mut same = found.iter().filter(|s| s.code == base);
            if let Some(hit) = same.next() {
                return same.next().is_none().then_some(*hit);
            }
            if before.kind == SliceKind::HtmlScript {
                // 스크립트는 제목도 번호뿐이다. 개수가 같고 나머지가 그대로일 때만 같은 자리의 것으로 본다
                let at = was.iter().position(|s| s.key == before.key)?;
                let rest_same = was.len() == found.len()
                    && was.iter().zip(&found).enumerate().all(|(ix, (a, b))| ix == at || a.code == b.code);
                return rest_same.then(|| found[at]);
            }
            let titled = |list: &[&CodeSlice]| list.iter().filter(|s| s.title == before.title).count();
            if titled(&was) != 1 || titled(&found) != 1 {
                return None;
            }
            found.into_iter().find(|s| s.title == before.title)
        }
        // 나머지 키에는 상태 · 항목 번호 · 이름이 들어 있다. 같은 번호가 되풀이되는 화면에서는 본문이 그대로인 것을 먼저 고른다
        _ => {
            let same_name = |s: &&CodeSlice| s.key == before.key && s.state_id == before.state_id;
            let was = was.into_iter().filter(same_name).count();
            let named: Vec<&CodeSlice> = found.into_iter().filter(same_name).collect();
            let kept = named.iter().copied().find(|s| s.code == base);
            kept.or_else(|| named.first().copied().filter(|_| named.len() == was))
        }
    }
}

/// 텍스트 파일의 `byte_range` 영역만 기준 들여쓰기를 복원해 교체한다.
pub fn splice_text_span(
    original: &str,
    byte_range: Range<usize>,
    base_indent: &str,
    first_line_indented: bool,
    edited_slice: &str,
) -> Result<String, String> {
    if byte_range.start > byte_range.end
        || byte_range.end > original.len()
        || !original.is_char_boundary(byte_range.start)
        || !original.is_char_boundary(byte_range.end)
    {
        return Err("원본 파일의 영역 범위가 바뀌어 병합할 수 없습니다. 영역을 새로고침하십시오".into());
    }
    let nl = if original.contains("\r\n") { "\r\n" } else { "\n" };
    // 편집기 끝에 덧붙은 여분 줄바꿈 하나는 원래 범위가 줄 끝 개행 직전까지이므로 정리한다
    let trimmed = edited_slice
        .strip_suffix("\r\n")
        .or_else(|| edited_slice.strip_suffix('\n'))
        .unwrap_or(edited_slice);

    let lines: Vec<&str> = trimmed.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut restored = String::with_capacity(trimmed.len() + lines.len() * base_indent.len());
    for (ix, line) in lines.iter().enumerate() {
        if ix > 0 {
            restored.push_str(nl);
        }
        let apply_indent = !line.is_empty() && (ix > 0 || first_line_indented);
        if apply_indent {
            restored.push_str(base_indent);
        }
        restored.push_str(line);
    }

    let mut out = String::with_capacity(original.len() - byte_range.len() + restored.len());
    out.push_str(&original[..byte_range.start]);
    out.push_str(&restored);
    out.push_str(&original[byte_range.end..]);
    Ok(out)
}

/// `design/model.json` 안의 지정된 설계 항목 하나만 고치고 나머지 모든 항목의 서식·줄바꿈을 그대로 유지한다.
pub fn patch_model_node(
    model_json_text: &str,
    kind: ModelNodeKind,
    node_id: &str,
    parent_id: Option<&str>,
    edited_node_json: &str,
) -> Result<String, String> {
    let mut edited_val: Value = serde_json::from_str(edited_node_json).map_err(|err| {
        format!(
            "설계 계약 조각 JSON 문법 오류({}줄 {}칸): {}",
            err.line(),
            err.column(),
            err
        )
    })?;
    let Some(edited_obj) = edited_val.as_object_mut() else {
        return Err("설계 계약 조각은 JSON 객체({ ... })여야 합니다".into());
    };
    let got_id = edited_obj
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if got_id != node_id {
        return Err(format!(
            "영역 편집에서는 항목 번호(\"id\": \"{node_id}\")를 유지해야 합니다(현재 값: \"{got_id}\")"
        ));
    }

    let mut root: Value = serde_json::from_str(model_json_text)
        .map_err(|e| format!("원본 model.json 을 읽지 못했습니다: {e}"))?;

    let replaced = match kind {
        ModelNodeKind::Screen => {
            replace_in_array(&mut root, "screens", node_id, |old| {
                // 화면 명세 조각에서는 하위 elements 배열을 따로 분리해 보여 주므로,
                // 사용자가 elements 키를 직접 넣지 않았다면 기존 elements 배열을 그대로 보존한다.
                if !edited_obj.contains_key("elements")
                    && let Some(existing_elements) = old.get("elements").cloned()
                {
                    edited_obj.insert("elements".into(), existing_elements);
                }
                Value::Object(edited_obj.clone())
            })
        }
        ModelNodeKind::ScreenElement => {
            let mut ok = false;
            if let Some(screens) = root.get_mut("screens").and_then(Value::as_array_mut) {
                for sc in screens {
                    let sc_matches = parent_id.is_none_or(|pid| sc.get("id").and_then(Value::as_str) == Some(pid));
                    if sc_matches
                        && let Some(els) = sc.get_mut("elements").and_then(Value::as_array_mut)
                        && let Some(slot) = els.iter_mut().find(|e| e.get("id").and_then(Value::as_str) == Some(node_id))
                    {
                        *slot = Value::Object(edited_obj.clone());
                        ok = true;
                        break;
                    }
                }
            }
            ok
        }
        ModelNodeKind::ProcessStep => {
            let mut ok = false;
            if let Some(procs) = root.get_mut("processes").and_then(Value::as_array_mut) {
                for p in procs {
                    let p_matches = parent_id.is_none_or(|pid| p.get("id").and_then(Value::as_str) == Some(pid));
                    if p_matches
                        && let Some(steps) = p.get_mut("steps").and_then(Value::as_array_mut)
                        && let Some(slot) = steps.iter_mut().find(|s| s.get("id").and_then(Value::as_str) == Some(node_id))
                    {
                        *slot = Value::Object(edited_obj.clone());
                        ok = true;
                        break;
                    }
                }
            }
            ok
        }
        ModelNodeKind::Action => replace_in_array(&mut root, "actions", node_id, |_| Value::Object(edited_obj.clone())),
        ModelNodeKind::Interface => replace_in_array(&mut root, "interfaces", node_id, |_| Value::Object(edited_obj.clone())),
        ModelNodeKind::Entity => replace_in_array(&mut root, "entities", node_id, |_| Value::Object(edited_obj.clone())),
        ModelNodeKind::Rule => replace_in_array(&mut root, "rules", node_id, |_| Value::Object(edited_obj.clone())),
        ModelNodeKind::Function => replace_in_array(&mut root, "functions", node_id, |_| Value::Object(edited_obj.clone())),
        ModelNodeKind::Requirement => replace_in_array(&mut root, "requirements", node_id, |_| Value::Object(edited_obj.clone())),
    };

    if !replaced {
        return Err(format!("model.json 에서 항목 {node_id} 을(를) 찾지 못해 반영하지 못했습니다"));
    }

    json_edit::patch_preserving_format(model_json_text, &root)
}

fn replace_in_array(
    root: &mut Value,
    array_key: &str,
    node_id: &str,
    make_new: impl FnOnce(&Value) -> Value,
) -> bool {
    let Some(arr) = root.get_mut(array_key).and_then(Value::as_array_mut) else {
        return false;
    };
    let Some(slot) = arr
        .iter_mut()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(node_id))
    else {
        return false;
    };
    let next = make_new(slot);
    *slot = next;
    true
}

// -----------------------------------------------------------------------------
// HTML / CSS / mock.js / Markdown 영역 파서 및 들여쓰기 정규화
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ExtractedSpan {
    start_byte: usize,
    end_byte: usize,
    start_line: usize,
    end_line: usize,
    base_indent: String,
    first_line_indented: bool,
    code: String,
}

impl ExtractedSpan {
    fn to_patch(&self, path: &str) -> SlicePatchTarget {
        SlicePatchTarget::TextSpan {
            path: path.to_string(),
            start_byte: self.start_byte,
            end_byte: self.end_byte,
            base_indent: self.base_indent.clone(),
            first_line_indented: self.first_line_indented,
        }
    }
}

struct ParsedScreenHtml {
    total_lines: usize,
    states: Vec<HtmlStateRegion>,
    elements: Vec<HtmlElementRegion>,
    header_frame: Option<ExtractedSpan>,
    scripts: Vec<HtmlScriptRegion>,
    classes: BTreeSet<String>,
}

struct HtmlStateRegion {
    state_id: String,
    aria_label: Option<String>,
    tag_range: Range<usize>,
    span: ExtractedSpan,
}

struct HtmlElementRegion {
    rid: String,
    tag_name: String,
    dom_id: Option<String>,
    parent_state: Option<String>,
    span: ExtractedSpan,
}

struct HtmlScriptRegion {
    span: ExtractedSpan,
}

#[derive(Debug)]
struct OpenTag {
    name: String,
    start: usize,
    end: usize,
    self_closing: bool,
    attrs: Vec<(String, String)>,
}

impl OpenTag {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_screen_html(src: &str) -> ParsedScreenHtml {
    let line_starts = compute_line_starts(src);
    let total_lines = count_lines(src);
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    let mut classes = BTreeSet::new();
    let mut raw_states: Vec<(String, Option<String>, Range<usize>)> = Vec::new();
    let mut raw_elements: Vec<(String, String, Option<String>, Range<usize>)> = Vec::new();
    let mut scripts: Vec<HtmlScriptRegion> = Vec::new();
    let mut body_open_end: Option<usize> = None;

    while pos < bytes.len() {
        let Some(rel_lt) = src[pos..].find('<') else {
            break;
        };
        let lt = pos + rel_lt;
        if src[lt..].starts_with("<!--") {
            pos = src[lt + 4..]
                .find("-->")
                .map_or(bytes.len(), |end| lt + 4 + end + 3);
            continue;
        }
        if src[lt..].starts_with("<!") || src[lt..].starts_with("<?") || src[lt..].starts_with("</") {
            pos = skip_angle_bracket(src, lt);
            continue;
        }
        let Some(tag) = parse_open_tag(src, lt) else {
            pos = lt + 1;
            continue;
        };

        if let Some(cls) = tag.attr("class") {
            for tok in cls.split_whitespace() {
                if !tok.is_empty() {
                    classes.insert(tok.to_string());
                }
            }
        }

        if tag.name == "body" {
            body_open_end = Some(tag.end);
        }

        if tag.name == "script" {
            let close_pos = find_raw_close_tag(src, tag.end, "script");
            let inner_end = close_pos.unwrap_or(bytes.len());
            let tag_close_end = close_pos
                .map(|c| skip_angle_bracket(src, c))
                .unwrap_or(bytes.len());
            if tag.attr("src").is_none() {
                if let Some(span) = extract_inner_block_span(src, &line_starts, tag.end, inner_end) {
                    // JS 코드 안에서 className = 'list-head' 로 쓰는 클래스도 함께 수집한다
                    collect_js_class_hints(&span.code, &mut classes);
                    scripts.push(HtmlScriptRegion { span });
                }
            }
            pos = tag_close_end;
            continue;
        }

        if tag.name == "style" {
            let close_pos = find_raw_close_tag(src, tag.end, "style");
            pos = close_pos
                .map(|c| skip_angle_bracket(src, c))
                .unwrap_or(bytes.len());
            continue;
        }

        if let Some(state_id) = tag.attr("data-state").map(str::trim).filter(|s| !s.is_empty()) {
            let full_end = find_matching_element_end(src, &tag);
            raw_states.push((
                state_id.to_string(),
                tag.attr("aria-label").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                tag.start..full_end,
            ));
        }

        if let Some(rid) = tag.attr("data-rid").map(str::trim).filter(|s| !s.is_empty()) {
            let full_end = find_matching_element_end(src, &tag);
            raw_elements.push((
                rid.to_string(),
                tag.name.clone(),
                tag.attr("id").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                tag.start..full_end,
            ));
        }

        pos = tag.end;
    }

    let states: Vec<HtmlStateRegion> = raw_states
        .into_iter()
        .map(|(state_id, aria_label, range)| {
            let span = extract_span(src, &line_starts, range.clone());
            HtmlStateRegion {
                state_id,
                aria_label,
                tag_range: range,
                span,
            }
        })
        .collect();

    let elements: Vec<HtmlElementRegion> = raw_elements
        .into_iter()
        .map(|(rid, tag_name, dom_id, range)| {
            let parent_state = states
                .iter()
                .find(|st| st.tag_range.start <= range.start && range.end <= st.tag_range.end)
                .map(|st| st.state_id.clone());
            let span = extract_span(src, &line_starts, range);
            HtmlElementRegion {
                rid,
                tag_name,
                dom_id,
                parent_state,
                span,
            }
        })
        .collect();

    // 첫 상태 섹션 앞쪽(`<body>` 직후 ~ 첫 `<section data-state>` 직전)의 공통 헤더 마크업
    let header_frame = match (body_open_end, states.first()) {
        (Some(b_end), Some(first_st)) if b_end < first_st.span.start_byte => {
            extract_inner_block_span(src, &line_starts, b_end, first_st.span.start_byte)
        }
        _ => None,
    };

    ParsedScreenHtml {
        total_lines,
        states,
        elements,
        header_frame,
        scripts,
        classes,
    }
}

fn collect_js_class_hints(js: &str, out: &mut BTreeSet<String>) {
    for marker in ["className = '", "className = \"", "querySelector('.", "querySelector(\"."] {
        let mut rest = js;
        while let Some(ix) = rest.find(marker) {
            let after = &rest[ix + marker.len()..];
            let quote = if marker.ends_with('\'') { '\'' } else { '"' };
            if let Some(end) = after.find(quote) {
                for tok in after[..end].split_whitespace() {
                    let clean = tok.trim_matches('.');
                    if !clean.is_empty() && clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                        out.insert(clean.to_string());
                    }
                }
            }
            rest = after;
        }
    }
}

fn skip_angle_bracket(src: &str, lt: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = lt + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn parse_open_tag(src: &str, lt: usize) -> Option<OpenTag> {
    let bytes = src.as_bytes();
    let mut i = lt + 1;
    if i >= bytes.len() || !bytes[i].is_ascii_alphabetic() {
        return None;
    }
    let name_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':') {
        i += 1;
    }
    let name = src[name_start..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut self_closing = false;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'>' {
            return Some(OpenTag {
                name,
                start: lt,
                end: i + 1,
                self_closing,
                attrs,
            });
        }
        if bytes[i] == b'/' {
            self_closing = true;
            i += 1;
            continue;
        }
        let attr_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        if i == attr_start {
            i += 1;
            continue;
        }
        let attr_name = src[attr_start..i].to_string();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut attr_val = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                attr_val = src[v_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                attr_val = src[v_start..i].to_string();
            }
        }
        attrs.push((attr_name, attr_val));
    }
    None
}

fn find_raw_close_tag(src: &str, from: usize, tag_name: &str) -> Option<usize> {
    let needle = format!("</{tag_name}");
    let mut cur = from;
    while cur < src.len() {
        let rel = src[cur..].to_ascii_lowercase().find(&needle)?;
        let pos = cur + rel;
        let after = pos + needle.len();
        if src
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
        {
            return Some(pos);
        }
        cur = after;
    }
    None
}

fn find_matching_element_end(src: &str, open: &OpenTag) -> usize {
    if open.self_closing || HTML_VOID_TAGS.contains(&open.name.as_str()) {
        return open.end;
    }
    let bytes = src.as_bytes();
    let mut depth = 1usize;
    let mut pos = open.end;

    while pos < bytes.len() {
        let Some(rel_lt) = src[pos..].find('<') else {
            break;
        };
        let lt = pos + rel_lt;
        if src[lt..].starts_with("<!--") {
            pos = src[lt + 4..]
                .find("-->")
                .map_or(bytes.len(), |end| lt + 4 + end + 3);
            continue;
        }
        if src[lt..].starts_with("</") {
            let mut i = lt + 2;
            let n_start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':') {
                i += 1;
            }
            let close_name = src[n_start..i].to_ascii_lowercase();
            let end_gt = skip_angle_bracket(src, lt);
            if close_name == open.name {
                depth -= 1;
                if depth == 0 {
                    return end_gt;
                }
            }
            pos = end_gt;
            continue;
        }
        if src[lt..].starts_with("<!") || src[lt..].starts_with("<?") {
            pos = skip_angle_bracket(src, lt);
            continue;
        }
        if let Some(inner) = parse_open_tag(src, lt) {
            if inner.name == "script" || inner.name == "style" {
                let close_pos = find_raw_close_tag(src, inner.end, &inner.name);
                pos = close_pos
                    .map(|c| skip_angle_bracket(src, c))
                    .unwrap_or(bytes.len());
                continue;
            }
            if inner.name == open.name && !inner.self_closing && !HTML_VOID_TAGS.contains(&inner.name.as_str()) {
                depth += 1;
            }
            pos = inner.end;
        } else {
            pos = lt + 1;
        }
    }
    bytes.len()
}

/// 태그 바깥 줄들과 맞닿은 범위를 추출하고 공통 앞 들여쓰기를 떼어 낸다.
fn extract_span(src: &str, line_starts: &[usize], range: Range<usize>) -> ExtractedSpan {
    let start_line_idx = line_index_of(line_starts, range.start);
    let end_line_idx = line_index_of(line_starts, range.end.saturating_sub(1).max(range.start));

    let line_begin = line_starts[start_line_idx];
    let line_finish = line_end_without_newline(src, line_starts, end_line_idx);

    let only_ws_before = src[line_begin..range.start]
        .bytes()
        .all(|b| b == b' ' || b == b'\t');
    let only_ws_after = src[range.end..line_finish]
        .bytes()
        .all(|b| b == b' ' || b == b'\t');

    if only_ws_before && only_ws_after {
        let raw = &src[line_begin..line_finish];
        let (base_indent, code) = strip_common_indent(raw);
        ExtractedSpan {
            start_byte: line_begin,
            end_byte: line_finish,
            start_line: start_line_idx + 1,
            end_line: end_line_idx + 1,
            base_indent,
            first_line_indented: true,
            code,
        }
    } else {
        let raw = &src[range.start..range.end];
        let lead_ws_len = src[line_begin..range.start]
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        let base_indent = src[line_begin..line_begin + lead_ws_len].to_string();
        let code = strip_subsequent_indent(raw, &base_indent);
        ExtractedSpan {
            start_byte: range.start,
            end_byte: range.end,
            start_line: start_line_idx + 1,
            end_line: end_line_idx + 1,
            base_indent,
            first_line_indented: false,
            code,
        }
    }
}

/// `<script> ... </script>` 처럼 바깥 여닫는 태그를 제외한 안쪽 줄 블록만 추출한다.
fn extract_inner_block_span(
    src: &str,
    line_starts: &[usize],
    inner_from: usize,
    inner_to: usize,
) -> Option<ExtractedSpan> {
    if inner_from >= inner_to {
        return None;
    }
    let slice = &src[inner_from..inner_to];
    if slice.trim().is_empty() {
        return None;
    }
    // 여는 태그 뒤의 첫 줄바꿈 다음부터, 닫는 태그 앞 줄의 공백 직전까지를 줄 단위로 잡는다
    let first_nl = slice.find('\n');
    let last_nl = slice.rfind('\n');
    if let (Some(fnl), Some(lnl)) = (first_nl, last_nl)
        && fnl < lnl
        && slice[..fnl].trim().is_empty()
        && slice[lnl + 1..].bytes().all(|b| b == b' ' || b == b'\t' || b == b'\r')
    {
        let body_start = inner_from + fnl + 1;
        let mut body_end = inner_from + lnl;
        if body_end > body_start && src.as_bytes()[body_end - 1] == b'\r' {
            body_end -= 1;
        }
        if body_start <= body_end && !src[body_start..body_end].trim().is_empty() {
            let start_line = line_index_of(line_starts, body_start) + 1;
            let end_line = line_index_of(line_starts, body_end.saturating_sub(1).max(body_start)) + 1;
            let (base_indent, code) = strip_common_indent(&src[body_start..body_end]);
            return Some(ExtractedSpan {
                start_byte: body_start,
                end_byte: body_end,
                start_line,
                end_line,
                base_indent,
                first_line_indented: true,
                code,
            });
        }
    }
    Some(extract_span(src, line_starts, inner_from..inner_to))
}

// ---- CSS 매칭 단락 추출 ------------------------------------------------------

struct CssStanzaSlice {
    summary: String,
    matched_classes: Vec<String>,
    total_lines: usize,
    span: ExtractedSpan,
}

fn extract_matching_css_stanzas(css: &str, used_classes: &BTreeSet<String>) -> Vec<CssStanzaSlice> {
    let line_starts = compute_line_starts(css);
    let total_lines = count_lines(css);
    let mut stanzas: Vec<Range<usize>> = Vec::new();

    // 빈 줄 기준으로 최상위 CSS 단락(중괄호 깊이 0 에서 나뉘는 블록 묶음)을 가른다
    let bytes = css.as_bytes();
    let mut brace_depth = 0usize;
    let mut in_comment = false;
    let mut quote: Option<u8> = None;
    let mut cur_start: Option<usize> = None;

    for (line_idx, &l_start) in line_starts.iter().enumerate() {
        let l_end = line_end_without_newline(css, &line_starts, line_idx);
        let line = &css[l_start..l_end];
        let trimmed = line.trim();

        if brace_depth == 0 && !in_comment && quote.is_none() && trimmed.is_empty() {
            if let Some(st) = cur_start.take() {
                let prev_end = line_end_without_newline(css, &line_starts, line_idx.saturating_sub(1));
                if st < prev_end {
                    stanzas.push(st..prev_end);
                }
            }
            continue;
        }
        if cur_start.is_none() && !trimmed.is_empty() {
            cur_start = Some(l_start);
        }

        let mut i = l_start;
        while i < l_end {
            if in_comment {
                if i + 1 < l_end && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    in_comment = false;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if let Some(q) = quote {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(l_end);
                    continue;
                }
                if bytes[i] == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if i + 1 < l_end && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                in_comment = true;
                i += 2;
                continue;
            }
            match bytes[i] {
                b'"' | b'\'' => quote = Some(bytes[i]),
                b'{' => brace_depth += 1,
                b'}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
    }
    if let Some(st) = cur_start.take() {
        let end = css.trim_end_matches(['\r', '\n']).len();
        if st < end {
            stanzas.push(st..end);
        }
    }

    let mut out = Vec::new();
    for range in stanzas {
        let block = &css[range.clone()];
        // 선택자 영역(`{` 앞부분들)에서 클래스 토큰을 모아 이 화면의 클래스와 교집합을 구한다
        let mut matched = Vec::new();
        for rule_part in block.split('}') {
            let selector = rule_part.split('{').next().unwrap_or("");
            for cap in CLASS_TOKEN_RE.captures_iter(selector) {
                let cls = &cap[1];
                if used_classes.contains(cls) && !matched.iter().any(|m| m == cls) {
                    matched.push(cls.to_string());
                }
            }
        }
        if matched.is_empty() {
            continue;
        }
        let summary = matched
            .iter()
            .take(3)
            .map(|c| format!(".{c}"))
            .collect::<Vec<_>>()
            .join(" · ");
        let summary = if matched.len() > 3 {
            format!("{summary} 외 {}", matched.len() - 3)
        } else {
            summary
        };
        let span = extract_span(css, &line_starts, range);
        out.push(CssStanzaSlice {
            summary,
            matched_classes: matched,
            total_lines,
            span,
        });
    }
    out
}

// ---- mock.js 데이터 선언 추출 ------------------------------------------------

struct MockDeclSlice {
    name: String,
    total_lines: usize,
    span: ExtractedSpan,
}

fn extract_mock_declarations(mock_js: &str, props: &[String]) -> Vec<MockDeclSlice> {
    let line_starts = compute_line_starts(mock_js);
    let total_lines = count_lines(mock_js);
    let mut out = Vec::new();

    for prop in props {
        for kw in ["const ", "let ", "var "] {
            let pat = format!("{kw}{prop}");
            let mut search_from = 0usize;
            let mut found_range: Option<Range<usize>> = None;
            while let Some(rel) = mock_js[search_from..].find(&pat) {
                let pos = search_from + rel;
                let after = pos + pat.len();
                let next_ok = mock_js[after..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || c == '=');
                if next_ok {
                    let end = find_js_statement_end(mock_js, after);
                    found_range = Some(pos..end);
                    break;
                }
                search_from = after;
            }
            if let Some(range) = found_range {
                let span = extract_span(mock_js, &line_starts, range);
                out.push(MockDeclSlice {
                    name: prop.clone(),
                    total_lines,
                    span,
                });
                break;
            }
        }
    }
    out
}

fn find_js_statement_end(src: &str, from: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = from;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i = (i + 2).min(bytes.len());
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && b == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && b == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'[' | b'{' | b'(' => depth += 1,
            b']' | b'}' | b')' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

// ---- Markdown 절(섹션) 추출 --------------------------------------------------

struct MarkdownSectionRegion {
    level: u8,
    heading: String,
    span: ExtractedSpan,
}

impl MarkdownSectionRegion {
    fn title_label(&self) -> String {
        if self.heading.is_empty() {
            "머리말".into()
        } else {
            self.heading.clone()
        }
    }
}

fn parse_markdown_sections(md: &str) -> Vec<MarkdownSectionRegion> {
    let line_starts = compute_line_starts(md);
    let mut headings: Vec<(usize, u8, String)> = Vec::new();
    let mut in_fence = false;

    for (idx, &l_start) in line_starts.iter().enumerate() {
        let l_end = line_end_without_newline(md, &line_starts, idx);
        let line = &md[l_start..l_end];
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        for (hashes, level) in [("### ", 3u8), ("## ", 2u8), ("# ", 1u8)] {
            if let Some(rest) = line.strip_prefix(hashes) {
                headings.push((idx, level, rest.trim().to_string()));
                break;
            }
        }
    }

    if headings.is_empty() {
        let end = md.trim_end_matches(['\r', '\n']).len();
        if end == 0 {
            return Vec::new();
        }
        return vec![MarkdownSectionRegion {
            level: 1,
            heading: "문서 본문".into(),
            span: extract_span(md, &line_starts, 0..end),
        }];
    }

    let mut out = Vec::new();
    for (pos, (line_idx, level, heading)) in headings.iter().enumerate() {
        let start_byte = if pos == 0 { 0 } else { line_starts[*line_idx] };
        let next_line_idx = headings
            .get(pos + 1)
            .map(|(n_idx, _, _)| *n_idx)
            .unwrap_or(line_starts.len());
        // 다음 절 직전의 빈 줄들은 다음 절과의 경계로 그대로 두어 부분 저장할 때 절 사이 여백이 깨지지 않게 한다
        let mut end_idx = next_line_idx.saturating_sub(1);
        while end_idx > *line_idx {
            let ls = line_starts[end_idx];
            let le = line_end_without_newline(md, &line_starts, end_idx);
            if md[ls..le].trim().is_empty() {
                end_idx -= 1;
            } else {
                break;
            }
        }
        let end_byte = line_end_without_newline(md, &line_starts, end_idx);
        if start_byte <= end_byte {
            out.push(MarkdownSectionRegion {
                level: *level,
                heading: heading.clone(),
                span: extract_span(md, &line_starts, start_byte..end_byte),
            });
        }
    }
    out
}

// -----------------------------------------------------------------------------
// model.json 조회 · 줄 위치 매핑 · AS-IS 힌트 도우미
// -----------------------------------------------------------------------------

fn pretty_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

fn find_screen<'a>(model: &'a Value, id: &str) -> Option<&'a Value> {
    find_in_top_array(model, "screens", id)
}

fn find_in_top_array<'a>(model: &'a Value, key: &str, id: &str) -> Option<&'a Value> {
    model
        .get(key)
        .and_then(Value::as_array)?
        .iter()
        .find(|v| v.get("id").and_then(Value::as_str) == Some(id))
}

fn find_element<'a>(model: &'a Value, el_id: &str) -> Option<&'a Value> {
    model
        .get("screens")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|s| s.get("elements").and_then(Value::as_array))
        .flatten()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(el_id))
}

fn find_process_step<'a>(model: &'a Value, step_id: &str) -> Option<(&'a str, &'a Value)> {
    for p in model.get("processes").and_then(Value::as_array)? {
        let pid = p.get("id").and_then(Value::as_str).unwrap_or("");
        if let Some(steps) = p.get("steps").and_then(Value::as_array)
            && let Some(st) = steps.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(step_id))
        {
            return Some((pid, st));
        }
    }
    None
}

fn effective_screen_state(model: &Value, screen_id: &str, requested: &str) -> String {
    let Some(sc) = find_screen(model, screen_id) else {
        return if requested.is_empty() {
            "normal".into()
        } else {
            requested.to_string()
        };
    };
    let states = sc.get("states").and_then(Value::as_array);
    if !requested.is_empty()
        && states.is_some_and(|arr| arr.iter().any(|s| s.get("id").and_then(Value::as_str) == Some(requested)))
    {
        return requested.to_string();
    }
    states
        .and_then(|arr| arr.first())
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("normal")
        .to_string()
}

fn screen_for_file(model: &Value, logical_path: &str) -> Option<String> {
    for sc in model.get("screens").and_then(Value::as_array)? {
        let Some(file) = sc.get("file").and_then(Value::as_str) else { continue };
        if normalize_logical_screen_file(file) == logical_path {
            return sc.get("id").and_then(Value::as_str).map(str::to_string);
        }
    }
    None
}

fn screen_for_step(model: &Value, step_id: &str) -> Option<(String, String)> {
    let (_, st) = find_process_step(model, step_id)?;
    let sc_id = st.get("screen").and_then(Value::as_str)?.trim();
    if sc_id.is_empty() || find_screen(model, sc_id).is_none() {
        return None;
    }
    let state = effective_screen_state(model, sc_id, "");
    Some((sc_id.to_string(), state))
}

fn owner_screen_of_id(model: &Value, id: &str) -> Option<String> {
    if find_screen(model, id).is_some() {
        return Some(id.to_string());
    }
    for sc in model.get("screens").and_then(Value::as_array)? {
        let sc_id = sc.get("id").and_then(Value::as_str)?;
        if sc
            .get("elements")
            .and_then(Value::as_array)
            .is_some_and(|els| els.iter().any(|e| e.get("id").and_then(Value::as_str) == Some(id)))
        {
            return Some(sc_id.to_string());
        }
    }
    None
}

fn elements_calling_action(model: &Value, act_id: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(screens) = model.get("screens").and_then(Value::as_array) else {
        return out;
    };
    for sc in screens {
        let Some(sc_id) = sc.get("id").and_then(Value::as_str) else { continue };
        if let Some(els) = sc.get("elements").and_then(Value::as_array) {
            for el in els {
                if el.get("action").and_then(Value::as_str) == Some(act_id)
                    && let Some(el_id) = el.get("id").and_then(Value::as_str)
                {
                    out.push((sc_id.to_string(), el_id.to_string()));
                }
            }
        }
    }
    out
}

fn screens_calling_action(model: &Value, act_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(screens) = model.get("screens").and_then(Value::as_array) else {
        return out;
    };
    for sc in screens {
        let Some(sc_id) = sc.get("id").and_then(Value::as_str) else { continue };
        let on_load = sc.get("onLoad").and_then(Value::as_str) == Some(act_id);
        let on_el = sc
            .get("elements")
            .and_then(Value::as_array)
            .is_some_and(|els| els.iter().any(|e| e.get("action").and_then(Value::as_str) == Some(act_id)));
        if (on_load || on_el) && !out.iter().any(|x| x == sc_id) {
            out.push(sc_id.to_string());
        }
    }
    out
}

fn screens_connected_to_id(model: &Value, id: &str) -> Vec<String> {
    if let Some(sc_id) = owner_screen_of_id(model, id) {
        return vec![sc_id];
    }
    let mut out = Vec::new();
    let mut push = |sc_id: String| {
        if !out.contains(&sc_id) {
            out.push(sc_id);
        }
    };
    if id.starts_with("ACT-") {
        for sc in screens_calling_action(model, id) {
            push(sc);
        }
    } else if id.starts_with("IF-") {
        if let Some(acts) = model.get("actions").and_then(Value::as_array) {
            for act in acts {
                if act.get("interface").and_then(Value::as_str) == Some(id)
                    && let Some(act_id) = act.get("id").and_then(Value::as_str)
                {
                    for sc in screens_calling_action(model, act_id) {
                        push(sc);
                    }
                }
            }
        }
    } else if id.starts_with("RL-")
        && let Some(screens) = model.get("screens").and_then(Value::as_array)
    {
        for sc in screens {
            let Some(sc_id) = sc.get("id").and_then(Value::as_str) else { continue };
            let uses = sc
                .get("elements")
                .and_then(Value::as_array)
                .is_some_and(|els| {
                    els.iter().any(|e| {
                        e.get("rules")
                            .and_then(Value::as_array)
                            .is_some_and(|rs| rs.iter().any(|r| r.as_str() == Some(id)))
                    })
                });
            if uses {
                push(sc_id.to_string());
            }
        }
    }
    out
}

fn model_contains_id(model: &Value, id: &str) -> bool {
    if owner_screen_of_id(model, id).is_some() || find_process_step(model, id).is_some() {
        return true;
    }
    [
        "actions",
        "interfaces",
        "entities",
        "rules",
        "functions",
        "requirements",
    ]
    .iter()
    .any(|key| find_in_top_array(model, key, id).is_some())
}

fn first_model_id(model: &Value) -> Option<String> {
    for key in ["interfaces", "actions", "entities", "rules", "functions", "requirements"] {
        if let Some(id) = model
            .get(key)
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|v| v.get("id"))
            .and_then(Value::as_str)
        {
            return Some(id.to_string());
        }
    }
    None
}

fn model_short_label(model: &Value, id: &str) -> String {
    if let Some(sc) = find_screen(model, id) {
        let t = sc.get("title").and_then(Value::as_str).unwrap_or("");
        return format!("{id} {t}").trim().to_string();
    }
    if let Some(el) = find_element(model, id) {
        let t = el.get("label").and_then(Value::as_str).unwrap_or("");
        return format!("{id} {t}").trim().to_string();
    }
    if let Some((_, st)) = find_process_step(model, id) {
        let t = st.get("text").and_then(Value::as_str).unwrap_or("");
        return format!("{id} {}", clip_chars(t, 20)).trim().to_string();
    }
    for (key, field) in [
        ("actions", "label"),
        ("interfaces", "name"),
        ("entities", "name"),
        ("rules", "name"),
        ("functions", "name"),
        ("requirements", "text"),
    ] {
        if let Some(v) = find_in_top_array(model, key, id) {
            if key == "interfaces" {
                let m = v.get("method").and_then(Value::as_str).unwrap_or("");
                let p = v.get("path").and_then(Value::as_str).unwrap_or("");
                if !m.is_empty() || !p.is_empty() {
                    return format!("{id} {m} {p}").trim().to_string();
                }
            }
            let t = v.get(field).and_then(Value::as_str).unwrap_or("");
            return format!("{id} {}", clip_chars(t, 22)).trim().to_string();
        }
    }
    id.to_string()
}

fn make_top_model_slice(
    node_kind: ModelNodeKind,
    slice_kind: SliceKind,
    val: &Value,
    model_spans: &BTreeMap<String, (usize, usize)>,
    model_total_lines: usize,
) -> CodeSlice {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let (start_line, end_line) = model_spans.get(id).copied().unwrap_or((1, 1));
    let (name_part, sub): (String, String) = match slice_kind {
        SliceKind::ModelAction => (
            val.get("label").and_then(Value::as_str).unwrap_or("").to_string(),
            val.get("trigger")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|t| format!("호출 계기: {}", clip_chars(t, 32)))
                .unwrap_or_else(|| "호출 흐름 · 처리 단계".into()),
        ),
        SliceKind::ModelInterface => {
            let method = val.get("method").and_then(Value::as_str).unwrap_or("");
            let path = val.get("path").and_then(Value::as_str).unwrap_or("");
            (
                val.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                format!("{method} {path}").trim().to_string(),
            )
        }
        SliceKind::ModelEntity => (
            val.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            val.get("table")
                .and_then(Value::as_str)
                .map(|t| format!("테이블 {t}"))
                .unwrap_or_else(|| "데이터 모델".into()),
        ),
        SliceKind::ModelRule => (
            val.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            val.get("status").and_then(Value::as_str).unwrap_or("동작 조건").to_string(),
        ),
        SliceKind::ModelFunction => (
            val.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            val.get("actor")
                .and_then(Value::as_str)
                .map(|a| format!("수행 주체: {a}"))
                .unwrap_or_else(|| "기능 정의".into()),
        ),
        SliceKind::ModelRequirement => (
            clip_chars(val.get("text").and_then(Value::as_str).unwrap_or(""), 22),
            val.get("source")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, 34))
                .unwrap_or_else(|| "요구사항".into()),
        ),
        _ => (String::new(), slice_kind.badge().to_string()),
    };

    let title = if name_part.is_empty() {
        id.to_string()
    } else {
        format!("{id} {name_part}")
    };

    CodeSlice {
        key: format!("model:{id}"),
        group: SliceGroup::Contract,
        kind: slice_kind,
        title,
        subtitle: sub,
        language: "json",
        origin_path: "design/model.json".into(),
        start_line,
        end_line,
        total_lines: model_total_lines,
        design_id: Some(id.to_string()),
        state_id: None,
        is_review_focus: false,
        code: pretty_json(val),
        links: Vec::new(),
        patch: SlicePatchTarget::ModelNode {
            kind: node_kind,
            id: id.to_string(),
            parent_id: None,
        },
    }
}

fn build_any_model_slice(
    model: &Value,
    id: &str,
    model_spans: &BTreeMap<String, (usize, usize)>,
    model_total_lines: usize,
) -> Option<CodeSlice> {
    if let Some(sc) = find_screen(model, id) {
        let title = sc.get("title").and_then(Value::as_str).unwrap_or(id);
        let mut sc_header = sc.clone();
        if let Some(obj) = sc_header.as_object_mut() {
            obj.shift_remove("elements");
        }
        let (s, e) = model_spans.get(id).copied().unwrap_or((1, 1));
        return Some(CodeSlice {
            key: format!("model:{id}"),
            group: SliceGroup::Contract,
            kind: SliceKind::ModelScreen,
            title: format!("{id} {title}"),
            subtitle: "화면 명세".into(),
            language: "json",
            origin_path: "design/model.json".into(),
            start_line: s,
            end_line: e,
            total_lines: model_total_lines,
            design_id: Some(id.to_string()),
            state_id: None,
            is_review_focus: false,
            code: pretty_json(&sc_header),
            links: Vec::new(),
            patch: SlicePatchTarget::ModelNode {
                kind: ModelNodeKind::Screen,
                id: id.to_string(),
                parent_id: None,
            },
        });
    }
    if let Some(owner_sc) = owner_screen_of_id(model, id)
        && let Some(el) = find_element(model, id)
    {
        let label = el.get("label").and_then(Value::as_str).unwrap_or("");
        let (s, e) = model_spans.get(id).copied().unwrap_or((1, 1));
        return Some(CodeSlice {
            key: format!("model:{id}"),
            group: SliceGroup::Contract,
            kind: SliceKind::ModelElement,
            title: format!("{id} {label}").trim().to_string(),
            subtitle: format!("{owner_sc} 화면 항목 명세"),
            language: "json",
            origin_path: "design/model.json".into(),
            start_line: s,
            end_line: e,
            total_lines: model_total_lines,
            design_id: Some(id.to_string()),
            state_id: None,
            is_review_focus: false,
            code: pretty_json(el),
            links: Vec::new(),
            patch: SlicePatchTarget::ModelNode {
                kind: ModelNodeKind::ScreenElement,
                id: id.to_string(),
                parent_id: Some(owner_sc),
            },
        });
    }
    if let Some((pid, st)) = find_process_step(model, id) {
        let text = st.get("text").and_then(Value::as_str).unwrap_or("");
        let (s, e) = model_spans.get(id).copied().unwrap_or((1, 1));
        return Some(CodeSlice {
            key: format!("model:{id}"),
            group: SliceGroup::Contract,
            kind: SliceKind::ModelProcessStep,
            title: format!("{id} {}", clip_chars(text, 24)),
            subtitle: format!("{pid} 프로세스 단계"),
            language: "json",
            origin_path: "design/model.json".into(),
            start_line: s,
            end_line: e,
            total_lines: model_total_lines,
            design_id: Some(id.to_string()),
            state_id: None,
            is_review_focus: false,
            code: pretty_json(st),
            links: Vec::new(),
            patch: SlicePatchTarget::ModelNode {
                kind: ModelNodeKind::ProcessStep,
                id: id.to_string(),
                parent_id: Some(pid.to_string()),
            },
        });
    }
    for (arr, nk, sk) in [
        ("actions", ModelNodeKind::Action, SliceKind::ModelAction),
        ("interfaces", ModelNodeKind::Interface, SliceKind::ModelInterface),
        ("entities", ModelNodeKind::Entity, SliceKind::ModelEntity),
        ("rules", ModelNodeKind::Rule, SliceKind::ModelRule),
        ("functions", ModelNodeKind::Function, SliceKind::ModelFunction),
        ("requirements", ModelNodeKind::Requirement, SliceKind::ModelRequirement),
    ] {
        if let Some(v) = find_in_top_array(model, arr, id) {
            return Some(make_top_model_slice(nk, sk, v, model_spans, model_total_lines));
        }
    }
    None
}

fn connected_model_neighbors(model: &Value, focus_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |s: &str| {
        let t = s.trim();
        if !t.is_empty() && t != focus_id && !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    };

    if let Some((_, st)) = find_process_step(model, focus_id) {
        if let Some(sc) = st.get("screen").and_then(Value::as_str) {
            push(sc);
        }
        if let Some(acts) = st.get("actions").and_then(Value::as_array) {
            for a in acts.iter().filter_map(Value::as_str) {
                push(a);
                if let Some(act) = find_in_top_array(model, "actions", a)
                    && let Some(if_id) = act.get("interface").and_then(Value::as_str)
                {
                    push(if_id);
                }
            }
        }
        if let Some(fns) = st.get("functions").and_then(Value::as_array) {
            for f in fns.iter().filter_map(Value::as_str) {
                push(f);
                if let Some(func) = find_in_top_array(model, "functions", f)
                    && let Some(reqs) = func.get("requirements").and_then(Value::as_array)
                {
                    for rq in reqs.iter().filter_map(Value::as_str) {
                        push(rq);
                    }
                }
            }
        }
    }

    if let Some(act) = find_in_top_array(model, "actions", focus_id) {
        if let Some(if_id) = act.get("interface").and_then(Value::as_str) {
            push(if_id);
            if let Some(iface) = find_in_top_array(model, "interfaces", if_id)
                && let Some(ents) = iface.get("entities").and_then(Value::as_array)
            {
                for ent in ents.iter().filter_map(Value::as_str) {
                    push(ent);
                }
            }
        }
        if let Some(fn_id) = act.get("function").and_then(Value::as_str) {
            push(fn_id);
        }
        if let Some(steps) = act.get("steps").and_then(Value::as_array) {
            for st in steps {
                if let Some(rules) = st.get("rules").and_then(Value::as_array) {
                    for rl in rules.iter().filter_map(Value::as_str) {
                        push(rl);
                    }
                }
            }
        }
        for (sc_id, el_id) in elements_calling_action(model, focus_id) {
            push(&sc_id);
            push(&el_id);
        }
    }

    if let Some(iface) = find_in_top_array(model, "interfaces", focus_id) {
        if let Some(ents) = iface.get("entities").and_then(Value::as_array) {
            for ent in ents.iter().filter_map(Value::as_str) {
                push(ent);
            }
        }
        if let Some(fn_id) = iface.get("function").and_then(Value::as_str) {
            push(fn_id);
        }
        if let Some(acts) = model.get("actions").and_then(Value::as_array) {
            for act in acts {
                if act.get("interface").and_then(Value::as_str) == Some(focus_id)
                    && let Some(act_id) = act.get("id").and_then(Value::as_str)
                {
                    push(act_id);
                    for (sc_id, el_id) in elements_calling_action(model, act_id) {
                        push(&sc_id);
                        push(&el_id);
                    }
                }
            }
        }
    }

    if find_in_top_array(model, "entities", focus_id).is_some()
        && let Some(ifaces) = model.get("interfaces").and_then(Value::as_array)
    {
        for iface in ifaces {
            let uses = iface
                .get("entities")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(focus_id)));
            if uses && let Some(if_id) = iface.get("id").and_then(Value::as_str) {
                push(if_id);
            }
        }
    }

    if find_in_top_array(model, "rules", focus_id).is_some() {
        for sc_id in screens_connected_to_id(model, focus_id) {
            push(&sc_id);
        }
    }

    if let Some(func) = find_in_top_array(model, "functions", focus_id)
        && let Some(reqs) = func.get("requirements").and_then(Value::as_array)
    {
        for rq in reqs.iter().filter_map(Value::as_str) {
            push(rq);
        }
    }

    if find_in_top_array(model, "requirements", focus_id).is_some()
        && let Some(funcs) = model.get("functions").and_then(Value::as_array)
    {
        for func in funcs {
            let uses = func
                .get("requirements")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(focus_id)));
            if uses && let Some(fn_id) = func.get("id").and_then(Value::as_str) {
                push(fn_id);
            }
        }
    }

    out
}

fn collect_as_is_hints(
    model: &Value,
    screen: Option<&Value>,
    interface_ids: &[String],
) -> Vec<AsIsHint> {
    let mut out = Vec::new();
    if let Some(sc) = screen
        && let Some(sc_id) = sc.get("id").and_then(Value::as_str)
    {
        let src = sc
            .pointer("/internal/asIsSource")
            .and_then(Value::as_str)
            .or_else(|| sc.get("asIsSource").and_then(Value::as_str))
            .unwrap_or("")
            .trim();
        if let Some((file, line)) = parse_file_and_line(src) {
            out.push(AsIsHint {
                owner_key: format!("model:{sc_id}"),
                owner_label: format!("{sc_id} 화면 AS-IS"),
                file,
                line,
                note: src.to_string(),
            });
        }
    }
    for if_id in interface_ids {
        let Some(iface) = find_in_top_array(model, "interfaces", if_id) else { continue };
        let Some(as_is) = iface.get("asIs") else { continue };
        if let Some(s) = as_is.as_str() {
            if let Some((file, line)) = parse_file_and_line(s) {
                out.push(AsIsHint {
                    owner_key: format!("model:{if_id}"),
                    owner_label: format!("{if_id} API AS-IS"),
                    file,
                    line,
                    note: s.trim().to_string(),
                });
            }
            continue;
        }
        let inner = as_is.get("internal");
        let file = inner
            .and_then(|i| i.get("file"))
            .or_else(|| as_is.get("file"))
            .or_else(|| as_is.get("source"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let line = inner
            .and_then(|i| i.get("line"))
            .or_else(|| as_is.get("line"))
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .map(|n| n as usize);
        let handler = inner
            .and_then(|i| i.get("handler"))
            .or_else(|| as_is.get("handler"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if let Some(f) = file {
            let (clean_file, parsed_line) = parse_file_and_line(f).unwrap_or_else(|| (f.to_string(), None));
            out.push(AsIsHint {
                owner_key: format!("model:{if_id}"),
                owner_label: format!("{if_id} API AS-IS"),
                file: clean_file,
                line: line.or(parsed_line),
                note: if handler.is_empty() {
                    f.to_string()
                } else {
                    format!("{f} · {handler}")
                },
            });
        }
    }
    out
}

fn parse_file_and_line(raw: &str) -> Option<(String, Option<usize>)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // "GET /old (src/foo/Bar.java:42)" 형태면 괄호 안 경로를 꺼낸다
    let candidate = if let (Some(l), Some(r)) = (raw.find('('), raw.rfind(')'))
        && l + 1 < r
    {
        raw[l + 1..r].split_whitespace().next().unwrap_or("")
    } else {
        raw.split_whitespace().next().unwrap_or("")
    };
    if !candidate.contains('/') && !candidate.contains('.') {
        return None;
    }
    if let Some((path, num)) = candidate.rsplit_once(':')
        && let Ok(n) = num.parse::<usize>()
    {
        return Some((path.trim().to_string(), (n > 0).then_some(n)));
    }
    Some((candidate.trim().to_string(), None))
}

/// 로컬 AS-IS 파일 본문에서 기준 줄 주변(`±22`줄)만 읽기 전용 근거 영역 조각으로 뽑는다.
pub fn make_as_is_slice(hint: &AsIsHint, index: usize, content: &str) -> CodeSlice {
    let all_lines: Vec<&str> = content.lines().collect();
    let total = all_lines.len().max(1);
    let center = hint.line.unwrap_or(1).clamp(1, total);
    let start_line = center.saturating_sub(15).max(1);
    let end_line = (start_line + 44).min(total);
    let raw_block = all_lines[start_line - 1..end_line].join("\n");
    let (_, code) = strip_common_indent(&raw_block);
    let ext = std::path::Path::new(&hint.file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let language = match ext.as_str() {
        "java" => "java",
        "kt" => "kotlin",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" | "mjs" => "javascript",
        "py" => "python",
        "go" => "go",
        "rs" => "rust",
        "sql" => "sql",
        "html" | "htm" | "jsp" => "html",
        "css" => "css",
        "xml" => "xml",
        "json" => "json",
        _ => "plaintext",
    };
    let short_name = std::path::Path::new(&hint.file)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&hint.file);

    CodeSlice {
        key: format!("asis:{index}"),
        group: SliceGroup::AsIs,
        kind: SliceKind::AsIsCode,
        title: format!("{} · {short_name}", hint.owner_label),
        subtitle: hint.note.clone(),
        language,
        origin_path: format!("AS-IS · {}", hint.file),
        start_line,
        end_line,
        total_lines: total,
        design_id: None,
        state_id: None,
        is_review_focus: false,
        code,
        links: vec![SliceLink {
            relation: "대응 설계 계약".into(),
            label: hint.owner_label.clone(),
            target_key: hint.owner_key.clone(),
            switch_scope: None,
        }],
        patch: SlicePatchTarget::ReadOnly,
    }
}

/// `model.json` 원문에서 각 `"id": "항목번호"` 를 가진 객체의 1-기반 `(시작 줄, 끝 줄)` 을 가볍게 찾는다.
fn locate_model_node_lines(src: &str) -> BTreeMap<String, (usize, usize)> {
    let line_starts = compute_line_starts(src);
    let bytes = src.as_bytes();
    let mut map = BTreeMap::new();
    let mut obj_stack: Vec<usize> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let s_start = i;
                i += 1;
                let mut val = String::new();
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[i] == b'"' {
                        val = src[s_start + 1..i].to_string();
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if val == "id"
                    && let Some(&obj_open) = obj_stack.last()
                {
                    let mut j = i;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'"' {
                            let v_start = j + 1;
                            let mut k = v_start;
                            while k < bytes.len() && bytes[k] != b'"' {
                                if bytes[k] == b'\\' {
                                    k = (k + 2).min(bytes.len());
                                } else {
                                    k += 1;
                                }
                            }
                            if k < bytes.len() {
                                let id_str = &src[v_start..k];
                                if DESIGN_ID_RE.is_match(id_str) {
                                    let end_brace = find_object_close(src, obj_open);
                                    let sl = line_index_of(&line_starts, obj_open) + 1;
                                    let el = line_index_of(&line_starts, end_brace) + 1;
                                    map.entry(id_str.to_string()).or_insert((sl, el));
                                }
                            }
                        }
                    }
                }
                continue;
            }
            b'{' => obj_stack.push(i),
            b'}' => {
                obj_stack.pop();
            }
            _ => {}
        }
        i += 1;
    }
    map
}

fn find_object_close(src: &str, open_brace: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = open_brace;
    let mut depth = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i = (i + 2).min(bytes.len());
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len().saturating_sub(1)
}

fn compute_line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' && i + 1 <= src.len() {
            starts.push(i + 1);
        }
    }
    starts
}

fn count_lines(src: &str) -> usize {
    if src.is_empty() {
        0
    } else {
        src.lines().count()
    }
}

fn line_index_of(line_starts: &[usize], byte_pos: usize) -> usize {
    line_starts
        .partition_point(|&s| s <= byte_pos)
        .saturating_sub(1)
}

fn line_end_without_newline(src: &str, line_starts: &[usize], line_idx: usize) -> usize {
    let mut end = line_starts
        .get(line_idx + 1)
        .map(|&next| next.saturating_sub(1))
        .unwrap_or(src.len());
    if end > line_starts[line_idx] && src.as_bytes().get(end.saturating_sub(1)) == Some(&b'\r') {
        end -= 1;
    }
    end
}

fn strip_common_indent(raw: &str) -> (String, String) {
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut common: Option<&str> = None;
    for line in &lines {
        if line.trim().is_empty() {
            continue;
        }
        let ws_len = line
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        let ws = &line[..ws_len];
        common = Some(match common {
            None => ws,
            Some(prev) => shared_prefix(prev, ws),
        });
    }
    let indent = common.unwrap_or("").to_string();
    let stripped = lines
        .into_iter()
        .map(|l| {
            if l.trim().is_empty() {
                ""
            } else {
                l.strip_prefix(indent.as_str()).unwrap_or(l)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    (indent, stripped)
}

fn strip_subsequent_indent(raw: &str, base_indent: &str) -> String {
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    lines
        .into_iter()
        .enumerate()
        .map(|(ix, l)| {
            if ix == 0 {
                l
            } else if l.trim().is_empty() {
                ""
            } else {
                l.strip_prefix(base_indent).unwrap_or(l)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn shared_prefix<'a>(a: &'a str, b: &str) -> &'a str {
    let n = a
        .bytes()
        .zip(b.bytes())
        .take_while(|(x, y)| x == y)
        .count();
    &a[..n]
}

fn clip_chars(text: &str, max: usize) -> String {
    let t = text.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_files() -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        files.insert(
            "design/model.json".into(),
            include_str!("../../../server/template/design/model.json").to_string(),
        );
        files.insert(
            "design/screens/ex-010.html".into(),
            include_str!("../../../server/template/design/screens/ex-010.html").to_string(),
        );
        files.insert(
            "design/assets/base.css".into(),
            include_str!("../../../server/template/design/assets/base.css").to_string(),
        );
        files.insert(
            "design/assets/mock.js".into(),
            include_str!("../../../server/template/design/assets/mock.js").to_string(),
        );
        files.insert(
            "design/docs/01-설계-개요.md".into(),
            "# 설계 개요\n\n## 1. 목적\n\n요구사항 RQ-EX-01 과 화면 UI-EX-010 을 정의함.\n\n## 2. 동작 원칙\n\n조건 RL-EX-02 에 따라 목록 건수를 제한함.\n".into(),
        );
        files
    }

    #[test]
    fn extracts_only_current_screen_regions_and_connected_graph_nodes() {
        let files = sample_files();
        let anchor = ScopeAnchor::Screen {
            screen_id: "UI-EX-010".into(),
            active_state: "error".into(),
        };
        let lens = build_scoped_lens(&anchor, &files);

        // 1) 화면 상태 4개가 개별 조각으로 뽑히고, 현재 검토 상태인 error 만 초점 표시된다
        let state_keys: Vec<&str> = lens
            .slices
            .iter()
            .filter(|s| s.kind == SliceKind::HtmlState)
            .map(|s| s.key.as_str())
            .collect();
        assert_eq!(
            state_keys,
            [
                "html:state:normal",
                "html:state:empty",
                "html:state:loading",
                "html:state:error",
            ]
        );
        let err_slice = lens.find("html:state:error").unwrap();
        assert!(err_slice.is_review_focus);
        assert!(err_slice.code.starts_with("<section class=\"state\" data-state=\"error\""));
        assert!(!err_slice.code.contains("<!doctype html>"), "전체 HTML 파일을 덤프하지 않아야 함");

        // 초기 선택 슬라이스는 지금 검토 중인 상태(error)여야 한다
        assert_eq!(
            pick_initial_slice_key(&lens, None, false).as_deref(),
            Some("html:state:error")
        );

        // 2) 이 화면과 무관한 시스템 전용 동작 ACT-EX-02 · FN-EX-02 는 이 화면 렌즈에 섞이지 않는다!
        assert!(lens.find("model:ACT-EX-01").is_some());
        assert!(lens.find("model:IF-EX-01").is_some());
        assert!(lens.find("model:ENT-EX-01").is_some());
        assert!(lens.find("model:RL-EX-01").is_some());
        assert!(lens.find("model:RL-EX-02").is_some());
        assert!(
            lens.find("model:ACT-EX-02").is_none() && lens.find("model:FN-EX-02").is_none(),
            "현재 화면과 연결되지 않은 시스템 메일 동작은 제외해야 함"
        );

        // 3) base.css 에서도 이 화면이 안 쓰는 .dialog / .field 규칙은 제외되고 .btn / .list 등은 포함된다
        let css_codes: String = lens
            .slices
            .iter()
            .filter(|s| s.kind == SliceKind::CssRule)
            .map(|s| s.code.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(css_codes.contains(".btn") && css_codes.contains(".list"));
        assert!(
            !css_codes.contains(".dialog-backdrop") && !css_codes.contains(".field"),
            "이 화면에 쓰이지 않은 CSS 규칙은 걸러내야 함"
        );

        // 4) mock.js 에서도 Demo.notices 와 Demo.PAGE 만 정확히 뽑힌다
        assert!(lens.find("mock:notices").is_some());
        assert!(lens.find("mock:PAGE").is_some());

        // 5) 양방향 그래프 고리 검증: 항목 HTML → 항목 명세·호출 동작·API·동작 조건·이벤트 JS
        let more_btn = lens.find("html:el:UI-EX-010-02").unwrap();
        let link_targets: Vec<&str> = more_btn.links.iter().map(|l| l.target_key.as_str()).collect();
        assert!(link_targets.contains(&"model:UI-EX-010-02"));
        assert!(link_targets.contains(&"model:ACT-EX-01"));
        assert!(link_targets.contains(&"model:IF-EX-01"));
        assert!(link_targets.contains(&"model:RL-EX-02"));
        assert!(link_targets.contains(&"html:script"));

        // 역추적 검증: IF-EX-01 → ACT-EX-01 → UI-EX-010-02 & html:script
        let iface = lens.find("model:IF-EX-01").unwrap();
        assert!(iface.links.iter().any(|l| l.target_key == "model:ACT-EX-01"));
        assert!(iface.links.iter().any(|l| l.target_key == "model:ENT-EX-01"));
        let act = lens.find("model:ACT-EX-01").unwrap();
        assert!(act.links.iter().any(|l| l.target_key == "html:el:UI-EX-010-02"));
        assert!(act.links.iter().any(|l| l.target_key == "html:script"));
    }

    #[test]
    fn splices_html_script_css_mock_and_markdown_slices_losslessly() {
        let files = sample_files();
        let anchor = ScopeAnchor::Screen {
            screen_id: "UI-EX-010".into(),
            active_state: "normal".into(),
        };
        let lens = build_scoped_lens(&anchor, &files);
        let orig_html = &files["design/screens/ex-010.html"];

        // 수정 없이 그대로 저장하면 바이트 단위로 원본 HTML 과 100% 일치해야 한다
        for key in ["html:state:normal", "html:el:UI-EX-010-02", "html:script"] {
            let sl = lens.find(key).unwrap();
            let round_trip = apply_slice_patch(orig_html, &sl.patch, &sl.code).unwrap();
            assert_eq!(&round_trip, orig_html, "{key} 무변경 왕복 일치 실패");
        }

        // 버튼 하나만 부분 수정했을 때 나머지 상태들과 들여쓰기(10칸)가 그대로 유지되어야 한다
        let btn_slice = lens.find("html:el:UI-EX-010-02").unwrap();
        let edited_btn = btn_slice.code.replace("더 보기", "공지 더 불러오기");
        let patched_html = apply_slice_patch(orig_html, &btn_slice.patch, &edited_btn).unwrap();
        assert!(patched_html.contains("          <button type=\"button\" class=\"btn\" id=\"more\" data-rid=\"UI-EX-010-02\">공지 더 불러오기</button>"));
        assert!(patched_html.contains("data-state=\"error\""), "다른 상태 영역은 그대로 보존되어야 함");

        // 인라인 <script> 영역만 부분 수정
        let script_slice = lens.find("html:script").unwrap();
        let edited_js = script_slice.code.replace("마지막 공지까지 보았습니다", "모두 확인했습니다");
        let patched_js_html = apply_slice_patch(orig_html, &script_slice.patch, &edited_js).unwrap();
        assert!(patched_js_html.contains("      why.textContent = left === 0 ? '모두 확인했습니다'"));
        assert!(patched_js_html.ends_with("    </script>\n  </body>\n</html>\n") || patched_js_html.contains("    </script>\n  </body>"));

        // Markdown 문서의 2절만 부분 수정해도 1절과 빈 줄 경계가 온전히 보존된다
        let doc_lens = build_scoped_lens(
            &ScopeAnchor::Doc {
                doc_path: "design/docs/01-설계-개요.md".into(),
            },
            &files,
        );
        let orig_md = &files["design/docs/01-설계-개요.md"];
        let sec2 = doc_lens.find("md:sec:2").unwrap();
        assert!(sec2.links.iter().any(|l| l.target_key == "model:RL-EX-02"));
        let edited_sec2 = "## 2. 동작 원칙\n\n조건 RL-EX-02 에 따라 한 번에 5건씩 불러옴.";
        let patched_md = apply_slice_patch(orig_md, &sec2.patch, edited_sec2).unwrap();
        assert_eq!(
            patched_md,
            "# 설계 개요\n\n## 1. 목적\n\n요구사항 RQ-EX-01 과 화면 UI-EX-010 을 정의함.\n\n## 2. 동작 원칙\n\n조건 RL-EX-02 에 따라 한 번에 5건씩 불러옴.\n"
        );
    }

    #[test]
    fn patches_single_model_node_while_preserving_elements_and_surrounding_format() {
        let files = sample_files();
        let orig_model = &files["design/model.json"];
        let lens = build_scoped_lens(
            &ScopeAnchor::Screen {
                screen_id: "UI-EX-010".into(),
                active_state: "normal".into(),
            },
            &files,
        );

        // 1) 화면 명세 조각(elements 제외 표시)에서 제목만 바꿔 병합해도 하위 elements 3개가 그대로 보존된다
        let sc_slice = lens.find("model:UI-EX-010").unwrap();
        assert!(!sc_slice.code.contains("\"UI-EX-010-01\""), "화면 헤더 조각은 하위 항목 배열을 덤프하지 않음");
        let edited_sc = sc_slice.code.replace("\"공지 목록\"", "\"공지사항 목록\"");
        let patched = apply_slice_patch(orig_model, &sc_slice.patch, &edited_sc).unwrap();
        let reparsed: Value = serde_json::from_str(&patched).unwrap();
        let sc_after = find_screen(&reparsed, "UI-EX-010").unwrap();
        assert_eq!(sc_after["title"], "공지사항 목록");
        assert_eq!(sc_after["elements"].as_array().unwrap().len(), 3);

        // 2) 항목 명세 하나만 고쳐 병합하고, id 를 지우거나 바꾸면 안전하게 거부한다
        let el_slice = lens.find("model:UI-EX-010-02").unwrap();
        let bad_id = el_slice.code.replace("\"UI-EX-010-02\"", "\"UI-EX-999-99\"");
        assert!(apply_slice_patch(orig_model, &el_slice.patch, &bad_id).is_err());

        let good_el = el_slice.code.replace("\"더 보기\"", "\"다음 공지 보기\"");
        let patched_el = apply_slice_patch(orig_model, &el_slice.patch, &good_el).unwrap();
        let reparsed_el: Value = serde_json::from_str(&patched_el).unwrap();
        assert_eq!(find_element(&reparsed_el, "UI-EX-010-02").unwrap()["label"], "다음 공지 보기");
        // 수정하지 않은 requirements 한 줄 서식은 그대로 유지된다
        assert!(patched_el.contains(r#"{"id":"RQ-EX-01","text":"공지 목록을 보고 읽을 공지를 고름""#));
    }

    #[test]
    fn resolves_review_modes_process_steps_void_tags_and_as_is_snippets() {
        let mut files = sample_files();
        let avail: Vec<String> = files.keys().cloned().collect();
        let model: Value = serde_json::from_str(&files["design/model.json"]).unwrap();

        // 1) 시연/코멘트 모드에서 화면 항목 선택 시 → 해당 항목의 HTML 마크업 영역으로 바로 진입
        let req_comment = ScopeRequest {
            screen_id: Some("UI-EX-010".into()),
            screen_state: "normal".into(),
            target_id: Some("UI-EX-010-02".into()),
            backend_mode: false,
            ..Default::default()
        };
        let (anchor, hint) = resolve_scope_request(&model, &avail, &req_comment);
        let lens = build_scoped_lens(&anchor, &files);
        assert_eq!(
            pick_initial_slice_key(&lens, hint.as_deref(), false).as_deref(),
            Some("html:el:UI-EX-010-02")
        );

        // 2) 백엔드 API 모드에서 같은 화면 항목이나 API 필드를 고르면 → 연결된 IF-EX-01 계약 조각으로 바로 진입
        assert_eq!(
            pick_initial_slice_key(&lens, hint.as_deref(), true).as_deref(),
            Some("model:IF-EX-01")
        );
        let req_api_field = ScopeRequest {
            screen_id: Some("UI-EX-010".into()),
            screen_state: "normal".into(),
            target_id: Some("IF-EX-01:response.items".into()),
            backend_mode: true,
            ..Default::default()
        };
        let (api_anchor, api_hint) = resolve_scope_request(&model, &avail, &req_api_field);
        let api_lens = build_scoped_lens(&api_anchor, &files);
        assert_eq!(
            pick_initial_slice_key(&api_lens, api_hint.as_deref(), true).as_deref(),
            Some("model:IF-EX-01")
        );

        // 3) 시스템 전용 프로세스 단계(PR-EX-01-02) → Artifact 렌즈로 열리고 연결된 ACT-EX-02 · FN-EX-02 만 포함
        let (step_anchor, step_hint) = resolve_scope_request(
            &model,
            &avail,
            &ScopeRequest {
                step_id: Some("PR-EX-01-02".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            step_anchor,
            ScopeAnchor::Artifact {
                focus_id: "PR-EX-01-02".into()
            }
        );
        let step_lens = build_scoped_lens(&step_anchor, &files);
        assert_eq!(
            pick_initial_slice_key(&step_lens, step_hint.as_deref(), false).as_deref(),
            Some("model:PR-EX-01-02")
        );
        assert!(step_lens.find("model:ACT-EX-02").is_some());
        assert!(step_lens.find("model:FN-EX-02").is_some());

        // 4) 닫는 태그 없는 HTML5 빈 태그(<input>)와 동명 중첩 태그(<div><div>...</div></div>) 부분 병합 검증
        let custom_html = "<!doctype html>\n<body data-screen=\"UI-EX-010\">\n  <section class=\"state\" data-state=\"normal\">\n    <input type=\"text\" class=\"input\" data-rid=\"UI-EX-010-01\">\n    <div class=\"card\" data-rid=\"UI-EX-010-02\">\n      <div class=\"inner\">안쪽</div>\n    </div>\n  </section>\n</body>\n";
        files.insert("design/screens/ex-010.html".into(), custom_html.into());
        let custom_lens = build_scoped_lens(
            &ScopeAnchor::Screen {
                screen_id: "UI-EX-010".into(),
                active_state: "normal".into(),
            },
            &files,
        );
        let input_sl = custom_lens.find("html:el:UI-EX-010-01").unwrap();
        assert_eq!(
            input_sl.code,
            "<input type=\"text\" class=\"input\" data-rid=\"UI-EX-010-01\">"
        );
        let nested_div = custom_lens.find("html:el:UI-EX-010-02").unwrap();
        assert_eq!(
            nested_div.code,
            "<div class=\"card\" data-rid=\"UI-EX-010-02\">\n  <div class=\"inner\">안쪽</div>\n</div>"
        );
        let patched_div = apply_slice_patch(
            custom_html,
            &nested_div.patch,
            "<div class=\"card\" data-rid=\"UI-EX-010-02\">\n  <div class=\"inner\">바뀜</div>\n</div>",
        )
        .unwrap();
        assert!(patched_div.contains("    <input type=\"text\" class=\"input\" data-rid=\"UI-EX-010-01\">\n    <div class=\"card\" data-rid=\"UI-EX-010-02\">\n      <div class=\"inner\">바뀜</div>\n    </div>"));

        // 5) AS-IS 기준 줄 주변 읽기 전용 조각 생성
        let java_src = (1..=100)
            .map(|n| format!("    // line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let as_is = make_as_is_slice(
            &AsIsHint {
                owner_key: "model:IF-EX-01".into(),
                owner_label: "IF-EX-01 API AS-IS".into(),
                file: "src/NoticeController.java".into(),
                line: Some(50),
                note: "src/NoticeController.java · list".into(),
            },
            0,
            &java_src,
        );
        assert!(!as_is.is_editable_target());
        assert_eq!(as_is.language, "java");
        assert!(as_is.start_line <= 50 && as_is.end_line >= 50 && as_is.end_line < 100);
    }

    /// `key` 영역을 고치는 사이에 파일이 `latest` 로 바뀌었을 때의 결과
    fn merge_onto(
        anchor: &ScopeAnchor,
        files: &BTreeMap<String, String>,
        key: &str,
        edit: impl Fn(&str) -> String,
        latest: &str,
    ) -> SliceMerge {
        let lens = build_scoped_lens(anchor, files);
        let code = lens.find(key).unwrap().code.clone();
        let edited = edit(&code);
        assert_ne!(edited, code, "{key} 수정이 비어 있음");
        merge_slice_into_latest(&lens, files, key, &code, &edited, latest).unwrap()
    }

    fn sample_screen() -> ScopeAnchor {
        ScopeAnchor::Screen { screen_id: "UI-EX-010".into(), active_state: "normal".into() }
    }

    #[test]
    fn saving_a_slice_keeps_what_others_changed_elsewhere_in_the_file() {
        let files = sample_files();
        let html = &files["design/screens/ex-010.html"];
        let edit = |code: &str| code.replace("더 보기", "다음 공지");

        // 다른 사람이 앞뒤의 다른 부분을 고쳐 자리가 밀려도, 내 버튼만 바뀌고 그 내용은 모두 남는다
        let theirs = html
            .replace("<h1 class=\"page-title\">공지</h1>", "<h1 class=\"page-title\">공지</h1>\n      <p>새 안내</p>")
            .replace("잠시 뒤에 다시 시도해 주십시오.", "1분 뒤에 다시 시도해 주십시오.");
        assert_eq!(
            merge_onto(&sample_screen(), &files, "html:el:UI-EX-010-02", edit, &theirs),
            SliceMerge::Ready {
                content: theirs.replace(">더 보기</button>", ">다음 공지</button>"),
                key: "html:el:UI-EX-010-02".into(),
                others_changed: true,
            }
        );
        // 파일이 그대로면 여느 저장과 같다
        assert_eq!(
            merge_onto(&sample_screen(), &files, "html:el:UI-EX-010-02", edit, html),
            SliceMerge::Ready {
                content: html.replace(">더 보기</button>", ">다음 공지</button>"),
                key: "html:el:UI-EX-010-02".into(),
                others_changed: false,
            }
        );
    }

    #[test]
    fn a_slice_others_changed_is_not_overwritten_until_the_user_has_seen_it() {
        let files = sample_files();
        let lens = build_scoped_lens(&sample_screen(), &files);
        let html = &files["design/screens/ex-010.html"];
        let key = "html:el:UI-EX-010-02";
        let edit = |code: &str| code.replace("더 보기", "다음 공지");

        let theirs = html
            .replace(">더 보기</button>", ">공지 더 보기</button>")
            .replace("올라온 공지가 없습니다", "공지가 없습니다");
        let SliceMerge::Changed { key: found, code: seen } = merge_onto(&sample_screen(), &files, key, edit, &theirs) else {
            panic!("같은 버튼을 먼저 고쳤으므로 알려야 함");
        };
        assert!(found == key && seen.contains(">공지 더 보기</button>"));
        // 상태 전체를 고치는 사이 그 안의 버튼만 바뀌어도 같은 영역이 바뀐 것이다
        let whole = merge_onto(&sample_screen(), &files, "html:state:normal", |c| c.replace("row end", "row"), &theirs);
        assert!(matches!(whole, SliceMerge::Changed { .. }));

        // 그 내용을 보고도 바꾸기로 하면 이 영역만 바뀌고 나머지는 남는다. 고르는 사이에 또 바뀌면 다시 알린다
        let mine = edit(&lens.find(key).unwrap().code);
        let replace = |latest: &str| merge_slice_into_latest(&lens, &files, key, &seen, &mine, latest).unwrap();
        let SliceMerge::Ready { content, .. } = replace(&theirs) else { panic!("바꾸기로 골랐으므로 합쳐야 함") };
        assert_eq!(content, theirs.replace(">공지 더 보기</button>", ">다음 공지</button>"));
        let again = theirs.replace(">공지 더 보기</button>", ">이어 보기</button>");
        assert!(matches!(replace(&again), SliceMerge::Changed { code, .. } if code.contains("이어 보기")));

        // 나와 같은 내용으로 고쳐져 있으면 지울 것이 없다. 지워진 영역은 되살리지 않는다
        let same = html.replace(">더 보기</button>", ">다음 공지</button>");
        assert!(matches!(merge_onto(&sample_screen(), &files, key, edit, &same), SliceMerge::Ready { content, .. } if content == same));
        let gone = html.replace("data-rid=\"UI-EX-010-02\"", "");
        assert_eq!(merge_onto(&sample_screen(), &files, key, edit, &gone), SliceMerge::Missing);
    }

    #[test]
    fn slices_keyed_by_position_are_found_again_when_others_add_one_before_them() {
        let files = sample_files();
        // 문서: 앞에 절이 하나 늘면 `md:sec:2` 는 새 절이 된다. 내가 고친 절에 넣어야 한다
        let doc_path = "design/docs/01-설계-개요.md";
        let doc = ScopeAnchor::Doc { doc_path: doc_path.into() };
        let edit = |code: &str| code.replace("제한함", "10건으로 제한함");
        let theirs = files[doc_path].replace("## 2. 동작 원칙", "## 용어\n\n공지는 알림임.\n\n## 2. 동작 원칙");
        assert_eq!(
            merge_onto(&doc, &files, "md:sec:2", edit, &theirs),
            SliceMerge::Ready {
                content: theirs.replace("제한함", "10건으로 제한함"),
                key: "md:sec:3".into(),
                others_changed: true,
            }
        );
        // 내 절의 본문도 바뀌었으면 같은 번호의 절이 아니라 제목이 같은 절을 알린다. 제목까지 바뀌면 찾지 않는다
        let both = theirs.replace("목록 건수를 제한함", "목록을 나눠 보임");
        assert!(matches!(
            merge_onto(&doc, &files, "md:sec:2", edit, &both),
            SliceMerge::Changed { key, code } if key == "md:sec:3" && code.starts_with("## 2. 동작 원칙") && code.contains("나눠 보임")
        ));
        let renamed = both.replace("## 2. 동작 원칙", "## 2. 규칙");
        assert_eq!(merge_onto(&doc, &files, "md:sec:2", edit, &renamed), SliceMerge::Missing);

        // 스크립트도 마찬가지다. 제목이 번호뿐이라, 앞에 늘면서 본문까지 바뀌면 어느 것인지 확실하지 않아 찾지 않는다
        let html = &files["design/screens/ex-010.html"];
        let edit = |code: &str| code.replace("마지막 공지까지 보았습니다", "모두 보았습니다");
        let added = html.replace("    <script>\n      const list", "    <script>\n      window.ready = true;\n    </script>\n    <script>\n      const list");
        assert_ne!(&added, html);
        assert_eq!(
            merge_onto(&sample_screen(), &files, "html:script", edit, &added),
            SliceMerge::Ready { content: edit(&added), key: "html:script:2".into(), others_changed: true }
        );
        let changed = html.replace("남은 공지", "남은 글");
        assert!(matches!(merge_onto(&sample_screen(), &files, "html:script", edit, &changed), SliceMerge::Changed { key, .. } if key == "html:script"));
        let unsure = added.replace("남은 공지", "남은 글");
        assert_eq!(merge_onto(&sample_screen(), &files, "html:script", edit, &unsure), SliceMerge::Missing);

        // 스타일: 이 화면이 쓰는 규칙이 앞에 하나 늘었다
        let css = &files["design/assets/base.css"];
        let lens = build_scoped_lens(&sample_screen(), &files);
        let btn = lens.slices.iter().find(|s| s.kind == SliceKind::CssRule && s.code.starts_with(".btn {")).unwrap();
        let theirs = css.replace("\n.btn {", "\n.page { gap: 20px; }\n\n.btn {");
        let edit = |code: &str| code.replace(".btn:disabled { cursor: not-allowed;", ".btn:disabled { cursor: default;");
        let SliceMerge::Ready { content, key, .. } = merge_onto(&sample_screen(), &files, &btn.key, edit, &theirs) else {
            panic!("자리가 밀린 규칙을 찾아야 함");
        };
        assert_eq!(content, edit(&theirs));
        // 창은 다시 나눈 영역에서 같은 영역의 새 키를 따라간다
        let mut now = files.clone();
        now.insert("design/assets/base.css".into(), theirs);
        assert_eq!(key_after_rebuild(&lens, &build_scoped_lens(&sample_screen(), &now), &btn.key), Some(key.clone()));
        assert_ne!(key, btn.key);
    }

    #[test]
    fn saving_a_model_item_keeps_other_items_others_changed() {
        let files = sample_files();
        let lens = build_scoped_lens(&sample_screen(), &files);
        let model = &files["design/model.json"];
        let edit = |code: &str| code.replace("\"name\": \"공지 목록\"", "\"name\": \"공지 조회\"");
        let named = |name: &str| format!("{{\"id\":\"IF-EX-01\",\"name\":\"{name}\"");

        // 다른 사람이 화면 제목을 고치고 호출 동작에서 이 API 를 빼, 다시 나누면 이 화면에는 API 가 보이지 않는다
        let theirs = model
            .replace("\"title\":\"공지 목록\"", "\"title\":\"공지사항\"")
            .replace("\"interface\":\"IF-EX-01\",", "");
        let mut now = files.clone();
        now.insert("design/model.json".into(), theirs.clone());
        assert!(build_scoped_lens(&sample_screen(), &now).find("model:IF-EX-01").is_none());
        assert_eq!(
            merge_onto(&sample_screen(), &files, "model:IF-EX-01", edit, &theirs),
            SliceMerge::Ready {
                content: theirs.replace(&named("공지 목록"), &named("공지 조회")),
                key: "model:IF-EX-01".into(),
                others_changed: true,
            }
        );
        // 같은 API 를 먼저 고쳤으면 알리고, 지웠으면 되살리지 않는다
        let renamed = model.replace(&named("공지 목록"), &named("공지 찾기"));
        assert!(matches!(
            merge_onto(&sample_screen(), &files, "model:IF-EX-01", edit, &renamed),
            SliceMerge::Changed { code, .. } if code.contains("공지 찾기")
        ));
        let gone = model.replace("{\"id\":\"IF-EX-01\"", "{\"id\":\"IF-EX-09\"");
        assert_eq!(merge_onto(&sample_screen(), &files, "model:IF-EX-01", edit, &gone), SliceMerge::Missing);
        // 다른 사람이 쓰다 만 원본에는 합치지 않는다
        let code = &lens.find("model:IF-EX-01").unwrap().code;
        assert!(merge_slice_into_latest(&lens, &files, "model:IF-EX-01", code, &edit(code), "{ \"screens\": [").is_err());
    }
}
