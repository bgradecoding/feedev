//! 2번 메뉴([설계 검토] · [설계 작업]) 공통 ADE(Application Design Environment) 영역 코드 사이드 모달.
//!
//! 범용 IDE 처럼 프로젝트 전체 파일 트리와 원본 파일 전체를 늘어놓지 않는다.
//! 지금 검토·작업 중인 화면(`UI-*`)이나 문서·설계 항목 한 곳을 기준점으로 삼아:
//!   1) 이 화면의 상태별 마크업(`<section data-state="...">`), 항목별 마크업(`[data-rid="UI-*-*"]`), 동작 스크립트(`<script>`),
//!   2) 이 화면에 실제로 적용된 스타일 규칙(`base.css`)과 시연 데이터 조각(`mock.js`),
//!   3) 이 화면과 연결된 `model.json` 의 단일 설계 계약 조각(`UI · ACT · IF · ENT · RL · FN · RQ · PR`),
//!   4) 로컬 AS-IS 폴더에서 찾은 기존 코드 대응 영역(읽기 전용)
//! 만 뽑아 보여 주고, 연결 그래프 탐색(앞·뒤 이력, 정방향·역방향 참조 알약)과 해당 영역만의 부분 병합(splice-back) 저장을 제공한다.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use feedev_core::{
    CheckResult, DesignSourceList, ProjectDetail, WriteDesignSourceFile,
    design::{
        check,
        slice::{
            self, AsIsHint, CodeSlice, ScopeAnchor, ScopeRequest, ScopeSummary, ScopedLens,
            SliceGroup, SliceLink, SliceMerge,
        },
        source,
    },
    perm,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use serde_json::Value;

use crate::{
    client::Api,
    local_settings,
    ui::{self, accent_chip, chip, error_banner, note},
};

const DRAWER_W_NORMAL: f32 = 900.;
const DRAWER_W_WIDE: f32 = 1180.;
const REGION_MAP_W: f32 = 256.;
const SLIDE_MS: u64 = 180;
const MAX_HISTORY: usize = 32;
/// 읽고 쓰는 사이에 파일이 또 바뀌었을 때 다시 해 보는 횟수
const SAVE_TRIES: usize = 3;

/// 모달을 열 때 현재 검토·작업 맥락에서 넘기는 ADE 초점 정보
#[derive(Debug, Clone, Default)]
pub struct SourceContext {
    /// 열 버전(`"work"` 또는 고정 버전 번호 `"v0.1"` 등). 비어 있으면 `"work"`
    pub version: String,
    /// 현재 검토 중인 화면 번호(예: `"UI-EX-010"`)
    pub screen_id: Option<String>,
    /// 현재 검토 중인 화면 상태(예: `"normal"`, `"error"`)
    pub screen_state: String,
    /// 문서 보기 중일 때의 문서 식별자(예: `"01-overview"` 또는 문서 번호 `"01"`)
    pub doc_hint: Option<String>,
    /// 프로세스 단계 보기 중일 때의 단계 번호(예: `"PR-EX-01-01"`)
    pub step_id: Option<String>,
    /// 선택·강조된 설계 항목 번호(예: `"UI-EX-010-02"`, `"IF-EX-01:response.items"`)
    pub target_id: Option<String>,
    /// 검사 오류·Diff 에서 넘어온 파일 경로 힌트(예: `"design/screens/ex-010.html"`)
    pub preferred_path: Option<String>,
    /// 백엔드 API 보기 모드에서 열었는지(참이면 마크업 대신 연결된 API/계약 영역을 먼저 연다)
    pub backend_mode: bool,
    /// [설계 검토] 화면에서 열었는지(참이면 탐색한 화면·상태로 검토 미리보기를 맞추는 단추를 둔다)
    pub from_review: bool,
    /// [설계 작업]에서 에이전트가 지금 폴더를 고치는 중인지(충돌 방지를 위해 읽기 전용으로 연다)
    pub agent_busy: bool,
}

impl SourceContext {
    pub fn to_scope_request(&self) -> ScopeRequest {
        ScopeRequest {
            screen_id: self.screen_id.clone(),
            screen_state: self.screen_state.clone(),
            doc_hint: self.doc_hint.clone(),
            step_id: self.step_id.clone(),
            target_id: self.target_id.clone(),
            preferred_path: self.preferred_path.clone(),
            backend_mode: self.backend_mode,
        }
    }

    /// 정합성 검사 오류 한 줄에서 파일 경로와 설계 항목 번호(`UI-*`, `IF-*`, `ACT-*`, `RL-*` 등)를 뽑아 해당 영역으로 바로 여는 맥락을 만든다.
    pub fn from_check_error(err: &str, agent_busy: bool) -> Option<Self> {
        let path = path_in_check_error(err);
        let design_id = slice::extract_design_id(err);
        if path.is_none() && design_id.is_none() {
            return None;
        }
        let backend_mode = design_id.as_deref().is_some_and(|id| {
            id.starts_with("IF-") || id.starts_with("ENT-") || id.starts_with("ACT-")
        });
        Some(Self {
            version: "work".into(),
            preferred_path: path,
            target_id: design_id,
            backend_mode,
            agent_busy,
            ..Default::default()
        })
    }
}

/// 모달이 바깥(`MainView`)에 알리는 사건
#[derive(Debug, Clone)]
pub enum SourceModalEvent {
    /// 영역 조각을 하나 이상 원본 파일에 부분 병합해 저장했다
    Saved,
    /// ADE 그래프 탐색으로 옮겨 간 화면·상태에 맞춰 [설계 검토] 미리보기도 이동시킨다
    SyncReview {
        screen_id: String,
        state_id: Option<String>,
    },
    /// 오른쪽으로 미끄러져 닫히는 애니메이션까지 끝났다
    Closed { saved_any: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlidePhase {
    Opening,
    Closing,
}

/// 그래프 탐색 이력 한 걸음
#[derive(Debug, Clone, PartialEq, Eq)]
struct NavStop {
    anchor: ScopeAnchor,
    slice_key: String,
    crumb: String,
}

/// 미저장 영역 수정이 있을 때 확인을 기다리는 다음 동작
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingDiscard {
    CloseModal,
    SelectSlice {
        key: String,
        push_history: bool,
    },
    SwitchScope {
        anchor: ScopeAnchor,
        focus_hint: Option<String>,
        push_history: bool,
    },
    StepHistory(usize),
    SwitchVersion(String),
}

/// 저장하려는 영역이 그 사이 바뀌었을 때, 사용자가 고를 때까지 들고 있는 지금 파일의 내용
#[derive(Debug, Clone, PartialEq, Eq)]
struct SliceConflict {
    path: String,
    /// 지금 파일 전체
    file: String,
    /// 지금 파일에서 이 영역을 가리키는 키와 본문
    key: String,
    code: String,
}

/// 저장 직전에 다시 읽은 작업본 파일
struct LatestFile {
    content: String,
    revision: Option<String>,
}

/// 영역 저장의 결과
#[derive(Debug, PartialEq, Eq)]
enum SliceSave {
    Saved {
        content: String,
        key: String,
        others_changed: bool,
    },
    Conflict {
        file: String,
        key: String,
        code: String,
    },
    Missing,
}

/// 파일을 다시 읽어 편집한 영역만 얹어 저장한다. 읽고 쓰는 사이에 파일이 또 바뀌면 바뀐 내용에 다시 얹는다
fn save_onto_latest(
    path: &str,
    read: impl Fn() -> Result<LatestFile, String>,
    merge: impl Fn(&str) -> Result<SliceMerge, String>,
    write: impl Fn(&LatestFile, &str) -> Result<String, String>,
) -> Result<SliceSave, String> {
    let mut latest = read()?;
    for _ in 0..SAVE_TRIES {
        let (content, key, others_changed) = match merge(&latest.content)? {
            SliceMerge::Ready { content, key, others_changed } => (content, key, others_changed),
            SliceMerge::Changed { key, code } => {
                return Ok(SliceSave::Conflict { file: latest.content, key, code });
            }
            SliceMerge::Missing => return Ok(SliceSave::Missing),
        };
        if content == latest.content {
            return Ok(SliceSave::Saved { content, key, others_changed });
        }
        source::validate_content(path, &content)?;
        let failed = match write(&latest, &content) {
            Ok(content) => return Ok(SliceSave::Saved { content, key, others_changed }),
            Err(err) => err,
        };
        // 파일이 그대로면 다른 까닭으로 실패한 것이다
        match read() {
            Ok(again) if again.content != latest.content => latest = again,
            _ => return Err(failed),
        }
    }
    Err("다른 곳에서 같은 파일을 계속 고치고 있어 저장하지 못했습니다. 잠시 뒤 다시 저장하십시오.".into())
}

fn read_local_latest(root: &Path, path: &str) -> Result<LatestFile, String> {
    source::read_file(root, "work", path).map(|content| LatestFile { content, revision: None })
}

/// 로컬 폴더에는 서버의 대조가 없으므로 쓰기 바로 앞에서 파일이 그대로인지 한 번 더 본다
fn write_local_latest(root: &Path, path: &str, latest: &LatestFile, content: &str) -> Result<String, String> {
    if source::read_file(root, "work", path)? != latest.content {
        return Err("그 사이 파일이 바뀌어 저장하지 않았습니다. 다시 저장하십시오.".into());
    }
    source::write_work_file(root, path, content)?;
    Ok(content.to_string())
}

/// 검사 오류 문자열(예: `screens/ex-010.html: ...` 또는 `model.json: ...`)에서 관련 논리 경로를 추출한다.
pub fn path_in_check_error(err: &str) -> Option<String> {
    let head = err
        .split([':', ' ', '(', '['])
        .next()?
        .trim()
        .trim_matches(['\'', '"', '`']);
    if head == "AGENTS.md" {
        return Some("AGENTS.md".into());
    }
    let candidate = if head.starts_with("design/") {
        head.to_string()
    } else if head.starts_with("screens/")
        || head.starts_with("assets/")
        || head.starts_with("docs/")
        || head == "model.json"
        || head == "feedev.json"
    {
        format!("design/{head}")
    } else {
        return None;
    };
    source::validate_logical_path(&candidate)
        .ok()
        .map(|()| candidate)
}

/// 지금 열린 조각과 연관된 검사 오류인지 가린다.
pub fn check_error_matches_slice(err: &str, sl: &CodeSlice) -> bool {
    if let Some(did) = &sl.design_id
        && err.contains(did.as_str())
    {
        return true;
    }
    let short_origin = sl
        .origin_path
        .strip_prefix("design/")
        .unwrap_or(&sl.origin_path);
    if sl.origin_path != "design/model.json" && err.contains(short_origin) {
        if let Some(st) = &sl.state_id {
            return err.contains(st.as_str()) || !err.contains("상태 ");
        }
        return true;
    }
    false
}

/// 로컬 AS-IS 폴더 안에서 `hint.file` 의 안전한 하위 경로만 읽어 조각을 만든다.
fn load_local_as_is_slices(as_is_root: Option<&Path>, hints: &[AsIsHint]) -> Vec<CodeSlice> {
    let Some(root) = as_is_root.filter(|p| p.is_dir()) else {
        return Vec::new();
    };
    let Ok(canon_root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (ix, hint) in hints.iter().enumerate() {
        let rel = hint.file.trim().trim_start_matches(['/', '\\']);
        if rel.is_empty() || rel.contains("..") {
            continue;
        }
        let candidate = root.join(rel);
        let Ok(canon_file) = fs::canonicalize(&candidate) else {
            continue;
        };
        if !canon_file.starts_with(&canon_root) || !canon_file.is_file() {
            continue;
        }
        let Ok(meta) = fs::metadata(&canon_file) else {
            continue;
        };
        if meta.len() > source::MAX_SOURCE_BYTES as u64 {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&canon_file) {
            out.push(slice::make_as_is_slice(hint, ix, &text));
        }
    }
    out
}

impl EventEmitter<SourceModalEvent> for SourceModalView {}

pub struct SourceModalView {
    api: Api,
    slug: String,
    design_source: String,
    can_work_perm: bool,
    local_workspace: Option<PathBuf>,
    as_is_workspace: Option<PathBuf>,
    version: String,
    origin_fixed_version: Option<String>,
    from_review: bool,
    initial_review_screen: Option<(String, String)>,
    backend_mode: bool,
    agent_busy: bool,

    list_meta: Option<DesignSourceList>,
    available_scopes: Vec<ScopeSummary>,
    show_scope_picker: bool,

    /// 현재 스코프 구성을 위해 읽어 둔 원본 파일 캐시(`논리 경로` → `전체 문자열`)
    files_cache: BTreeMap<String, String>,
    lens: Option<ScopedLens>,
    current_key: Option<String>,
    saved_slice_code: String,

    /// ADE 그래프 탐색 이력 (`◀` / `▶` 및 경로 빵부스러기)
    history: Vec<NavStop>,
    history_pos: usize,

    editor: Entity<EditorState>,
    filter: Entity<InputState>,
    show_map: bool,
    wide: bool,
    loading: bool,
    saving: bool,
    checking: bool,
    check_result: Option<CheckResult>,
    show_all_check_errors: bool,
    error: Option<String>,
    notice: Option<String>,
    pending_discard: Option<PendingDiscard>,
    conflict: Option<SliceConflict>,
    phase: SlidePhase,
    anim_seq: u64,
    saved_any: bool,
    focus_handle: FocusHandle,
    _close_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
    load_seq: u64,
}

impl SourceModalView {
    pub fn new(
        api: Api,
        project: &ProjectDetail,
        ctx_target: SourceContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let slug = project.summary.slug.clone();
        let can_work_perm = feedev_core::has(&project.permissions, perm::DESIGN_WORK);
        let settings = local_settings::load();
        let local_workspace = settings
            .workspace_for(&api.server, &slug)
            .filter(|p| p.join("design").is_dir());
        let as_is_workspace = settings
            .as_is_workspace_for(&api.server, &slug)
            .filter(|p| p.is_dir());

        let version = if ctx_target.version.trim().is_empty() {
            "work".to_string()
        } else {
            ctx_target.version.trim().to_string()
        };
        let origin_fixed_version = (version != "work").then(|| version.clone());
        let initial_review_screen = ctx_target
            .screen_id
            .as_ref()
            .map(|id| (id.clone(), ctx_target.screen_state.clone()));

        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("html")
                .placeholder("왼쪽 영역 지도에서 검토할 코드 영역을 선택하십시오.")
        });
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder("이 대상의 영역 · 항목 번호 필터…")
        });
        let _subs = vec![
            cx.subscribe(&editor, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.error = None;
                    cx.notify();
                }
            }),
            cx.subscribe(&filter, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let req = ctx_target.to_scope_request();
        let mut this = Self {
            api,
            slug,
            design_source: project.design_source.clone(),
            can_work_perm,
            local_workspace,
            as_is_workspace,
            version: version.clone(),
            origin_fixed_version,
            from_review: ctx_target.from_review,
            initial_review_screen,
            backend_mode: ctx_target.backend_mode,
            agent_busy: ctx_target.agent_busy,
            list_meta: None,
            available_scopes: Vec::new(),
            show_scope_picker: false,
            files_cache: BTreeMap::new(),
            lens: None,
            current_key: None,
            saved_slice_code: String::new(),
            history: Vec::new(),
            history_pos: 0,
            editor,
            filter,
            show_map: true,
            wide: false,
            loading: false,
            saving: false,
            checking: false,
            check_result: None,
            show_all_check_errors: false,
            error: None,
            notice: None,
            pending_discard: None,
            conflict: None,
            phase: SlidePhase::Opening,
            anim_seq: 1,
            saved_any: false,
            focus_handle,
            _close_task: None,
            _subs,
            load_seq: 0,
        };
        this.load_initial_scope(version, req, window, cx);
        this
    }

    pub fn is_closing(&self) -> bool {
        self.phase == SlidePhase::Closing
    }

    pub fn set_agent_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.agent_busy != busy {
            self.agent_busy = busy;
            cx.notify();
        }
    }

    fn uses_local_git_workspace(&self, ver: &str) -> bool {
        ver == "work"
            && (!self.api.is_local() || self.design_source == "git")
            && self
                .local_workspace
                .as_ref()
                .is_some_and(|p| p.join("design").is_dir())
    }

    fn current_slice(&self) -> Option<&CodeSlice> {
        let key = self.current_key.as_deref()?;
        self.lens.as_ref()?.find(key)
    }

    /// 버전·권한 기준으로 작업본 저장이 가능한 상태인지
    fn can_edit_version(&self) -> bool {
        if self.agent_busy || self.version != "work" || !self.can_work_perm {
            return false;
        }
        if self.uses_local_git_workspace("work") {
            return true;
        }
        self.list_meta.as_ref().is_some_and(|l| l.writable)
    }

    /// 현재 선택된 조각을 직접 편집·부분 병합 저장할 수 있는지
    fn can_edit_current_slice(&self) -> bool {
        self.can_edit_version()
            && self
                .current_slice()
                .is_some_and(CodeSlice::is_editable_target)
    }

    fn read_only_banner(&self) -> Option<String> {
        if self.agent_busy {
            return Some(
                "에이전트가 설계 폴더에서 작업하는 중이라 지금은 영역 코드를 읽기만 할 수 있습니다."
                    .into(),
            );
        }
        if self
            .current_slice()
            .is_some_and(|s| !s.is_editable_target())
        {
            return Some(
                "로컬 AS-IS 기존 코드의 대응 근거 영역입니다(읽기 전용 · 대응 설계 계약 알약을 눌러 새 설계를 고치십시오)."
                    .into(),
            );
        }
        if self.can_edit_version() {
            return None;
        }
        if self.uses_local_git_workspace(&self.version) && !self.can_work_perm {
            return Some("설계 작업 권한이 없어 영역 코드를 읽기만 할 수 있습니다.".into());
        }
        self.list_meta
            .as_ref()
            .map(|l| l.read_only_reason.trim())
            .filter(|r| !r.is_empty())
            .map(str::to_string)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.current_key.is_some()
            && self.can_edit_current_slice()
            && self.editor.read(cx).value().as_ref() != self.saved_slice_code.as_str()
    }

    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.phase == SlidePhase::Closing {
            return;
        }
        if self.is_dirty(cx) {
            self.pending_discard = Some(PendingDiscard::CloseModal);
            cx.notify();
            return;
        }
        self.start_slide_out(cx);
    }

    fn start_slide_out(&mut self, cx: &mut Context<Self>) {
        if self.phase == SlidePhase::Closing {
            return;
        }
        self.pending_discard = None;
        self.phase = SlidePhase::Closing;
        self.anim_seq += 1;
        let saved_any = self.saved_any;
        self._close_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SLIDE_MS))
                .await;
            let _ = this.update(cx, |_, cx| {
                cx.emit(SourceModalEvent::Closed { saved_any });
            });
        }));
        cx.notify();
    }

    /// 현재 렌즈가 처음 열었던 검토 화면·상태에서 다른 화면이나 다른 상태 영역으로 옮겨 갔으면 `(screen_id, state_id)` 를 돌려준다.
    fn review_sync_target(&self) -> Option<(String, Option<String>)> {
        if !self.from_review {
            return None;
        }
        let sc_id = self.lens.as_ref()?.anchor.screen_id()?.to_string();
        let active_st = self
            .current_slice()
            .and_then(|s| s.state_id.clone())
            .or_else(|| match &self.lens.as_ref()?.anchor {
                ScopeAnchor::Screen { active_state, .. } => Some(active_state.clone()),
                _ => None,
            });
        if let Some((init_sc, init_st)) = &self.initial_review_screen
            && &sc_id == init_sc
            && active_st.as_deref().unwrap_or("") == init_st.as_str()
        {
            return None;
        }
        Some((sc_id, active_st))
    }

    // -------------------------------------------------------------------------
    // 스코프 영역 로딩 (프로젝트 전체가 아니라 현재 대상과 연결된 2~4개 파일만 읽음)
    // -------------------------------------------------------------------------

    fn load_initial_scope(
        &mut self,
        version: String,
        req: ScopeRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.version = version.clone();
        self.loading = true;
        self.error = None;
        self.notice = None;
        self.load_seq += 1;
        let seq = self.load_seq;
        let use_local = self.uses_local_git_workspace(&version);
        let local_ws = self.local_workspace.clone();
        let as_is_ws = self.as_is_workspace.clone();
        let can_work = self.can_work_perm;
        let (api, slug) = (self.api.clone(), self.slug.clone());

        ui::run_in(
            window,
            cx,
            move || {
                let list = fetch_source_list(&api, &slug, &version, use_local, local_ws.as_deref(), can_work)?;
                let avail: Vec<String> = list.files.iter().map(|f| f.path.clone()).collect();
                let mut files = BTreeMap::new();
                if avail.iter().any(|p| p == "design/model.json") {
                    let m = fetch_one_file(&api, &slug, &version, "design/model.json", use_local, local_ws.as_deref())?;
                    files.insert("design/model.json".into(), m);
                }
                let model_val: Value = files
                    .get("design/model.json")
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or(Value::Null);
                let scopes = slice::list_available_scopes(&model_val, &avail);
                let (anchor, focus_hint) = slice::resolve_scope_request(&model_val, &avail, &req);
                for needed in slice::paths_needed_for_anchor(&model_val, &avail, &anchor) {
                    if !files.contains_key(&needed)
                        && let Ok(text) = fetch_one_file(&api, &slug, &version, &needed, use_local, local_ws.as_deref())
                    {
                        files.insert(needed, text);
                    }
                }
                let mut lens = slice::build_scoped_lens(&anchor, &files);
                append_as_is_slices(&mut lens, as_is_ws.as_deref());
                let init_key = slice::pick_initial_slice_key(&lens, focus_hint.as_deref(), req.backend_mode);
                Ok((list, scopes, files, lens, init_key))
            },
            move |this, res, window, cx| {
                if this.load_seq != seq {
                    return;
                }
                this.loading = false;
                match res {
                    Ok((mut list, scopes, files, lens, init_key)) => {
                        if this
                            .local_workspace
                            .as_ref()
                            .is_some_and(|p| p.join("design/model.json").is_file())
                        {
                            list.has_work = true;
                            if this.can_work_perm {
                                list.can_work = true;
                            }
                        }
                        this.list_meta = Some(list);
                        this.available_scopes = scopes;
                        this.files_cache = files;
                        this.history.clear();
                        this.history_pos = 0;
                        this.apply_loaded_lens(lens, init_key, true, window, cx);
                    }
                    Err(err) => {
                        this.lens = None;
                        this.current_key = None;
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn load_anchor_now(
        &mut self,
        anchor: ScopeAnchor,
        focus_hint: Option<String>,
        push_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading = true;
        self.error = None;
        self.notice = None;
        self.show_scope_picker = false;
        self.load_seq += 1;
        let seq = self.load_seq;
        let version = self.version.clone();
        let use_local = self.uses_local_git_workspace(&version);
        let local_ws = self.local_workspace.clone();
        let as_is_ws = self.as_is_workspace.clone();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let avail: Vec<String> = self
            .list_meta
            .as_ref()
            .map(|l| l.files.iter().map(|f| f.path.clone()).collect())
            .unwrap_or_default();
        let mut files = self.files_cache.clone();
        let backend_mode = self.backend_mode;

        ui::run_in(
            window,
            cx,
            move || {
                if !files.contains_key("design/model.json") && avail.iter().any(|p| p == "design/model.json") {
                    let m = fetch_one_file(&api, &slug, &version, "design/model.json", use_local, local_ws.as_deref())?;
                    files.insert("design/model.json".into(), m);
                }
                let model_val: Value = files
                    .get("design/model.json")
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or(Value::Null);
                for needed in slice::paths_needed_for_anchor(&model_val, &avail, &anchor) {
                    if !files.contains_key(&needed)
                        && let Ok(text) = fetch_one_file(&api, &slug, &version, &needed, use_local, local_ws.as_deref())
                    {
                        files.insert(needed, text);
                    }
                }
                let mut lens = slice::build_scoped_lens(&anchor, &files);
                append_as_is_slices(&mut lens, as_is_ws.as_deref());
                let init_key = slice::pick_initial_slice_key(
                    &lens,
                    focus_hint.as_deref(),
                    backend_mode && focus_hint.is_none(),
                );
                Ok((files, lens, init_key))
            },
            move |this, res, window, cx| {
                if this.load_seq != seq {
                    return;
                }
                this.loading = false;
                match res {
                    Ok((files, lens, init_key)) => {
                        this.files_cache = files;
                        this.apply_loaded_lens(lens, init_key, push_history, window, cx);
                    }
                    Err(err) => {
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn apply_loaded_lens(
        &mut self,
        lens: ScopedLens,
        slice_key: Option<String>,
        push_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = slice_key
            .filter(|k| lens.find(k).is_some())
            .or_else(|| lens.slices.first().map(|s| s.key.clone()));
        self.lens = Some(lens);
        if let Some(key) = picked {
            self.activate_slice_now(&key, push_history, window, cx);
        } else {
            self.current_key = None;
            self.saved_slice_code.clear();
            self.editor.update(cx, |ed, cx| ed.set_value("", window, cx));
        }
    }

    fn activate_slice_now(
        &mut self,
        key: &str,
        push_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lens) = &self.lens else { return };
        let Some(sl) = lens.find(key).cloned() else { return };
        let anchor = lens.anchor.clone();
        self.current_key = Some(sl.key.clone());
        self.saved_slice_code = sl.code.clone();
        self.error = None;
        self.conflict = None;

        if push_history {
            let stop = NavStop {
                anchor,
                slice_key: sl.key.clone(),
                crumb: sl.title.clone(),
            };
            let already_here = self
                .history
                .get(self.history_pos)
                .is_some_and(|cur| cur.anchor == stop.anchor && cur.slice_key == stop.slice_key);
            if !already_here {
                if self.history_pos + 1 < self.history.len() {
                    self.history.truncate(self.history_pos + 1);
                }
                self.history.push(stop);
                if self.history.len() > MAX_HISTORY {
                    self.history.remove(0);
                }
                self.history_pos = self.history.len().saturating_sub(1);
            }
        }

        let lang = sl.language;
        let code = sl.code;
        self.editor.update(cx, |ed, cx| {
            ed.set_highlighter(lang, cx);
            ed.set_value(code, window, cx);
        });
        cx.notify();
    }

    // -------------------------------------------------------------------------
    // 사용자 탐색 동작 (영역 선택 · 연결 그래프 점프 · 앞뒤 탐색 · 버전 전환)
    // -------------------------------------------------------------------------

    fn request_select_slice(
        &mut self,
        key: String,
        push_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_key.as_deref() == Some(key.as_str()) && !self.loading {
            return;
        }
        if self.is_dirty(cx) {
            self.pending_discard = Some(PendingDiscard::SelectSlice { key, push_history });
            cx.notify();
            return;
        }
        self.pending_discard = None;
        self.activate_slice_now(&key, push_history, window, cx);
    }

    fn request_follow_link(&mut self, link: SliceLink, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(next_anchor) = link.switch_scope {
            self.request_switch_scope(next_anchor, Some(link.target_key), true, window, cx);
        } else {
            self.request_select_slice(link.target_key, true, window, cx);
        }
    }

    fn request_switch_scope(
        &mut self,
        anchor: ScopeAnchor,
        focus_hint: Option<String>,
        push_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lens.as_ref().is_some_and(|l| l.anchor == anchor) {
            self.show_scope_picker = false;
            if let Some(k) = focus_hint {
                self.request_select_slice(k, push_history, window, cx);
            } else {
                cx.notify();
            }
            return;
        }
        if self.is_dirty(cx) {
            self.pending_discard = Some(PendingDiscard::SwitchScope {
                anchor,
                focus_hint,
                push_history,
            });
            cx.notify();
            return;
        }
        self.pending_discard = None;
        self.load_anchor_now(anchor, focus_hint, push_history, window, cx);
    }

    fn request_step_history(&mut self, target_pos: usize, window: &mut Window, cx: &mut Context<Self>) {
        if target_pos >= self.history.len() || target_pos == self.history_pos {
            return;
        }
        if self.is_dirty(cx) {
            self.pending_discard = Some(PendingDiscard::StepHistory(target_pos));
            cx.notify();
            return;
        }
        self.pending_discard = None;
        self.go_history_now(target_pos, window, cx);
    }

    fn go_history_now(&mut self, target_pos: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stop) = self.history.get(target_pos).cloned() else {
            return;
        };
        self.history_pos = target_pos;
        if self.lens.as_ref().is_some_and(|l| l.anchor == stop.anchor) {
            self.activate_slice_now(&stop.slice_key, false, window, cx);
        } else {
            self.load_anchor_now(stop.anchor, Some(stop.slice_key), false, window, cx);
        }
    }

    fn request_switch_version(&mut self, version: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.version == version && !self.loading {
            return;
        }
        if self.is_dirty(cx) {
            self.pending_discard = Some(PendingDiscard::SwitchVersion(version));
            cx.notify();
            return;
        }
        self.pending_discard = None;
        self.switch_version_now(version, window, cx);
    }

    fn switch_version_now(&mut self, version: String, window: &mut Window, cx: &mut Context<Self>) {
        // 보고 있던 영역(화면·상태·선택한 조각 키)을 그대로 유지한 채 버전만 바꾼다
        let mut req = ScopeRequest {
            backend_mode: self.backend_mode,
            target_id: self.current_key.clone(),
            ..Default::default()
        };
        if let Some(lens) = &self.lens {
            match &lens.anchor {
                ScopeAnchor::Screen {
                    screen_id,
                    active_state,
                } => {
                    req.screen_id = Some(screen_id.clone());
                    req.screen_state = active_state.clone();
                }
                ScopeAnchor::Doc { doc_path } => {
                    req.preferred_path = Some(doc_path.clone());
                }
                ScopeAnchor::Artifact { focus_id } => {
                    req.target_id = Some(focus_id.clone());
                }
                ScopeAnchor::Asset { path } => {
                    req.preferred_path = Some(path.clone());
                }
            }
        }
        self.files_cache.clear();
        self.load_initial_scope(version, req, window, cx);
    }

    // -------------------------------------------------------------------------
    // 부분 병합(Surgical Splice-Back) 저장 · 되돌리기 · 검사
    // -------------------------------------------------------------------------

    fn revert_current_slice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conflict.is_some() {
            self.show_latest_slice(window, cx);
            return;
        }
        let saved = self.saved_slice_code.clone();
        self.pending_discard = None;
        self.error = None;
        self.editor.update(cx, |ed, cx| ed.set_value(saved, window, cx));
        self.notice = Some("이 영역을 저장된 내용으로 되돌렸습니다.".into());
        cx.notify();
    }

    /// 편집한 영역만 지금 파일에 합쳐 저장한다. 같은 영역이 그 사이 바뀌었으면 저장하지 않고 묻는다.
    /// `replace` 는 사용자가 그 바뀐 내용을 알고도 자기 내용으로 바꾸기로 골랐다는 뜻이다
    fn save_current_slice(
        &mut self,
        after: Option<PendingDiscard>,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || !self.can_edit_current_slice() {
            return;
        }
        let (Some(sl), Some(lens)) = (self.current_slice().cloned(), self.lens.clone()) else {
            return;
        };
        let base = match self.conflict.take() {
            Some(seen) if replace => seen.code,
            _ => self.saved_slice_code.clone(),
        };
        let edited = self.editor.read(cx).value().to_string();

        self.saving = true;
        self.error = None;
        self.notice = None;
        let use_local = self.uses_local_git_workspace("work");
        let local_ws = self.local_workspace.clone();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let files = self.files_cache.clone();
        let (anchor, keep_key, slice_title) = (lens.anchor.clone(), sl.key.clone(), sl.title);
        let (path, save_path) = (sl.origin_path.clone(), sl.origin_path);

        ui::run_in(
            window,
            cx,
            move || {
                let merge = |latest: &str| {
                    slice::merge_slice_into_latest(&lens, &files, &sl.key, &base, &edited, latest)
                };
                if use_local && let Some(root) = local_ws {
                    return save_onto_latest(
                        &save_path,
                        || read_local_latest(&root, &save_path),
                        merge,
                        |latest, content| write_local_latest(&root, &save_path, latest, content),
                    );
                }
                save_onto_latest(
                    &save_path,
                    || {
                        let now = api.design_file(&slug, "work", &save_path)?;
                        Ok(LatestFile { content: now.file.content, revision: now.revision })
                    },
                    merge,
                    |latest, content| {
                        let body = WriteDesignSourceFile {
                            path: save_path.clone(),
                            content: content.to_string(),
                        };
                        Ok(api.write_design_file(&slug, &body, latest.revision.as_deref())?.content)
                    },
                )
            },
            move |this, res, window, cx| {
                this.saving = false;
                // 저장하는 동안 다른 영역이나 버전으로 옮겨 갔으면 지금 편집기의 내용은 건드리지 않는다
                let same_target = this.version == "work"
                    && this.lens.as_ref().is_some_and(|l| l.anchor == anchor);
                let here = same_target && this.current_key.as_deref() == Some(keep_key.as_str());
                match res {
                    Ok(SliceSave::Saved { content, key, others_changed }) => {
                        let mut after = after;
                        this.saved_any = true;
                        this.pending_discard = None;
                        if this.version == "work" {
                            let follow = match &mut after {
                                Some(PendingDiscard::SelectSlice { key, .. }) => Some(key),
                                _ => None,
                            };
                            let moved = same_target.then_some((keep_key.as_str(), key.as_str()));
                            this.replace_file(&path, content, moved, follow);
                        }
                        if here && let Some(code) = this.current_slice().map(|s| s.code.clone()) {
                            this.saved_slice_code = code.clone();
                            if after.is_none() {
                                this.editor.update(cx, |ed, cx| ed.set_value(code, window, cx));
                            }
                        }
                        this.notice = Some(if others_changed {
                            format!("‘{slice_title}’ 영역을 저장했습니다. 그 사이 바뀐 다른 부분은 그대로 두었습니다.")
                        } else {
                            format!("‘{slice_title}’ 영역을 {path} 에 부분 병합 저장했습니다")
                        });
                        cx.emit(SourceModalEvent::Saved);
                        if here && let Some(next) = after {
                            this.perform_discard_target(next, window, cx);
                        }
                    }
                    Ok(SliceSave::Conflict { file, key, code }) => {
                        if here {
                            this.pending_discard = None;
                            this.conflict = Some(SliceConflict { path, file, key, code });
                        }
                    }
                    Ok(SliceSave::Missing) => {
                        this.error = Some(
                            "지금 파일에서 이 영역을 찾지 못해 저장하지 않았습니다. 그 사이 지워졌거나 제목이 바뀌었을 수 있습니다. 쓰던 내용을 복사해 두고 창을 닫았다가 다시 여십시오."
                                .into(),
                        );
                    }
                    Err(err) => {
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    /// 바뀐 파일 하나를 반영해 지금 대상의 영역을 다시 나눈다. 줄 수가 달라졌을 수 있으므로 모든 영역의 범위를 다시 계산하고,
    /// 앞에 다른 영역이 늘거나 줄어 키가 옮겨 간 영역은 지금 영역 · 탐색 이력 · `follow` 의 키도 따라 옮긴다.
    /// `moved` 는 이미 아는 (앞선 키, 새 키)다
    fn replace_file(
        &mut self,
        path: &str,
        content: String,
        moved: Option<(&str, &str)>,
        follow: Option<&mut String>,
    ) {
        self.files_cache.insert(path.to_string(), content);
        if let Some(old) = self.lens.take() {
            let mut now = slice::build_scoped_lens(&old.anchor, &self.files_cache);
            append_as_is_slices(&mut now, self.as_is_workspace.as_deref());
            let renew = |key: &mut String| match moved {
                Some((from, to)) if key == from => *key = to.to_string(),
                _ => {
                    if let Some(next) = slice::key_after_rebuild(&old, &now, key) {
                        *key = next;
                    }
                }
            };
            self.history
                .iter_mut()
                .filter(|stop| stop.anchor == old.anchor)
                .for_each(|stop| renew(&mut stop.slice_key));
            self.current_key.iter_mut().chain(follow).for_each(renew);
            self.lens = Some(now);
        }
        if path == "design/model.json"
            && let Some(avail) = self
                .list_meta
                .as_ref()
                .map(|l| l.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>())
        {
            let model_val: Value = self
                .files_cache
                .get("design/model.json")
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Value::Null);
            self.available_scopes = slice::list_available_scopes(&model_val, &avail);
        }
    }

    /// 그 사이 바뀐 이 영역의 지금 내용을 편집기에 불러온다(쓰던 내용은 지워진다)
    fn show_latest_slice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(seen), Some(from)) = (self.conflict.take(), self.current_key.clone()) else {
            return;
        };
        self.pending_discard = None;
        self.replace_file(&seen.path, seen.file, Some((&from, &seen.key)), None);
        if let Some(lens) = self.lens.take() {
            self.apply_loaded_lens(lens, Some(seen.key), false, window, cx);
        }
        self.notice = Some("최신 내용을 불러왔습니다.".into());
        cx.notify();
    }

    fn perform_discard_target(
        &mut self,
        target: PendingDiscard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_discard = None;
        match target {
            PendingDiscard::CloseModal => self.start_slide_out(cx),
            PendingDiscard::SelectSlice { key, push_history } => {
                self.activate_slice_now(&key, push_history, window, cx);
            }
            PendingDiscard::SwitchScope {
                anchor,
                focus_hint,
                push_history,
            } => {
                self.load_anchor_now(anchor, focus_hint, push_history, window, cx);
            }
            PendingDiscard::StepHistory(pos) => {
                self.go_history_now(pos, window, cx);
            }
            PendingDiscard::SwitchVersion(ver) => {
                self.switch_version_now(ver, window, cx);
            }
        }
    }

    fn run_quick_check(&mut self, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        self.error = None;
        let use_local = self.uses_local_git_workspace("work");
        let local_ws = self.local_workspace.clone();
        let (api, slug) = (self.api.clone(), self.slug.clone());

        ui::run(
            cx,
            move || {
                if use_local && let Some(root) = local_ws {
                    let rep = check::check(&root.join("design"), check::Options { work: true });
                    return Ok(CheckResult {
                        passed: rep.passed(),
                        summary: rep.summary(),
                        errors: rep.errors,
                    });
                }
                api.design_check(&slug)
            },
            |this, res, _| {
                this.checking = false;
                match res {
                    Ok(report) => {
                        this.show_all_check_errors = !report.passed;
                        this.check_result = Some(report);
                    }
                    Err(err) => {
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn jump_to_check_error(&mut self, err: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(did) = slice::extract_design_id(err) {
            if let Some(lens) = &self.lens
                && let Some(found) = lens
                    .slices
                    .iter()
                    .find(|s| s.design_id.as_deref() == Some(did.as_str()))
            {
                let k = found.key.clone();
                self.request_select_slice(k, true, window, cx);
                return;
            }
            let model_val: Value = self
                .files_cache
                .get("design/model.json")
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Value::Null);
            let avail: Vec<String> = self
                .list_meta
                .as_ref()
                .map(|l| l.files.iter().map(|f| f.path.clone()).collect())
                .unwrap_or_default();
            let req = ScopeRequest {
                target_id: Some(did),
                preferred_path: path_in_check_error(err),
                ..Default::default()
            };
            let (anchor, hint) = slice::resolve_scope_request(&model_val, &avail, &req);
            self.request_switch_scope(anchor, hint, true, window, cx);
        } else if let Some(path) = path_in_check_error(err) {
            let model_val: Value = self
                .files_cache
                .get("design/model.json")
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Value::Null);
            let avail: Vec<String> = self
                .list_meta
                .as_ref()
                .map(|l| l.files.iter().map(|f| f.path.clone()).collect())
                .unwrap_or_default();
            let req = ScopeRequest {
                preferred_path: Some(path),
                ..Default::default()
            };
            let (anchor, hint) = slice::resolve_scope_request(&model_val, &avail, &req);
            self.request_switch_scope(anchor, hint, true, window, cx);
        }
    }

    // -------------------------------------------------------------------------
    // UI 렌더링 (ADE 스코프 헤더 · 그래프 탐색 막대 · 영역 지도 · 조각 편집기)
    // -------------------------------------------------------------------------

    fn render_header(&self, dirty: bool, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let can_edit = self.can_edit_current_slice();
        let ver_label = if self.version == "work" {
            "작업본".to_string()
        } else {
            format!("버전 {}", self.version)
        };

        let (badge, title, subtitle) = match &self.lens {
            Some(l) => (l.header_badge, l.header_title.clone(), l.header_subtitle.clone()),
            None => ("코드 영역", "설계 영역 불러오는 중…".into(), String::new()),
        };

        let mut left = h_flex()
            .gap_2()
            .items_center()
            .min_w_0()
            .flex_1()
            .child(
                Button::new("src-toggle-map")
                    .xsmall()
                    .ghost()
                    .icon(if self.show_map {
                        IconName::PanelLeftClose
                    } else {
                        IconName::PanelLeftOpen
                    })
                    .tooltip(if self.show_map {
                        "영역 지도 접기"
                    } else {
                        "영역 지도 펼치기"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_map = !this.show_map;
                        cx.notify();
                    })),
            )
            .child(accent_chip(badge, cx))
            .child(div().text_sm().font_semibold().truncate().child(title))
            .child(chip(ver_label, cx));

        if !subtitle.is_empty() {
            left = left.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(subtitle),
            );
        }
        if self.available_scopes.len() > 1 {
            left = left.child(
                Button::new("src-scope-picker-toggle")
                    .xsmall()
                    .ghost()
                    .icon(if self.show_scope_picker {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .label("대상 전환")
                    .selected(self.show_scope_picker)
                    .tooltip("다른 화면이나 설계 문서의 영역 렌즈로 전환합니다")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_scope_picker = !this.show_scope_picker;
                        cx.notify();
                    })),
            );
        }
        if dirty {
            left = left.child(accent_chip("영역 수정됨", cx));
        } else if !can_edit {
            left = left.child(chip("읽기 전용", cx));
        }

        let mut right = h_flex().gap_1p5().items_center().flex_shrink_0();

        if let Some((sync_sc, sync_st)) = self.review_sync_target() {
            right = right.child(
                Button::new("src-sync-review")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Frame)
                    .label("검토 화면 맞춤")
                    .tooltip("뒤의 [설계 검토] 시연 화면도 지금 탐색 중인 화면·상태로 이동시킵니다")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.initial_review_screen =
                            Some((sync_sc.clone(), sync_st.clone().unwrap_or_default()));
                        cx.emit(SourceModalEvent::SyncReview {
                            screen_id: sync_sc.clone(),
                            state_id: sync_st.clone(),
                        });
                        this.notice = Some("검토 시연 화면의 위치도 이 영역에 맞췄습니다.".into());
                        cx.notify();
                    })),
            );
        }

        if self.version != "work"
            && self
                .list_meta
                .as_ref()
                .is_some_and(|l| l.has_work && (l.can_work || self.uses_local_git_workspace("work")))
        {
            right = right.child(
                Button::new("src-switch-work")
                    .xsmall()
                    .primary()
                    .label("작업본에서 편집")
                    .tooltip("지금 보고 있는 이 영역 그대로 작업본(design/)을 열어 편집합니다")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.request_switch_version("work".into(), window, cx);
                    })),
            );
        } else if self.version == "work"
            && let Some(orig) = self.origin_fixed_version.clone()
        {
            let orig_label = format!("{orig} 보기");
            right = right.child(
                Button::new("src-switch-orig")
                    .xsmall()
                    .ghost()
                    .label(orig_label)
                    .tooltip("원래 보고 있던 고정 버전의 같은 영역과 비교합니다")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_switch_version(orig.clone(), window, cx);
                    })),
            );
        }

        right = right
            .child(
                Button::new("src-wide")
                    .xsmall()
                    .ghost()
                    .label(if self.wide { "기본 폭" } else { "넓게" })
                    .tooltip("사이드 코드 렌즈 너비 전환")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.wide = !this.wide;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("src-slide-close")
                    .small()
                    .ghost()
                    .icon(IconName::PanelRightClose)
                    .label("닫기")
                    .tooltip("옆으로 닫기 (Esc)")
                    .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
            );

        h_flex()
            .gap_2()
            .items_center()
            .justify_between()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(left)
            .child(right)
    }

    /// [대상 전환]을 펼쳤을 때만 보이는 설계 단위(화면·문서) 선택 띠
    fn render_scope_picker(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.show_scope_picker || self.available_scopes.is_empty() {
            return None;
        }
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let cur_anchor = self.lens.as_ref().map(|l| &l.anchor);

        let mut pills = h_flex().gap_1p5().flex_wrap().items_center();
        pills = pills.child(div().text_xs().font_semibold().text_color(muted).child("검토 대상:"));
        for (ix, sc) in self.available_scopes.iter().enumerate() {
            let is_cur = cur_anchor.is_some_and(|a| match (a, &sc.anchor) {
                (
                    ScopeAnchor::Screen { screen_id: a_id, .. },
                    ScopeAnchor::Screen { screen_id: b_id, .. },
                ) => a_id == b_id,
                _ => a == &sc.anchor,
            });
            let next_anchor = sc.anchor.clone();
            let lbl = if sc.id_label.is_empty() || sc.title.starts_with(&sc.id_label) {
                format!("{} · {}", sc.badge, sc.title)
            } else {
                format!("{} {}", sc.id_label, sc.title)
            };
            pills = pills.child(
                Button::new(("src-scope-opt", ix))
                    .xsmall()
                    .ghost()
                    .selected(is_cur)
                    .label(lbl)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_switch_scope(next_anchor.clone(), None, true, window, cx);
                    })),
            );
        }

        Some(
            div()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(border)
                .bg(cx.theme().secondary)
                .child(pills),
        )
    }

    /// ADE 그래프 탐색 막대: 앞·뒤 탐색 이력 빵부스러기 + 현재 영역과 직결된 설계/마크업 참조 알약
    fn render_graph_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let sl = self.current_slice()?;
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;

        let can_back = self.history_pos > 0;
        let can_fwd = self.history_pos + 1 < self.history.len();
        let back_pos = self.history_pos.saturating_sub(1);
        let fwd_pos = self.history_pos + 1;

        let mut trail = h_flex()
            .gap_1()
            .items_center()
            .flex_wrap()
            .child(
                Button::new("src-hist-back")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ChevronLeft)
                    .tooltip("이전 탐색 영역 (⌥←)")
                    .disabled(!can_back)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_step_history(back_pos, window, cx);
                    })),
            )
            .child(
                Button::new("src-hist-fwd")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ChevronRight)
                    .tooltip("다음 탐색 영역 (⌥→)")
                    .disabled(!can_fwd)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_step_history(fwd_pos, window, cx);
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("탐색 경로:"),
            );

        let start_ix = self.history.len().saturating_sub(5);
        for (offset, stop) in self.history[start_ix..].iter().enumerate() {
            let pos = start_ix + offset;
            if offset > 0 {
                trail = trail.child(div().text_xs().text_color(muted).child("→"));
            }
            let active = pos == self.history_pos;
            trail = trail.child(
                Button::new(("src-crumb", pos))
                    .xsmall()
                    .ghost()
                    .selected(active)
                    .label(stop.crumb.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_step_history(pos, window, cx);
                    })),
            );
        }

        let mut bar = v_flex()
            .gap_1p5()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(trail);

        if !sl.links.is_empty() {
            let mut hops = h_flex().gap_1p5().flex_wrap().items_center().child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(muted)
                    .child("연결 영역 이동:"),
            );
            for (ix, link) in sl.links.iter().enumerate() {
                let lnk = link.clone();
                let pill_label = format!("{} · {}", link.relation, link.label);
                hops = hops.child(
                    Button::new(("src-hop", ix))
                        .xsmall()
                        .ghost()
                        .label(pill_label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.request_follow_link(lnk.clone(), window, cx);
                        })),
                );
            }
            bar = bar.child(hops);
        }

        Some(bar)
    }

    /// 왼쪽 스코프 영역 지도: 오직 현재 검토 화면/문서에 속한 마크업·스타일·계약 조각만 묶어 보여 준다
    fn render_region_map(&self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let query = self.filter.read(cx).value().trim().to_lowercase();

        let top = v_flex()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(border)
            .child(Input::new(&self.filter).xsmall());

        let mut map_list = v_flex().gap_0p5().p_2();
        if self.loading && self.lens.is_none() {
            map_list = map_list.child(note("현재 화면의 영역을 분석하는 중…", cx));
        } else if let Some(lens) = &self.lens {
            let is_doc = matches!(lens.anchor, ScopeAnchor::Doc { .. });
            let groups = [
                SliceGroup::Markup,
                SliceGroup::StyleData,
                SliceGroup::Contract,
                SliceGroup::AsIs,
            ];
            let mut any_shown = false;
            let mut row_ix = 0usize;

            for group in groups {
                let items: Vec<&CodeSlice> = lens
                    .slices
                    .iter()
                    .filter(|s| s.group == group)
                    .filter(|s| {
                        query.is_empty()
                            || s.title.to_lowercase().contains(&query)
                            || s.subtitle.to_lowercase().contains(&query)
                            || s.kind.badge().to_lowercase().contains(&query)
                    })
                    .collect();
                if items.is_empty() {
                    continue;
                }
                any_shown = true;
                map_list = map_list.child(
                    div()
                        .px_2()
                        .pt_2()
                        .pb_0p5()
                        .text_xs()
                        .font_semibold()
                        .text_color(muted)
                        .child(format!("{} ({})", group.label(is_doc), items.len())),
                );

                for item in items {
                    let key = item.key.clone();
                    let selected = self.current_key.as_deref() == Some(key.as_str());
                    let title = if item.is_review_focus {
                        format!("★ {}", item.title)
                    } else {
                        item.title.clone()
                    };
                    let badge = item.kind.badge();
                    let sub = item.subtitle.clone();
                    map_list = map_list.child(
                        v_flex()
                            .id(("src-slice-item", row_ix))
                            .gap_0p5()
                            .px_2()
                            .py_1p5()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(selected, |d| d.bg(accent))
                            .hover(move |s| s.bg(accent))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.request_select_slice(key.clone(), true, window, cx);
                            }))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .when(selected || item.is_review_focus, |d| d.font_semibold())
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(badge),
                                    ),
                            )
                            .children((!sub.is_empty()).then(|| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(sub)
                            })),
                    );
                    row_ix += 1;
                }
            }

            if !any_shown {
                map_list = map_list.child(note(
                    if lens.slices.is_empty() {
                        "이 대상에서 추출된 코드 영역이 없습니다."
                    } else {
                        "필터와 일치하는 코드 영역이 없습니다."
                    },
                    cx,
                ));
            }
        }

        v_flex()
            .w(px(REGION_MAP_W))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(border)
            .child(top)
            .child(
                div()
                    .id("src-region-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(map_list),
            )
    }

    /// 편집기 바로 위: 현재 영역의 원본 파일 내 정확한 줄 위치(Provenance)와 이 영역에 걸린 정합성 오류만 선별해 표시
    fn render_provenance_strip(&self, sl: &CodeSlice, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let can_edit = self.can_edit_current_slice();

        let mode_note = if can_edit {
            "이 영역만 원본 파일에 부분 병합"
        } else if !sl.is_editable_target() {
            "읽기 전용 근거"
        } else {
            "읽기 전용"
        };

        let mut strip = v_flex()
            .gap_1()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(border)
            .bg(cx.theme().secondary)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .min_w_0()
                            .flex_1()
                            .child(chip(sl.kind.badge(), cx))
                            .child(div().text_xs().font_semibold().truncate().child(sl.title.clone()))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(sl.provenance_label()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted)
                            .child(mode_note),
                    ),
            );

        if let Some(check) = &self.check_result {
            let scoped_errors: Vec<&String> = check
                .errors
                .iter()
                .filter(|e| check_error_matches_slice(e, sl))
                .take(4)
                .collect();
            for err in scoped_errors {
                strip = strip.child(
                    div()
                        .text_xs()
                        .text_color(danger)
                        .child(format!("⚠ 이 영역 관련 검사 지적: {err}")),
                );
            }
        }

        strip
    }

    fn render_discard_bar(&self, pending: &PendingDiscard, cx: &mut Context<Self>) -> Div {
        let target = pending.clone();
        let target_for_save = pending.clone();
        let prompt = match pending {
            PendingDiscard::CloseModal => {
                "저장하지 않은 영역 코드 수정이 있습니다. 닫기 전에 부분 병합해 저장할까요?"
            }
            PendingDiscard::SelectSlice { .. } | PendingDiscard::StepHistory(_) => {
                "저장하지 않은 영역 코드 수정이 있습니다. 다른 영역으로 탐색하기 전에 저장할까요?"
            }
            PendingDiscard::SwitchScope { .. } => {
                "저장하지 않은 영역 코드 수정이 있습니다. 다른 검토 대상으로 옮기기 전에 저장할까요?"
            }
            PendingDiscard::SwitchVersion(_) => {
                "저장하지 않은 영역 코드 수정이 있습니다. 버전을 바꾸기 전에 저장할까요?"
            }
        };
        h_flex()
            .gap_2()
            .flex_wrap()
            .items_center()
            .justify_between()
            .px_3()
            .py_2()
            .bg(cx.theme().secondary)
            .border_b_1()
            .border_color(cx.theme().warning)
            .child(div().text_xs().font_semibold().child(prompt))
            .child(
                h_flex()
                    .gap_1p5()
                    .child(
                        Button::new("src-discard-save")
                            .xsmall()
                            .primary()
                            .label("영역 저장 후 이동")
                            .disabled(self.saving)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.save_current_slice(Some(target_for_save.clone()), false, window, cx);
                            })),
                    )
                    .child(
                        Button::new("src-discard-drop")
                            .xsmall()
                            .danger()
                            .label("변경 버리기")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.perform_discard_target(target.clone(), window, cx);
                            })),
                    )
                    .child(
                        Button::new("src-discard-stay")
                            .xsmall()
                            .ghost()
                            .label("계속 편집")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_discard = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    /// 저장하려는 영역이 그 사이 바뀌었을 때 어떻게 할지 묻는 띠
    fn render_conflict_bar(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_1p5()
            .px_3()
            .py_2()
            .bg(cx.theme().secondary)
            .border_b_1()
            .border_color(cx.theme().warning)
            .child(div().text_xs().font_semibold().child(
                "이 영역은 창을 연 뒤 다른 사람이나 에이전트가 먼저 고쳤습니다. 그 내용이 지워지지 않도록 저장하지 않았습니다.",
            ))
            .child(div().text_xs().child(
                "쓰던 내용은 편집기에 그대로 있습니다. 최신 내용을 불러오면 쓰던 내용은 지워지므로 필요하면 먼저 복사하십시오.",
            ))
            .child(
                h_flex()
                    .gap_1p5()
                    .flex_wrap()
                    .child(
                        Button::new("src-conflict-copy")
                            .xsmall()
                            .label("내 내용 복사")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let mine = this.editor.read(cx).value().to_string();
                                cx.write_to_clipboard(ClipboardItem::new_string(mine));
                                this.notice = Some("쓰던 내용을 복사했습니다.".into());
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("src-conflict-latest")
                            .xsmall()
                            .primary()
                            .label("최신 내용 불러오기")
                            .disabled(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_latest_slice(window, cx);
                            })),
                    )
                    .child(
                        Button::new("src-conflict-replace")
                            .xsmall()
                            .danger()
                            .label("내 내용으로 바꾸기")
                            .tooltip("먼저 고쳐진 이 영역을 지금 편집기의 내용으로 바꿉니다. 파일의 다른 부분은 그대로 둡니다")
                            .disabled(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let after = this.pending_discard.clone();
                                this.save_current_slice(after, true, window, cx);
                            })),
                    ),
            )
    }

    fn render_check_panel(&self, check: &CheckResult, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.show_all_check_errors || check.errors.is_empty() {
            return None;
        }
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let mut rows = v_flex().gap_1();
        for (ix, err) in check.errors.iter().take(30).enumerate() {
            let err_str = err.clone();
            let can_jump =
                slice::extract_design_id(err).is_some() || path_in_check_error(err).is_some();
            let mut line = h_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(danger)
                        .child(format!("· {err}")),
                );
            if can_jump {
                line = line.child(
                    Button::new(("src-err-jump", ix))
                        .xsmall()
                        .ghost()
                        .label("영역 이동")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.jump_to_check_error(&err_str, window, cx);
                        })),
                );
            }
            rows = rows.child(line);
        }
        Some(
            div()
                .id("src-check-errors")
                .max_h(px(150.))
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(border)
                .bg(cx.theme().secondary)
                .child(rows),
        )
    }

    fn render_footer(&self, dirty: bool, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let can_edit = self.can_edit_current_slice();

        let mut status_left = h_flex().gap_2().items_center().min_w_0().flex_1();
        if self.version == "work" {
            status_left = status_left.child(
                Button::new("src-quick-check")
                    .xsmall()
                    .ghost()
                    .icon(IconName::CircleCheck)
                    .label(if self.checking { "검사 중…" } else { "정합성 검사" })
                    .tooltip("부분 저장된 설계 원본과 화면 마크업의 정합성을 검사합니다")
                    .disabled(self.checking || self.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.run_quick_check(cx))),
            );
        }
        if let Some(check) = &self.check_result {
            let color = if check.passed {
                cx.theme().success
            } else {
                cx.theme().danger
            };
            status_left = status_left.child(
                div()
                    .id("src-check-summary")
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_semibold()
                    .text_color(color)
                    .when(!check.errors.is_empty(), |d| d.cursor_pointer())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_all_check_errors = !this.show_all_check_errors;
                        cx.notify();
                    }))
                    .child(check.summary.clone()),
            );
        } else if let Some(msg) = &self.notice {
            status_left = status_left.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().success)
                    .child(msg.clone()),
            );
        } else {
            status_left = status_left.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(if can_edit {
                        "⌘F 영역 내 검색 · ⌥←/→ 탐색 이력 · ⌘S 영역 병합 저장 · Esc 닫기"
                    } else {
                        "⌘F 영역 내 검색 · ⌥←/→ 탐색 이력 · Esc 닫기"
                    }),
            );
        }

        let mut actions = h_flex().gap_2().items_center().flex_shrink_0();
        if can_edit {
            actions = actions
                .child(
                    Button::new("src-revert")
                        .small()
                        .ghost()
                        .icon(IconName::Undo)
                        .label("되돌리기")
                        .disabled(!dirty || self.saving)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.revert_current_slice(window, cx);
                        })),
                )
                .child(
                    Button::new("src-save")
                        .small()
                        .primary()
                        .icon(IconName::Check)
                        .label(if self.saving {
                            "병합 중…"
                        } else {
                            "영역 저장"
                        })
                        .tooltip("이 영역의 수정만 원본 파일에 부분 병합해 저장합니다 (⌘S)")
                        .disabled(!dirty || self.saving || self.current_key.is_none())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_current_slice(None, false, window, cx);
                        })),
                );
        }
        actions = actions.child(
            Button::new("src-footer-close")
                .small()
                .ghost()
                .label("닫기")
                .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
        );

        h_flex()
            .gap_2()
            .items_center()
            .justify_between()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(border)
            .child(status_left)
            .child(actions)
    }
}

impl Render for SourceModalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dirty = self.is_dirty(cx);
        let can_edit = self.can_edit_current_slice();
        let drawer_w = if self.wide {
            DRAWER_W_WIDE
        } else {
            DRAWER_W_NORMAL
        };
        let phase = self.phase;

        let header = self.render_header(dirty, cx);
        let scope_picker = self.render_scope_picker(cx);
        let graph_bar = self.render_graph_bar(cx);
        let discard_bar = self
            .pending_discard
            .as_ref()
            .map(|p| self.render_discard_bar(p, cx));
        let conflict_bar = (dirty && self.conflict.is_some()).then(|| self.render_conflict_bar(cx));
        let ro_banner = self.read_only_banner().map(|msg| {
            div()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().secondary)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(msg)
        });
        let err_box = self
            .error
            .as_ref()
            .map(|e| div().px_3().py_2().child(error_banner(e, cx)));

        let active_slice = self.current_slice().cloned();
        let editor_column = if self.loading && active_slice.is_none() {
            v_flex()
                .flex_1()
                .h_full()
                .p_6()
                .child(note("현재 검토 화면과 연결된 코드 영역만 추출하는 중…", cx))
                .into_any_element()
        } else if let Some(sl) = active_slice {
            let provenance = self.render_provenance_strip(&sl, cx);
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .child(provenance)
                .child(
                    div().flex_1().min_w_0().min_h_0().child(
                        Editor::new(&self.editor)
                            .h(relative(1.))
                            .bordered(false)
                            .readonly(!can_edit || self.saving),
                    ),
                )
                .into_any_element()
        } else {
            v_flex()
                .flex_1()
                .h_full()
                .p_6()
                .child(note("표시할 설계 영역이 없습니다.", cx))
                .into_any_element()
        };

        let split = h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(self.show_map.then(|| self.render_region_map(cx)))
            .child(editor_column);

        let check_panel = self
            .check_result
            .as_ref()
            .and_then(|c| self.render_check_panel(c, cx));
        let footer = self.render_footer(dirty, cx);

        let drawer = v_flex()
            .id("source-modal-drawer")
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(drawer_w))
            .max_w(relative(0.95))
            .bg(cx.theme().background)
            .border_l_1()
            .border_color(cx.theme().border)
            .shadow_xl()
            .child(header)
            .children(scope_picker)
            .children(graph_bar)
            .children(discard_bar)
            .children(conflict_bar)
            .children(ro_banner)
            .children(err_box)
            .child(split)
            .children(check_panel)
            .child(footer)
            .with_animation(
                ("source-drawer-slide", self.anim_seq),
                Animation::new(Duration::from_millis(SLIDE_MS)),
                move |el, delta| {
                    let eased = 1.0 - (1.0 - delta).powi(3);
                    let offset = match phase {
                        SlidePhase::Opening => -drawer_w * (1.0 - eased),
                        SlidePhase::Closing => -drawer_w * eased,
                    };
                    el.right(px(offset))
                },
            );

        let backdrop = div()
            .id("source-modal-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(hsla(0., 0., 0., 0.38))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.request_close(cx);
                }),
            )
            .with_animation(
                ("source-backdrop-fade", self.anim_seq),
                Animation::new(Duration::from_millis(SLIDE_MS)),
                move |el, delta| {
                    let alpha = match phase {
                        SlidePhase::Opening => 0.38 * delta,
                        SlidePhase::Closing => 0.38 * (1.0 - delta),
                    };
                    el.bg(hsla(0., 0., 0., alpha))
                },
            );

        div()
            .id("source-modal-host")
            .absolute()
            .inset_0()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if (m.platform || m.control) && ev.keystroke.key.eq_ignore_ascii_case("s") {
                    cx.stop_propagation();
                    if this.is_dirty(cx) && this.can_edit_current_slice() {
                        this.save_current_slice(None, false, window, cx);
                    }
                } else if m.alt && !m.platform && !m.control && ev.keystroke.key == "left" {
                    if this.history_pos > 0 {
                        cx.stop_propagation();
                        let prev = this.history_pos - 1;
                        this.request_step_history(prev, window, cx);
                    }
                } else if m.alt && !m.platform && !m.control && ev.keystroke.key == "right" {
                    if this.history_pos + 1 < this.history.len() {
                        cx.stop_propagation();
                        let next = this.history_pos + 1;
                        this.request_step_history(next, window, cx);
                    }
                } else if !m.platform && !m.control && !m.alt && ev.keystroke.key == "escape" {
                    if this.show_scope_picker {
                        cx.stop_propagation();
                        this.show_scope_picker = false;
                        cx.notify();
                    } else if this.pending_discard.is_some() {
                        cx.stop_propagation();
                        this.pending_discard = None;
                        cx.notify();
                    } else {
                        cx.stop_propagation();
                        this.request_close(cx);
                    }
                }
            }))
            .child(backdrop)
            .child(drawer)
    }
}

// -----------------------------------------------------------------------------
// 소스 파일 읽기 도우미 (로컬 Git 작업 공간 / 원격·로컬 서버 API 겸용)
// -----------------------------------------------------------------------------

fn fetch_source_list(
    api: &Api,
    slug: &str,
    version: &str,
    use_local: bool,
    local_ws: Option<&Path>,
    can_work: bool,
) -> Result<DesignSourceList, String> {
    if use_local && let Some(root) = local_ws {
        let files = source::list_files(root, "work")?;
        return Ok(DesignSourceList {
            version: "work".into(),
            writable: can_work,
            read_only_reason: if can_work {
                String::new()
            } else {
                "설계 작업 권한이 없어 읽기만 할 수 있습니다.".into()
            },
            has_work: root.join("design/model.json").is_file(),
            can_work,
            files,
        });
    }
    api.design_files(slug, version)
}

fn fetch_one_file(
    api: &Api,
    slug: &str,
    version: &str,
    logical_path: &str,
    use_local: bool,
    local_ws: Option<&Path>,
) -> Result<String, String> {
    if use_local && let Some(root) = local_ws {
        return source::read_file(root, "work", logical_path);
    }
    Ok(api.design_file(slug, version, logical_path)?.file.content)
}

fn append_as_is_slices(lens: &mut ScopedLens, as_is_root: Option<&Path>) {
    let as_is_slices = load_local_as_is_slices(as_is_root, &lens.as_is_hints);
    for as_is_sl in as_is_slices {
        // 대응 설계 계약 조각에서도 바로 AS-IS 근거 조각으로 건너갈 수 있게 양방향 고리를 잇는다
        if let Some(owner_link) = as_is_sl.links.first()
            && let Some(owner_slice) = lens
                .slices
                .iter_mut()
                .find(|s| s.key == owner_link.target_key)
        {
            owner_slice.links.push(SliceLink {
                relation: "AS-IS 코드".into(),
                label: as_is_sl.title.clone(),
                target_key: as_is_sl.key.clone(),
                switch_scope: None,
            });
        }
        lens.slices.push(as_is_sl);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::{Cell, RefCell}, collections::BTreeMap, fs};

    use feedev_core::design::slice::{self, CodeSlice, ScopeAnchor, SliceGroup, SliceKind, SliceMerge, SlicePatchTarget};

    use super::{
        LatestFile, SAVE_TRIES, SliceSave, SourceContext, check_error_matches_slice, path_in_check_error, read_local_latest,
        save_onto_latest, write_local_latest,
    };

    const DOC: &str = "design/docs/01-안내.md";
    const OPENED: &str = "# 안내\n\n## 목적\n\n처음 목적.\n\n## 원칙\n\n처음 원칙.\n";

    /// `OPENED` 를 열어 '원칙' 절을 '내 원칙.'으로 고친 편집기가 저장할 때 하는 합치기
    fn my_edit() -> impl Fn(&str) -> Result<SliceMerge, String> {
        let files = BTreeMap::from([(DOC.to_string(), OPENED.to_string())]);
        let lens = slice::build_scoped_lens(&ScopeAnchor::Doc { doc_path: DOC.into() }, &files);
        let sl = lens.slices.iter().find(|s| s.title == "원칙").unwrap().clone();
        let edited = sl.code.replace("처음 원칙.", "내 원칙.");
        move |latest| slice::merge_slice_into_latest(&lens, &files, &sl.key, &sl.code, &edited, latest)
    }

    /// 지문이 맞을 때만 저장하는 서버의 파일 하나. `before_write` 는 저장 요청이 닿기 직전에 일어나는 일이다
    struct FakeFile<F: Fn(&RefCell<String>, usize)> {
        now: RefCell<String>,
        writes: Cell<usize>,
        before_write: F,
    }

    impl<F: Fn(&RefCell<String>, usize)> FakeFile<F> {
        fn new(now: String, before_write: F) -> Self {
            Self { now: RefCell::new(now), writes: Cell::new(0), before_write }
        }
        fn save(&self) -> Result<SliceSave, String> {
            save_onto_latest(
                DOC,
                || Ok(LatestFile { content: self.now.borrow().clone(), revision: Some(self.now.borrow().clone()) }),
                my_edit(),
                |latest, content| {
                    self.writes.set(self.writes.get() + 1);
                    (self.before_write)(&self.now, self.writes.get());
                    if latest.revision.as_deref() != Some(self.now.borrow().as_str()) {
                        return Err("작업본이 바뀌어 저장하지 않았습니다".into());
                    }
                    *self.now.borrow_mut() = content.to_string();
                    Ok(content.to_string())
                },
            )
        }
    }

    #[test]
    fn saving_a_slice_reads_the_file_again_and_keeps_others_changes() {
        // 창을 연 뒤 다른 사람이 '목적'을 고쳤고, 저장 요청이 닿기 직전에 제목도 고쳤다
        let file = FakeFile::new(OPENED.replace("처음 목적.", "바뀐 목적."), |now, nth| {
            if nth == 1 {
                now.replace_with(|text| text.replace("# 안내", "# 새 안내"));
            }
        });
        let want = OPENED.replace("처음 목적.", "바뀐 목적.").replace("# 안내", "# 새 안내").replace("처음 원칙.", "내 원칙.");
        let saved = file.save().unwrap();
        assert!(matches!(saved, SliceSave::Saved { ref content, others_changed: true, .. } if *content == want), "{saved:?}");
        assert_eq!((file.now.borrow().as_str(), file.writes.get()), (want.as_str(), 2));

        // 저장할 때마다 또 바뀌면 덮지 않고 그만둔다
        let busy = FakeFile::new(OPENED.to_string(), |now, nth| {
            now.replace_with(|text| format!("{text}\n{nth}번째 덧붙임\n"));
        });
        // 덧붙인 글은 '원칙' 절의 끝에 들어가므로 두 번째부터는 같은 영역이 바뀐 것이다
        assert!(matches!(busy.save(), Ok(SliceSave::Conflict { .. })));
        let busy = FakeFile::new(OPENED.to_string(), |now, nth| {
            now.replace_with(|text| text.replacen("# 안내", &format!("# 안내 {nth}"), 1));
        });
        assert!(busy.save().is_err_and(|err| err.contains("계속 고치고 있어")));
        assert_eq!(busy.writes.get(), SAVE_TRIES);
        assert!(busy.now.borrow().contains("처음 원칙."));
    }

    #[test]
    fn a_slice_others_changed_or_removed_is_never_written_over() {
        let changed = FakeFile::new(OPENED.replace("처음 원칙.", "남의 원칙."), |_, _| {});
        let got = changed.save().unwrap();
        assert!(matches!(got, SliceSave::Conflict { ref code, ref file, .. } if code.contains("남의 원칙.") && file.contains("처음 목적.")), "{got:?}");
        let removed = FakeFile::new(OPENED.split("## 원칙").next().unwrap().to_string(), |_, _| {});
        assert_eq!(removed.save(), Ok(SliceSave::Missing));
        assert_eq!((changed.writes.get(), removed.writes.get()), (0, 0));
    }

    #[test]
    fn a_failed_write_is_reported_once_and_a_lost_reply_is_not_a_conflict() {
        // 파일이 그대로인데 실패했으면 다시 쓰지 않고 그 까닭을 보인다
        let writes = Cell::new(0);
        let read = || Ok(LatestFile { content: OPENED.to_string(), revision: None });
        let refused = save_onto_latest(DOC, read, my_edit(), |_, _| {
            writes.set(writes.get() + 1);
            Err("설계 작업 권한이 없습니다".into())
        });
        assert_eq!((refused, writes.get()), (Err("설계 작업 권한이 없습니다".into()), 1));

        // 저장은 되었는데 답만 받지 못했으면, 내가 쓴 내용을 남의 변경으로 알리지 않는다
        let now = RefCell::new(OPENED.to_string());
        let saved = save_onto_latest(
            DOC,
            || Ok(LatestFile { content: now.borrow().clone(), revision: None }),
            my_edit(),
            |_, content| {
                *now.borrow_mut() = content.to_string();
                Err("서버에 붙지 못했습니다".into())
            },
        );
        assert!(matches!(saved, Ok(SliceSave::Saved { .. })), "{saved:?}");
    }

    #[test]
    fn saving_into_a_local_folder_keeps_changes_made_on_disk_and_never_recreates_a_file() {
        let root = std::env::temp_dir().join(format!("feedev-slice-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("design/docs")).unwrap();
        let on_disk = || fs::read_to_string(root.join(DOC)).unwrap();
        let save = || {
            save_onto_latest(DOC, || read_local_latest(&root, DOC), my_edit(), |latest, content| {
                write_local_latest(&root, DOC, latest, content)
            })
        };
        // 에이전트나 다른 편집기가 폴더의 파일을 고쳤다
        let theirs = OPENED.replace("처음 목적.", "바뀐 목적.");
        fs::write(root.join(DOC), &theirs).unwrap();
        assert!(matches!(save(), Ok(SliceSave::Saved { others_changed: true, .. })));
        assert_eq!(on_disk(), theirs.replace("처음 원칙.", "내 원칙."));

        // 읽은 뒤 쓰기 전에 바뀐 파일은 덮지 않는다
        let stale = LatestFile { content: OPENED.into(), revision: None };
        assert!(write_local_latest(&root, DOC, &stale, "덮어쓰기").is_err());
        assert_eq!(on_disk(), theirs.replace("처음 원칙.", "내 원칙."));

        fs::remove_file(root.join(DOC)).unwrap();
        assert!(save().is_err_and(|err| err.starts_with("파일이 없습니다")));
        assert!(!root.join(DOC).exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn builds_scoped_context_from_check_errors_by_design_id_or_path() {
        let from_id =
            SourceContext::from_check_error("IF-EX-01: 응답 필드가 비어 있습니다", false).unwrap();
        assert_eq!(from_id.target_id.as_deref(), Some("IF-EX-01"));
        assert!(from_id.backend_mode);
        assert!(from_id.preferred_path.is_none());

        let from_screen = SourceContext::from_check_error(
            "screens/ex-010.html: UI-EX-010-02 항목의 action 이 없습니다",
            true,
        )
        .unwrap();
        assert_eq!(
            from_screen.preferred_path.as_deref(),
            Some("design/screens/ex-010.html")
        );
        assert_eq!(from_screen.target_id.as_deref(), Some("UI-EX-010-02"));
        assert!(from_screen.agent_busy);

        assert!(SourceContext::from_check_error("검사 통과 요약", false).is_none());
        assert_eq!(
            path_in_check_error("model.json: UI-EX-010 설명 누락").as_deref(),
            Some("design/model.json")
        );
    }

    #[test]
    fn filters_check_errors_specifically_for_the_active_slice() {
        let el_slice = CodeSlice {
            key: "html:el:UI-EX-010-02".into(),
            group: SliceGroup::Markup,
            kind: SliceKind::HtmlElement,
            title: "UI-EX-010-02 더 보기".into(),
            subtitle: String::new(),
            language: "html",
            origin_path: "design/screens/ex-010.html".into(),
            start_line: 21,
            end_line: 21,
            total_lines: 92,
            design_id: Some("UI-EX-010-02".into()),
            state_id: Some("normal".into()),
            is_review_focus: false,
            code: "<button data-rid=\"UI-EX-010-02\">더 보기</button>".into(),
            links: Vec::new(),
            patch: SlicePatchTarget::ReadOnly,
        };
        assert!(check_error_matches_slice(
            "UI-EX-010-02: action 참조 ACT-99 가 없습니다",
            &el_slice
        ));
        assert!(!check_error_matches_slice(
            "screens/ex-010.html: 상태 loading 이 없습니다",
            &el_slice
        ));
    }
}
