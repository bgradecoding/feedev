//! 구현 · 추적 화면(Phase 2 & 3):
//!   1. 바뀐 설계(시맨틱 Diff)에서 구현 태스크를 만들고 관리한다
//!   2. 로컬 코드 폴더에서 AI 구현 → 자동 검증 → 실패 시 재시도 파이프라인을 돌린다
//!   3. 설계 ↔ 코드 ↔ 시험 추적 · 어긋남(Drift) 감지 · 고객 인계 시험 결과서 내보내기

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use feedev_core::{
    AgentRun, AnalysisReportRecord, CreateAgentRun, CreateTestRun, DiffAndTasksResponse, EquivalenceSummary, FinishAgentRun, GenerateTasksRequest, ImplTaskRecord, ProjectDetail, RunApproval, RunTraceRequest,
    TestRunRecord, UpdateImplTask,
    design::{
        review_gate::{self, SendCheckReport},
        trace::{self, AsIsParityReport, TestRunSummary, TraceReport},
    },
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    agents,
    analysis_page::OpenMenu,
    app::menu_label,
    client::Api,
    code_runner::{self, PipelineOutcome},
    local_settings::{self, CodeToolPolicy, SecretStore},
    model_picker::{ModelPicker, ModelPickerEvent, ResolvedAgentSelection},
    ui::{self, chip, error_banner, field, note},
    workspace,
};

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

// ---- 지금 도는 구현 파이프라인(코드 폴더별) ------------------------------------------------
//
// 파이프라인은 화면 객체가 아니라 뒤쪽 줄기에서 돈다. 같은 폴더에 또 띄우면 두 에이전트의 변경이 섞이므로 앱 전체에서 하나만 돌린다.
// 진행 출력과 [멈추기] 손잡이(`Live`)도 이 표에 두어, 화면을 다시 열어도 같은 진행을 보고 멈출 수 있다.
// 다른 화면으로 가기 전에는 앱이 묻는다(`DevelopView::leave_warning` → [멈추고 이동] / [계속 구현]).

/// 화면에 남겨 두는 진행 줄 수
const LIVE_LINES: usize = 400;
/// 진행 띠 아래 상자에 보이는 줄 수
const LIVE_SHOWN: usize = 80;

/// 도는 파이프라인의 진행(최근 출력 줄 · 지금 하는 일)과 멈추는 손잡이
#[derive(Clone, Debug, Default)]
pub struct Live {
    state: Arc<Mutex<LiveState>>,
    stop: agents::WorkHandle,
}

#[derive(Debug, Default)]
struct LiveState {
    lines: Vec<String>,
    /// 지금까지 받은 진행 수(화면이 새 줄이 왔는지 볼 때 쓴다)
    received: u64,
    /// 지금 하는 일(예: 'Claude Code 일하는 중 · 시도 1/2')
    stage: String,
    /// [멈추기]를 눌렀다
    stop_requested: bool,
    /// [멈추기]를 누른 때(화면을 옮기기 전에 멈춘 결과가 서버에 남기를 기다리는 한도의 기준)
    stop_at: Option<Instant>,
}

impl Live {
    fn state(&self) -> std::sync::MutexGuard<'_, LiveState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 파이프라인의 진행을 받는다(파이프라인이 도는 줄기에서 부른다)
    pub fn push(&self, progress: code_runner::Progress) {
        let mut s = self.state();
        s.received += 1;
        match progress {
            code_runner::Progress::Stage(stage) => s.stage = stage,
            code_runner::Progress::Line(line) => {
                s.lines.push(line);
                if s.lines.len() > LIVE_LINES {
                    let cut = s.lines.len() - LIVE_LINES;
                    s.lines.drain(..cut);
                }
            }
        }
    }

    /// [멈추기]: 돌던 에이전트·검증 명령을 끊게 한다. 이미 눌렀으면 false
    pub fn request_stop(&self) -> bool {
        let mut s = self.state();
        if s.stop_requested {
            return false;
        }
        s.stop_requested = true;
        s.stop_at = Some(Instant::now());
        s.received += 1;
        s.stage = "멈추는 중".into();
        s.lines.push("--- 멈추는 중: 에이전트와 검증 명령을 끊고, 그때까지 바뀐 파일을 작업 가지에 남깁니다 ---".into());
        drop(s);
        self.stop.stop();
        true
    }

    pub fn stop_requested(&self) -> bool {
        self.state().stop_requested
    }

    /// [멈추기]를 누른 때(누르지 않았으면 없다)
    pub fn stop_requested_at(&self) -> Option<Instant> {
        self.state().stop_at
    }

    pub fn received(&self) -> u64 {
        self.state().received
    }

    pub fn stage(&self) -> String {
        self.state().stage.clone()
    }

    /// 최근 진행 줄 `n`개
    pub fn tail(&self, n: usize) -> Vec<String> {
        let s = self.state();
        s.lines[s.lines.len().saturating_sub(n)..].to_vec()
    }

    /// 파이프라인에 넘길 지켜보기: 진행을 이 표에 쌓고, [멈추기]를 받는다
    pub fn watch(&self) -> code_runner::Watch {
        let live = self.clone();
        code_runner::Watch::new(self.stop.clone(), move |progress| live.push(progress))
    }
}

#[derive(Clone, Debug)]
pub struct RunningPipeline {
    pub folder: PathBuf,
    pub task_key: String,
    pub task_id: String,
    pub started: Instant,
    /// 진행 출력과 멈추는 손잡이
    pub live: Live,
}

static RUNNING: LazyLock<Mutex<Vec<RunningPipeline>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn folder_key(folder: &Path) -> PathBuf {
    folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf())
}

/// 그 코드 폴더에서 도는 파이프라인
pub fn running_in(folder: &Path) -> Option<RunningPipeline> {
    let key = folder_key(folder);
    RUNNING.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|r| r.folder == key).cloned()
}

/// 그 태스크를 돌리는 파이프라인(코드 폴더와 상관없이 이 앱 안에서)
pub fn running_for_task(task_id: &str) -> Option<RunningPipeline> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|r| r.task_id == task_id).cloned()
}

/// 도는 태스크의 상태를 바꾸려 했을 때의 글
fn running_status_message(task_key: &str) -> String {
    format!("{task_key} 구현·검증이 돌고 있어 태스크 상태를 바꾸지 않았습니다. 끝나면 결과에 따라 '리뷰 대기'나 '막힘'이 됩니다. 지금 바꾸려면 먼저 [멈추기]를 누르십시오.")
}

/// 태스크 줄에 [완료 표시]를 둘지. 이 컴퓨터에서 도는 중이거나 '진행 중'이면 두지 않는다:
/// 도는 동안 누른 '완료'는 끝난 파이프라인이 결과('리뷰 대기'·'막힘')로 말없이 덮어쓴다. 다른 곳에서 멈춘 '진행 중'은 [대기 복원]으로 되돌린 뒤 정한다
pub fn can_mark_done(status: &str, running_here: bool) -> bool {
    !running_here && status != "running"
}

/// 파이프라인이 도는 동안 쥐고 있다. 끝나면(오류로 끝나도) 놓는다
struct RunningGuard {
    folder: PathBuf,
    task_id: String,
    live: Live,
}

impl RunningGuard {
    fn claim(folder: &Path, task_key: &str, task_id: &str) -> Result<Self, RunningPipeline> {
        let key = folder_key(folder);
        let mut list = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(running) = list.iter().find(|r| r.folder == key) {
            return Err(running.clone());
        }
        let live = Live::default();
        list.push(RunningPipeline { folder: key.clone(), task_key: task_key.to_string(), task_id: task_id.to_string(), started: Instant::now(), live: live.clone() });
        Ok(Self { folder: key, task_id: task_id.to_string(), live })
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| !(r.folder == self.folder && r.task_id == self.task_id));
    }
}

fn running_message(r: &RunningPipeline) -> String {
    format!(
        "이 코드 폴더에서 {} 구현 작업이 돌고 있습니다({}분째). 같은 폴더에서 두 작업이 함께 돌면 서로의 변경이 섞이므로, 끝난 뒤 다시 맡기십시오.",
        r.task_key,
        r.started.elapsed().as_secs() / 60
    )
}

/// 도는 구현의 진행을 다시 그리는 사이
const FOLLOW_EVERY: Duration = Duration::from_millis(300);

/// 진행 띠의 한 줄: '구현 중 · 경과 · 지금 하는 일'
pub fn running_band(task_key: &str, minutes: u64, stage: &str, stopping: bool) -> String {
    let now = if stage.trim().is_empty() { "준비 중".to_string() } else { stage.trim().to_string() };
    if stopping { format!("{task_key} 멈추는 중 · 경과 {minutes}분") } else { format!("{task_key} 구현·검증 중 · 경과 {minutes}분 · 지금: {now}") }
}

/// 따라 그리던 구현이 끝났을 때 이 화면에 보일 알림. 이 화면이 띄운 것(`own`)이면 결과 처리가 자세히 알리므로 없고,
/// 이 화면이 다른 일을 하는 중(`busy`)이어도 그 일의 알림을 덮지 않게 없다. `stopped` 는 [멈추기]로 멈춘 것인지
pub fn follow_end_notice(own: bool, busy: bool, stopped: bool) -> Option<&'static str> {
    if own || busy {
        return None;
    }
    Some(if stopped {
        "앞서 맡긴 구현 작업을 멈췄습니다. 태스크는 '막힘'으로 돌렸고 그때까지 바뀐 파일은 작업 가지에 커밋해 두었습니다. 아래 태스크 줄의 [바뀐 내용 보기]·[이 태스크 변경 버리기]로 다루십시오."
    } else {
        "앞서 맡긴 구현 작업이 끝났습니다. 아래 태스크 상태와 시험 기록을 확인하십시오."
    })
}

/// 진행 띠 아래의 안내: [멈추기]가 무엇을 하는지
pub const STOP_HINT: &str = "[멈추기]는 에이전트와 검증 명령을 끊고 태스크를 '막힘'으로 돌립니다. 그때까지 바뀐 파일은 작업 가지에 커밋해 두므로 [바뀐 내용 보기]로 확인하고 필요 없으면 [이 태스크 변경 버리기]를 누르십시오.";

/// 코드 폴더의 저장소에 커밋하지 않은 변경이 있을 때 카드 2에 보이는 안내. 시작 전 확인(`code_runner::preflight`)은 저장소 전체를 보고 멈춘다
/// (코드 폴더 밖의 변경은 커밋에 섞이지 않지만, 앞 실행이 남긴 것을 사람이 먼저 보게 한다)
pub const DIRTY_HINT: &str = "이대로는 [AI 구현+검증]이 시작 전 확인에서 멈춥니다(같은 저장소의 코드 폴더 밖 변경도 셉니다). 태스크의 변경과 섞이지 않게 먼저 커밋하거나 치워 두십시오.";

/// 진행 띠 아래의 안내: 도는 동안 저장소를 고치지 않게 한다(코드 폴더 안에서 바뀐 것은 누가 고쳤든 이 태스크의 커밋에 들어간다)
pub const RUN_REPO_HINT: &str = "도는 동안에는 이 저장소의 파일을 고치지 마십시오. 코드 폴더 안에서 바뀐 파일은 누가 고쳤든 이 태스크의 커밋에 들어가고, 코드 폴더 밖에서 바뀐 파일은 커밋하지 않고 끝난 뒤 알립니다.";

/// 다른 화면으로 가기 전에 앱이 묻는 말(`DevelopView::leave_warning`)
pub fn leave_message(task_key: &str, minutes: u64) -> String {
    format!("{task_key} 구현·검증이 돌고 있습니다({minutes}분째). 다른 화면으로 가려면 먼저 멈춰야 합니다.")
}

/// 떠나기 전 물음의 설명. 단추는 [멈추고 이동] · [계속 구현]
pub const LEAVE_DETAIL: &str = "[멈추고 이동]은 에이전트와 검증 명령을 끊고 태스크를 '막힘'으로 돌립니다. 그때까지 바뀐 파일은 작업 가지에 커밋해 두고, 실행 기록에는 '멈춤'으로 남깁니다. 끝까지 돌리려면 [계속 구현]을 누르고 이 화면에 머무르십시오.";

/// 떠나기 전 물음의 단추. 첫째가 [멈추고 이동]이다
pub const LEAVE_ANSWERS: [&str; 2] = ["멈추고 이동", "계속 구현"];

/// [멈추고 이동]·[멈추기] 뒤, 멈춘 구현이 태스크와 실행 기록을 서버에 남기기를 기다리는 가장 긴 때([멈추기]를 누른 때부터 센다)
const LEAVE_WAIT: Duration = Duration::from_secs(15);

/// [멈추기]를 누른 때(`requested`)부터 `LEAVE_WAIT` 까지는 화면을 옮기기 전에 기다린다. 누르지 않았거나 그때가 지났으면 없다
fn leave_deadline(requested: Option<Instant>, now: Instant) -> Option<Instant> {
    let until = requested? + LEAVE_WAIT;
    (now < until).then_some(until)
}

/// 화면을 옮기기 전에 기다리는 동안 이 화면에 보이는 말
pub const LEAVE_PENDING: &str = "멈춘 구현의 결과(태스크 '막힘' · 실행 기록 '멈춤')를 서버에 남기는 중입니다. 다 남기면(최대 15초) 고른 화면으로 옮깁니다.";

/// 이 화면에서 AI 구현이 돌고 있으면 앱이 화면을 떠나기 전에 묻는다(설계 작업과 같은 길: app.rs `ask_before_leaving_work` 가 부른다). 물었거나 기다리면 true(그 자리에서는 떠나지 않는다).
/// [멈추고 이동]을 고르면 구현을 멈추고(태스크는 '막힘', 실행 기록은 '멈춤') 그것을 서버에 남길 때까지 잠깐 기다린 뒤 `go` 로 간다
/// (로그아웃하면 그 뒤로는 남기지 못하므로). [계속 구현]이면 이 화면에 머무른다.
/// 이미 [멈추기]를 눌러 멈추는 중이면 묻지 않고, 같은 까닭으로 남길 때까지([멈추기]를 누른 때부터 최대 `LEAVE_WAIT`) 기다린 뒤 간다
pub fn ask_before_leaving<P: 'static>(view: Entity<DevelopView>, window: &mut Window, cx: &mut Context<P>, go: impl FnOnce(&mut P, &mut Window, &mut Context<P>) + 'static) -> bool {
    let (warning, stopping) = {
        let v = view.read(cx);
        (v.leave_warning(), v.leave_wait().is_some())
    };
    // 기다리는 사이에 이 화면이 닫히면(다른 길로 먼저 옮김) 처음 고른 곳으로 다시 옮기지 않는다
    let view = view.downgrade();
    if let Some(message) = warning {
        let answer = window.prompt(PromptLevel::Warning, &message, Some(LEAVE_DETAIL), &LEAVE_ANSWERS, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(0) || view.update(cx, |v, cx| v.stop_for_leaving(cx)).is_err() {
                return;
            }
            leave_when_stopped(view, this, cx, go).await;
        })
        .detach();
        return true;
    }
    if !stopping {
        return false;
    }
    cx.spawn_in(window, async move |this, cx| leave_when_stopped(view, this, cx, go).await).detach();
    true
}

/// 멈추는 중인 구현이 끝날 때까지([멈추기]를 누른 때부터 최대 `LEAVE_WAIT`) 기다렸다가 `go` 로 간다. 그동안 이 화면은 '멈추는 중'과 `LEAVE_PENDING` 을 보인다.
/// 그사이 다른 곳을 다시 고르면 마지막에 고른 곳으로만 가고, 이 화면이 이미 닫혔으면 가지 않는다
async fn leave_when_stopped<P: 'static>(view: WeakEntity<DevelopView>, this: WeakEntity<P>, cx: &mut AsyncWindowContext, go: impl FnOnce(&mut P, &mut Window, &mut Context<P>) + 'static) {
    let Ok(seq) = view.update(cx, |v, cx| v.begin_leave(cx)) else { return };
    while let Ok((true, true)) = view.update(cx, |v, _| (v.leave_seq == seq, v.leave_wait().is_some())) {
        cx.background_executor().timer(Duration::from_millis(100)).await;
    }
    if matches!(view.update(cx, |v, _| v.leave_seq == seq), Ok(true)) {
        let _ = this.update_in(cx, |this, window, cx| go(this, window, cx));
    }
}

// ---- 판단 도우미 --------------------------------------------------------------------

/// 검증 명령 제안: 개발 코드 폴더가 먼저, 없으면 분석한 기존 코드 폴더(같은 스택으로 다시 만들 때). (명령, 왜 그 명령인지)
/// 빌드 파일을 보는 규칙은 `code_runner::suggest_verify_command` 하나만 쓴다
fn verify_suggestion(code: Option<&Path>, as_is: Option<&Path>) -> Option<(String, String)> {
    let basis = |dir: &Path| code_runner::suggest_verify_command(dir).map(|cmd| (cmd, code_runner::verify_command_reason(dir).unwrap_or("빌드 파일")));
    if let Some((cmd, file)) = code.and_then(basis) {
        return Some((cmd.to_string(), format!("코드 폴더에 {file}이(가) 있어 {cmd}")));
    }
    as_is.and_then(basis).map(|(cmd, file)| (cmd.to_string(), format!("분석한 기존 코드에 {file}이(가) 있어 {cmd} · 새 코드가 다른 스택이면 고치십시오")))
}

/// 코드 폴더의 Git 상태(작업 가지로 나눌 수 있는지)
#[derive(Clone, Debug, PartialEq)]
pub struct GitState {
    pub repo: bool,
    pub branch: String,
    /// 커밋하지 않은 변경(FEEDEV가 쓰는 `.feedev/`는 뺀다)
    pub dirty: usize,
}

pub fn git_state(dir: &Path, git: Option<&Path>) -> GitState {
    let none = GitState { repo: false, branch: String::new(), dirty: 0 };
    let Some(git) = git else { return none };
    let run = |args: &[&str]| -> Option<String> {
        let out = Command::new(git).args(args).current_dir(dir).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    };
    if run(&["rev-parse", "--is-inside-work-tree"]).as_deref().map(str::trim) != Some("true") {
        return none;
    }
    let branch = run(&["rev-parse", "--abbrev-ref", "HEAD"]).map(|b| b.trim().to_string()).unwrap_or_default();
    let dirty = run(&["status", "--porcelain"]).map(|s| s.lines().filter(|l| !l.trim().is_empty() && !l.contains(".feedev/")).count()).unwrap_or(0);
    GitState { repo: true, branch, dirty }
}

pub fn status_label(status: &str) -> &str {
    match status {
        "todo" => "할 일",
        "running" => "진행 중",
        "review" => "리뷰 대기",
        "done" => "끝남",
        "blocked" => "막힘",
        other => other,
    }
}

pub fn layer_label(layer: &str) -> &str {
    match layer {
        "db" => "DB",
        "backend" => "백엔드",
        "frontend" => "화면",
        "infra" => "인프라",
        "test" => "시험",
        other => other,
    }
}

pub fn pair_label(from: &str, to: &str) -> String {
    let from = if from.is_empty() { "처음" } else { from };
    let to = if to.is_empty() || to == "work" { "작업본" } else { to };
    format!("{from} → {to}")
}

/// 태스크를 버전 쌍별로 묶는다(처음 나온 차례). 같은 번호도 쌍이 다르면 다른 태스크다
pub fn group_by_pair(tasks: &[ImplTaskRecord]) -> Vec<((String, String), Vec<&ImplTaskRecord>)> {
    let mut groups: Vec<((String, String), Vec<&ImplTaskRecord>)> = Vec::new();
    for t in tasks {
        let key = (t.from_version.clone(), t.to_version.clone());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(t),
            None => groups.push((key, vec![t])),
        }
    }
    groups
}

/// 같은 버전 쌍 안에서 아직 끝나지 않은 선행 태스크
pub fn unmet_deps(task: &ImplTaskRecord, same_pair: &[&ImplTaskRecord]) -> Vec<String> {
    task.depends_on
        .iter()
        .filter(|dep| !same_pair.iter().any(|t| &t.task_key == *dep && (t.status == "done" || t.status == "review")))
        .cloned()
        .collect()
}

/// 이관률 숫자의 근거. 이름이 같은지만 보았고 동작은 견주지 않았다
pub fn parity_basis(p: &AsIsParityReport) -> String {
    format!(
        "새 코드에 같은 API 경로가 있는 것 {}/{}건, 같은 테이블이 있는 것 {}/{}건으로 셉니다. 이름이 같은지만 보았고, 동작이 같은지는 견주지 않았습니다.",
        p.endpoints_in_new_code, p.endpoints_total, p.entities_in_new_code, p.entities_total
    )
}

/// 이관률 칩·알림의 이름. '동등성'이라고 부르지 않는다(이름만 견준 값이다)
pub fn parity_label(pct: u32) -> String {
    format!("AS-IS 경로·테이블 이관률 {pct}%(이름 대조, 동작 비교 아님)")
}

// ---- 동작 비교(같은 요청을 기존·새 시스템에 나란히 보내 견줌) -----------------------------------------

/// 동작 비교 카드의 제목
const EQUIVALENCE_TITLE: &str = "4. 동작 비교";

/// 동작 비교가 무엇을 세는지(이름 대조 이관률과 다르다)
pub const EQUIVALENCE_BASIS: &str = "'AS-IS 경로·테이블 이관률'은 이름이 같은지만 확인합니다. 동작 비교는 응답 상태·필드·값의 일치율을 따로 셉니다.";

/// 동작 비교 결과가 있는 API 수(같음 · 다름 · 오류)
fn equivalence_checked(s: &EquivalenceSummary) -> u32 {
    s.same + s.different + s.errors
}

/// 서버가 '같은 응답이지만 성공 경로는 확인하지 못함'을 알리는 다른 점 요약의 머리(F-2)
const UNCONFIRMED_HEAD: &str = "성공 경로 미확인";

/// 같은 응답이었지만 성공 경로를 확인하지 못한 결과인지: 두 시스템이 똑같이 2xx가 아닌 상태(3xx 리다이렉트 · 4xx · 5xx)를 돌려줬다(F-2).
/// 업무 응답을 견준 것이 아니므로 '같음'과 나눠 세고 통과율에 넣지 않는다
pub fn equivalence_unconfirmed(i: &feedev_core::EquivalenceItem) -> bool {
    i.verdict == "same" && (i.diff_summary.trim_start().starts_with(UNCONFIRMED_HEAD) || !matches!(i.as_is_status.or(i.to_be_status), Some(200..=299)))
}

/// '성공 경로 미확인' 결과 수(서버가 '같음'으로 센 것 가운데)
fn equivalence_unconfirmed_count(s: &EquivalenceSummary) -> u32 {
    (s.items.iter().filter(|i| equivalence_unconfirmed(i)).count() as u32).min(s.same)
}

/// 성공 경로(2xx)에서 같은 응답이 나온 API 수: 서버의 '같음'에서 '성공 경로 미확인'을 뺀 것
fn equivalence_same_confirmed(s: &EquivalenceSummary) -> u32 {
    s.same - equivalence_unconfirmed_count(s)
}

/// 동작 비교 요약 한 줄: '같음 n · 성공 경로 미확인 u · 다름 m · 오류 k / 전체 API t · 최근 {시각}'(미확인이 없으면 그 칸은 뺀다)
pub fn equivalence_counts(s: &EquivalenceSummary) -> String {
    let when = if s.last_checked_at.trim().is_empty() { String::new() } else { format!(" · 최근 {}", crate::analysis_page::local_time(&s.last_checked_at)) };
    let unconfirmed = match equivalence_unconfirmed_count(s) {
        0 => String::new(),
        n => format!(" · {UNCONFIRMED_HEAD} {n}"),
    };
    format!("같음 {}{unconfirmed} · 다름 {} · 오류 {} / 전체 API {}{when}", equivalence_same_confirmed(s), s.different, s.errors, s.total)
}

/// 동작 비교 통과율(성공 경로에서 같은 응답이 나온 API / 그 버전 설계의 전체 API). '성공 경로 미확인'은 넣지 않는다. 이름 대조 이관률과 따로 센다. 전체 API 수를 모르면 없다
pub fn equivalence_pass_label(s: &EquivalenceSummary) -> Option<String> {
    // 설계에서 빠진 API의 지난 결과가 섞여 같음이 전체보다 많아도 100%를 넘기지 않는다
    let same = equivalence_same_confirmed(s).min(s.total);
    (s.total > 0).then(|| format!("동작 비교 통과율 {}%({same}/{} API · 이름 대조와 따로 셈)", same * 100 / s.total, s.total))
}

/// 판정(`different` · `error`, 또는 '성공 경로 미확인'인 `unconfirmed`)이 그것인 API 한 줄씩: '{메서드} {경로}({번호}) · 기존 {상태} / 새 {상태} — {다른 점}'
pub fn equivalence_lines(s: &EquivalenceSummary, verdict: &str) -> Vec<String> {
    let status = |code: Option<u16>| code.map(|c| c.to_string()).unwrap_or_else(|| "응답 없음".into());
    s.items
        .iter()
        .filter(|i| if verdict == "unconfirmed" { equivalence_unconfirmed(i) } else { i.verdict == verdict })
        .map(|i| {
            let id = if i.interface_id.trim().is_empty() { String::new() } else { format!("({})", i.interface_id) };
            let detail = if i.diff_summary.trim().is_empty() { String::new() } else { format!(" — {}", i.diff_summary.trim()) };
            format!("{} {}{id} · 기존 {} / 새 {}{detail}", i.method, i.path, status(i.as_is_status), status(i.to_be_status))
        })
        .collect()
}

/// 동작 비교 요약을 받지 못했을 때의 안내. 이 기능이 없는 예전 서버(404)는 그렇다고 알린다
pub fn equivalence_error_text(err: &str) -> String {
    if err.contains("(404)") {
        "이 서버는 아직 동작 비교 결과를 돌려주지 않습니다. 서버를 새 판으로 올리면 여기에 보입니다.".into()
    } else {
        format!("동작 비교 결과를 불러오지 못했습니다: {err}")
    }
}

/// 동작 비교 칸(AS-IS·TO-BE 주소 칸과 [나란히 비교]·[이 버전의 모든 API 비교])까지 가는 길.
/// 그 칸은 [백엔드 API]에서 API를 열고 실행 탭에서 실호출을 골라야 나온다(설계 검토를 열면 처음에는 계약 Mock 실행이다)
pub fn compare_path() -> String {
    format!("[{}] → [내부용] → [백엔드 API] → API 선택 → [실행] → [실호출]", menu_label("review"))
}

/// [설계 검토 열기] 옆에 둘 길 안내. 다음 할 일(`equivalence_next_step`)이 이미 길을 알리면(아직 견준 적이 없을 때) 없다
pub fn compare_path_note(s: Option<&EquivalenceSummary>) -> Option<String> {
    let told = s.is_some_and(|s| equivalence_checked(s) == 0 && s.total > 0);
    (!told).then(compare_path)
}

/// 동작 비교 카드의 다음 할 일. `local_server` 는 이 컴퓨터의 FEEDEV 서버에 붙어 있는지다.
/// 나란히 비교는 FEEDEV 서버가 두 주소로 요청을 보내므로, 팀 서버(원격)면 서버 컴퓨터의 두 서버를 견주고 서버 관리자가 허용해야 한다
pub fn equivalence_next_step(s: &EquivalenceSummary, local_server: bool) -> String {
    let review = menu_label("review");
    let place = if local_server {
        "두 서버 모두 이 컴퓨터에서 떠 있어야 합니다"
    } else {
        "서버 컴퓨터에서 두 시스템을 실행하고 서버 관리자가 실호출을 허용해야 합니다. 차단 사유는 실호출 화면에 표시됩니다"
    };
    let checked = equivalence_checked(s);
    if checked == 0 && s.total == 0 {
        return format!("이 버전의 설계에 견줄 API가 아직 없습니다. [{}]에서 기존 코드의 API를 설계로 옮기거나 [{}]에서 API를 더한 뒤 견주십시오.", menu_label("analysis"), menu_label("work"));
    }
    if checked == 0 {
        return format!(
            "{}에서 AS-IS와 TO-BE 주소를 입력하고 [이 버전의 모든 API 비교]를 실행하세요. {place}.",
            compare_path()
        );
    }
    if s.different > 0 {
        return format!("다른 API는 [{review}]에서 [나란히 비교]로 차이를 보고, 설계 계약을 고칠지 새 코드를 고칠지 정하십시오. 새 코드를 고치려면 그 API의 태스크를 다시 맡긴 뒤 다시 비교하십시오.");
    }
    if s.errors > 0 {
        return format!("오류가 난 API는 두 서버 가운데 한쪽이 답하지 않았거나 요청을 보내지 못한 것입니다. 두 서버가 떠 있는지와 주소를 확인한 뒤 다시 비교하십시오({place}).");
    }
    let unconfirmed = equivalence_unconfirmed_count(s);
    if unconfirmed > 0 {
        let left = match s.total.saturating_sub(checked) {
            0 => String::new(),
            n => format!(" 아직 견주지 않은 API도 {n}개 있습니다."),
        };
        return format!(
            "{UNCONFIRMED_HEAD} {unconfirmed}개: 두 시스템이 같은 리다이렉트(로그인 페이지 등)나 오류를 돌려줘 업무 응답은 견주지 못했으므로 통과율에 넣지 않았습니다. [{review}]에서 인증 머리글(Authorization)을 넣거나 경로값·요청 본문을 바로잡아 성공 응답(2xx)이 나오게 한 뒤 다시 비교하십시오(쿠키는 넘기지 않습니다).{left}"
        );
    }
    match s.total.saturating_sub(checked) {
        0 => "견준 API가 모두 기존 시스템과 같은 응답을 냈습니다. 설계나 코드가 바뀌면 다시 비교하십시오.".into(),
        left => format!("아직 견주지 않은 API가 {left}개 있습니다. [{review}]에서 [이 버전의 모든 API 비교]로 한 번에 견주십시오."),
    }
}

fn trace_notice(rep: &TraceReport) -> String {
    let parity = rep.as_is_parity.as_ref().map(|p| format!(" · {}", parity_label(p.parity_pct))).unwrap_or_default();
    format!("추적을 마쳤습니다: 시험으로 확인 {}% ({}/{}) · 설계와 어긋남 {}건{parity}", rep.coverage_pct, rep.verified_count, rep.requirements_total, rep.drifts.len())
}

/// 어긋남의 종류를 쉬운 말로. `design_gap` 은 지울 대상이 아니라 설계에 빠진 것이다
pub fn drift_kind_label(kind: &str) -> &str {
    match kind {
        "missing_impl" => "설계에 있는데 코드에 없음",
        "shadow_api" => "설계에 없는 API가 코드에 있음",
        "design_gap" => "기존 시스템에 있던 API가 설계에 없음 — 코드에서 지우지 말 것",
        "missing_entity" => "설계 테이블이 코드에 없음",
        "untested_req" => "시험으로 잇지 않은 요구사항",
        other => other,
    }
}

/// 추적표 한 줄의 상태
pub fn trace_status_label(status: &str) -> &str {
    match status {
        "verified" => "시험으로 확인",
        "implemented" => "구현됨(시험 기록 없음)",
        "partial" => "시험만 있음",
        "designed" => "설계만",
        other => other,
    }
}

/// 서버 추적이 '개발 코드 저장소 없음'(409)으로 멈췄는지
fn no_code_repo_error(err: &str) -> bool {
    err.contains("추적할 개발 코드 저장소가 없습니다")
}

/// 서버에 개발 코드 저장소가 없을 때의 안내. 이 화면의 단추 이름으로 쓴다
fn no_code_repo_hint() -> String {
    format!("서버에서 추적하려면 [{}]에서 개발 코드를 연결하세요.", menu_label("repos"))
}

/// AI 구현 뒤 태스크에 남길 메모. 검증 결과 낱말은 `PipelineOutcome::verify_label` 을 쓴다.
/// 커밋과 기준 가지를 함께 적어 두면 [바뀐 내용 보기]·[이 태스크 변경 버리기]가 다음에 열어도 쓴다(`task_result`)
pub fn pipeline_note(attempts: usize, check: &str, branch: &str, changed_files: usize, commit: Option<&str>, base_branch: &str) -> String {
    let commit = commit.map(|c| format!(" · 커밋 {}", c.chars().take(8).collect::<String>())).unwrap_or_default();
    let base = if base_branch.is_empty() || base_branch == branch { String::new() } else { format!(" · 기준 가지 {base_branch}") };
    let isolation = if branch.is_empty() { " · 가지 격리 실패: 작업 가지를 만들지 못해 지금 가지에서 실행함" } else { "" };
    format!("시도 {attempts}회 · {check} · 바뀐 파일 {changed_files}개{commit}{base}{isolation}")
}

/// 작업 가지에 이 태스크의 커밋이 없을 때 [바뀐 내용 보기]에 보이는 글
pub const NO_TASK_COMMIT: &str = "이 태스크가 작업 가지에 남긴 커밋이 없습니다(바뀐 것이 없었거나 커밋하지 못한 실행). 가지 끝은 기준 가지의 커밋이라 보이지 않습니다. 커밋하지 않은 변경은 코드 폴더에서 직접 확인하십시오.";

/// [바뀐 내용 보기]에 보일 것(`git show --stat`). 태스크 메모에 커밋이 있으면 그 커밋을, 없으면 작업 가지의 마지막 커밋을 본다.
/// 다만 작업 가지에 기준 가지(`base`)에 없는 커밋이 하나도 없으면(바뀐 것이 없었거나 커밋하지 못한 실행) 가지 끝은 기준 가지의 커밋이므로
/// 이 태스크의 변경처럼 보이지 않고 그렇다고 알린다. 기준 가지를 모르면 가지 끝을 본다
pub fn change_stat_of(code_root: &Path, commit: Option<&str>, branch: &str, base: Option<&str>) -> Result<String, String> {
    if let Some(commit) = commit {
        return code_runner::commit_stat(code_root, commit);
    }
    if base.and_then(|base| code_runner::commits_since(code_root, base, branch)) == Some(0) {
        return Ok(NO_TASK_COMMIT.into());
    }
    code_runner::commit_stat(code_root, branch)
}

/// 태스크 메모에서 읽은 마지막 구현 결과
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskResult {
    pub changed: Option<usize>,
    /// 짧은 커밋 번호
    pub commit: Option<String>,
    /// 실행 전에 있던 가지(버릴 때 돌아갈 곳)
    pub base: Option<String>,
}

/// `pipeline_note` 가 남긴 메모를 읽는다(서버가 앞에 '[갱신 필요] …'를 붙여도 읽는다)
pub fn task_result(note: &str) -> TaskResult {
    let mut r = TaskResult::default();
    for part in note.split(" · ").map(str::trim) {
        if let Some(n) = part.strip_prefix("바뀐 파일 ").and_then(|s| s.strip_suffix('개')) {
            r.changed = n.parse().ok();
        } else if let Some(c) = part.strip_prefix("커밋 ").filter(|c| c.len() >= 7 && c.chars().all(|ch| ch.is_ascii_hexdigit())) {
            r.commit = Some(c.to_string());
        } else if let Some(b) = part.strip_prefix("기준 가지 ").filter(|b| !b.is_empty() && !b.contains(char::is_whitespace)) {
            r.base = Some(b.to_string());
        }
    }
    r
}

/// 태스크 [상세]의 [검증만 실행]을 그 태스크의 변경을 담지 않은 가지에서 눌렀을 때의 안내
pub fn not_included_message(t: &ImplTaskRecord) -> String {
    let branch = if t.branch.is_empty() { String::new() } else { format!("(작업 가지 {})", t.branch) };
    format!("지금 가지에는 {}의 변경{branch}이 없어 검증하지 않았습니다. 그 태스크의 가지로 옮긴(git checkout) 뒤 다시 누르십시오", t.task_key)
}

/// 실행 오류 메모. 앞선 실행의 작업 가지를 이어 두면(`prior`) 그 결과(바뀐 파일·커밋·기준 가지)도 함께 적어,
/// [바뀐 내용 보기]·[이 태스크 변경 버리기]가 그 가지를 계속 쓰게 한다
pub fn error_note(err: &str, prior: Option<&TaskResult>) -> String {
    let mut note = format!("실행 오류: {}", err.chars().take(300).collect::<String>());
    if let Some(p) = prior {
        if let Some(n) = p.changed {
            note.push_str(&format!(" · 바뀐 파일 {n}개"));
        }
        if let Some(c) = &p.commit {
            note.push_str(&format!(" · 커밋 {c}"));
        }
        if let Some(b) = &p.base {
            note.push_str(&format!(" · 기준 가지 {b}"));
        }
    }
    note
}

/// 파이프라인이 돌지 못했을 때(작업 가지로 옮기기 전의 오류) 태스크에 남길 것: '막힘'과 실행 오류 메모.
/// 앞선 실행이 남긴 작업 가지가 이 코드 폴더에 아직 있으면(`kept_branch_exists`) 그 가지와 결과(바뀐 파일·커밋·기준 가지)를 이어 두어
/// [바뀐 내용 보기]·[이 태스크 변경 버리기]를 계속 쓰게 한다. 없으면 가지를 비운다(예전 가지 이름을 남기지 않는다)
pub fn failed_run_update(task: &ImplTaskRecord, err: &str, kept_branch_exists: bool) -> UpdateImplTask {
    let keep = kept_branch_exists && task.branch.starts_with(code_runner::TASK_BRANCH_PREFIX);
    let prior = keep.then(|| task_result(split_stale(&task.note).1));
    UpdateImplTask { status: Some("blocked".into()), branch: Some(if keep { task.branch.clone() } else { String::new() }), note: Some(error_note(err, prior.as_ref())), ..Default::default() }
}

/// 서버가 붙인 '[갱신 필요] …'(다시 만든 설계와 내용이 달라진 진행 중 태스크)와 실행 메모를 나눈다
pub fn split_stale(note: &str) -> (Option<&str>, &str) {
    if !note.starts_with("[갱신 필요]") {
        return (None, note);
    }
    match note.find(" · ") {
        Some(i) => (Some(&note[..i]), &note[i + " · ".len()..]),
        None => (Some(note), ""),
    }
}

/// [구현 태스크 만들기] 뒤 알림: 미리보기에는 있었는데 새로 만들지 않은 열쇠(같은 열쇠의 태스크가 이미 진행 중·리뷰 대기·끝남)
pub fn skipped_notice(expected: &[String], created: &[ImplTaskRecord], all: &[ImplTaskRecord]) -> Option<String> {
    let skipped: Vec<String> = expected
        .iter()
        .filter(|key| !created.iter().any(|c| &c.task_key == *key))
        .map(|key| match all.iter().find(|t| &t.task_key == key) {
            Some(t) => format!("{key}({})", status_label(&t.status)),
            None => key.clone(),
        })
        .collect();
    (!skipped.is_empty()).then(|| {
        format!(
            "이미 진행 중이라 건너뜀 {}건: {}. 설계가 바뀐 태스크에는 '[갱신 필요]'가 붙습니다. 새 내용으로 만들려면 그 태스크를 [대기 복원]한 뒤 다시 만드십시오.",
            skipped.len(),
            skipped.join(", ")
        )
    })
}

fn kb(bytes: usize) -> String {
    format!("{} KB", bytes.div_ceil(1024).max(1))
}

/// 넘길 맥락 파일의 민감정보 검사 결과 한 줄(확인 창과 승인 기록)
pub fn scan_line(scan: &SendCheckReport) -> String {
    if scan.blocked {
        let shown: Vec<String> = scan.blocks.iter().take(3).map(|b| format!("{}:{} {}", b.file, b.line, b.reason)).collect();
        format!("민감정보 검사: 차단 {}건 — {}", scan.blocks.len(), shown.join(" / "))
    } else {
        format!("민감정보 검사: 넘길 맥락 파일 {}개 · 차단 없음", scan.files.len())
    }
}

/// 분석 결과를 AI 맥락으로 넘기는 스위치의 이름(안내문도 이 이름을 쓴다)
const PASS_ANALYSIS_LABEL: &str = "분석 결과를 AI 맥락으로 넘기기";

/// 민감정보 검사에서 차단되었을 때 할 일
fn scan_blocked_message() -> String {
    format!("외부 모델로 보내지 않습니다. 설계의 값이면 예시 값으로 바꾸고, 기존 코드 사본(.feedev/context/asis/)에서 나왔으면 [그만두기]를 누른 뒤 '{PASS_ANALYSIS_LABEL}'를 끄고 다시 누르십시오")
}

/// 목록 응답을 쓸지: 마지막으로 보낸 목록 요청(`current`)의 응답(`seq`)일 때만 쓴다
fn latest_load(current: u64, seq: u64) -> bool {
    current == seq
}

/// 확인 창과 실행 기록(승인 문구)에 보일 '보낼 맥락'. `analysis` 는 (분석 요약 크기, AS-IS 사본 수),
/// `tool_policy` 는 그 에이전트에게 실제로 걸리는 도구 범위다(`agents::applied_code_policy`: 엄격 제한은 Claude Code 에만 걸린다)
pub fn run_context_lines(task: &ImplTaskRecord, prompt_chars: usize, context_bytes: usize, analysis: Option<(usize, usize)>, verify_cmd: &str, retries: usize, tool_policy: CodeToolPolicy) -> Vec<String> {
    let mut lines = vec![format!("태스크 {} · 지시문 약 {prompt_chars}자 · 맥락 조각 .feedev/task-context.json ({})", task.task_key, kb(context_bytes))];
    if let Some((md, copies)) = analysis {
        lines.push(format!("분석 요약 .feedev/context/analysis.md ({}){}", kb(md), if copies > 0 { format!(" · AS-IS 원본 사본 {copies}개") } else { String::new() }));
    }
    lines.push(match tool_policy {
        CodeToolPolicy::WorkspaceWrite => "코드 폴더의 파일을 에이전트가 읽고 고치며 빌드·시험 명령을 실행합니다".into(),
        // 엄격 제한: 에이전트에게 쉘을 주지 않는다. 검증 명령은 파이프라인이 따로 돌린다
        CodeToolPolicy::StrictEditOnly => "코드 폴더의 파일을 에이전트가 읽고 고칩니다(엄격 제한: 에이전트의 명령 실행은 막고, 검증 명령은 앱이 따로 돌립니다)".into(),
    });
    let verify = if verify_cmd.trim().is_empty() { " · 검증 명령 없음(검증 안 함)".to_string() } else { format!(" · 검증 명령 {}", verify_cmd.trim()) };
    lines.push(format!("에이전트 실행 최대 {}회(자동 재시도 {}회){verify}", retries.min(3) + 1, retries.min(3)));
    lines
}

/// 구현 실행 기록을 마칠 때 보내는 본문: 결과(멈췄으면 '멈춤')·검증·바뀐 파일·에이전트의 마지막 답
pub fn finish_body_of(out: &PipelineOutcome, duration_ms: i64) -> FinishAgentRun {
    let lines: Vec<&str> = out.agent_log.lines().collect();
    let tail = lines[lines.len().saturating_sub(200)..].join("\n");
    FinishAgentRun {
        status: if out.stopped {
            "stopped"
        } else if out.passed {
            "succeeded"
        } else {
            "failed"
        }
        .into(),
        exit_code: out.agent_exit_code,
        duration_ms,
        // 검증 명령이 없으면 통과도 실패도 아니다
        check_passed: out.verify.as_ref().map(|v| v.passed),
        check_summary: out.result_label(),
        changed_files: out.changed_files.clone(),
        log_tail: tail,
        summary: out.final_answer.clone(),
        ..Default::default()
    }
}

/// [이 태스크 변경 버리기] 확인 창에 보일 파일 목록(앞 30개와 '외 n개')과, 코드 폴더 밖의 파일이 섞여 있으면 그 경고
pub fn discard_file_lines(plan: &code_runner::DiscardPlan) -> (Vec<String>, Option<String>) {
    const SHOWN: usize = 30;
    let mut lines: Vec<String> = plan.lost_files.iter().take(SHOWN).map(|f| if plan.outside_files.contains(f) { format!("{f} (코드 폴더 밖)") } else { f.clone() }).collect();
    if plan.lost_files.len() > SHOWN {
        lines.push(format!("… 외 {}개", plan.lost_files.len() - SHOWN));
    }
    let warning = (!plan.outside_files.is_empty()).then(|| {
        let shown: Vec<&str> = plan.outside_files.iter().take(3).map(String::as_str).collect();
        let more = if plan.outside_files.len() > shown.len() { format!(" 외 {}개", plan.outside_files.len() - shown.len()) } else { String::new() };
        format!(
            "코드 폴더 밖의 파일 {}개({}{more})의 변경도 함께 없어집니다. 사람이 고친 변경이 섞였으면 [그만두기]를 누르고, 그 변경을 기준 가지에 먼저 옮긴 뒤 버리십시오.",
            plan.outside_files.len(),
            shown.join(", ")
        )
    });
    (lines, warning)
}

/// [멈추기]로 멈춘 구현이 끝난 뒤의 알림: 무엇이 남았고 다음에 무엇을 하는지
pub fn stopped_notice(key: &str, out: &PipelineOutcome, context_note: &str, record: &str) -> String {
    let kept = match (&out.commit, &out.commit_error) {
        (Some(c), _) => format!(
            "그때까지 바뀐 파일 {}개를 작업 가지 {}에 커밋해 두었습니다(커밋 {}). [바뀐 내용 보기]로 확인하고, 필요 없으면 [이 태스크 변경 버리기]를 누르십시오",
            out.changed_files.len(),
            out.branch,
            c.chars().take(8).collect::<String>()
        ),
        (None, Some(e)) => format!("바뀐 파일을 커밋하지 못했습니다: {e}"),
        (None, None) => "바뀐 파일은 없습니다".into(),
    };
    let outside = out.outside_note().map(|n| format!(" {n}.")).unwrap_or_default();
    format!("{key} 구현을 멈췄습니다({} · 시도 {}회{context_note}). 태스크를 '막힘'으로 돌렸습니다. {kept}.{outside}{record}", code_runner::STOPPED_LABEL, out.attempts)
}

/// 구현이 끝난 뒤의 알림: 결과(검증 · 바뀐 파일 · 커밋)와, 코드 폴더 밖에서 바뀐 파일이 있으면 그 안내(커밋하지 않고 그대로 둠)
pub fn finished_notice(key: &str, out: &PipelineOutcome, context_note: &str, recorded: bool) -> String {
    let record = if recorded { "" } else { " · 실행 기록을 서버에 남기지 못했습니다" };
    if out.stopped {
        return stopped_notice(key, out, context_note, record);
    }
    let isolation = if out.branch.is_empty() { " · 가지 격리 실패: 작업 가지를 만들지 못해 지금 가지에서 실행했습니다. 바뀐 파일을 직접 확인하십시오" } else { "" };
    let outside = out.outside_note().map(|n| format!(" {n}.")).unwrap_or_default();
    format!("{key} 끝남 (시도 {}회 · {}{context_note}){isolation}{record}{outside}", out.attempts, out.result_head())
}

/// [AI 구현+검증]이 끝난 뒤(또는 돌지 못한 뒤)의 (알림, 오류 띠). 돌지 못했으면 시작할 때 세운 '돌리는 중 · [멈추기]' 알림을 지운다
/// (오류 띠와 함께 남으면 아무것도 돌지 않는데 도는 것처럼 보인다)
pub fn run_end_banners(res: &Result<TaskJobDone, String>) -> (Option<String>, Option<String>) {
    match res {
        Ok((key, out, context_note, recorded)) => (Some(finished_notice(key, out, context_note, *recorded)), None),
        Err(err) => (None, Some(err.clone())),
    }
}

/// 끝난 실행의 로그 끝에 붙이는 바뀐 파일 목록. 코드 폴더 밖에서 바뀐 파일(커밋하지 않음)은 따로 적는다
pub fn changed_log(out: &PipelineOutcome) -> String {
    let mut text = if out.changed_files.is_empty() {
        "=== 바뀐 파일 없음 ===".to_string()
    } else {
        format!("=== 바뀐 파일 {}개 · {} (가지 {}, 기준 {}) ===\n{}", out.changed_files.len(), out.diff_stat, out.branch, out.base_branch, out.changed_files.join("\n"))
    };
    if !out.outside_files.is_empty() {
        text.push_str(&format!("\n=== 코드 폴더 밖에서 바뀐 파일 {}개(커밋하지 않음 · 직접 확인) ===\n{}", out.outside_files.len(), out.outside_files.join("\n")));
    }
    text
}

/// 실행 기록 갱신(진행 소식 `running` 과 마침). 서버로 보내는 길을 한곳에 둔다
fn send_run_update(api: &Api, slug: &str, run_id: &str, body: &FinishAgentRun) -> Result<AgentRun, String> {
    api.finish_run(slug, run_id, body)
}

/// 진행 소식을 보내는 사이. 서버는 15분 넘게 소식이 없는 실행을 '끊김'으로 보인다
const HEARTBEAT_EVERY: Duration = Duration::from_secs(3 * 60);

/// 오래 도는 구현 실행이 서버에서 '끊김'으로 보이지 않게 몇 분마다 진행 소식을 보낸다. 버리면(drop) 멈춘다.
/// 멈출 때 기다리지 않는다(보내던 소식이 늦게 닿아도 서버는 이미 끝난 기록을 바꾸지 않는다). 그래서 실행 기록 마침이 늦어지지 않는다
struct Heartbeat {
    stop: Arc<AtomicBool>,
}

impl Heartbeat {
    fn start(api: Api, slug: String, run_id: String, live: Live) -> Self {
        Self::start_every(api, slug, run_id, live, HEARTBEAT_EVERY)
    }

    /// 진행 소식에는 경과 · 지금 하는 일 · 최근 진행 줄(`live`)을 싣는다(서버의 실행 기록에서도 어디까지 왔는지 보이게)
    fn start_every(api: Api, slug: String, run_id: String, live: Live, every: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let mut last = Instant::now();
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(300).min(every));
                if last.elapsed() >= every && !flag.load(Ordering::SeqCst) {
                    last = Instant::now();
                    let body = FinishAgentRun { status: "running".into(), log_tail: progress_tail(&live, started.elapsed().as_secs() / 60), ..Default::default() };
                    let _ = send_run_update(&api, &slug, &run_id, &body);
                }
            }
        });
        Self { stop }
    }
}

/// 진행 소식에 싣는 로그 끝: '구현·검증 진행 중 · n분째 · 지금: …'과 최근 진행 줄
fn progress_tail(live: &Live, minutes: u64) -> String {
    let stage = live.stage();
    let now = if stage.trim().is_empty() { String::new() } else { format!(" · 지금: {}", stage.trim()) };
    let mut lines = vec![format!("구현·검증 진행 중 · {minutes}분째{now}")];
    lines.extend(live.tail(30));
    lines.join("\n")
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// [AI 구현+검증]을 누른 그때의 입력. 확인 창을 띄운 사이에 화면 값(코드 폴더·검증 명령·재시도·분석 넘기기)이 바뀌어도
/// 확인 창에 보이고 승인 기록에 남긴 그대로 돌린다
#[derive(Clone)]
struct RunInputs {
    folder: PathBuf,
    verify_cmd: String,
    retries: usize,
    /// 함께 넘길 분석 기록(넘기지 않으면 없다)
    analysis: Option<AnalysisReportRecord>,
    as_is: Option<PathBuf>,
    /// 확인한 보낼 곳의 열쇠(에이전트 · 연결 · 모델 · 도구 범위). 돌리기 직전에 설정이 바뀌었으면 돌리지 않는다
    outgoing_key: String,
    /// 누른 그때의 실행 정책(코드 에이전트의 도구 범위)과 한 번 실행의 제한 시간
    tool_policy: CodeToolPolicy,
    agent_timeout: Duration,
}

/// 화면의 코드 폴더가 확인한 그 폴더이고 아직 있는지
fn same_folder(now: Option<&Path>, confirmed: &Path) -> bool {
    now == Some(confirmed) && confirmed.is_dir()
}

/// 누른 그때(확인 창에 보인 것)와 지금이 같은지. 코드 폴더나 보낼 곳(에이전트 · 연결 · 모델)이 바뀌었으면 돌리지 않는다
fn still_as_confirmed(inputs: &RunInputs, folder_now: Option<&Path>, outgoing_key_now: &str) -> Result<(), String> {
    if !same_folder(folder_now, &inputs.folder) {
        return Err("누른 뒤 로컬 코드 폴더가 바뀌었거나 없어져 실행하지 않았습니다. 지금 폴더를 확인하고 다시 누르십시오".into());
    }
    if outgoing_key_now != inputs.outgoing_key {
        return Err("누른 뒤 에이전트·모델·연결 설정이 바뀌어 실행하지 않았습니다. 다시 눌러 새 설정으로 확인하십시오".into());
    }
    Ok(())
}

/// 구현을 맡길 때 무엇이 어디로 나가는지(`agents::outgoing` 의 구현용). 엄격 제한이면 Claude Code 에게 쉘을 주지 않으므로 권한 글을 그에 맞추고,
/// 확인한 열쇠에 도구 범위를 넣는다(엄격 제한으로 '다시 묻지 않기'를 고른 것이 쉘을 허용하는 실행까지 덮지 않게).
/// 엄격 제한을 걸 수 없는 에이전트(`agents::applied_code_policy`)에는 막는다고 적지 않고, 이 실행에는 걸리지 않는다고 적는다
fn code_outgoing(def: &agents::AgentDef, settings: &local_settings::AgentSettings, conn: Option<&feedev_core::llm::Connection>, tool_policy: CodeToolPolicy) -> agents::Outgoing {
    let mut outgoing = agents::outgoing(def, settings, conn, true);
    if tool_policy == CodeToolPolicy::StrictEditOnly {
        if agents::applied_code_policy(def, tool_policy) == CodeToolPolicy::StrictEditOnly {
            outgoing.permissions = "코드 폴더 안의 파일 읽기·고치기 자동 승인 · 명령 실행(쉘)은 막음(엄격 제한, 검증 명령은 앱이 따로 돌림)".into();
        } else {
            outgoing.permissions = format!("{} · 엄격 제한(쉘 제외)은 Claude Code 에만 걸려 이 실행에는 걸리지 않음", outgoing.permissions);
        }
        outgoing.key.push_str("|strict");
    }
    outgoing
}

/// 외부 모델로 보내기 전 확인 창에 띄운 구현 실행
struct PendingRun {
    task: ImplTaskRecord,
    /// 확인한 에이전트(확인 창이 떠 있는 동안 선택기를 잠근다. 그래도 바뀌었으면 돌리지 않는다)
    agent_id: &'static str,
    outgoing: agents::Outgoing,
    inputs: RunInputs,
    context: Vec<String>,
    /// 넘길 맥락 파일(태스크 맥락 · 분석 요약 · AS-IS 사본)의 민감정보 검사. 차단이 있으면 보내지 않는다
    scan: SendCheckReport,
}

/// [이 태스크 변경 버리기] 확인 창
struct PendingDiscard {
    task_id: String,
    task_key: String,
    /// 확인한 코드 폴더(창을 띄운 사이에 코드 폴더를 바꾸면 버리지 않는다)
    folder: PathBuf,
    plan: code_runner::DiscardPlan,
}

pub struct DevelopView {
    api: Api,
    slug: String,
    /// 처음 목록을 받았다(그 전에는 '없음' 대신 '불러오는 중'을 보인다)
    loaded: bool,
    /// 목록을 받으러 보낸 차례. 늦게 온 앞선 응답이 새 목록을 덮지 않게 마지막 차례의 응답만 쓴다
    load_seq: u64,
    design_versions: Vec<String>,
    from_ver: Entity<InputState>,
    to_ver: Entity<InputState>,
    diff_preview: Option<DiffAndTasksResponse>,
    tasks: Vec<ImplTaskRecord>,
    task_filter: Option<&'static str>,
    task_details: Option<String>,
    ai_settings_open: bool,
    test_runs: Vec<TestRunRecord>,
    expanded_run: Option<String>,
    /// 맥락 조각을 펼친 태스크
    expanded_ctx: Option<String>,
    // 로컬 코드 저장소 + 코딩 파이프라인 + 인라인 모델 선택기
    code_folder: Option<PathBuf>,
    /// 분석에 쓴 기존 코드 폴더(이 컴퓨터)
    as_is_folder: Option<PathBuf>,
    git: Option<GitState>,
    /// 서버에 연결된 준비된 개발 코드 저장소 수(없으면 [서버 코드 저장소 추적]을 끈다)
    code_repos: Option<usize>,
    /// 코딩 에이전트·모델·추론 강도 선택기. 이 컴퓨터의 에이전트를 찾는 동안에는 '탐지 중'을 보인다. 고른 에이전트는 `agent` 에 따라 둔다
    model_picker: Entity<ModelPicker>,
    _picker_sub: Subscription,
    agent: Option<&'static str>,
    verify_cmd: Entity<InputState>,
    /// 지금 검증 명령 칸의 제안 근거(예: '코드 폴더의 pom.xml 기준 제안')
    verify_hint: Option<String>,
    verify_suggested: Option<String>,
    /// 마지막 [검증 명령만 실행]의 명령과 결과
    verify_tried: Option<(String, bool)>,
    max_retries: usize,
    /// 가장 최근 분석 기록(AI 맥락으로 넘길 때 쓴다). 원천은 서버 기록이 먼저이고, 없으면 이 컴퓨터에 남긴 원천으로 채운다
    latest_analysis: Option<AnalysisReportRecord>,
    /// AI 구현을 맡길 때 분석 결과를 .feedev/context/analysis.md로 함께 넘긴다
    pass_analysis: bool,
    pipeline_log: String,
    /// 이 코드 폴더에서 도는 파이프라인(이 화면이 띄웠든 앞서 연 화면이 띄웠든)의 진행을 따라 그리는 중
    following: bool,
    /// 이 화면이 띄운 파이프라인(태스크 id). 끝난 뒤의 알림·로그·목록은 띄운 쪽의 결과 처리가 한다(따라 그리기가 덮지 않게)
    own_run: Option<String>,
    /// 따라 그리던 파이프라인이 멈추는 중이었다(앞서 연 화면이 띄운 것이 끝났을 때 알림에 쓴다)
    followed_stopping: bool,
    /// 화면을 옮기려고 기다린 차례. 기다리는 사이에 다른 곳을 다시 고르면 마지막에 고른 곳으로만 간다
    leave_seq: u64,
    /// 마지막으로 그린 진행(받은 진행 수, 경과 분). 바뀌었을 때만 다시 그린다
    live_seen: (u64, u64),
    /// 흐르는 출력 상자와 끝난 뒤 로그 상자: 새 줄이 오면 맨 아래로 내린다
    live_scroll: ScrollHandle,
    log_scroll: ScrollHandle,
    /// 동작 비교(같은 요청을 기존·새 시스템에 나란히 보내 견줌) 요약. 받는 중이면 없다
    equivalence: Option<Result<EquivalenceSummary, String>>,
    /// 외부 모델로 보내기 전 확인 창
    pending_run: Option<PendingRun>,
    /// 확인 창의 '이 세션 동안 다시 묻지 않기'
    remember_outgoing: bool,
    /// [이 태스크 변경 버리기] 확인 창
    pending_discard: Option<PendingDiscard>,
    /// [바뀐 내용 보기]를 펼친 태스크와 그 내용(받는 중이면 없음)
    expanded_change: Option<String>,
    change_stat: Option<Result<String, String>>,
    // 양방향 추적성 + Drift
    trace_report: Option<TraceReport>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

/// [AI 구현+검증]을 누른 뒤 뒤쪽 줄기에서 할 일에 필요한 것(누른 그때 확인한 입력)
struct TaskJob {
    api: Api,
    slug: String,
    task: ImplTaskRecord,
    agent_id: &'static str,
    program: PathBuf,
    agent_cfg: local_settings::AgentSettings,
    conn: Option<feedev_core::llm::Connection>,
    /// 연결의 키(없으면 빈 글)
    key: String,
    model_hint: String,
    approval: Option<RunApproval>,
    code_root: PathBuf,
    verify_cmd: String,
    retries: usize,
    analysis: Option<AnalysisReportRecord>,
    as_is: Option<PathBuf>,
    /// 같은 가지에서 다시 돌릴 때 이어 둘 처음 기준 가지
    prev_base: Option<String>,
    claim: agents::FolderClaim,
    /// 이 컴퓨터 설정의 실행 정책: 코드 에이전트의 도구 범위와 한 번 실행의 제한 시간
    tool_policy: CodeToolPolicy,
    agent_timeout: Duration,
    /// 진행을 쌓고 [멈추기]를 받는 곳(앱 전체 표에 있는 것과 같다)
    live: Live,
}

/// 끝난 구현: (태스크 번호, 결과, 분석 맥락 알림, 실행 기록을 서버에 남겼는지)
type TaskJobDone = (String, PipelineOutcome, String, bool);

/// [AI 구현+검증]의 뒤쪽 일: 시작 전 확인 → 분석 맥락 → 태스크 '진행 중' → 실행 기록(승인 포함) → 진행 소식 → 파이프라인 → 시험 기록 → 태스크 결과 → 실행 기록 마침.
/// 진행은 `job.live` 에 나오는 대로 쌓인다. [멈추기]를 누르면 태스크는 '막힘'(메모에 '사용자가 멈춤'), 실행 기록은 '멈춤'으로 남는다
fn run_task_job(job: TaskJob) -> Result<TaskJobDone, String> {
    let TaskJob { api, slug, task, agent_id, program, agent_cfg, conn, key, model_hint, approval, code_root, verify_cmd, retries, analysis, as_is, prev_base, claim, tool_policy, agent_timeout, live } = job;
    let watch = live.watch();
    let started = Instant::now();
    // 확인 창을 띄운 사이에 바뀌었을 수 있어 한 번 더 본다. 실패하면 태스크·실행 기록을 건드리지 않는다
    code_runner::preflight(&code_root)?;
    // 분석 요약: 고르면 새로 쓰고, 고르지 않으면 지난 요약을 지운다(지시문이 가리키지 않게)
    let context_note = match analysis {
        Some(rep) => match code_runner::write_analysis_context(&code_root, &workspace::analysis_context(&rep, as_is.as_deref())) {
            Ok(0) => " · 분석 결과를 .feedev/context/analysis.md로 넘김".to_string(),
            Ok(copies) => format!(" · 분석 결과를 .feedev/context/analysis.md로 넘김(AS-IS 원본 사본 {copies}개)"),
            Err(err) => format!(" · 분석 결과를 넘기지 못함({err})"),
        },
        None => {
            let _ = code_runner::clear_analysis_context(&code_root);
            String::new()
        }
    };
    let _ = api.update_task(&slug, &task.id, &UpdateImplTask { status: Some("running".into()), ..Default::default() });
    let prompt = code_runner::task_prompt(Some(&code_root), &task, None);
    let run_id = api
        .create_run(
            &slug,
            &CreateAgentRun {
                kind: "code-task".into(),
                session_id: String::new(),
                agent_id: agent_id.to_string(),
                model: model_hint,
                branch: code_runner::task_branch_name(&task.task_key).unwrap_or_default(),
                prompt,
                approval,
            },
        )
        .ok()
        .map(|r| r.id);
    let beat = run_id.clone().map(|id| Heartbeat::start(api.clone(), slug.clone(), id, live.clone()));
    let llm_ref = conn.as_ref().map(|c| (c, key.as_str()));
    let result = code_runner::run_task_pipeline_with_policy(&code_root, &task, agent_id, &program, &agent_cfg, llm_ref, &verify_cmd, retries, claim, &watch, tool_policy, agent_timeout);
    drop(beat);
    let duration_ms = started.elapsed().as_millis() as i64;
    let outcome = match result {
        Ok(out) => out,
        Err(err) => {
            // 파이프라인은 작업 가지로 옮기기 전에만 오류를 낸다. 앞선 실행이 남긴 작업 가지가 아직 있으면 그 가지를 이어 둔다
            let kept = task.branch.starts_with(code_runner::TASK_BRANCH_PREFIX) && code_runner::local_branch_exists(&code_root, &task.branch);
            let _ = api.update_task(&slug, &task.id, &failed_run_update(&task, &err, kept));
            if let Some(id) = &run_id {
                // 멈추기를 누른 뒤에 난 오류여도 사람이 멈춘 실행이다
                let status = if watch.stopped() { "stopped" } else { "failed" };
                let body = FinishAgentRun { status: status.into(), duration_ms, check_summary: format!("에이전트를 돌리지 못함: {}", err.chars().take(200).collect::<String>()), log_tail: err.clone(), ..Default::default() };
                let _ = send_run_update(&api, &slug, id, &body);
            }
            return Err(err);
        }
    };
    if let Some(v) = &outcome.verify {
        let _ = api.create_test_run(
            &slug,
            &CreateTestRun {
                task_id: Some(task.id.clone()),
                command: verify_cmd.clone(),
                passed: v.passed,
                exit_code: v.exit_code,
                duration_ms: v.duration_ms,
                summary: v.summary.clone(),
                linked_refs: task.refs.clone(),
                output_tail: v.output_tail.clone(),
            },
        );
    }
    let base = if outcome.base_branch == outcome.branch { prev_base.unwrap_or_default() } else { outcome.base_branch.clone() };
    let _ = api.update_task(
        &slug,
        &task.id,
        &UpdateImplTask {
            status: Some(outcome.task_status().into()),
            // 실제로 일한 가지를 남긴다(가지를 만들지 못해 비었으면 비운 채로 갱신해 예전 가지 이름이 남지 않게)
            branch: Some(outcome.branch.clone()),
            note: Some(pipeline_note(outcome.attempts, outcome.verify_label(), &outcome.branch, outcome.changed_files.len(), outcome.commit.as_deref(), &base)),
            ..Default::default()
        },
    );
    // 실행 기록을 마친다(서버에서 기록을 다시 볼 수 있게: 결과·검증·바뀐 파일·마지막 답)
    let recorded = match &run_id {
        Some(id) => send_run_update(&api, &slug, id, &finish_body_of(&outcome, duration_ms)).is_ok(),
        None => false,
    };
    Ok((task.task_key, outcome, context_note, recorded))
}

impl EventEmitter<OpenMenu> for DevelopView {}

impl DevelopView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = local_settings::load();
        let saved_code = settings.code_workspace_for(&api.server, &project.summary.slug);
        let as_is_folder = settings.as_is_workspace_for(&api.server, &project.summary.slug);
        // 검증 명령은 코드 폴더(없으면 분석한 기존 코드)의 빌드 파일을 보고 정한다. 모르면 비워 둔다
        let suggestion = verify_suggestion(saved_code.as_deref(), as_is_folder.as_deref());
        let default_cmd = suggestion.as_ref().map(|(cmd, _)| cmd.clone()).unwrap_or_default();
        // 코딩 에이전트는 인라인 모델 선택기에서 고른다(이 작업에만 모델·추론 강도를 바꾸거나 기본값으로 저장한다)
        let model_picker = cx.new(|cx| ModelPicker::new(false, window, cx));
        let _picker_sub = cx.subscribe(&model_picker, |this, picker, _: &ModelPickerEvent, cx| {
            this.agent = picker.read(cx).selected_agent();
            cx.notify();
        });
        let mut this = Self {
            api,
            slug: project.summary.slug,
            loaded: false,
            load_seq: 0,
            design_versions: vec!["work".into()],
            from_ver: cx.new(|cx| InputState::new(window, cx).placeholder("전체 신규")),
            to_ver: cx.new(|cx| InputState::new(window, cx).placeholder("작업본 또는 최신 버전").default_value("work")),
            diff_preview: None,
            tasks: Vec::new(),
            task_filter: None,
            task_details: None,
            ai_settings_open: false,
            test_runs: Vec::new(),
            expanded_run: None,
            expanded_ctx: None,
            code_folder: saved_code,
            as_is_folder,
            git: None,
            code_repos: None,
            model_picker,
            _picker_sub,
            agent: None,
            verify_cmd: cx.new(|cx| InputState::new(window, cx).placeholder("예: npm test").default_value(default_cmd)),
            verify_hint: suggestion.as_ref().map(|(_, why)| why.clone()),
            verify_suggested: suggestion.map(|(cmd, _)| cmd),
            verify_tried: None,
            // 자동 재시도는 사람이 켠다(명령이 틀렸을 때 그 오류를 AI가 '고치려' 들지 않게)
            max_retries: 0,
            latest_analysis: None,
            pass_analysis: true,
            pipeline_log: String::new(),
            following: false,
            own_run: None,
            followed_stopping: false,
            leave_seq: 0,
            live_seen: (0, 0),
            live_scroll: ScrollHandle::new(),
            log_scroll: ScrollHandle::new(),
            equivalence: None,
            pending_run: None,
            remember_outgoing: false,
            pending_discard: None,
            expanded_change: None,
            change_stat: None,
            trace_report: None,
            busy: false,
            error: None,
            notice: None,
        };
        this.load(cx);
        if this.code_folder.as_deref().and_then(running_in).is_some() {
            this.follow_running(cx);
        }
        this
    }

    /// 즐겨찾기(★) 모델을 다음 것으로 바꾼다(모델 선택기의 [순환]과 같다). 앱 틀의 단축키(⌥M)에 이을 자리다(아직 잇지 않음)
    #[allow(dead_code)]
    pub fn cycle_favorite_model(&mut self, cx: &mut Context<Self>) {
        self.model_picker.update(cx, |mp, cx| {
            let _ = mp.cycle_favorite(cx);
        });
    }

    /// 이 컴퓨터의 에이전트·모델 설정을 다시 읽는다(설정 화면에서 돌아왔을 때). 이 화면은 메뉴를 열 때마다 새로 만들어 지금은 부르는 곳이 없다
    #[allow(dead_code)]
    pub fn reload_local_settings(&mut self, cx: &mut Context<Self>) {
        self.model_picker.update(cx, |mp, cx| mp.reload_settings(cx));
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let code = self.code_folder.clone();
        self.load_seq += 1;
        let seq = self.load_seq;
        ui::run(
            cx,
            move || {
                let tasks = api.list_tasks(&slug).unwrap_or_default();
                let runs = api.list_test_runs(&slug).unwrap_or_default();
                let status = api.design_status(&slug).ok();
                let code_repos = api.project_git(&slug).ok().map(|g| g.repos.iter().filter(|r| r.role == "code" && r.state == "ready").count());
                // 원천은 서버 기록(rep.source)이 먼저, 없으면(예전 기록) 이 컴퓨터에 남긴 원천. 분석 화면·개요와 같은 규칙(`report_source`)을 쓴다
                let remembered = crate::analysis_page::remembered_sources();
                let latest = api.list_analysis(&slug).ok().and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) }).map(|mut rep| {
                    rep.source = crate::analysis_page::report_source(&rep, &remembered).cloned();
                    rep
                });
                let git = code.filter(|d| d.is_dir()).map(|dir| git_state(&dir, crate::settings_pages::usable_git(&agents::search_dirs()).as_deref()));
                // 동작 비교 요약(같은 요청을 기존·새 시스템에 나란히 보내 견준 결과). 이름 대조 이관률과 따로 센다
                let equivalence = api.equivalence(&slug);
                Ok((tasks, runs, status, code_repos, latest, git, equivalence))
            },
            move |this, res, _| {
                // 뒤에 보낸 목록 요청이 있으면 그 응답을 쓴다(앞선 응답이 늦게 와도 새 상태를 덮지 않는다)
                if !latest_load(this.load_seq, seq) {
                    return;
                }
                this.loaded = true;
                if let Ok((tasks, runs, status, code_repos, latest, git, equivalence)) = res {
                    this.tasks = tasks;
                    this.test_runs = runs;
                    this.code_repos = code_repos;
                    this.latest_analysis = latest;
                    this.git = git;
                    this.equivalence = Some(equivalence);
                    if let Some(st) = status {
                        let mut vers = Vec::new();
                        if st.has_design {
                            vers.push("work".into());
                        }
                        for v in st.versions.iter().rev() {
                            vers.push(v.id.clone());
                        }
                        if !vers.is_empty() {
                            this.design_versions = vers;
                        }
                    }
                }
            },
        );
    }

    /// 이 코드 폴더에서 도는 파이프라인(이 화면이 띄웠든 앞서 연 화면이 띄웠든)의 진행을 따라 그린다: 새 줄이 오면 다시 그리고 맨 아래로 내린다.
    /// 끝나면 그친다. 이 화면이 띄우지 않은 파이프라인이 끝나면 알리고 목록을 다시 받는다(띄운 화면은 끝난 뒤의 처리에서 받는다)
    fn follow_running(&mut self, cx: &mut Context<Self>) {
        if self.following {
            return;
        }
        self.following = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FOLLOW_EVERY).await;
                let still = this.update(cx, |this, cx| match this.code_folder.as_deref().and_then(running_in) {
                    Some(r) => {
                        this.followed_stopping = r.live.stop_requested();
                        let seen = (r.live.received(), r.started.elapsed().as_secs() / 60);
                        if seen != this.live_seen {
                            let new_lines = seen.0 != this.live_seen.0;
                            this.live_seen = seen;
                            // 끝난 뒤에도 마지막 진행이 남게 받아 둔다(이 화면이 띄웠으면 끝난 뒤 전체 로그로 바꾼다)
                            this.pipeline_log = r.live.tail(LIVE_LINES).join("\n");
                            if new_lines {
                                this.live_scroll.scroll_to_bottom();
                            }
                            cx.notify();
                        }
                        true
                    }
                    None => {
                        this.following = false;
                        // 이 화면이 띄운 것이면 결과 처리(자세한 알림·전체 로그·목록)가 이미 했거나 곧 한다. 그 알림을 덮지 않는다
                        let own = this.own_run.take().is_some();
                        if let Some(msg) = follow_end_notice(own, this.busy, std::mem::take(&mut this.followed_stopping)) {
                            this.notice = Some(msg.into());
                            this.load(cx);
                        }
                        cx.notify();
                        false
                    }
                });
                if !matches!(still, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// [멈추기]: 이 코드 폴더에서 도는 구현의 에이전트·검증 명령을 끊는다. 파이프라인은 그때까지 바뀐 파일을 작업 가지에 남기고 태스크를 '막힘'으로 돌린다
    fn stop_pipeline(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.code_folder.as_deref().and_then(running_in) else { return };
        if r.live.request_stop() {
            self.error = None;
            self.notice = Some(format!("{} 구현을 멈추는 중입니다. 에이전트와 검증 명령을 끊고, 그때까지 바뀐 파일은 작업 가지에 남깁니다.", r.task_key));
        }
        self.live_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// 다른 화면으로 가기 전에 물을 말. 이 코드 폴더에서 구현이 돌고 있지 않거나 이미 멈추는 중이면 없다(앱이 메뉴를 옮기기 전에 묻는다)
    pub fn leave_warning(&self) -> Option<String> {
        let r = self.code_folder.as_deref().and_then(running_in)?;
        (!r.live.stop_requested()).then(|| leave_message(&r.task_key, r.started.elapsed().as_secs() / 60))
    }

    /// 다른 화면으로 가려고 멈춘다([멈추고 이동]). 태스크는 '막힘', 실행 기록은 '멈춤'으로 남는다
    pub fn stop_for_leaving(&mut self, cx: &mut Context<Self>) {
        self.stop_pipeline(cx);
    }

    /// [멈추기]를 누른 구현이 아직 끝나지 않아(태스크·실행 기록을 서버에 남기기 전) 화면을 옮기기 전에 기다릴 때. 돌지 않거나, 누르지 않았거나, 한도가 지났으면 없다
    pub fn leave_wait(&self) -> Option<Instant> {
        let r = self.code_folder.as_deref().and_then(running_in)?;
        leave_deadline(r.live.stop_requested_at(), Instant::now())
    }

    /// 화면을 옮기려고 기다리기 시작한다. 이 차례를 돌려준다(뒤에 다시 고르면 앞의 차례는 옮기지 않는다)
    fn begin_leave(&mut self, cx: &mut Context<Self>) -> u64 {
        self.leave_seq += 1;
        if self.leave_wait().is_some() {
            self.error = None;
            self.notice = Some(LEAVE_PENDING.into());
            cx.notify();
        }
        self.leave_seq
    }

    fn pick_code_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("개발 코드 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let mut settings = local_settings::load();
                settings.set_code_workspace(&this.api.server, &this.slug, Some(path.to_string_lossy().into_owned()));
                let _ = local_settings::save(&settings);
                this.code_folder = Some(path.clone());
                // 앞 폴더의 Git 상태와 펼친 [바뀐 내용 보기]는 새 폴더의 것이 아니다(새 목록을 받으면 다시 채운다)
                this.git = None;
                this.expanded_change = None;
                this.change_stat = None;
                // 검증 명령을 사람이 고치지 않았으면 새 폴더에 맞춰 다시 제안한다
                let current = this.verify_cmd.read(cx).value().trim().to_string();
                let untouched = current.is_empty() || this.verify_suggested.as_deref() == Some(current.as_str());
                if untouched {
                    let suggestion = verify_suggestion(Some(&path), this.as_is_folder.as_deref());
                    let cmd = suggestion.as_ref().map(|(c, _)| c.clone()).unwrap_or_default();
                    this.verify_cmd.update(cx, |s, cx| s.set_value(cmd, window, cx));
                    this.verify_hint = suggestion.as_ref().map(|(_, why)| why.clone());
                    this.verify_suggested = suggestion.map(|(c, _)| c);
                }
                this.notice = Some(format!("로컬 코드 저장소를 연결했습니다: {}", path.display()));
                this.load(cx);
                if running_in(&path).is_some() {
                    this.follow_running(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preview_diff(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let from = self.from_ver.read(cx).value().trim().to_string();
        let to = self.to_ver.read(cx).value().trim().to_string();
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.design_diff(&slug, &from, &to), |this, res, _| {
            this.busy = false;
            match res {
                Ok(d) => {
                    this.notice = None;
                    this.diff_preview = Some(d);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn generate_tasks(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = GenerateTasksRequest { from_version: self.from_ver.read(cx).value().trim().to_string(), to_version: self.to_ver.read(cx).value().trim().to_string() };
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                // 만들기 전에 몇 건이 나와야 하는지 보아 두고, 서버가 건너뛴 것을 알린다
                let expected = api.design_diff(&slug, &body.from_version, &body.to_version).ok().map(|d| d.tasks.into_iter().map(|t| t.task_key).collect::<Vec<_>>());
                let created = api.generate_tasks(&slug, &body)?;
                // 건너뛴 열쇠의 지금 상태(진행 중·리뷰 대기·끝남)를 함께 알린다
                let all = api.list_tasks(&slug).unwrap_or_default();
                Ok((expected, created, all))
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((expected, created, all)) => {
                        let mut msg = format!("구현 태스크 {}건을 만들었습니다.", created.len());
                        if let Some(skipped) = skipped_notice(&expected.unwrap_or_default(), &created, &all) {
                            msg.push(' ');
                            msg.push_str(&skipped);
                        }
                        this.notice = Some(msg);
                        this.load(cx);
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    fn set_task_status(&mut self, id: String, status: &'static str, cx: &mut Context<Self>) {
        // 이 앱에서 그 태스크의 구현이 도는 중이면 바꾸지 않는다(끝나면 파이프라인이 결과로 상태를 덮어쓴다)
        if let Some(running) = running_for_task(&id) {
            self.error = Some(running_status_message(&running.task_key));
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.update_task(&slug, &id, &UpdateImplTask { status: Some(status.into()), ..Default::default() }), |this, res, cx| match res {
            Ok(_) => this.load(cx),
            Err(err) => this.error = Some(err),
        });
    }

    /// [검증 명령만 실행]. `task` 를 주면(태스크 [상세]의 [검증만 실행]) 그 태스크의 설계 번호로 시험 기록을 남긴다.
    /// 추적은 번호를 이은 통과 기록만 '시험으로 확인'으로 세므로, 잇지 않은 기록은 그렇다고 알린다
    fn run_verify_only(&mut self, task: Option<ImplTaskRecord>, cx: &mut Context<Self>) {
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            self.error = Some("먼저 [로컬 코드 폴더 고르기]로 코드 저장소를 지정하십시오".into());
            return cx.notify();
        };
        if let Some(running) = running_in(&code_root) {
            self.error = Some(running_message(&running));
            return cx.notify();
        }
        if let Some(other) = agents::folder_busy(&code_root) {
            self.error = Some(agents::busy_message(&other));
            return cx.notify();
        }
        let cmd = self.verify_cmd.read(cx).value().trim().to_string();
        if cmd.is_empty() {
            self.error = Some("검증 명령이 비어 있습니다. 이 코드 폴더에서 시험을 돌리는 명령을 적으십시오(예: mvn -q test).".into());
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let tried = cmd.clone();
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                // 지금 코드가 그 태스크의 변경을 담고 있지 않으면 그 번호로 남기지 않는다(다른 코드의 시험 결과가 그 태스크의 통과로 잡히지 않게)
                if let Some(t) = &task {
                    let rev = task_result(split_stale(&t.note).1).commit.or_else(|| (!t.branch.is_empty()).then(|| t.branch.clone()));
                    if rev.as_deref().and_then(|r| code_runner::head_includes(&code_root, r)) == Some(false) {
                        return Err(not_included_message(t));
                    }
                }
                let outcome = code_runner::run_verify_command(&code_root, &cmd, Duration::from_secs(300));
                let recorded = api.create_test_run(
                    &slug,
                    &CreateTestRun {
                        task_id: task.as_ref().map(|t| t.id.clone()),
                        command: cmd,
                        passed: outcome.passed,
                        exit_code: outcome.exit_code,
                        duration_ms: outcome.duration_ms,
                        summary: outcome.summary.clone(),
                        linked_refs: task.as_ref().map(|t| t.refs.clone()).unwrap_or_default(),
                        output_tail: outcome.output_tail.clone(),
                    },
                );
                let link = match (&task, &recorded) {
                    (_, Err(err)) => format!(" · 시험 기록을 서버에 남기지 못했습니다: {err}"),
                    (None, Ok(_)) => " · 어느 태스크에도 잇지 않은 기록이라 추적의 '시험으로 확인'에는 세지 않습니다. 태스크 [상세]의 [검증만 실행]은 그 태스크의 설계 번호로 남깁니다".to_string(),
                    (Some(t), Ok(_)) if t.refs.is_empty() => format!(" · {}에 설계 번호가 없어 요구사항에 잇지 못했습니다", t.task_key),
                    (Some(t), Ok(_)) => format!(" · {}의 설계 번호 {}로 남겼습니다", t.task_key, t.refs.join(", ")),
                };
                Ok((outcome, link))
            },
            move |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((out, link)) => {
                        this.pipeline_log = out.output_tail;
                        this.verify_tried = Some((tried, out.passed));
                        if out.passed {
                            this.notice = Some(format!("{}{link}", out.summary));
                        } else {
                            this.error = Some(format!("{} — 명령이 이 폴더에 맞는지 먼저 확인하십시오. 틀린 명령으로 맡기면 AI가 그 오류를 고치려 듭니다.{link}", out.summary));
                        }
                        this.load(cx);
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    /// 모델 선택기에서 고른 에이전트·실행 파일·설정(이 작업에만 바꾼 모델·연결·추론 강도 포함)·연결을 읽는다(누르는 때마다 새로 읽는다)
    fn agent_setup(&self, cx: &App) -> Result<ResolvedAgentSelection, String> {
        self.model_picker.read(cx).resolve_for_run()
    }

    /// 이 코드 폴더에서 지금 새로 맡길 수 있는지(같은 폴더에 다른 실행이 없는지)
    fn folder_free(&self, code_root: &Path) -> Result<(), String> {
        if let Some(running) = running_in(code_root) {
            return Err(running_message(&running));
        }
        if let Some(other) = agents::folder_busy(code_root) {
            return Err(agents::busy_message(&other));
        }
        Ok(())
    }

    /// [AI 구현+검증]: 먼저 확인할 것을 보고(코드 폴더·에이전트·같은 폴더 실행·Git 상태), 외부 모델로 나가면 확인 창을 띄운다.
    /// 누른 그때의 입력(`RunInputs`)을 붙들어 두고, 확인 창에 보인 그대로 돌린다
    fn request_task_ai(&mut self, task: ImplTaskRecord, cx: &mut Context<Self>) {
        if self.busy || self.pending_run.is_some() || self.pending_discard.is_some() {
            return;
        }
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            self.error = Some("먼저 [로컬 코드 폴더 고르기]로 개발 코드 저장소를 지정하십시오".into());
            return cx.notify();
        };
        let (def, agent_cfg, conn) = match self.agent_setup(cx) {
            Ok(chosen) => (chosen.agent_def, chosen.settings, chosen.connection),
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        if task.status == "running" {
            self.error = Some(format!("{} 태스크는 이미 진행 중입니다. 이 컴퓨터에서 도는 작업이 없으면 [대기 복원]으로 되돌린 뒤 다시 맡기십시오.", task.task_key));
            return cx.notify();
        }
        if let Err(err) = self.folder_free(&code_root) {
            self.error = Some(err);
            return cx.notify();
        }
        // 이 컴퓨터 설정의 실행 정책(코드 에이전트의 도구 범위 · 한 번 실행의 제한 시간). 누른 그때의 것을 확인 창에 보이고 그대로 돌린다
        let policy = local_settings::load().policy;
        let tool_policy = policy.code_tool_policy;
        let outgoing = code_outgoing(def, &agent_cfg, conn.as_ref(), tool_policy);
        let inputs = RunInputs {
            folder: code_root,
            verify_cmd: self.verify_cmd.read(cx).value().trim().to_string(),
            retries: self.max_retries,
            analysis: self.latest_analysis.clone().filter(|_| self.pass_analysis),
            as_is: self.as_is_folder.clone(),
            outgoing_key: outgoing.key.clone(),
            tool_policy,
            agent_timeout: Duration::from_secs(policy.effective_timeout_mins() * 60),
        };
        self.busy = true;
        self.error = None;
        let (snapshot, t) = (inputs.clone(), task.clone());
        // 이 에이전트에게 실제로 걸리는 도구 범위(엄격 제한은 Claude Code 에만 걸린다). 확인 창과 승인 기록에는 이것을 적는다
        let applied_policy = agents::applied_code_policy(def, tool_policy);
        ui::run(
            cx,
            move || {
                // 태스크를 '진행 중'으로 바꾸기 전에(확인 창보다도 먼저) Git 상태를 본다
                code_runner::preflight(&snapshot.folder)?;
                let ctx = snapshot.analysis.as_ref().map(|rep| workspace::analysis_context(rep, snapshot.as_is.as_deref()));
                let analysis = ctx.as_ref().map(|c| (c.markdown.len(), c.existing_sources().len()));
                let prompt_chars = code_runner::task_prompt_chars(&t, analysis.map(|(_, copies)| copies));
                let mut context = run_context_lines(&t, prompt_chars, code_runner::task_context_bytes(&t), analysis, &snapshot.verify_cmd, snapshot.retries, applied_policy);
                // 코드 폴더에 두고 넘길 맥락 파일(분석이 가리키는 기존 코드 사본 포함)을 보내기 전에 검사한다
                let scan = review_gate::scan_outgoing(&code_runner::staged_context_files(&t, ctx.as_ref()));
                if !scan.blocked {
                    context.push(scan_line(&scan));
                }
                Ok((context, scan))
            },
            move |this, res, cx| {
                this.busy = false;
                match res {
                    Err(err) => this.error = Some(err),
                    // 이 컴퓨터의 모델로만 돌면 묻지 않는다(승인 기록도 없다). 맥락이 이 컴퓨터 밖으로 나가지 않는다
                    Ok(_) if !outgoing.external => this.start_task_ai(task, def.id, None, inputs, cx),
                    // 다시 묻지 않기로 했어도 민감정보가 걸리면 확인 창에 차단을 보인다
                    Ok((context, scan)) if agents::outgoing_approved(&outgoing.key) && !scan.blocked => {
                        let approval = agents::run_approval(&outgoing, &inputs.folder, &context, true);
                        this.start_task_ai(task, def.id, approval, inputs, cx);
                    }
                    Ok((context, scan)) => {
                        this.remember_outgoing = false;
                        this.pending_run = Some(PendingRun { task, agent_id: def.id, outgoing, inputs, context, scan });
                    }
                }
            },
        );
    }

    /// 확인 창에서 [보내고 실행]
    fn confirm_task_ai(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.pending_run.take() else { return };
        if p.scan.blocked {
            self.error = Some(format!("{}. {}", scan_line(&p.scan), scan_blocked_message()));
            self.pending_run = Some(p);
            return cx.notify();
        }
        if self.remember_outgoing {
            agents::approve_outgoing(&p.outgoing.key);
        }
        let mut approval = agents::run_approval(&p.outgoing, &p.inputs.folder, &p.context, false);
        if let Some(a) = approval.as_mut().filter(|_| self.remember_outgoing) {
            a.text = format!("{} · 이 세션 동안 다시 묻지 않기를 고름", a.text).chars().take(2000).collect();
        }
        self.start_task_ai(p.task, p.agent_id, approval, p.inputs, cx);
    }

    /// 구현 파이프라인을 띄운다: 폴더를 맡고 → (뒤에서) 시작 전 확인 → 분석 맥락 → 태스크 '진행 중' → 실행 기록(승인 포함) → 진행 소식 → 파이프라인 → 시험 기록 → 태스크 결과 → 실행 기록 마침.
    /// 입력은 [AI 구현+검증]을 누른 그때의 것(`inputs`)을 쓴다
    fn start_task_ai(&mut self, task: ImplTaskRecord, agent_id: &'static str, approval: Option<RunApproval>, inputs: RunInputs, cx: &mut Context<Self>) {
        let code_root = inputs.folder.clone();
        let chosen = match self.agent_setup(cx) {
            Ok(chosen) => chosen,
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        // 확인 창이 떠 있는 동안에는 선택기를 잠근다. 그래도 확인한 에이전트와 다르면 확인하지 않은 에이전트로 돌리지 않는다
        if chosen.agent_id != agent_id {
            self.error = Some("누른 뒤 코딩 에이전트가 바뀌어 실행하지 않았습니다. 다시 눌러 새 에이전트로 확인하십시오".into());
            return cx.notify();
        }
        let (def, program, agent_cfg, conn, model_hint) = (chosen.agent_def, chosen.program, chosen.settings, chosen.connection, chosen.display_model);
        // 누른 뒤(확인 창을 띄운 사이에) 코드 폴더나 보낼 곳(모델 선택기에서 고른 에이전트 · 모델 · 연결)이 바뀌었으면 확인한 것과 다르게 돌리지 않는다
        if let Err(err) = still_as_confirmed(&inputs, self.code_folder.as_deref(), &code_outgoing(def, &agent_cfg, conn.as_ref(), inputs.tool_policy).key) {
            self.error = Some(err);
            return cx.notify();
        }
        let key = match &conn {
            Some(c) => match local_settings::key_for(&SecretStore::current(), c) {
                Ok((k, _)) => k,
                Err(err) => {
                    self.error = Some(err);
                    return cx.notify();
                }
            },
            None => String::new(),
        };
        // 같은 코드 폴더에는 하나만 돌린다(화면을 떠났다 돌아와도, 설계 작업 에이전트와도). 확인 창을 띄운 사이에 바뀌었을 수 있어 여기서 맡는다
        let guard = match RunningGuard::claim(&code_root, &task.task_key, &task.id) {
            Ok(guard) => guard,
            Err(running) => {
                self.error = Some(running_message(&running));
                return cx.notify();
            }
        };
        let claim = match agents::claim_folder(&code_root, &format!("{} 구현({})", def.label, task.task_key)) {
            Ok(claim) => claim,
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        let RunInputs { verify_cmd, retries, analysis, as_is, tool_policy, agent_timeout, .. } = inputs;
        // 같은 가지에서 다시 돌리면 실행 전 가지가 그 가지 자신이므로, 처음 기준 가지를 이어 둔다
        let prev_base = task_result(split_stale(&task.note).1).base;
        self.notice = Some(format!("{} AI 구현·검증을 돌리는 중입니다. 진행 출력이 아래에 흐르고, [멈추기]로 멈출 수 있습니다.", task.task_key));
        // 진행(단계·출력 줄)은 앱 전체 표의 `Live` 에 쌓고, [멈추기]는 그 손잡이로 에이전트·검증 명령을 끊는다
        let job = TaskJob {
            api: self.api.clone(),
            slug: self.slug.clone(),
            task,
            agent_id,
            program,
            agent_cfg,
            conn,
            key,
            model_hint,
            approval,
            code_root,
            verify_cmd,
            retries,
            analysis,
            as_is,
            prev_base,
            claim,
            tool_policy,
            agent_timeout,
            live: guard.live.clone(),
        };
        self.busy = true;
        self.error = None;
        self.pipeline_log.clear();
        self.live_seen = (0, 0);
        // 끝난 뒤의 알림·로그는 아래 결과 처리가 한다(따라 그리기는 진행만 그린다)
        self.own_run = Some(job.task.id.clone());
        self.follow_running(cx);
        ui::run(
            cx,
            move || {
                // 표(`RUNNING`)는 이 일이 끝날 때 놓는다
                let _guard = guard;
                run_task_job(job)
            },
            |this, res, cx| {
                this.busy = false;
                if let Ok((_, out, _, _)) = &res {
                    // 바뀐 파일 목록을 로그 끝에 붙인다(화면은 로그 끝을 보이므로 AI 가 고친 파일이 바로 보인다)
                    this.pipeline_log = format!("{}\n{}", out.agent_log, changed_log(out));
                    this.log_scroll.scroll_to_bottom();
                }
                // 끝난 결과 알림. 돌지 못했으면 '돌리는 중' 알림을 지우고 오류 띠만 보인다
                (this.notice, this.error) = run_end_banners(&res);
                this.load(cx);
            },
        );
    }

    /// [지시문 복사]: 밖의 도구로 돌릴 때도 [AI 구현+검증]과 같은 맥락(태스크 맥락·분석 요약)을 코드 폴더에 두고 같은 지시문을 복사한다
    fn copy_task_prompt(&mut self, task: ImplTaskRecord, cx: &mut Context<Self>) {
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            // 맥락 파일을 둘 코드 폴더가 없으면 없는 파일을 가리키지 않게 맥락 조각을 지시문 안에 싣는다
            cx.write_to_clipboard(ClipboardItem::new_string(code_runner::task_prompt_inline(&task)));
            self.notice = Some(format!("{} 구현 지시문을 복사했습니다. 로컬 코드 폴더가 없어 맥락 조각을 지시문 안에 함께 넣었습니다(분석 결과는 넣지 않았습니다. [로컬 코드 폴더 고르기]를 하면 코드 폴더에 함께 둡니다).", task.task_key));
            return cx.notify();
        };
        // 에이전트가 일하는 중에 맥락 파일을 바꾸지 않는다
        if let Err(err) = self.folder_free(&code_root) {
            self.error = Some(err);
            return cx.notify();
        }
        let analysis = self.latest_analysis.clone().filter(|_| self.pass_analysis);
        let as_is = self.as_is_folder.clone();
        let key = task.task_key.clone();
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                code_runner::write_task_context(&code_root, &task)?;
                let ctx = analysis.map(|rep| workspace::analysis_context(&rep, as_is.as_deref()));
                let note = match &ctx {
                    Some(c) => {
                        let copies = code_runner::write_analysis_context(&code_root, c)?;
                        if copies > 0 { format!(", .feedev/context/analysis.md, AS-IS 원본 사본 {copies}개") } else { ", .feedev/context/analysis.md".to_string() }
                    }
                    None => {
                        code_runner::clear_analysis_context(&code_root)?;
                        String::new()
                    }
                };
                // 밖의 도구가 외부 모델로 보낼 수 있으니, 둔 맥락 파일에 민감정보로 보이는 값이 있으면 알린다
                let scan = review_gate::scan_outgoing(&code_runner::staged_context_files(&task, ctx.as_ref()));
                Ok((code_runner::task_prompt(Some(&code_root), &task, None), note, scan.blocked.then(|| scan_line(&scan))))
            },
            move |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((prompt, note, warning)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(prompt));
                        let done = format!(
                            "{key} 구현 지시문을 복사했습니다. 맥락 파일(.feedev/task-context.json{note})을 코드 폴더에 두었습니다. 다른 도구에서 이 코드 폴더를 열고 붙여 넣으십시오. 끝나면 태스크 [상세]의 [검증만 실행]으로 시험 기록을 남기십시오."
                        );
                        match warning {
                            // 복사는 했지만, 둔 파일에 걸리는 값이 있으면 오류 띠로 먼저 알린다
                            Some(w) => this.error = Some(format!("{done} 다만 {w}. 그 도구가 외부 모델로 보내기 전에 그 값을 예시 값으로 바꾸거나 '{PASS_ANALYSIS_LABEL}'를 끄고 다시 복사하십시오.")),
                            None => this.notice = Some(done),
                        }
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    /// [바뀐 내용 보기]: 태스크가 남긴 커밋(없으면 작업 가지의 마지막 커밋)의 `git show --stat`(`change_stat_of`)
    fn toggle_change(&mut self, task: &ImplTaskRecord, cx: &mut Context<Self>) {
        if self.expanded_change.as_deref() == Some(task.id.as_str()) {
            self.expanded_change = None;
            self.change_stat = None;
            return cx.notify();
        }
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            self.error = Some("로컬 코드 폴더를 먼저 고르십시오".into());
            return cx.notify();
        };
        let result = task_result(split_stale(&task.note).1);
        let branch = task.branch.clone();
        let id = task.id.clone();
        self.expanded_change = Some(id.clone());
        self.change_stat = None;
        ui::run(cx, move || Ok(change_stat_of(&code_root, result.commit.as_deref(), &branch, result.base.as_deref())), move |this, res, _| {
            if this.expanded_change.as_deref() == Some(id.as_str()) {
                this.change_stat = Some(res.and_then(|r| r));
            }
        });
    }

    /// [이 태스크 변경 버리기]: 무엇이 없어지는지 먼저 보이고 확인을 받는다
    fn request_discard(&mut self, task: &ImplTaskRecord, cx: &mut Context<Self>) {
        if self.busy || self.pending_run.is_some() || self.pending_discard.is_some() {
            return;
        }
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            self.error = Some("로컬 코드 폴더를 먼저 고르십시오".into());
            return cx.notify();
        };
        if let Err(err) = self.folder_free(&code_root) {
            self.error = Some(err);
            return cx.notify();
        }
        let base = task_result(split_stale(&task.note).1).base;
        let (branch, task_id, task_key) = (task.branch.clone(), task.id.clone(), task.task_key.clone());
        let folder = code_root.clone();
        self.busy = true;
        self.error = None;
        ui::run(cx, move || code_runner::discard_plan(&code_root, &branch, base.as_deref()), move |this, res, _| {
            this.busy = false;
            match res {
                Ok(plan) => this.pending_discard = Some(PendingDiscard { task_id, task_key, folder, plan }),
                Err(err) => this.error = Some(err),
            }
        });
    }

    /// 확인 창에서 [변경 버리기]: 작업 가지를 지우고 태스크를 '할 일'로 되돌린다
    fn confirm_discard(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.pending_discard.take() else { return };
        // 확인한 폴더에서만 지운다(창을 띄운 사이에 코드 폴더를 바꿨으면 같은 이름의 다른 가지를 지우지 않게)
        let code_root = p.folder.clone();
        if !same_folder(self.code_folder.as_deref(), &code_root) {
            self.error = Some("확인한 뒤 로컬 코드 폴더가 바뀌었거나 없어져 버리지 않았습니다. 다시 누르십시오".into());
            return cx.notify();
        }
        if let Err(err) = self.folder_free(&code_root) {
            self.error = Some(err);
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let done = code_runner::discard_task_branch(&code_root, &p.plan)?;
                let saved = api.update_task(&slug, &p.task_id, &UpdateImplTask { status: Some("todo".into()), branch: Some(String::new()), note: Some(format!("변경을 버렸습니다: {done}")), ..Default::default() });
                Ok((p.task_key, done, saved.err()))
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((key, done, None)) => this.notice = Some(format!("{key}: {done} · 태스크를 '할 일'로 되돌렸습니다.")),
                    Ok((key, done, Some(err))) => this.error = Some(format!("{key}: {done} · 태스크 상태는 바꾸지 못했습니다({err}). [대기 복원]을 누르십시오.")),
                    Err(err) => this.error = Some(err),
                }
                this.expanded_change = None;
                this.change_stat = None;
                this.load(cx);
            },
        );
    }

    fn run_trace(&mut self, use_local_code: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let ver = self.to_ver.read(cx).value().trim().to_string();
        let local_code = self.code_folder.clone();
        self.busy = true;
        self.error = None;
        if use_local_code {
            let Some(code_root) = local_code.filter(|p| p.is_dir()) else {
                self.busy = false;
                self.error = Some("로컬 코드 폴더를 먼저 고르십시오".into());
                return cx.notify();
            };
            ui::run(
                cx,
                move || {
                    let version = if ver.is_empty() { "work".to_string() } else { ver };
                    let model_val = api.internal_model_json(&slug, &version)?;
                    let runs: Vec<TestRunSummary> = api
                        .list_test_runs(&slug)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|r| TestRunSummary { id: r.id, command: r.command, passed: r.passed, summary: r.summary, linked_refs: r.linked_refs, created_at: r.created_at })
                        .collect();
                    let latest_as_is = api.list_analysis(&slug).ok().and_then(|mut reps| if reps.is_empty() { None } else { Some(reps.remove(0).as_is) });
                    Ok(trace::analyze_code_trace_with_asis_for(&model_val, &code_root, &runs, latest_as_is.as_ref(), Some(&slug)))
                },
                |this, res, _| {
                    this.busy = false;
                    match res {
                        Ok(rep) => {
                            this.notice = Some(trace_notice(&rep));
                            this.trace_report = Some(rep);
                        }
                        Err(err) => this.error = Some(err),
                    }
                },
            );
            return;
        }
        ui::run(cx, move || api.run_trace(&slug, &RunTraceRequest { version: ver, repo_id: String::new() }), |this, res, _| {
            this.busy = false;
            match res {
                Ok(rep) => {
                    this.notice = Some(trace_notice(&rep));
                    this.trace_report = Some(rep);
                }
                // 서버에 개발 코드 저장소가 없으면(409) 단추를 끄고 단추 바로 아래에 이 화면의 단추 이름으로 안내한다
                Err(err) if no_code_repo_error(&err) => {
                    this.code_repos = Some(0);
                    this.notice = None;
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export_handover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rep) = self.trace_report.clone() else { return };
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let suggested = format!("{}-handover-trace.md", self.slug);
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(out_path))) = picked.await else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                match std::fs::write(&out_path, &rep.handover_markdown) {
                    Ok(()) => this.notice = Some(format!("시험 결과서 · 추적표를 저장했습니다: {}", out_path.display())),
                    Err(err) => this.error = Some(format!("저장 실패: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl DevelopView {
    /// 직접 입력과 목록 선택을 함께 지원한다. 기준을 비우면 설계 전체가 신규다.
    fn version_field(&self, target: bool, cx: &App) -> Div {
        let (id, label, input) = if target { ("dev-to", "대상 버전", &self.to_ver) } else { ("dev-from", "기준 버전", &self.from_ver) };
        let field_state = input.clone();
        let mut versions = self.design_versions.clone();
        if !target {
            versions.insert(0, String::new());
        }
        let button = Button::new(id).xsmall().ghost().icon(IconName::ChevronDown).tooltip(format!("{label} 선택")).accessibility_label(format!("{label} 선택"));
        let choose = button.dropdown_menu(move |menu, _, cx| {
            let current = field_state.read(cx).value();
            let mut menu = menu.scrollable(true);
            for version in &versions {
                let value = version.clone();
                let state = field_state.clone();
                let name = match version.as_str() {
                    "" => "전체 신규",
                    "work" => "작업본 (work)",
                    other => other,
                };
                menu = menu.item(PopupMenuItem::new(name.to_string()).checked(current.trim() == version).on_click(move |_, window, cx| {
                    state.update(cx, |s, cx| s.set_value(value.clone(), window, cx));
                }));
            }
            menu
        });
        div().w(px(188.)).child(field(label, Input::new(input).aria_label(label).suffix(choose), cx))
    }
}

impl Render for DevelopView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let mut page = ui::page("develop", menu_label("develop"), cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().child(msg.clone()));
        }
        // 이 코드 폴더에서 도는 파이프라인(이 화면이 띄웠든, 앞서 연 화면이 띄웠든)
        let running = self.code_folder.as_deref().and_then(running_in);
        // 같은 폴더(또는 그 안·바깥)에서 일하는 다른 에이전트(설계 작업 등)
        let folder_busy = self.code_folder.as_deref().and_then(agents::folder_busy);
        let warning = cx.theme().warning;
        // 확인 창(외부 모델로 보내기 · 변경 버리기)이 떠 있다
        let dialog_open = self.pending_run.is_some() || self.pending_discard.is_some();

        // 카드 1: 시맨틱 Diff → 구현 태스크
        let mut c1 = card("1. 설계 변경 사항", cx).child(
            h_flex()
                .gap_2()
                .items_end()
                .flex_wrap()
                .child(self.version_field(false, cx))
                .child(self.version_field(true, cx))
                .child(Button::new("diff-preview").small().label("차이 미리보기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.preview_diff(cx))))
                .child(Button::new("gen-tasks").small().primary().label("구현 태스크 만들기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate_tasks(cx)))),
        );
        if let Some(dp) = &self.diff_preview {
            c1 = c1.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(note(pair_label(&dp.diff.from_label, &dp.diff.to_label), cx))
                    .child(chip(format!("추가 {}", dp.diff.added), cx))
                    .child(chip(format!("수정 {}", dp.diff.modified), cx))
                    .child(chip(format!("삭제 {}", dp.diff.removed), cx))
                    .child(chip(format!("예상 태스크 {}건", dp.tasks.len()), cx)),
            );
            for e in dp.diff.entries.iter().take(12) {
                c1 = c1.child(div().text_xs().child(format!("· [{}] {} {} — {}", e.change, e.id, e.label, e.summary)));
            }
        }
        page = page.child(c1);

        // 카드 2: 코드 저장소 · AI 구현 파이프라인
        let mut c2 = card("2. 구현과 검증", cx);
        let code_label = self.code_folder.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "AI 구현과 검증을 시작하려면 코드 폴더를 연결하세요.".into());
        let cmd_now = self.verify_cmd.read(cx).value().trim().to_string();
        // 실행 중이거나 확인 창이 열렸으면 폴더를 바꾸지 않는다.
        c2 = c2.child(
            ui::row()
                .child(Button::new("pick-code").small().icon(IconName::FolderOpen).label("로컬 코드 폴더 고르기").disabled(dialog_open || running.is_some()).on_click(cx.listener(|this, _, window, cx| this.pick_code_folder(window, cx))))
                .child(div().flex_1().min_w_0().text_sm().text_color(muted).child(code_label)),
        );
        // 작업 가지로 나눌 수 있는지 미리 보인다
        if let Some(git) = &self.git {
            let mut git_row = h_flex().gap_2().items_center().flex_wrap();
            if !git.repo {
                git_row = git_row.child(chip("Git 저장소 아님", cx)).child(div().text_xs().text_color(danger).child("앱에서 AI 변경을 되돌릴 수 없습니다. 먼저 git init을 실행하거나 복사본을 사용하세요."));
            } else {
                git_row = git_row.child(chip(format!("Git 가지: {}", git.branch), cx));
                if git.dirty > 0 {
                    git_row = git_row.child(chip(format!("커밋하지 않은 변경 {}개", git.dirty), cx)).child(div().text_xs().text_color(danger).child(DIRTY_HINT));
                } else {
                    git_row = git_row.child(div().text_xs().text_color(muted).child("태스크마다 feedev/task-… 가지를 만듭니다."));
                }
            }
            c2 = c2.child(git_row);
        }
        c2 = c2.child(
            h_flex()
                .gap_2()
                .items_end()
                .flex_wrap()
                .child(div().w(px(320.)).child(field("검증 명령", Input::new(&self.verify_cmd).aria_label("검증 명령").disabled(dialog_open), cx)))
                .child(
                    Button::new("run-verify-only")
                        .small()
                        .ghost()
                        .icon(IconName::Play)
                        .label("검증 명령만 실행")
                        .tooltip("태스크와 연결하지 않고 현재 폴더에서 실행")
                        .disabled(self.busy || self.code_folder.is_none() || running.is_some() || folder_busy.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.run_verify_only(None, cx))),
                ),
        );
        if let Some(hint) = &self.verify_hint
            && self.verify_suggested.as_deref() == Some(cmd_now.as_str())
        {
            c2 = c2.child(note(format!("검증 명령 제안: {hint}"), cx));
        }
        if cmd_now.is_empty() && self.code_folder.is_some() {
            c2 = c2.child(div().text_xs().text_color(danger).child("검증 명령이 없으면 AI 구현 후 '리뷰 대기(검증 안 함)'로 남습니다."));
        } else {
            match &self.verify_tried {
                Some((tried, true)) if *tried == cmd_now => c2 = c2.child(note("이 폴더에서 검증 명령 실행을 확인했습니다.", cx)),
                Some((tried, false)) if *tried == cmd_now => c2 = c2.child(div().text_xs().text_color(danger).child("검증에 실패했습니다. AI가 명령 오류까지 수정하려 할 수 있으니 먼저 명령을 확인하세요.")),
                _ if self.code_folder.is_some() => c2 = c2.child(note("태스크에 시험 기록을 남기려면 해당 태스크의 [상세]에서 [검증만 실행]을 선택하세요.", cx)),
                _ => {}
            }
        }
        let picker = self.model_picker.read(cx);
        let no_agent = picker.scanned() && picker.selected_agent().is_none();
        let agent = if !picker.scanned() {
            "에이전트 확인 중…".into()
        } else if picker.is_overridden() {
            format!("{} (이 작업만 적용)", picker.summary())
        } else {
            picker.summary()
        };
        let mut settings = ui::row().flex_wrap().child(
            Button::new("dev-ai-settings")
                .small()
                .ghost()
                .icon(if self.ai_settings_open { IconName::ChevronDown } else { IconName::ChevronRight })
                .label("AI 설정")
                .toggled(self.ai_settings_open)
                .tooltip("에이전트, 모델, 재시도 설정")
                .disabled(dialog_open)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.ai_settings_open = !this.ai_settings_open;
                    cx.notify();
                })),
        );
        if !self.ai_settings_open || dialog_open {
            settings = settings.child(note(format!("{agent} · 자동 재시도 {}회", self.max_retries), cx));
        }
        if no_agent {
            settings = settings
                .child(note("지시문을 복사해 다른 도구에서 실행할 수 있습니다.", cx))
                .child(Button::new("dev-open-agents").xsmall().label(crate::app::LOCAL_AGENTS_LABEL).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("local-agents")))));
        }
        c2 = c2.child(settings);
        if self.ai_settings_open && !dialog_open {
            // 선택기 자체는 유지해 다시 펼쳤을 때 검색어와 모델 선택을 보존한다.
            let mut retry_row = ui::row().child(note("실패 시 자동 재시도", cx));
            for n in [0usize, 1, 2] {
                retry_row = retry_row.child(Button::new(("retry", n)).xsmall().label(format!("{n}회")).selected(self.max_retries == n).on_click(cx.listener(move |this, _, _, cx| {
                    this.max_retries = n;
                    cx.notify();
                })));
            }
            c2 = c2.child(self.model_picker.clone()).child(retry_row);
            if self.loaded && self.latest_analysis.is_none() {
                c2 = c2.child(note(format!("[{}]에서 코드를 분석하면 결과를 AI에 전달할 수 있습니다.", menu_label("analysis")), cx));
            }
        }
        // 외부로 전달할 분석 결과는 설정을 접어도 확인하고 끌 수 있다.
        if let Some(rep) = &self.latest_analysis {
            c2 = c2.child(
                ui::row()
                    .flex_wrap()
                    .child(Switch::new("dev-pass-analysis").label(PASS_ANALYSIS_LABEL).checked(self.pass_analysis).disabled(dialog_open).on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.pass_analysis = *v;
                        cx.notify();
                    })))
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} 분석 · AI 구현과 지시문 복사 시 위험·API·테이블·코드 위치를 .feedev/context/analysis.md에 저장합니다. 끄면 지난 요약을 삭제합니다.",
                        crate::analysis_page::local_time(&rep.created_at)
                    ))),
            );
        }
        if let Some(r) = &running {
            // 진행 띠('구현 중 · 경과 · 지금 하는 일 · [멈추기]')와 흐르는 출력
            c2 = c2.child(self.running_box(r, cx));
        } else if let Some(other) = &folder_busy {
            c2 = c2.child(div().text_sm().text_color(danger).child(agents::busy_message(other)));
        }

        if !self.loaded {
            c2 = c2.child(note("구현 태스크를 불러오는 중…", cx));
        } else if self.tasks.is_empty() {
            c2 = c2.child(note("위에서 설계 버전을 선택하고 구현 태스크를 만드세요.", cx));
        } else {
            let mut filter_row = h_flex().gap_1().flex_wrap().items_center().child(
                Button::new("tf-all").xsmall().label(format!("전체 {}", self.tasks.len())).selected(self.task_filter.is_none()).on_click(cx.listener(|this, _, _, cx| {
                    this.task_filter = None;
                    cx.notify();
                })),
            );
            for (fi, st) in ["todo", "running", "review", "done", "blocked"].into_iter().enumerate() {
                let cnt = self.tasks.iter().filter(|t| t.status == st).count();
                if cnt == 0 && self.task_filter != Some(st) {
                    continue;
                }
                filter_row = filter_row.child(Button::new(("tf", fi)).xsmall().label(format!("{} {cnt}", status_label(st))).selected(self.task_filter == Some(st)).on_click(cx.listener(move |this, _, _, cx| {
                    this.task_filter = if this.task_filter == Some(st) { None } else { Some(st) };
                    cx.notify();
                })));
            }
            c2 = c2.child(filter_row);
            let running_task = running.as_ref().map(|r| r.task_id.clone());
            let mut shown = 0usize;
            // 버전 쌍별로 묶는다. 같은 번호도 쌍이 다르면 다른 태스크이고, 선행은 같은 쌍 안에서만 본다
            for ((from, to), group) in group_by_pair(&self.tasks) {
                let visible: Vec<&ImplTaskRecord> = group.iter().copied().filter(|t| self.task_filter.is_none_or(|st| t.status == st)).collect();
                if visible.is_empty() || shown >= 40 {
                    continue;
                }
                c2 = c2.child(div().pt_2().text_xs().font_semibold().text_color(muted).child(format!("{} · {}건", pair_label(&from, &to), group.len())));
                for t in visible {
                    if shown >= 40 {
                        break;
                    }
                    let ix = shown;
                    shown += 1;
                    let task_clone = t.clone();
                    let task_copy = t.clone();
                    let unmet = unmet_deps(t, &group);
                    let is_running_here = running_task.as_deref() == Some(t.id.as_str());
                    let ctx_open = self.expanded_ctx.as_deref() == Some(t.id.as_str());
                    let details_open = self.task_details.as_deref() == Some(t.id.as_str());
                    let id_details = t.id.clone();
                    // 같은 폴더에서 다른 실행이 돌거나 이 태스크가 진행 중이면 맡기지 않는다
                    let cannot_run = self.busy || dialog_open || running.is_some() || folder_busy.is_some() || t.status == "running" || self.code_folder.is_none() || self.agent.is_none();
                    let folder_taken = running.is_some() || folder_busy.is_some();
                    let mut row = v_flex()
                        .gap_1()
                        .py_2()
                        .border_t_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(div().text_xs().text_color(muted).child(format!("{} · {}", t.task_key, layer_label(&t.layer))))
                                .child(chip(status_label(&t.status).to_string(), cx))
                                .child(div().flex_1().min_w_0().text_sm().font_semibold().child(t.title.clone()))
                                .child(
                                    Button::new(("run-task", ix))
                                        .xsmall()
                                        .icon(IconName::Play)
                                        .label(if is_running_here { "실행 중" } else { "AI 구현+검증" })
                                        .disabled(cannot_run)
                                        .on_click(cx.listener(move |this, _, _, cx| this.request_task_ai(task_clone.clone(), cx))),
                                )
                                .child(Button::new(("copy-task", ix)).small().ghost().icon(IconName::Copy).accessibility_label("지시문 복사").tooltip("지시문 복사").disabled(self.busy || folder_taken).on_click(cx.listener(move |this, _, _, cx| this.copy_task_prompt(task_copy.clone(), cx))))
                                .child(
                                    Button::new(("task-details", ix))
                                        .small()
                                        .ghost()
                                        .icon(if details_open { IconName::ChevronDown } else { IconName::ChevronRight })
                                        .label("상세")
                                        .toggled(details_open)
                                        .accessibility_label(format!("{} 상세", t.task_key))
                                        .tooltip("설계 번호, 검증, 맥락과 상태 변경")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.task_details = (!details_open).then(|| id_details.clone());
                                            cx.notify();
                                        })),
                                ),
                        );
                    if !unmet.is_empty() {
                        row = row.child(div().text_xs().text_color(warning).child(format!("선행 대기 · {}", unmet.join(", "))));
                    }
                    if details_open {
                        let task_verify = t.clone();
                        let id_done = t.id.clone();
                        let id_reset = t.id.clone();
                        let id_ctx = t.id.clone();
                        let deps = if !t.depends_on.is_empty() && unmet.is_empty() { format!(" · 선행 완료({})", t.depends_on.join(", ")) } else { String::new() };
                        row = row
                            .children((!t.description.is_empty()).then(|| div().text_sm().child(t.description.clone())))
                            .child(div().text_xs().text_color(muted).child(format!("설계 번호: {}{deps}", t.refs.join(", "))))
                            .child(
                                ui::row()
                                    .flex_wrap()
                                    .children((t.status != "running" && self.code_folder.is_some()).then(|| {
                                        Button::new(("verify-task", ix)).xsmall().label("검증만 실행").disabled(self.busy || folder_taken).on_click(cx.listener(move |this, _, _, cx| this.run_verify_only(Some(task_verify.clone()), cx)))
                                    }))
                                    .child(Button::new(("ctx-task", ix)).xsmall().ghost().label(if ctx_open { "맥락 접기" } else { "맥락 보기" }).on_click(cx.listener(move |this, _, _, cx| {
                                        this.expanded_ctx = if ctx_open { None } else { Some(id_ctx.clone()) };
                                        cx.notify();
                                    })))
                                    // 도는 동안 누른 '완료'는 끝난 파이프라인이 결과로 덮어쓰므로 [완료 표시]를 두지 않는다
                                    .children(can_mark_done(&t.status, is_running_here).then(|| {
                                        Button::new(("done-task", ix)).xsmall().ghost().icon(IconName::Check).label("완료 표시").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.set_task_status(id_done.clone(), "done", cx)))
                                    }))
                                    .children((t.status != "todo" && !is_running_here).then(|| Button::new(("reset-task", ix)).xsmall().ghost().label("대기 복원").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.set_task_status(id_reset.clone(), "todo", cx))))),
                            );
                    }
                    // 서버가 붙인 '[갱신 필요]'는 따로 강조한다(다시 만든 설계와 내용이 달라졌다)
                    let (stale, run_note) = split_stale(&t.note);
                    if let Some(stale) = stale {
                        row = row.child(div().text_xs().font_semibold().text_color(warning).child(stale.to_string()));
                    }
                    if !run_note.is_empty() || !t.branch.is_empty() {
                        let branch = if t.branch.is_empty() { "(없음)".to_string() } else { t.branch.clone() };
                        let failed = run_note.contains("가지 격리 실패");
                        let tail = if run_note.is_empty() { String::new() } else { format!(" · {run_note}") };
                        row = row.child(div().text_xs().text_color(if failed { danger } else { muted }).child(format!("가지: {branch}{tail}")));
                    }
                    // 구현 결과: 바뀐 파일 수와 커밋, [바뀐 내용 보기]·[이 태스크 변경 버리기]
                    let result = task_result(run_note);
                    let has_task_branch = t.branch.starts_with(code_runner::TASK_BRANCH_PREFIX);
                    if (t.status == "review" || t.status == "blocked") && has_task_branch && !is_running_here && self.code_folder.is_some() {
                        let change_open = self.expanded_change.as_deref() == Some(t.id.as_str());
                        let (task_show, task_discard) = (t.clone(), t.clone());
                        let mut result_row = h_flex().gap_2().items_center().flex_wrap();
                        if let Some(n) = result.changed {
                            result_row = result_row.child(chip(format!("바뀐 파일 {n}개"), cx));
                        }
                        if let Some(c) = &result.commit {
                            result_row = result_row.child(chip(format!("커밋 {c}"), cx));
                        }
                        result_row = result_row
                            .child(Button::new(("show-change", ix)).xsmall().ghost().label(if change_open { "바뀐 내용 접기" } else { "바뀐 내용 보기" }).on_click(cx.listener(move |this, _, _, cx| this.toggle_change(&task_show, cx))))
                            .child(Button::new(("discard-task", ix)).xsmall().ghost().label("이 태스크 변경 버리기").disabled(self.busy || folder_taken || dialog_open).on_click(cx.listener(move |this, _, _, cx| this.request_discard(&task_discard, cx))));
                        row = row.child(result_row);
                        if change_open {
                            let body: Div = match &self.change_stat {
                                None => note("바뀐 내용을 읽는 중…", cx),
                                Some(Err(err)) => div().text_xs().text_color(danger).child(err.clone()),
                                Some(Ok(text)) => {
                                    let total = text.lines().count();
                                    let mut lines: Vec<String> = text.lines().take(60).map(str::to_string).collect();
                                    if total > 60 {
                                        lines.push(format!("… (+{}줄)", total - 60));
                                    }
                                    v_flex().children(lines.into_iter().map(|l| div().text_xs().child(if l.is_empty() { " ".to_string() } else { l })))
                                }
                            };
                            row = row.child(div().id(("change-stat", ix)).max_h(px(240.)).overflow_y_scroll().p_2().rounded(px(4.)).border_1().border_color(border).child(body));
                        }
                    }
                    if t.status == "running" && !is_running_here {
                        row = row.child(div().text_xs().text_color(danger).child("이 컴퓨터에서 실행 중인 작업이 없습니다. 다른 컴퓨터에서도 종료됐다면 [상세]에서 [대기 복원]을 선택하세요."));
                    }
                    if details_open && ctx_open {
                        let text = serde_json::to_string_pretty(&t.context_slice).unwrap_or_default();
                        let total = text.lines().count();
                        let mut lines: Vec<String> = text.lines().take(80).map(str::to_string).collect();
                        if total > 80 {
                            lines.push(format!("… (+{}줄)", total - 80));
                        }
                        let extra = if self.pass_analysis && self.latest_analysis.is_some() { " 분석 결과는 .feedev/context/analysis.md로 함께 넘어갑니다." } else { "" };
                        row = row
                            .child(div().text_xs().text_color(muted).child(format!("AI에게 넘어가는 맥락 조각({}자): [AI 구현+검증]·[지시문 복사] 때 .feedev/task-context.json에 씁니다.{extra}", text.chars().count())))
                            .child(div().id(("ctx-preview", ix)).max_h(px(240.)).overflow_y_scroll().p_2().rounded(px(4.)).border_1().border_color(border).children(lines.into_iter().map(|l| div().text_xs().child(if l.is_empty() { " ".to_string() } else { l }))));
                    }
                    c2 = c2.child(row);
                }
            }
            if self.tasks.len() > 40 {
                c2 = c2.child(note(format!("태스크가 많아 앞의 40건만 보입니다. 위의 상태 단추로 좁혀 보십시오(전체 {}건).", self.tasks.len()), cx));
            }
        }
        // 끝난 실행의 로그(도는 동안에는 위의 진행 띠 아래에 흐른다)
        if !self.pipeline_log.is_empty() && running.is_none() {
            let all_lines: Vec<&str> = self.pipeline_log.lines().collect();
            let start = all_lines.len().saturating_sub(80);
            let tail: Vec<String> = all_lines[start..].iter().map(|s| (*s).to_string()).collect();
            c2 = c2.child(div().id("code-log").max_h(px(220.)).overflow_y_scroll().track_scroll(&self.log_scroll).p_2().rounded(px(4.)).border_1().border_color(border).children(tail.into_iter().map(|l| div().text_xs().child(l))));
        }
        page = page.child(c2);

        // 카드 3: 양방향 추적성 · 어긋남 · 시험 결과서
        let no_code_repo = self.code_repos == Some(0);
        let mut c3 = card("3. 설계·코드·시험 추적", cx).child(
            ui::row()
                .flex_wrap()
                .child(Button::new("trace-local").small().label("로컬 코드 추적·어긋남 검사").disabled(self.busy || self.code_folder.is_none()).on_click(cx.listener(|this, _, _, cx| this.run_trace(true, cx))))
                .child(Button::new("trace-server").small().label("서버 코드 저장소 추적").disabled(self.busy || no_code_repo).on_click(cx.listener(|this, _, _, cx| this.run_trace(false, cx))))
                .children(self.trace_report.is_some().then(|| Button::new("export-handover").small().ghost().label("시험 결과서·추적표 저장(.md)").on_click(cx.listener(|this, _, window, cx| this.export_handover(window, cx))))),
        );
        match (self.code_folder.is_none(), no_code_repo) {
            (true, true) => c3 = c3.child(note(format!("위에서 로컬 코드 폴더를 고르거나 [{}]에서 개발 코드를 연결하세요.", menu_label("repos")), cx)),
            (true, false) => c3 = c3.child(note("로컬에서 추적하려면 위에서 로컬 코드 폴더를 고르세요.", cx)),
            (false, true) => c3 = c3.child(note(no_code_repo_hint(), cx)),
            _ => {}
        }
        if let Some(rep) = &self.trace_report {
            let mut summary_chips = h_flex()
                .gap_2()
                .flex_wrap()
                .child(chip(format!("요구사항 {}건", rep.requirements_total), cx))
                .child(chip(format!("구현 {}건", rep.implemented_count), cx))
                .child(chip(format!("시험으로 확인 {}건 ({}%)", rep.verified_count, rep.coverage_pct), cx))
                .child(chip(format!("어긋남 {}건", rep.drifts.len()), cx));
            if let Some(p) = &rep.as_is_parity {
                summary_chips = summary_chips.child(chip(parity_label(p.parity_pct), cx));
            }
            // 이름 대조 이관률 옆에 동작 비교 통과율을 따로 둔다(아래 4. 동작 비교)
            if let Some(Ok(s)) = &self.equivalence
                && equivalence_checked(s) > 0
                && let Some(rate) = equivalence_pass_label(s)
            {
                summary_chips = summary_chips.child(chip(rate, cx));
            }
            c3 = c3.child(summary_chips).child(note("'시험으로 확인'은 요구사항에 이어진 코드·시험 파일과 통과한 시험 기록으로 셉니다. 기존 시스템과의 응답 일치율은 동작 비교에서 확인하세요.", cx));
            if let Some(p) = &rep.as_is_parity {
                let mut parity_box = v_flex()
                    .gap_1()
                    .p_3()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .child(div().text_xs().font_semibold().child(format!("기존 코드(AS-IS) → 새 코드 {}", parity_label(p.parity_pct))))
                    .child(div().text_xs().text_color(muted).child(parity_basis(p)))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(chip(format!("AS-IS API 설계 {}/{}", p.endpoints_in_design, p.endpoints_total), cx))
                            .child(chip(format!("AS-IS API 새 코드 {}/{}", p.endpoints_in_new_code, p.endpoints_total), cx))
                            .child(chip(format!("AS-IS 테이블 설계 {}/{}", p.entities_in_design, p.entities_total), cx))
                            .child(chip(format!("AS-IS 테이블 새 코드 {}/{}", p.entities_in_new_code, p.entities_total), cx)),
                    );
                if !p.missing_endpoints_in_design.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(danger).child(format!("설계에 빠진 AS-IS API ({}건): {}", p.missing_endpoints_in_design.len(), p.missing_endpoints_in_design.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                if !p.missing_endpoints_in_new_code.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(muted).child(format!("새 코드에 아직 없는 AS-IS API ({}건): {}", p.missing_endpoints_in_new_code.len(), p.missing_endpoints_in_new_code.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                if !p.missing_entities_in_design.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(danger).child(format!("설계에 빠진 AS-IS 테이블 ({}건): {}", p.missing_entities_in_design.len(), p.missing_entities_in_design.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                if !p.missing_entities_in_new_code.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(muted).child(format!("새 코드에 아직 없는 AS-IS 테이블 ({}건): {}", p.missing_entities_in_new_code.len(), p.missing_entities_in_new_code.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                c3 = c3.child(parity_box);
            }
            for r in rep.rows.iter().take(20) {
                c3 = c3.child(div().text_xs().child(format!("· [{}] {} {} — 코드 {}개 · 시험 {}개", trace_status_label(&r.status), r.requirement_id, r.requirement_text, r.code_files.len(), r.test_files.len())));
            }
            if !rep.drifts.is_empty() {
                c3 = c3.child(div().pt_2().text_xs().font_semibold().text_color(danger).child(format!("설계와 코드가 어긋난 곳(Drift) {}건", rep.drifts.len())));
                for d in rep.drifts.iter().take(20) {
                    // 기존 시스템에 있던 API(설계 누락)는 지울 대상이 아니므로 위험색 대신 주의색으로 보인다
                    let color = if d.kind == "design_gap" { warning } else { danger };
                    c3 = c3.child(div().text_xs().text_color(color).child(format!("· [{}] {} ({}) — {}", d.severity, d.target, drift_kind_label(&d.kind), d.detail)));
                }
            }
            if !rep.reverse_sync_prompt.is_empty() {
                let p = rep.reverse_sync_prompt.clone();
                c3 = c3.child(ui::row().child(Button::new("copy-reverse-sync").xsmall().label("설계에 없는 API를 설계로 옮기는 지시문 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(p.clone()));
                    this.notice = Some(format!("설계에 없는 API를 설계로 옮기는 지시문을 복사했습니다. [{}]에서 실행해 설계 원본에 반영하십시오.", menu_label("work")));
                    cx.notify();
                }))));
            }
        }
        if !self.test_runs.is_empty() {
            c3 = c3.child(div().pt_2().text_xs().font_semibold().child(format!("최근 자동화 시험 기록 {}건", self.test_runs.len())));
            for (ix, tr) in self.test_runs.iter().take(8).enumerate() {
                let is_open = self.expanded_run.as_deref() == Some(tr.id.as_str());
                let tid = tr.id.clone();
                let mut item = v_flex().gap_1().child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().text_xs().text_color(muted).child(format!("· [{}] {} — {} ({})", if tr.passed { "통과" } else { "실패" }, tr.command, tr.summary, crate::analysis_page::local_time(&tr.created_at))))
                        .children((!tr.output_tail.is_empty()).then(|| {
                            Button::new(("run-tail", ix)).xsmall().ghost().label(if is_open { "로그 접기" } else { "로그 보기" }).on_click(cx.listener(move |this, _, _, cx| {
                                this.expanded_run = if is_open { None } else { Some(tid.clone()) };
                                cx.notify();
                            }))
                        })),
                );
                if is_open {
                    item = item.child(div().p_2().rounded(px(4.)).border_1().border_color(border).children(tr.output_tail.lines().take(40).map(|l| div().text_xs().child(l.to_string()))));
                }
                c3 = c3.child(item);
            }
        }
        let overlay = self.pending_run.as_ref().map(|p| self.run_overlay(p, cx)).or_else(|| self.pending_discard.as_ref().map(|p| self.discard_overlay(p, cx)));
        let c4 = self.equivalence_card(cx);
        div().size_full().relative().child(page.child(c3).child(c4)).children(overlay)
    }
}

impl DevelopView {
    /// 도는 구현의 진행 띠('구현·검증 중 · 경과 · 지금 하는 일 · [멈추기]')와 나오는 대로 흐르는 출력
    fn running_box(&self, r: &RunningPipeline, cx: &mut Context<Self>) -> Div {
        let stopping = r.live.stop_requested();
        let lines = r.live.tail(LIVE_SHOWN);
        let edge = if stopping { cx.theme().danger } else { cx.theme().warning };
        let border = cx.theme().border;
        let head = h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(chip(if stopping { "멈추는 중" } else { "구현 중" }, cx))
            .child(div().flex_1().min_w_0().text_sm().font_semibold().child(running_band(&r.task_key, r.started.elapsed().as_secs() / 60, &r.live.stage(), stopping)))
            .child(Button::new("dev-stop-run").small().danger().label(if stopping { "멈추는 중…" } else { "멈추기" }).disabled(stopping).on_click(cx.listener(|this, _, _, cx| this.stop_pipeline(cx))));
        let body = if lines.is_empty() {
            note("에이전트의 첫 출력을 기다리는 중…", cx)
        } else {
            div().child(
                div()
                    .id("dev-live-log")
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .track_scroll(&self.live_scroll)
                    .p_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .children(lines.into_iter().map(|l| div().text_xs().child(if l.is_empty() { " ".to_string() } else { l }))),
            )
        };
        v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(edge).child(head).child(note(STOP_HINT, cx)).child(note(RUN_REPO_HINT, cx)).child(body)
    }

    /// 4. 동작 비교: '같음 n · 다름 m · 오류 k / 전체 API t · 최근 {시각}', 다른 API 목록, 다음 할 일, [설계 검토 열기]
    fn equivalence_card(&self, cx: &mut Context<Self>) -> Div {
        let (danger, warning) = (cx.theme().danger, cx.theme().warning);
        let mut c4 = card(EQUIVALENCE_TITLE, cx);
        match &self.equivalence {
            None => c4 = c4.child(note("동작 비교 결과를 확인하는 중…", cx)),
            Some(Err(err)) => c4 = c4.child(note(equivalence_error_text(err), cx)),
            Some(Ok(s)) => {
                if equivalence_checked(s) > 0 {
                    let version = if s.version.is_empty() || s.version == "work" { "작업본".to_string() } else { s.version.clone() };
                    let mut chips = h_flex().gap_2().flex_wrap().child(chip(equivalence_counts(s), cx)).child(chip(format!("기준 버전 {version}"), cx));
                    if let Some(rate) = equivalence_pass_label(s) {
                        chips = chips.child(chip(rate, cx));
                    }
                    c4 = c4.child(chips).child(note(EQUIVALENCE_BASIS, cx));
                    for (verdict, title, color) in [
                        ("different", "기존 시스템과 다른 API", danger),
                        ("error", "견주지 못한 API(오류)", warning),
                        ("unconfirmed", "성공 경로 미확인 API(같은 리다이렉트·오류라 통과율에 넣지 않음)", warning),
                    ] {
                        let lines = equivalence_lines(s, verdict);
                        if lines.is_empty() {
                            continue;
                        }
                        c4 = c4.child(div().pt_1().text_xs().font_semibold().text_color(color).child(format!("{title} {}건", lines.len())));
                        let more = lines.len().saturating_sub(20);
                        for line in lines.into_iter().take(20) {
                            c4 = c4.child(div().text_xs().child(format!("· {line}")));
                        }
                        if more > 0 {
                            c4 = c4.child(note(format!("… 외 {more}건"), cx));
                        }
                    }
                }
                c4 = c4.child(note(equivalence_next_step(s, self.api.is_local()), cx));
            }
        }
        // 단추는 [설계 검토]를 열기만 한다. 비교 칸까지 가는 길을 옆에 둔다(다음 할 일이 이미 알렸으면 두지 않는다)
        let path = compare_path_note(match &self.equivalence {
            Some(Ok(s)) => Some(s),
            _ => None,
        });
        c4.child(
            ui::row()
                .flex_wrap()
                .child(Button::new("dev-open-compare").small().label(format!("{} 열기", menu_label("review"))).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("review")))))
                .children(path.map(|p| note(p, cx))),
        )
    }

    /// 외부 모델로 보내기 전 확인 창. [설계 작업]의 확인 창과 같은 말을 쓴다
    fn run_overlay(&self, p: &PendingRun, cx: &mut Context<Self>) -> Div {
        let line = |label: &str, value: String, cx: &App| h_flex().gap_2().items_start().child(div().w(px(84.)).flex_shrink_0().text_xs().text_color(cx.theme().muted_foreground).child(label.to_string())).child(div().flex_1().min_w_0().text_xs().child(value));
        let panel = v_flex()
            .gap_2()
            .p_4()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(if p.scan.blocked { cx.theme().danger } else { cx.theme().warning })
            .bg(cx.theme().background)
            .shadow_lg()
            .child(div().font_semibold().child("외부 모델로 보내기 전에 확인하십시오"))
            .child(note(format!("에이전트가 지시문과 코드 폴더의 파일 내용을 아래 모델 서비스로 보냅니다. 맡길 태스크: {} {}", p.task.task_key, p.task.title), cx))
            .child(line("에이전트", p.outgoing.agent.clone(), cx))
            .child(line("모델 · 공급자", format!("{} · {}", p.outgoing.model, p.outgoing.provider), cx))
            .child(line("권한", p.outgoing.permissions.clone(), cx))
            .child(line("코드 폴더", p.inputs.folder.display().to_string(), cx))
            .child(line("보낼 맥락", p.context.join(" · "), cx))
            .children(p.scan.blocked.then(|| div().text_xs().text_color(cx.theme().danger).child(format!("{}. {}", scan_line(&p.scan), scan_blocked_message()))))
            .child(div().text_xs().text_color(cx.theme().warning).child("민감정보 검사는 넘길 맥락 파일만 봅니다. 코드 폴더에 원래 있던 파일은 검사하지 않으니, 비밀 값·실제 개인정보가 코드 폴더에 없는지 확인한 뒤 보내십시오."))
            .child(Switch::new("dev-remember-outgoing").label("이 세션 동안 다시 묻지 않기(앱을 다시 열면 다시 묻습니다)").checked(self.remember_outgoing).on_change(cx.listener(|this, v: &bool, _, cx| {
                this.remember_outgoing = *v;
                cx.notify();
            })))
            .child(
                ui::row()
                    .child(Button::new("dev-outgoing-ok").small().primary().label("보내고 실행").disabled(self.busy || p.scan.blocked).on_click(cx.listener(|this, _, _, cx| this.confirm_task_ai(cx))))
                    .child(Button::new("dev-outgoing-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                        this.pending_run = None;
                        cx.notify();
                    }))),
            );
        div().absolute().left(px(24.)).right(px(24.)).bottom(px(24.)).child(panel)
    }

    /// [이 태스크 변경 버리기] 확인 창: 지울 가지, 함께 없어지는 커밋, 그대로 남는 가지
    fn discard_overlay(&self, p: &PendingDiscard, cx: &mut Context<Self>) -> Div {
        let danger = cx.theme().danger;
        let plan = &p.plan;
        let mut panel = v_flex()
            .gap_2()
            .p_4()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(danger)
            .bg(cx.theme().background)
            .shadow_lg()
            .child(div().font_semibold().text_color(danger).child(format!("{}의 변경을 버립니다. 되돌릴 수 없습니다", p.task_key)))
            .child(div().text_sm().child(format!("작업 가지({})를 지웁니다.", plan.branch)))
            .child(note(format!("코드 폴더: {}", p.folder.display()), cx));
        match &plan.switch_to {
            Some(base) => panel = panel.child(div().text_sm().child(format!("지금 이 가지에 있으므로 먼저 실행 전 가지({base})로 옮깁니다."))),
            None => panel = panel.child(note(format!("지금 가지({})는 그대로 둡니다.", plan.current), cx)),
        }
        if plan.lost_commits.is_empty() {
            panel = panel.child(note("이 가지에만 있는 커밋은 없습니다(다른 가지에도 들어 있음).", cx));
        } else {
            let shown: Vec<String> = plan.lost_commits.iter().take(5).cloned().collect();
            let more = if plan.lost_commits.len() > 5 { format!(" 외 {}개", plan.lost_commits.len() - 5) } else { String::new() };
            panel = panel.child(div().text_sm().text_color(danger).child(format!("함께 없어지는 커밋 {}개: {}{more}", plan.lost_commits.len(), shown.join(" / "))));
        }
        // 그 커밋이 바꾼 파일: 버리면 이 파일들의 그 변경이 모든 가지에서 없어진다. 코드 폴더 밖의 파일은 따로 경고한다
        let (files, outside) = discard_file_lines(plan);
        if !files.is_empty() {
            panel = panel.child(div().text_xs().font_semibold().child(format!("함께 없어지는 파일 변경 {}개", plan.lost_files.len()))).child(
                div().id("discard-files").max_h(px(140.)).overflow_y_scroll().px_3().py_1().rounded(px(4.)).border_1().border_color(cx.theme().border).children(files.into_iter().map(|f| div().text_xs().child(f))),
            );
        }
        if let Some(w) = outside {
            panel = panel.child(div().text_sm().font_semibold().text_color(danger).child(w));
        }
        if !plan.kept_in.is_empty() {
            panel = panel.child(note(format!("이 변경은 다른 가지({})에도 들어 있어 그 가지에는 그대로 남습니다.", plan.kept_in.join(", ")), cx));
        }
        panel = panel.child(note("태스크는 '할 일'로 되돌립니다. 서버 코드 저장소에 올린 커밋은 지우지 않습니다.", cx)).child(
            ui::row()
                .child(Button::new("dev-discard-ok").small().danger().label("변경 버리기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.confirm_discard(cx))))
                .child(Button::new("dev-discard-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                    this.pending_discard = None;
                    cx.notify();
                }))),
        );
        div().absolute().left(px(24.)).right(px(24.)).bottom(px(24.)).child(panel)
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};

    use feedev_core::{ImplTaskRecord, design::trace::AsIsParityReport};
    use serde_json::json;

    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{
        EQUIVALENCE_BASIS, Heartbeat, LEAVE_ANSWERS, LEAVE_DETAIL, LIVE_LINES, Live, NO_TASK_COMMIT, RunInputs, RunningGuard, STOP_HINT, TaskResult, can_mark_done, change_stat_of, compare_path, compare_path_note, drift_kind_label,
        equivalence_counts, equivalence_error_text, equivalence_lines, equivalence_next_step, running_for_task,
        equivalence_pass_label, error_note, failed_run_update, finish_body_of, git_state, group_by_pair, latest_load, layer_label, leave_message, no_code_repo_error, no_code_repo_hint, not_included_message,
        pair_label, parity_basis, parity_label, pipeline_note, run_context_lines, running_band, running_in, same_folder, scan_blocked_message, scan_line, skipped_notice, split_stale, status_label,
        TaskJob, run_task_job, still_as_confirmed, stopped_notice, task_result, trace_status_label, unmet_deps, verify_suggestion,
    };
    use super::{LEAVE_PENDING, LEAVE_WAIT, follow_end_notice, leave_deadline};
    use super::{RUN_REPO_HINT, changed_log, discard_file_lines, equivalence_unconfirmed, finished_notice, run_end_banners};
    use super::DIRTY_HINT;
    use super::code_outgoing;
    use crate::code_runner::{PipelineOutcome, Progress, STOPPED_LABEL};
    use crate::local_settings::CodeToolPolicy;
    use feedev_core::{EquivalenceItem, EquivalenceSummary};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-develop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn task(key: &str, from: &str, to: &str, status: &str, deps: &[&str]) -> ImplTaskRecord {
        ImplTaskRecord {
            id: format!("{from}-{to}-{key}"),
            task_key: key.into(),
            from_version: from.into(),
            to_version: to.into(),
            layer: "backend".into(),
            title: "t".into(),
            description: String::new(),
            depends_on: deps.iter().map(|d| d.to_string()).collect(),
            refs: vec![],
            context_slice: json!({}),
            status: status.into(),
            branch: String::new(),
            pr_url: String::new(),
            note: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn verify_command_follows_the_build_file_and_says_why() {
        let dir = temp_dir("verify");
        // 빌드 파일이 없으면 제안하지 않는다(정해 둔 'npm test' 같은 기본값은 없다)
        assert!(verify_suggestion(Some(&dir), None).is_none() && verify_suggestion(None, None).is_none());
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        assert_eq!(verify_suggestion(Some(&dir), None).unwrap(), ("npm test".to_string(), "코드 폴더에 package.json이(가) 있어 npm test".to_string()));
        std::fs::write(dir.join("build.gradle"), "").unwrap();
        std::fs::write(dir.join("gradlew"), "").unwrap();
        assert_eq!(verify_suggestion(Some(&dir), None).unwrap().0, "./gradlew test");
        std::fs::write(dir.join("pom.xml"), "<project/>").unwrap();
        let (cmd, why) = verify_suggestion(Some(&dir), None).unwrap();
        assert_eq!((cmd.as_str(), why.as_str()), ("mvn -q test", "코드 폴더에 pom.xml이(가) 있어 mvn -q test"));
        // 코드 폴더에 빌드 파일이 없으면 분석한 기존 코드를 본다
        let empty = temp_dir("verify-empty");
        let (cmd, why) = verify_suggestion(Some(&empty), Some(&dir)).unwrap();
        assert_eq!(cmd, "mvn -q test");
        assert!(why.starts_with("분석한 기존 코드에 pom.xml이(가) 있어") && why.contains("다른 스택이면 고치십시오"), "{why}");
        // 같은 규칙 하나(code_runner)를 쓴다
        assert_eq!(crate::code_runner::suggest_verify_command(&dir), Some(cmd.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn one_pipeline_per_code_folder() {
        let dir = temp_dir("running");
        assert!(running_in(&dir).is_none());
        let guard = RunningGuard::claim(&dir, "TASK-001", "a").unwrap();
        let running = running_in(&dir).unwrap();
        assert_eq!(running.task_key, "TASK-001");
        let again = RunningGuard::claim(&dir, "TASK-002", "b");
        assert!(again.is_err(), "같은 폴더에는 두 번째 작업을 띄우지 않는다");
        let other = temp_dir("running-other");
        let other_guard = RunningGuard::claim(&other, "TASK-003", "c").unwrap();
        drop(guard);
        assert!(running_in(&dir).is_none(), "끝나면 놓는다");
        assert!(running_in(&other).is_some());
        drop(other_guard);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn a_running_task_cannot_be_marked_done_while_the_pipeline_would_overwrite_it() {
        // 이 컴퓨터에서 도는 태스크를 따라 그리는 화면에는 [완료 표시]를 두지 않는다(끝난 파이프라인이 결과로 덮어쓴다)
        assert!(!can_mark_done("running", true) && !can_mark_done("review", true) && !can_mark_done("todo", true));
        // 다른 곳에서 멈춘 '진행 중'도 [대기 복원]으로 되돌린 뒤 정한다
        assert!(!can_mark_done("running", false));
        assert!(can_mark_done("todo", false) && can_mark_done("review", false) && can_mark_done("blocked", false));
        // 상태를 바꾸기 전에 그 태스크가 이 앱에서 도는지 본다(코드 폴더를 바꿔 따라 그리지 않는 화면에서 눌러도)
        let dir = temp_dir("running-task");
        assert!(running_for_task("t-done-guard").is_none());
        let guard = RunningGuard::claim(&dir, "T-BE-9", "t-done-guard").unwrap();
        assert_eq!(running_for_task("t-done-guard").map(|r| r.task_key).as_deref(), Some("T-BE-9"));
        assert!(running_for_task("t-done-guard-other").is_none());
        let told = super::running_status_message("T-BE-9");
        assert!(told.starts_with("T-BE-9 구현·검증이 돌고 있어 태스크 상태를 바꾸지 않았습니다") && told.contains("[멈추기]"), "{told}");
        drop(guard);
        assert!(running_for_task("t-done-guard").is_none(), "끝나면 다시 바꿀 수 있다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_change_view_does_not_show_the_base_commit_as_the_tasks_change() {
        let dir = temp_dir("change-view");
        let sh = |cmd: &str| assert!(std::process::Command::new("/bin/sh").args(["-c", cmd]).current_dir(&dir).status().unwrap().success(), "{cmd}");
        sh("git init -q -b main && git config user.name 시험 && git config user.email t@example.com && echo base > README.md && git add -A && git commit -q -m '남의 커밋'");
        // 커밋하지 못한 실행: 작업 가지는 만들었지만 그 가지에 이 태스크의 커밋이 없다(가지 끝은 기준 가지의 커밋)
        sh("git checkout -q -b feedev/task-t-1");
        assert_eq!(change_stat_of(&dir, None, "feedev/task-t-1", Some("main")).unwrap(), NO_TASK_COMMIT);
        // 사람이 뒤에 그 가지에 커밋했으면 그 커밋을 보인다
        sh("echo x > a.txt && git add -A && git commit -q -m 'feedev: T-1 손으로 커밋'");
        let shown = change_stat_of(&dir, None, "feedev/task-t-1", Some("main")).unwrap();
        assert!(shown.contains("feedev: T-1 손으로 커밋") && shown.contains("a.txt"), "{shown}");
        // 메모에 커밋이 있으면 그 커밋을, 기준 가지를 모르면(예전 메모) 가지 끝을 보인다
        let base = String::from_utf8(std::process::Command::new("git").args(["rev-parse", "--short", "main"]).current_dir(&dir).output().unwrap().stdout).unwrap();
        assert!(change_stat_of(&dir, Some(base.trim()), "feedev/task-t-1", Some("main")).unwrap().contains("남의 커밋"));
        assert!(change_stat_of(&dir, None, "feedev/task-t-1", None).unwrap().contains("feedev: T-1 손으로 커밋"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tasks_are_grouped_by_version_pair_and_deps_stay_inside_the_pair() {
        let tasks = vec![task("TASK-001", "v0.1", "v0.2", "done", &[]), task("TASK-002", "v0.1", "v0.2", "todo", &["TASK-001"]), task("TASK-001", "v0.2", "work", "todo", &[]), task("TASK-002", "v0.2", "work", "todo", &["TASK-001"])];
        let groups = group_by_pair(&tasks);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, ("v0.1".to_string(), "v0.2".to_string()));
        assert_eq!(groups[0].1.len(), 2);
        // 앞 쌍의 TASK-001은 끝났지만 뒤 쌍의 TASK-001은 아니다
        assert!(unmet_deps(groups[0].1[1], &groups[0].1).is_empty());
        assert_eq!(unmet_deps(groups[1].1[1], &groups[1].1), vec!["TASK-001".to_string()]);
        assert_eq!(pair_label("", "work"), "처음 → 작업본");
        assert_eq!(pair_label("v0.1", "v0.2"), "v0.1 → v0.2");
    }

    #[test]
    fn chips_and_notes_are_in_korean() {
        assert_eq!(status_label("review"), "리뷰 대기");
        assert_eq!(status_label("blocked"), "막힘");
        assert_eq!(layer_label("frontend"), "화면");
        assert_eq!(layer_label("etc"), "etc");
        let skipped = crate::code_runner::PipelineOutcome { passed: true, verify_skipped: true, ..Default::default() };
        assert_eq!(pipeline_note(1, skipped.verify_label(), "feedev/task-task-001", 0, None, ""), "시도 1회 · 검증 안 함 · 바뀐 파일 0개");
        let passed = crate::code_runner::PipelineOutcome { passed: true, ..Default::default() };
        assert_eq!(pipeline_note(2, passed.verify_label(), "feedev/task-task-001", 3, Some("1a2b3c4d5e6f7a8b"), "main"), "시도 2회 · 검증 통과 · 바뀐 파일 3개 · 커밋 1a2b3c4d · 기준 가지 main");
        assert_eq!(crate::code_runner::PipelineOutcome::default().verify_label(), "에이전트 실패");
        assert!(pipeline_note(1, "검증 실패", "", 1, None, "main").contains("가지 격리 실패"));
        assert_eq!(drift_kind_label("design_gap"), "기존 시스템에 있던 API가 설계에 없음 — 코드에서 지우지 말 것");
        assert_eq!((drift_kind_label("shadow_api"), drift_kind_label("새 종류")), ("설계에 없는 API가 코드에 있음", "새 종류"));
        assert_eq!((trace_status_label("verified"), trace_status_label("designed")), ("시험으로 확인", "설계만"));
        assert_eq!(parity_label(50), "AS-IS 경로·테이블 이관률 50%(이름 대조, 동작 비교 아님)");
        assert!(!parity_label(50).contains("동등성"));
        assert!(no_code_repo_error("추적할 개발 코드 저장소가 없습니다. [저장소]에서 개발 코드 저장소를 연결하거나 [로컬 코드 추적]을 쓰십시오") && !no_code_repo_error("서버에 붙지 못했습니다"));
        // 409 안내는 이 화면의 단추 이름과 실제 메뉴 이름으로 쓴다
        let hint = no_code_repo_hint();
        assert!(hint.contains("[저장소]") && hint.contains("개발 코드를 연결"), "{hint}");
        // 목록은 마지막으로 보낸 요청의 응답만 쓴다(늦게 온 앞선 응답이 새 목록을 덮지 않게)
        assert!(latest_load(3, 3) && !latest_load(3, 2));
        let p = AsIsParityReport {
            endpoints_total: 7,
            endpoints_in_design: 4,
            endpoints_in_new_code: 3,
            entities_total: 3,
            entities_in_design: 3,
            entities_in_new_code: 2,
            parity_pct: 50,
            missing_endpoints_in_design: vec![],
            missing_endpoints_in_new_code: vec![],
            missing_entities_in_design: vec![],
            missing_entities_in_new_code: vec![],
        };
        let basis = parity_basis(&p);
        assert!(basis.contains("3/7") && basis.contains("2/3") && basis.contains("동작이 같은지는 견주지 않았습니다"));
    }

    #[test]
    fn the_task_note_keeps_the_result_and_the_refresh_mark_is_split_out() {
        let note = pipeline_note(1, "검증 통과", "feedev/task-t-be-core-api-8263", 3, Some("1a2b3c4d5e6f"), "main");
        assert_eq!(task_result(&note), TaskResult { changed: Some(3), commit: Some("1a2b3c4d".into()), base: Some("main".into()) });
        // 서버가 앞에 '[갱신 필요] …'를 붙여도 메모를 읽고, 강조할 부분을 따로 뗀다
        let stale = format!("[갱신 필요] v0.1 → v0.2 설계를 다시 만들었더니 이 태스크의 대상·내용이 바뀌었습니다. 더해진 번호 IF-AN-08. 상태를 '할 일'로 되돌린 뒤 다시 만들면 새 내용으로 바뀝니다 · {note}");
        let (mark, rest) = split_stale(&stale);
        assert!(mark.unwrap().starts_with("[갱신 필요] v0.1 → v0.2") && mark.unwrap().ends_with("새 내용으로 바뀝니다"));
        assert_eq!(rest, note);
        assert_eq!(task_result(&stale).commit.as_deref(), Some("1a2b3c4d"));
        assert_eq!(split_stale("[갱신 필요] 설계가 바뀌었습니다"), (Some("[갱신 필요] 설계가 바뀌었습니다"), ""));
        assert_eq!(split_stale(&note), (None, note.as_str()));
        // 같은 가지에서 다시 돌려 기준이 자기 자신이면 기준 가지를 적지 않는다(부르는 쪽이 앞 기준을 잇는다)
        assert_eq!(task_result(&pipeline_note(1, "검증 통과", "feedev/task-x", 1, Some("abcdef12"), "feedev/task-x")).base, None);
        // 버린 뒤의 메모나 실행 오류 메모는 결과로 읽지 않는다
        assert_eq!(task_result("변경을 버렸습니다: 작업 가지 feedev/task-x 를 지웠습니다(커밋 1개 버림) · 지금 가지 main"), TaskResult::default());
        assert_eq!(task_result("실행 오류: 작업 가지 feedev/task-x 로 옮기지 못해 에이전트를 돌리지 않았습니다"), TaskResult::default());
    }

    #[test]
    fn a_failed_start_keeps_the_earlier_task_branch_and_its_result() {
        let mut t = task("T-BE-core-api-8263", "v0.1", "v0.2", "review", &[]);
        t.branch = "feedev/task-t-be-core-api-8263".into();
        t.note = format!("[갱신 필요] 설계가 바뀌었습니다 · {}", pipeline_note(1, "검증 통과", &t.branch, 3, Some("1a2b3c4d5e6f"), "main"));
        // 다시 맡겼는데 돌지 못했다(작업 가지로 옮기기 전의 오류). 앞선 실행의 가지가 남아 있으면 그 가지와 결과를 이어 둔다
        let kept = failed_run_update(&t, "에이전트 명령을 짜지 못했습니다: 덧붙일 인자의 따옴표가 닫히지 않았습니다", true);
        assert_eq!((kept.status.as_deref(), kept.branch.as_deref()), (Some("blocked"), Some("feedev/task-t-be-core-api-8263")));
        let note = kept.note.unwrap();
        assert!(note.starts_with("실행 오류: 에이전트 명령을 짜지 못했습니다"), "{note}");
        assert_eq!(task_result(&note), TaskResult { changed: Some(3), commit: Some("1a2b3c4d".into()), base: Some("main".into()) });
        // 가지가 없으면(지웠거나 다른 컴퓨터에서 만든 가지) 가지를 비우고 결과도 잇지 않는다
        let gone = failed_run_update(&t, "코드 폴더에 커밋하지 않은 변경이 1개 있습니다", false);
        assert_eq!(gone.branch.as_deref(), Some(""));
        assert_eq!(task_result(gone.note.as_deref().unwrap()), TaskResult::default());
        // 이 도구가 만든 작업 가지가 아니면 잇지 않는다
        t.branch = "main".into();
        assert_eq!(failed_run_update(&t, "x", true).branch.as_deref(), Some(""));
        // 긴 오류는 글자 단위로 자른다(한글 경계에서 깨지지 않는다)
        assert_eq!(error_note(&"가".repeat(500), None).chars().count(), "실행 오류: ".chars().count() + 300);
        // 태스크 [상세]의 [검증만 실행]을 다른 가지에서 누르면: 가지 이름이 없을 때 빈 괄호를 붙이지 않는다
        let mut v = task("T-1", "", "work", "review", &[]);
        assert_eq!(not_included_message(&v), "지금 가지에는 T-1의 변경이 없어 검증하지 않았습니다. 그 태스크의 가지로 옮긴(git checkout) 뒤 다시 누르십시오");
        v.branch = "feedev/task-t-1".into();
        assert!(not_included_message(&v).contains("T-1의 변경(작업 가지 feedev/task-t-1)이 없어"));
    }

    #[test]
    fn a_run_goes_ahead_only_as_it_was_confirmed() {
        let dir = temp_dir("confirmed");
        let other = temp_dir("confirmed-other");
        let claude = crate::agents::agent("claude").unwrap();
        let key = |model: &str| crate::agents::outgoing(claude, &crate::local_settings::AgentSettings { model: model.into(), ..Default::default() }, None, true).key;
        let inputs = RunInputs {
            folder: dir.clone(),
            verify_cmd: "mvn -q test".into(),
            retries: 1,
            analysis: None,
            as_is: None,
            outgoing_key: key("sonnet"),
            tool_policy: CodeToolPolicy::WorkspaceWrite,
            agent_timeout: Duration::from_secs(40 * 60),
        };
        assert!(still_as_confirmed(&inputs, Some(&dir), &key("sonnet")).is_ok());
        // 확인 창을 띄운 사이에 코드 폴더를 바꿨으면(또는 폴더가 없어졌으면) 확인한 폴더와 다르게 돌리지 않는다
        assert!(still_as_confirmed(&inputs, Some(&other), &key("sonnet")).unwrap_err().contains("코드 폴더가 바뀌었거나"));
        assert!(still_as_confirmed(&inputs, None, &key("sonnet")).is_err());
        // 보낼 곳(모델·연결)이 바뀌었으면 확인한 곳과 다른 곳으로 보내지 않는다
        assert!(still_as_confirmed(&inputs, Some(&dir), &key("opus")).unwrap_err().contains("설정이 바뀌어"));
        // 실행 정책이 엄격 제한이면 확인 창의 권한 글이 쉘을 막는다고 말하고, 다시 묻지 않기 열쇠가 쉘을 허용하는 실행과 갈린다
        let settings = crate::local_settings::AgentSettings { model: "sonnet".into(), ..Default::default() };
        let (open, strict) = (code_outgoing(claude, &settings, None, CodeToolPolicy::WorkspaceWrite), code_outgoing(claude, &settings, None, CodeToolPolicy::StrictEditOnly));
        assert_eq!(open.key, key("sonnet"));
        assert!(open.permissions.contains("빌드·시험 명령 실행 허용") && strict.permissions.contains("명령 실행(쉘)은 막음") && strict.key != open.key, "{} / {}", strict.permissions, strict.key);
        // 엄격 제한을 걸 수 없는 에이전트(Codex 등)에는 쉘을 막는다고 적지 않는다: 확인 창 · 승인 기록이 이 실행에 걸리지 않는다고 말한다
        let codex = crate::agents::agent("codex").unwrap();
        let codex_strict = code_outgoing(codex, &settings, None, CodeToolPolicy::StrictEditOnly);
        assert!(!codex_strict.permissions.contains("막음") && codex_strict.permissions.contains("이 실행에는 걸리지 않음"), "{}", codex_strict.permissions);
        let t = task("T-BE-core-api-8263", "v0.1", "v0.2", "todo", &[]);
        let applied = crate::agents::applied_code_policy(codex, CodeToolPolicy::StrictEditOnly);
        let lines = run_context_lines(&t, 920, 3000, None, "mvn -q test", 1, applied);
        assert!(lines.iter().any(|l| l.contains("빌드·시험 명령을 실행")) && !lines.iter().any(|l| l.contains("명령 실행은 막고")), "{lines:?}");
        assert!(same_folder(Some(&dir), &dir) && !same_folder(Some(&other), &dir) && !same_folder(None, &dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!same_folder(Some(&dir), &dir), "없어진 폴더에서는 돌리지도 버리지도 않는다");
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn skipped_tasks_are_named_with_their_status() {
        let created = vec![task("T-BE-core-api-8263", "v0.1", "v0.2", "todo", &[])];
        let all = vec![created[0].clone(), task("T-FE-web-8263", "v0.1", "v0.2", "review", &[]), task("T-DB-core-8263", "v0.1", "v0.2", "done", &[])];
        let expected: Vec<String> = ["T-BE-core-api-8263", "T-FE-web-8263", "T-DB-core-8263"].map(String::from).to_vec();
        let msg = skipped_notice(&expected, &created, &all).unwrap();
        assert!(msg.starts_with("이미 진행 중이라 건너뜀 2건: T-FE-web-8263(리뷰 대기), T-DB-core-8263(끝남)"), "{msg}");
        assert!(msg.contains("[갱신 필요]") && msg.contains("[대기 복원]"));
        assert!(skipped_notice(&expected[..1], &created, &all).is_none());
    }

    #[test]
    fn the_confirmation_and_the_run_record_say_what_was_sent_and_what_happened() {
        let t = task("T-BE-core-api-8263", "v0.1", "v0.2", "todo", &[]);
        let lines = run_context_lines(&t, 920, 3000, Some((5000, 2)), "mvn -q test", 1, CodeToolPolicy::WorkspaceWrite);
        assert_eq!(lines[0], "태스크 T-BE-core-api-8263 · 지시문 약 920자 · 맥락 조각 .feedev/task-context.json (3 KB)");
        assert_eq!(lines[1], "분석 요약 .feedev/context/analysis.md (5 KB) · AS-IS 원본 사본 2개");
        assert!(lines.iter().any(|l| l.contains("빌드·시험 명령을 실행")) && lines.last().unwrap() == "에이전트 실행 최대 2회(자동 재시도 1회) · 검증 명령 mvn -q test");
        // 실행 정책이 엄격 제한이면 에이전트에게 명령 실행을 주지 않는다고 적는다(검증 명령은 앱이 돌린다)
        let strict = run_context_lines(&t, 920, 3000, None, "mvn -q test", 1, CodeToolPolicy::StrictEditOnly);
        assert!(!strict.iter().any(|l| l.contains("빌드·시험 명령을 실행")) && strict.iter().any(|l| l.contains("엄격 제한: 에이전트의 명령 실행은 막고")), "{strict:?}");
        let bare = run_context_lines(&t, 920, 10, None, "", 0, CodeToolPolicy::WorkspaceWrite);
        assert!(!bare.iter().any(|l| l.contains("analysis.md")) && bare.last().unwrap().ends_with("검증 명령 없음(검증 안 함)"));
        // 넘길 맥락 파일의 민감정보 검사 결과: 차단이 없으면 승인 기록에 한 줄로, 있으면 파일:줄과 할 일을 보인다
        let report = |blocks: Vec<feedev_core::design::review_gate::SendCheckFinding>| feedev_core::design::review_gate::SendCheckReport {
            blocked: !blocks.is_empty(),
            blocks,
            warnings: vec![],
            files: vec![feedev_core::design::review_gate::FileDigest { path: ".feedev/task-context.json".into(), size: 10, sha256: String::new() }; 3],
            total_bytes: 30,
            digest: String::new(),
        };
        assert_eq!(scan_line(&report(vec![])), "민감정보 검사: 넘길 맥락 파일 3개 · 차단 없음");
        let blocked = report(vec![feedev_core::design::review_gate::SendCheckFinding { file: ".feedev/context/asis/src/main/resources/application.properties".into(), line: 2, reason: "GitHub 토큰 감지".into() }]);
        assert_eq!(scan_line(&blocked), "민감정보 검사: 차단 1건 — .feedev/context/asis/src/main/resources/application.properties:2 GitHub 토큰 감지");
        assert!(scan_blocked_message().contains("[그만두기]") && scan_blocked_message().contains("'분석 결과를 AI 맥락으로 넘기기'"));
        // 실행 기록을 마칠 때: 결과·검증(검증 안 함이면 비움)·바뀐 파일·마지막 답
        let verified = crate::code_runner::VerifyOutcome { passed: true, exit_code: Some(0), duration_ms: 10, summary: "검증 통과".into(), output_tail: String::new() };
        let out = crate::code_runner::PipelineOutcome {
            passed: true,
            verify: Some(verified),
            changed_files: vec!["src/a.ts".into()],
            agent_log: "줄 1\n줄 2".into(),
            final_answer: "한 일: 목록 API".into(),
            agent_exit_code: Some(0),
            branch: "feedev/task-t".into(),
            commit: Some("abcdef1234".into()),
            ..Default::default()
        };
        let body = finish_body_of(&out, 1234);
        assert_eq!((body.status.as_str(), body.check_passed, body.exit_code, body.duration_ms), ("succeeded", Some(true), Some(0), 1234));
        assert_eq!((body.summary.as_str(), body.changed_files.clone(), body.log_tail.as_str()), ("한 일: 목록 API", vec!["src/a.ts".to_string()], "줄 1\n줄 2"));
        assert!(body.check_summary.contains("검증 통과") && body.check_summary.contains("커밋 abcdef12"), "{}", body.check_summary);
        let skipped = finish_body_of(&crate::code_runner::PipelineOutcome { passed: true, verify_skipped: true, ..Default::default() }, 1);
        assert_eq!((skipped.status.as_str(), skipped.check_passed), ("succeeded", None));
        assert_eq!(finish_body_of(&crate::code_runner::PipelineOutcome::default(), 1).status, "failed");
    }

    #[test]
    fn the_heartbeat_reports_progress_and_stopping_does_not_wait() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::time::{Duration, Instant};
        // 이 컴퓨터에만 여는 가짜 서버: 로그인에는 바로 답하고, 진행 소식에는 늦게 답한다
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let (mut first, mut len) = (String::new(), 0usize);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            first = line.trim().to_string();
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = reader.read_exact(&mut body);
                    let reply = if first.starts_with("POST /api/auth/login") {
                        r#"{"token":"t","user":{"id":"u","email":"dev@int.example","name":"개발자","systemAdmin":false,"active":true}}"#.to_string()
                    } else {
                        let _ = tx.send(format!("{first} {}", String::from_utf8_lossy(&body)));
                        std::thread::sleep(Duration::from_secs(3));
                        "{}".to_string()
                    };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
                });
            }
        });
        let (api, _) = crate::client::login(&format!("http://127.0.0.1:{port}"), "dev@int.example", "pw").unwrap();
        let live = Live::default();
        live.push(Progress::Stage("Claude Code 일하는 중 · 시도 1/1".into()));
        live.push(Progress::Line("· Edit src/a.ts".into()));
        let beat = Heartbeat::start_every(api, "p".into(), "r1".into(), live, Duration::from_millis(50));
        // 실행 중이라는 소식(status running)을 그 실행 기록으로 보낸다. 지금 하는 일과 최근 진행 줄을 싣는다
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(got.starts_with("PATCH /api/projects/p/runs/r1") && got.contains("\"status\":\"running\""), "{got}");
        assert!(got.contains("구현·검증 진행 중 · 0분째 · 지금: Claude Code 일하는 중 · 시도 1/1\\n· Edit src/a.ts"), "{got}");
        // 멈출 때는 늦게 답하는 진행 소식을 기다리지 않는다(실행 기록 마침이 늦어지지 않게)
        let t = Instant::now();
        drop(beat);
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
    }

    #[test]
    fn git_state_tells_whether_tasks_can_be_isolated() {
        let dir = temp_dir("git");
        assert!(!git_state(&dir, None).repo);
        let Some(git) = crate::settings_pages::usable_git(&crate::agents::search_dirs()) else { return };
        assert!(!git_state(&dir, Some(&git)).repo);
        let run = |args: &[&str]| std::process::Command::new(&git).args(args).current_dir(&dir).output().unwrap();
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        run(&["add", "."]);
        run(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
        let clean = git_state(&dir, Some(&git));
        assert!(clean.repo && clean.branch == "main" && clean.dirty == 0, "{clean:?}");
        std::fs::write(dir.join("a.txt"), "2").unwrap();
        std::fs::create_dir_all(dir.join(".feedev")).unwrap();
        std::fs::write(dir.join(".feedev/task-context.json"), "{}").unwrap();
        assert_eq!(git_state(&dir, Some(Path::new(&git))).dirty, 1, "FEEDEV가 쓰는 .feedev/는 세지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_live_progress_keeps_recent_lines_and_stopping_is_asked_once() {
        let live = Live::default();
        live.push(Progress::Stage("Claude Code 일하는 중 · 시도 1/2".into()));
        for i in 0..LIVE_LINES + 5 {
            live.push(Progress::Line(format!("줄 {i}")));
        }
        assert_eq!(live.received(), (LIVE_LINES + 6) as u64);
        assert_eq!(live.tail(2), [format!("줄 {}", LIVE_LINES + 3), format!("줄 {}", LIVE_LINES + 4)]);
        assert_eq!(live.tail(usize::MAX).len(), LIVE_LINES, "오래된 줄은 버린다");
        assert_eq!(live.stage(), "Claude Code 일하는 중 · 시도 1/2");
        // 파이프라인에 넘기는 지켜보기는 같은 표에 쌓고, [멈추기]를 받는다
        let watch = live.watch();
        watch.line("=== 시도 2/2 (Claude Code) ===");
        watch.stage("검증 명령 실행 중 · mvn -q test");
        assert_eq!((live.tail(1)[0].as_str(), live.stage().as_str()), ("=== 시도 2/2 (Claude Code) ===", "검증 명령 실행 중 · mvn -q test"));
        assert!(!watch.stopped() && !live.stop_requested());
        assert!(live.request_stop());
        assert!(watch.stopped() && live.stop_requested() && live.stage() == "멈추는 중");
        assert!(live.tail(1)[0].starts_with("--- 멈추는 중"));
        assert!(!live.request_stop(), "두 번 누르지 않는다");
        // 진행 띠
        assert_eq!(running_band("T-1", 3, "검증 명령 실행 중 · mvn -q test", false), "T-1 구현·검증 중 · 경과 3분 · 지금: 검증 명령 실행 중 · mvn -q test");
        assert_eq!(running_band("T-1", 3, "", true), "T-1 멈추는 중 · 경과 3분");
        assert!(running_band("T-1", 0, " ", false).ends_with("지금: 준비 중"));
        assert!(STOP_HINT.contains("'막힘'") && STOP_HINT.contains("[바뀐 내용 보기]") && STOP_HINT.contains("[이 태스크 변경 버리기]"));
    }

    #[test]
    fn a_running_pipeline_is_found_again_with_its_progress_and_the_app_asks_before_leaving() {
        let dir = temp_dir("live");
        let guard = RunningGuard::claim(&dir, "T-BE-1", "t1").unwrap();
        guard.live.watch().line("=== 시도 1/1 (Claude Code) ===");
        // 화면을 다시 열어도 앱 전체 표에서 같은 진행과 손잡이를 찾는다
        let found = running_in(&dir).unwrap();
        assert_eq!((found.task_key.as_str(), found.live.tail(5)), ("T-BE-1", vec!["=== 시도 1/1 (Claude Code) ===".to_string()]));
        assert!(found.live.request_stop() && guard.live.stop_requested() && guard.live.watch().stopped());
        drop(guard);
        assert!(running_in(&dir).is_none());
        // 떠나기 전 물음: [멈추고 이동]이 첫째 단추다
        assert_eq!(leave_message("T-BE-1", 4), "T-BE-1 구현·검증이 돌고 있습니다(4분째). 다른 화면으로 가려면 먼저 멈춰야 합니다.");
        assert_eq!(LEAVE_ANSWERS, ["멈추고 이동", "계속 구현"]);
        assert!(LEAVE_DETAIL.contains("[멈추고 이동]") && LEAVE_DETAIL.contains("[계속 구현]") && LEAVE_DETAIL.contains("'막힘'") && LEAVE_DETAIL.contains("'멈춤'"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaving_after_stop_waits_only_until_the_stopped_run_is_recorded_or_the_limit_passes() {
        use std::time::{Duration, Instant};
        // [멈추기]를 누른 때를 남긴다(두 번 눌러도 처음 때 그대로)
        let live = Live::default();
        assert!(live.stop_requested_at().is_none());
        let before = Instant::now();
        assert!(live.request_stop());
        let at = live.stop_requested_at().unwrap();
        assert!(at >= before);
        assert!(!live.request_stop());
        assert_eq!(live.stop_requested_at(), Some(at));
        // 누른 때부터 한도까지만 기다린다(로그아웃·목록으로 가기 전에 멈춘 결과를 서버에 남기려고). 누르지 않았거나 지났으면 기다리지 않는다
        let now = Instant::now();
        assert_eq!(leave_deadline(None, now), None);
        assert_eq!(leave_deadline(Some(now), now), Some(now + LEAVE_WAIT));
        assert_eq!(leave_deadline(Some(now), now + LEAVE_WAIT), None);
        assert_eq!(leave_deadline(Some(now), now + LEAVE_WAIT + Duration::from_secs(1)), None);
        assert!(LEAVE_PENDING.contains("'막힘'") && LEAVE_PENDING.contains("'멈춤'") && LEAVE_PENDING.contains("최대 15초") && LEAVE_WAIT == Duration::from_secs(15));
    }

    #[test]
    fn the_screen_that_started_a_run_keeps_its_own_result_notice_when_the_run_ends() {
        // 띄운 화면: 결과 처리가 자세한 알림(결과·커밋·다음 할 일)을 남기므로, 따라 그리기가 끝날 때 덮지 않는다(결과 처리가 먼저 돌아 바쁘지 않아도)
        assert_eq!(follow_end_notice(true, false, false), None);
        assert_eq!(follow_end_notice(true, true, true), None);
        // 다른 일을 하는 중이면 그 일의 알림을 덮지 않는다
        assert_eq!(follow_end_notice(false, true, false), None);
        // 앞서 연 화면이 띄운 것이 끝나면 알린다. 멈춘 것이면 무엇이 남았고 무엇을 누를지 알린다
        assert!(follow_end_notice(false, false, false).unwrap().starts_with("앞서 맡긴 구현 작업이 끝났습니다"));
        let stopped = follow_end_notice(false, false, true).unwrap();
        assert!(stopped.contains("멈췄습니다") && stopped.contains("'막힘'") && stopped.contains("[바뀐 내용 보기]") && stopped.contains("[이 태스크 변경 버리기]"), "{stopped}");
    }

    #[test]
    fn a_stopped_run_is_recorded_as_stopped_and_the_task_note_says_so() {
        let out = PipelineOutcome {
            stopped: true,
            attempts: 1,
            branch: "feedev/task-t-1".into(),
            base_branch: "main".into(),
            changed_files: vec!["src/a.ts".into()],
            commit: Some("abcdef1234".into()),
            agent_log: "=== 시도 1/2 (Claude Code) ===\n--- 사용자가 멈춤: 에이전트를 끊었습니다. 검증과 재시도는 하지 않았습니다 ---".into(),
            ..Default::default()
        };
        // 실행 기록은 '멈춤'(실패가 아니다), 검증은 통과도 실패도 아니다
        let body = finish_body_of(&out, 900);
        assert_eq!((body.status.as_str(), body.check_passed, body.duration_ms), ("stopped", None, 900));
        assert!(body.check_summary.starts_with(STOPPED_LABEL) && body.log_tail.ends_with("검증과 재시도는 하지 않았습니다 ---"), "{}", body.check_summary);
        // 태스크는 '막힘', 메모에 '사용자가 멈춤'. [바뀐 내용 보기]·[이 태스크 변경 버리기]가 메모에서 커밋과 기준 가지를 읽는다
        assert_eq!(out.task_status(), "blocked");
        let note = pipeline_note(out.attempts, out.verify_label(), &out.branch, out.changed_files.len(), out.commit.as_deref(), &out.base_branch);
        assert_eq!(note, "시도 1회 · 사용자가 멈춤 · 바뀐 파일 1개 · 커밋 abcdef12 · 기준 가지 main");
        assert_eq!(task_result(&note), TaskResult { changed: Some(1), commit: Some("abcdef12".into()), base: Some("main".into()) });
        let msg = stopped_notice("T-1", &out, " · 분석 결과를 .feedev/context/analysis.md로 넘김", "");
        assert!(msg.starts_with("T-1 구현을 멈췄습니다(사용자가 멈춤 · 시도 1회 · 분석 결과를") && msg.contains("'막힘'") && msg.contains("작업 가지 feedev/task-t-1에 커밋해 두었습니다(커밋 abcdef12)") && msg.contains("[이 태스크 변경 버리기]"), "{msg}");
        let nothing = stopped_notice("T-1", &PipelineOutcome { stopped: true, ..Default::default() }, "", " · 실행 기록을 서버에 남기지 못했습니다");
        assert!(nothing.contains("바뀐 파일은 없습니다.") && nothing.ends_with("실행 기록을 서버에 남기지 못했습니다"), "{nothing}");
        // 멈추지 않은 실패는 그대로 '실패'다
        assert_eq!(finish_body_of(&PipelineOutcome { verify: None, ..Default::default() }, 1).status, "failed");
    }

    #[test]
    fn the_behaviour_comparison_card_counts_apart_from_the_name_match() {
        let item = |id: &str, verdict: &str, a: Option<u16>, b: Option<u16>, diff: &str| EquivalenceItem {
            interface_id: id.into(),
            method: "GET".into(),
            path: format!("/api/orders/{}", id.to_lowercase()),
            verdict: verdict.into(),
            as_is_status: a,
            to_be_status: b,
            diff_summary: diff.into(),
            checked_at: "2026-11-30T01:00:00Z".into(),
        };
        let s = EquivalenceSummary {
            version: "v0.2".into(),
            total: 5,
            same: 2,
            different: 1,
            errors: 1,
            last_checked_at: "2026-11-30T01:00:00Z".into(),
            items: vec![item("IF-AN-01", "same", Some(200), Some(200), ""), item("IF-AN-02", "different", Some(200), Some(200), "total 값이 다름(3 → 4)"), item("IF-AN-03", "error", Some(200), None, "새 시스템이 답하지 않음")],
        };
        // '같음 n · 다름 m · 오류 k / 전체 API t · 최근 {시각}'
        let counts = equivalence_counts(&s);
        assert!(counts.starts_with("같음 2 · 다름 1 · 오류 1 / 전체 API 5 · 최근 2026-11-30 "), "{counts}");
        assert_eq!(equivalence_pass_label(&s).as_deref(), Some("동작 비교 통과율 40%(2/5 API · 이름 대조와 따로 셈)"));
        assert_eq!(equivalence_lines(&s, "different"), ["GET /api/orders/if-an-02(IF-AN-02) · 기존 200 / 새 200 — total 값이 다름(3 → 4)"]);
        assert_eq!(equivalence_lines(&s, "error"), ["GET /api/orders/if-an-03(IF-AN-03) · 기존 200 / 새 응답 없음 — 새 시스템이 답하지 않음"]);
        assert!(equivalence_next_step(&s, true).contains("설계 계약을 고칠지 새 코드를 고칠지"), "{}", equivalence_next_step(&s, true));
        // 이름 대조 이관률과 나란히 두되 따로 센다
        assert!(EQUIVALENCE_BASIS.contains("'AS-IS 경로·테이블 이관률'은 이름이 같은지만") && EQUIVALENCE_BASIS.contains("따로 셉니다"));
        assert!(parity_label(40).contains("동작 비교 아님") && !parity_label(40).contains("통과율"), "이관률은 이름 대조 숫자로만 남는다");
        // 아직 견주지 않았으면 어디서 무엇을 누를지 알린다(메뉴 이름은 실제 이름으로)
        let empty = EquivalenceSummary { total: 7, ..Default::default() };
        assert_eq!(equivalence_counts(&empty), "같음 0 · 다름 0 · 오류 0 / 전체 API 7");
        let first = equivalence_next_step(&empty, true);
        assert!(first.contains("[이 버전의 모든 API 비교]") && first.contains("AS-IS와 TO-BE 주소") && first.contains("이 컴퓨터에서 떠 있어야"), "{first}");
        // 비교 칸까지 가는 길을 빠짐없이 알린다: 설계 검토를 열면 처음에는 계약 Mock 실행이라, API를 골라 실행 탭에서 실호출을 골라야 주소 칸이 나온다
        assert!(first.contains(&compare_path()) && !first.contains("실행 칸"), "{first}");
        let path = compare_path();
        let steps = [format!("[{}]", crate::app::menu_label("review")), "[내부용]".into(), "[백엔드 API]".into(), "API 선택".into(), "[실행]".into(), "[실호출]".into()];
        let at: Vec<usize> = steps.iter().map(|s| path.find(s.as_str()).unwrap_or_else(|| panic!("'{s}' 없음: {path}"))).collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "차례대로: {path}");
        // [설계 검토 열기]는 설계 검토를 열기만 하므로 옆에 같은 길을 둔다. 다음 할 일이 이미 길을 알리면(처음) 두지 않는다
        assert_eq!(compare_path_note(Some(&empty)), None);
        assert_eq!(compare_path_note(Some(&s)).as_deref(), Some(path.as_str()));
        assert!(compare_path_note(None).is_some() && compare_path_note(Some(&EquivalenceSummary::default())).is_some());
        // 팀 서버(원격)면 비교 요청이 서버 컴퓨터에서 나간다는 것과 막혔을 때 어디서 까닭을 보는지 알린다
        let remote = equivalence_next_step(&empty, false);
        assert!(remote.contains("서버 컴퓨터") && remote.contains("서버 관리자가 실호출을 허용") && !remote.contains("이 컴퓨터에서 떠 있어야"), "{remote}");
        // 설계에 API가 없으면 견줄 것이 없다고, 어디서 API를 설계에 넣는지 알린다
        let none = equivalence_next_step(&EquivalenceSummary::default(), true);
        assert!(none.contains("견줄 API가 아직 없습니다") && none.contains(&format!("[{}]", crate::app::menu_label("analysis"))) && none.contains(&format!("[{}]", crate::app::menu_label("work"))), "{none}");
        // 다른 곳 없이 오류만 있으면 서버를, 모두 같으면 끝났다고, 남았으면 남은 수를 알린다
        assert!(equivalence_next_step(&EquivalenceSummary { total: 3, same: 2, errors: 1, ..Default::default() }, true).contains("두 서버가 떠 있는지"));
        assert!(equivalence_next_step(&EquivalenceSummary { total: 3, same: 2, errors: 1, ..Default::default() }, false).contains("서버 컴퓨터"));
        assert!(equivalence_next_step(&EquivalenceSummary { total: 3, same: 3, ..Default::default() }, true).contains("모두 기존 시스템과 같은 응답"));
        assert!(equivalence_next_step(&EquivalenceSummary { total: 5, same: 3, ..Default::default() }, true).contains("아직 견주지 않은 API가 2개"));
        assert!(equivalence_pass_label(&EquivalenceSummary::default()).is_none());
        // 설계에서 빠진 API의 지난 결과가 섞여도 통과율은 100%를 넘지 않는다
        assert_eq!(equivalence_pass_label(&EquivalenceSummary { total: 3, same: 5, ..Default::default() }).as_deref(), Some("동작 비교 통과율 100%(3/3 API · 이름 대조와 따로 셈)"));
        // 이 기능이 없는 예전 서버는 오류 대신 그렇다고 알린다
        assert!(equivalence_error_text("요청을 처리하지 못했습니다(404)").starts_with("이 서버는 아직 동작 비교 결과를 돌려주지 않습니다"));
        assert_eq!(equivalence_error_text("서버에 붙지 못했습니다"), "동작 비교 결과를 불러오지 못했습니다: 서버에 붙지 못했습니다");
    }

    /// 이 컴퓨터에만 여는 가짜 서버: 받은 요청(첫 줄과 본문)을 알리고, 로그인·실행 기록에 짧게 답한다(그 밖에는 빈 답)
    fn recording_server() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let (mut first, mut len) = (String::new(), 0usize);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            first = line.trim().to_string();
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = reader.read_exact(&mut body);
                    let run = r#"{"id":"r1","kind":"code-task","agentId":"claude","prompt":"p","status":"running","userName":"개발자","createdAt":"2026-11-30T00:00:00Z"}"#;
                    let reply = if first.starts_with("POST /api/auth/login") {
                        r#"{"token":"t","user":{"id":"u","email":"dev@int.example","name":"개발자","systemAdmin":false,"active":true}}"#
                    } else if first.starts_with("POST /api/projects/p/runs ") || first.starts_with("PATCH /api/projects/p/runs/r1 ") {
                        run
                    } else {
                        "{}"
                    };
                    let _ = tx.send(format!("{first} {}", String::from_utf8_lossy(&body)));
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), rx)
    }

    #[test]
    fn stopping_a_running_task_turns_it_blocked_and_finishes_the_run_as_stopped() {
        use std::time::{Duration, Instant};
        let (server, seen) = recording_server();
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let dir = temp_dir("job-stop");
        let code = dir.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let ok = std::process::Command::new("/bin/sh")
            .args(["-c", "git init -q -b main && git config user.name 시험 && git config user.email t@example.com && echo base > README.md && git add -A && git commit -q -m init"])
            .current_dir(&code)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        // 가짜 Claude Code: 파일 하나를 고치고 '시작'을 찍은 뒤 오래 돈다
        let tool = dir.join("fake-claude");
        std::fs::write(&tool, "#!/bin/sh\nmkdir -p src && echo part > src/a.txt\necho '시작'\nsleep 30\necho never > src/never.txt\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut t = task("T-BE-1", "v0.1", "v0.2", "todo", &[]);
        t.id = "t1".into();
        t.refs = vec!["IF-AN-01".into()];
        let guard = RunningGuard::claim(&code, &t.task_key, &t.id).unwrap();
        let claim = crate::agents::claim_folder(&code, "Claude Code 구현(T-BE-1)").unwrap();
        let job = TaskJob {
            api,
            slug: "p".into(),
            task: t,
            agent_id: "claude",
            program: tool,
            agent_cfg: Default::default(),
            conn: None,
            key: String::new(),
            model_hint: String::new(),
            approval: None,
            code_root: code.clone(),
            verify_cmd: "true".into(),
            retries: 1,
            analysis: None,
            as_is: None,
            prev_base: None,
            claim,
            tool_policy: CodeToolPolicy::WorkspaceWrite,
            agent_timeout: Duration::from_secs(40 * 60),
            live: guard.live.clone(),
        };
        // 화면(다른 줄기)이 진행을 지켜보다 '시작'이 흐르면 [멈추기]를 누른다
        let live = guard.live.clone();
        let presser = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                if live.tail(50).iter().any(|l| l == "시작") {
                    return live.request_stop();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        });
        let begun = Instant::now();
        let (key, out, _, recorded) = run_task_job(job).unwrap();
        assert!(presser.join().unwrap(), "'시작' 줄이 도는 동안 흘렀다");
        assert!(begun.elapsed() < Duration::from_secs(15), "{:?}", begun.elapsed());
        assert!(key == "T-BE-1" && out.stopped && recorded && out.attempts == 1, "{}", out.agent_log);
        assert!(!code.join("src/never.txt").exists(), "에이전트를 끊었다");
        drop(guard);
        let sent: Vec<String> = seen.try_iter().collect();
        // 태스크: '진행 중' → '막힘'(메모 '사용자가 멈춤'과 바뀐 파일·커밋·기준 가지)
        let tasks: Vec<&String> = sent.iter().filter(|l| l.starts_with("PATCH /api/projects/p/tasks/t1 ")).collect();
        assert_eq!(tasks.len(), 2, "{sent:?}");
        assert!(tasks[0].contains("\"status\":\"running\""), "{}", tasks[0]);
        assert!(tasks[1].contains("\"status\":\"blocked\"") && tasks[1].contains("\"branch\":\"feedev/task-t-be-1\"") && tasks[1].contains("시도 1회 · 사용자가 멈춤 · 바뀐 파일 1개 · 커밋 ") && tasks[1].contains("기준 가지 main"), "{}", tasks[1]);
        // 실행 기록: 구현(code-task)으로 시작해 '멈춤'으로 마친다. 끊은 검증은 시험 기록으로 남기지 않는다
        assert!(sent.iter().any(|l| l.starts_with("POST /api/projects/p/runs ") && l.contains("\"kind\":\"code-task\"")), "{sent:?}");
        let finish: Vec<&String> = sent.iter().filter(|l| l.starts_with("PATCH /api/projects/p/runs/r1 ")).collect();
        assert_eq!(finish.len(), 1, "{sent:?}");
        assert!(finish[0].contains("\"status\":\"stopped\"") && finish[0].contains("\"checkSummary\":\"사용자가 멈춤") && finish[0].contains("src/a.txt"), "{}", finish[0]);
        assert!(!sent.iter().any(|l| l.starts_with("POST /api/projects/p/test-runs")), "{sent:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retry_whose_agent_failed_leaves_no_test_record_of_the_earlier_try() {
        use std::time::Duration;
        let (server, seen) = recording_server();
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let dir = temp_dir("job-agentfail");
        let code = dir.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let ok = std::process::Command::new("/bin/sh")
            .args(["-c", "git init -q -b main && git config user.name 시험 && git config user.email t@example.com && echo base > README.md && git add -A && git commit -q -m init"])
            .current_dir(&code)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        // 가짜 Claude Code: 첫 시도는 끝나고 검증에 떨어진다. 다시 맡긴 둘째 시도는 파일을 더 고치다 오류로 끝난다
        let tool = dir.join("fake-claude");
        std::fs::write(&tool, "#!/bin/sh\nmkdir -p src && echo more >> src/a.txt\nif [ -f .feedev/tried ]; then echo 'Error: rate limited' >&2; exit 1; fi\ntouch .feedev/tried\necho '한 일: 첫 시도'\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut t = task("T-BE-5", "v0.1", "v0.2", "todo", &[]);
        t.id = "t5".into();
        t.refs = vec!["IF-AN-05".into()];
        let guard = RunningGuard::claim(&code, &t.task_key, &t.id).unwrap();
        let claim = crate::agents::claim_folder(&code, "Claude Code 구현(T-BE-5)").unwrap();
        let job = TaskJob {
            api,
            slug: "p".into(),
            task: t,
            agent_id: "claude",
            program: tool,
            agent_cfg: Default::default(),
            conn: None,
            key: String::new(),
            model_hint: String::new(),
            approval: None,
            code_root: code.clone(),
            verify_cmd: "echo 'assert failed' >&2; exit 2".into(),
            retries: 1,
            analysis: None,
            as_is: None,
            prev_base: None,
            claim,
            tool_policy: CodeToolPolicy::WorkspaceWrite,
            agent_timeout: Duration::from_secs(60),
            live: guard.live.clone(),
        };
        let (_, out, _, recorded) = run_task_job(job).unwrap();
        drop(guard);
        assert!(recorded && out.attempts == 2 && !out.stopped && out.verify.is_none(), "{}", out.agent_log);
        let sent: Vec<String> = seen.try_iter().collect();
        // 마지막 코드는 검증하지 않았다: 앞 시도의 검증 결과로 시험 기록을 남기지 않는다
        assert!(!sent.iter().any(|l| l.starts_with("POST /api/projects/p/test-runs")), "{sent:?}");
        // 태스크 메모와 실행 기록은 마지막에 막힌 까닭(에이전트 실패)을 남기고, 검증 칸은 비운다
        let tasks: Vec<&String> = sent.iter().filter(|l| l.starts_with("PATCH /api/projects/p/tasks/t5 ")).collect();
        let last = tasks.last().expect("태스크 결과를 남긴다");
        assert!(last.contains("\"status\":\"blocked\"") && last.contains("시도 2회 · 에이전트 실패 · 바뀐 파일 1개 · 커밋 "), "{last}");
        let finish = sent.iter().find(|l| l.starts_with("PATCH /api/projects/p/runs/r1 ") && l.contains("\"status\":\"failed\"")).unwrap_or_else(|| panic!("{sent:?}"));
        assert!(finish.contains("\"checkPassed\":null") && finish.contains("\"checkSummary\":\"에이전트가 끝까지 일하지 못했습니다") && finish.contains("\"summary\":\"\""), "{finish}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_redirects_and_errors_are_counted_as_unconfirmed_and_left_out_of_the_pass_rate() {
        let item = |id: &str, a: Option<u16>, b: Option<u16>, diff: &str| EquivalenceItem {
            interface_id: id.into(),
            method: "GET".into(),
            path: format!("/api/orders/{}", id.to_lowercase()),
            verdict: "same".into(),
            as_is_status: a,
            to_be_status: b,
            diff_summary: diff.into(),
            checked_at: "2026-11-30T01:00:00Z".into(),
        };
        // 기존·새 시스템이 똑같이 로그인 페이지로 보냈다(302). 예전 서버는 메모를 붙이지 않고, 새 서버는 '성공 경로 미확인'을 붙인다
        let s = EquivalenceSummary {
            version: "v0.2".into(),
            total: 4,
            same: 3,
            items: vec![item("IF-AN-01", Some(200), Some(200), ""), item("IF-AN-02", Some(302), Some(302), ""), item("IF-AN-03", Some(401), Some(401), "성공 경로 미확인(오류 401)")],
            ..Default::default()
        };
        assert!(!equivalence_unconfirmed(&s.items[0]) && equivalence_unconfirmed(&s.items[1]) && equivalence_unconfirmed(&s.items[2]));
        // '같음'과 나눠 세고, 통과율(같음/전체)에는 넣지 않는다
        assert_eq!(equivalence_counts(&s), "같음 1 · 성공 경로 미확인 2 · 다름 0 · 오류 0 / 전체 API 4");
        assert_eq!(equivalence_pass_label(&s).as_deref(), Some("동작 비교 통과율 25%(1/4 API · 이름 대조와 따로 셈)"));
        assert_eq!(equivalence_lines(&s, "unconfirmed"), ["GET /api/orders/if-an-02(IF-AN-02) · 기존 302 / 새 302", "GET /api/orders/if-an-03(IF-AN-03) · 기존 401 / 새 401 — 성공 경로 미확인(오류 401)"]);
        let step = equivalence_next_step(&s, true);
        assert!(step.starts_with("성공 경로 미확인 2개") && step.contains("통과율에 넣지 않았습니다") && step.contains("인증 머리글") && step.contains("아직 견주지 않은 API도 1개"), "{step}");
        // 검토의 재현: 보호된 GET이 모두 양쪽에서 302 → '통과율 100%'·'모두 같은 응답'이라고 하지 않는다
        let all = EquivalenceSummary { total: 3, same: 3, items: vec![item("IF-1", Some(302), Some(302), ""), item("IF-2", Some(302), Some(302), ""), item("IF-3", Some(302), Some(302), "")], ..Default::default() };
        assert_eq!(equivalence_pass_label(&all).as_deref(), Some("동작 비교 통과율 0%(0/3 API · 이름 대조와 따로 셈)"));
        let step = equivalence_next_step(&all, false);
        assert!(!step.contains("모두 기존 시스템과 같은 응답") && step.starts_with("성공 경로 미확인 3개") && !step.contains("아직 견주지 않은"), "{step}");
        // 2xx 로 같으면(201·204 포함) 그대로 '같음'이다. 상태를 모르는 '같음'은 확인한 것으로 보지 않는다
        let ok = EquivalenceSummary { total: 2, same: 2, items: vec![item("IF-1", Some(201), Some(201), ""), item("IF-2", Some(204), Some(204), "")], ..Default::default() };
        assert_eq!(equivalence_counts(&ok), "같음 2 · 다름 0 · 오류 0 / 전체 API 2");
        assert!(equivalence_next_step(&ok, true).contains("모두 기존 시스템과 같은 응답"));
        assert!(equivalence_unconfirmed(&item("IF-X", None, None, "")));
        assert!(!equivalence_unconfirmed(&EquivalenceItem { verdict: "different".into(), ..item("IF-Y", Some(302), Some(200), "") }), "다른 것은 다름으로 센다");
    }

    #[test]
    fn changes_outside_the_code_folder_are_told_after_the_run_and_in_the_discard_box() {
        let out = PipelineOutcome {
            attempts: 1,
            passed: true,
            verify_skipped: true,
            branch: "feedev/task-t-be-1".into(),
            base_branch: "main".into(),
            changed_files: vec!["rebuild/app.js".into()],
            outside_files: vec!["legacy/src/Foo.java".into(), "uploads/a.log".into()],
            commit: Some("abcdef1234".into()),
            diff_stat: "1 file changed".into(),
            ..Default::default()
        };
        // 끝난 알림: 결과 뒤에 코드 폴더 밖 변경의 안내를 한 번만 붙인다
        let msg = finished_notice("T-BE-1", &out, "", true);
        assert!(msg.starts_with("T-BE-1 끝남 (시도 1회 · 리뷰 대기(검증 안 함") && msg.contains("코드 폴더 밖에서 바뀐 파일 2개(legacy/src/Foo.java, uploads/a.log)는 이 태스크의 커밋에 넣지 않고 그대로 두었습니다"), "{msg}");
        assert_eq!(msg.matches("코드 폴더 밖").count(), 1, "{msg}");
        // 실행 기록(서버)에는 짧게 남긴다
        assert!(finish_body_of(&out, 1).check_summary.ends_with("코드 폴더 밖에서 바뀐 파일 2개는 커밋하지 않음(직접 확인)"));
        assert_eq!(finish_body_of(&out, 1).changed_files, ["rebuild/app.js"]);
        // 멈춘 실행도 같은 안내를 붙인다
        let stopped = finished_notice("T-BE-1", &PipelineOutcome { stopped: true, ..out.clone() }, "", false);
        assert!(stopped.contains("구현을 멈췄습니다") && stopped.contains("코드 폴더 밖에서 바뀐 파일 2개") && stopped.ends_with("실행 기록을 서버에 남기지 못했습니다"), "{stopped}");
        // 끝난 로그: 커밋한 파일과 커밋하지 않은 폴더 밖 파일을 나눠 적는다
        let log = changed_log(&out);
        assert!(log.starts_with("=== 바뀐 파일 1개 · 1 file changed (가지 feedev/task-t-be-1, 기준 main) ===\nrebuild/app.js\n=== 코드 폴더 밖에서 바뀐 파일 2개(커밋하지 않음 · 직접 확인) ===\nlegacy/src/Foo.java\nuploads/a.log"), "{log}");
        assert_eq!(changed_log(&PipelineOutcome::default()), "=== 바뀐 파일 없음 ===");
        // 도는 동안의 안내: 저장소를 고치지 않게 한다
        assert!(RUN_REPO_HINT.contains("고치지 마십시오") && RUN_REPO_HINT.contains("코드 폴더 밖"));
        // 커밋하지 않은 변경이 있을 때의 안내: 실제로 일어나는 일(시작 전 확인에서 멈춤)을 말하고, 코드 폴더 밖 변경도 센다고 알린다
        assert!(DIRTY_HINT.contains("[AI 구현+검증]이 시작 전 확인에서 멈춥니다") && DIRTY_HINT.contains("코드 폴더 밖 변경도 셉니다") && !DIRTY_HINT.contains("섞입니다"), "{DIRTY_HINT}");

        // 버리기 확인 창: 함께 없어지는 파일과, 코드 폴더 밖 파일의 경고
        let plan = crate::code_runner::DiscardPlan {
            branch: "feedev/task-t-be-1".into(),
            lost_commits: vec!["abc1234 feedev: T-BE-1 구현".into()],
            lost_files: vec!["legacy/src/Foo.java".into(), "rebuild/app.js".into()],
            outside_files: vec!["legacy/src/Foo.java".into()],
            ..Default::default()
        };
        let (lines, warning) = discard_file_lines(&plan);
        assert_eq!(lines, ["legacy/src/Foo.java (코드 폴더 밖)", "rebuild/app.js"]);
        let warning = warning.unwrap();
        assert!(warning.starts_with("코드 폴더 밖의 파일 1개(legacy/src/Foo.java)의 변경도 함께 없어집니다") && warning.contains("[그만두기]"), "{warning}");
        let many = crate::code_runner::DiscardPlan { lost_files: (0..35).map(|n| format!("rebuild/f{n:02}.js")).collect(), ..Default::default() };
        let (lines, warning) = discard_file_lines(&many);
        assert_eq!((lines.len(), lines.last().map(String::as_str), warning), (31, Some("… 외 5개"), None));
    }

    /// 시험용 코드 저장소(main 가지, 첫 커밋)와, 받은 지시를 무시하고 `script` 를 돌리는 가짜 Claude Code
    fn code_repo_with_agent(name: &str, script: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let dir = temp_dir(name);
        let code = dir.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let ok = std::process::Command::new("/bin/sh")
            .args(["-c", "git init -q -b main && git config user.name 시험 && git config user.email t@example.com && echo base > README.md && git add -A && git commit -q -m init"])
            .current_dir(&code)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let tool = dir.join("fake-claude");
        std::fs::write(&tool, format!("#!/bin/sh\n{script}\necho '끝'\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, code, tool)
    }

    fn job_of(api: crate::client::Api, t: ImplTaskRecord, code: &Path, tool: std::path::PathBuf, guard: &RunningGuard) -> TaskJob {
        let claim = crate::agents::claim_folder(code, &format!("Claude Code 구현({})", t.task_key)).unwrap();
        TaskJob {
            api,
            slug: "p".into(),
            task: t,
            agent_id: "claude",
            program: tool,
            agent_cfg: Default::default(),
            conn: None,
            key: String::new(),
            model_hint: String::new(),
            approval: None,
            code_root: code.to_path_buf(),
            verify_cmd: String::new(),
            retries: 0,
            analysis: None,
            as_is: None,
            prev_base: None,
            claim,
            tool_policy: CodeToolPolicy::WorkspaceWrite,
            agent_timeout: Duration::from_secs(40 * 60),
            live: guard.live.clone(),
        }
    }

    #[test]
    fn the_run_record_keeps_non_ascii_file_names_as_they_are() {
        let (server, seen) = recording_server();
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let (dir, code, tool) = code_repo_with_agent("job-korean", "mkdir -p docs && echo x > docs/설계.md");
        let mut t = task("T-BE-1", "v0.1", "v0.2", "todo", &[]);
        t.id = "t1".into();
        let guard = RunningGuard::claim(&code, &t.task_key, &t.id).unwrap();
        let (_, out, _, recorded) = run_task_job(job_of(api, t, &code, tool, &guard)).unwrap();
        drop(guard);
        assert!(recorded && out.passed, "{}", out.agent_log);
        // 화면 로그와 서버에 남는 실행 기록(changedFiles)에 이름이 그대로 남는다('\354\204…' 꼴이 아니다)
        assert_eq!(out.changed_files, ["docs/설계.md"]);
        assert!(changed_log(&out).ends_with("\ndocs/설계.md"), "{}", changed_log(&out));
        let sent: Vec<String> = seen.try_iter().collect();
        let finish: Vec<&String> = sent.iter().filter(|l| l.starts_with("PATCH /api/projects/p/runs/r1 ")).collect();
        assert_eq!(finish.len(), 1, "{sent:?}");
        assert!(finish[0].contains("\"changedFiles\":[\"docs/설계.md\"]") && !finish[0].contains("\\\\354"), "{}", finish[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_that_could_not_start_leaves_no_running_notice() {
        let (server, seen) = recording_server();
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let (dir, code, tool) = code_repo_with_agent("job-nostart", "mkdir -p src && echo x > src/a.txt");
        // 작업 가지를 준비하지 못한다(태스크 번호에 가지 이름으로 쓸 글자가 없음): 에이전트를 돌리지 않고 오류로 끝난다
        let mut t = task("@@", "v0.1", "v0.2", "todo", &[]);
        t.id = "t1".into();
        let guard = RunningGuard::claim(&code, &t.task_key, &t.id).unwrap();
        let res = run_task_job(job_of(api, t, &code, tool, &guard));
        drop(guard);
        let err = res.as_ref().err().cloned().expect("돌지 못했다");
        assert!(err.contains("작업 가지"), "{err}");
        assert!(!code.join("src/a.txt").exists(), "에이전트를 돌리지 않았다");
        // 화면: '돌리는 중 · [멈추기]' 알림은 지우고 오류 띠만 보인다
        assert_eq!(run_end_banners(&res), (None, Some(err.clone())));
        // 태스크는 '막힘', 실행 기록은 '실패'로 마쳤다
        let sent: Vec<String> = seen.try_iter().collect();
        assert!(sent.iter().any(|l| l.starts_with("PATCH /api/projects/p/tasks/t1 ") && l.contains("\"status\":\"blocked\"")), "{sent:?}");
        assert!(sent.iter().any(|l| l.starts_with("PATCH /api/projects/p/runs/r1 ") && l.contains("\"status\":\"failed\"")), "{sent:?}");
        // 끝난 실행이면 결과 알림을 보이고 오류 띠는 비운다
        let done = (String::from("T-1"), PipelineOutcome { passed: true, verify_skipped: true, attempts: 1, ..Default::default() }, String::new(), true);
        let (notice, error) = run_end_banners(&Ok(done));
        assert!(notice.unwrap().starts_with("T-1 끝남 (시도 1회") && error.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
