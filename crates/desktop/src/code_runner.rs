//! 코드 저장소(`code`)용 다단계 AI 구현·검증 오케스트레이터.
//!
//! 흐름:
//!   1. 시작 전 확인(`preflight`): Git 저장소인지, 커밋하지 않은 변경이 없는지(섞이면 태스크의 변경만 따로 보거나 되돌릴 수 없다).
//!      같은 폴더의 다른 실행은 부르는 쪽이 폴더를 맡아(`agents::claim_folder`) 막는다
//!   2. `.feedev/task-context.json` 컨텍스트 슬라이스 기록(분석 요약 `.feedev/context/analysis.md` 가 있으면 지시문에 알린다, `task_prompt`)
//!      와 에이전트 명령 확인(연결·키·추가 인자). 여기까지 실패하면 가지를 건드리지 않고 멈춘다
//!   3. 작업 가지 준비(`feedev/task-<TASK-KEY>`). 준비하지 못하면 에이전트를 돌리지 않고 까닭을 알린다
//!   4. 코드 에이전트 실행(`agents::plan_code_work_with_policy`: 이 컴퓨터 설정의 실행 정책에 따라 쉘을 주거나 빼고, 제한 시간을 넘기면 끊는다). 실행 파일이 없거나 띄우지 못하면(127·ENOENT) 다시 맡기지 않는다
//!   5. 자동 검증 명령 실행(빌드 파일을 보고 제안한 `mvn -q test` / `npm test` / `cargo test` / `pytest` 등). 명령이 비면 '검증 안 함'으로 남긴다
//!   6. 검증이 실패하면 오류 출력을 컨텍스트로 최대 `max_retries` 회 자동 재시도. 명령 자체가 돌지 않으면(명령 없음 등) 재시도하지 않는다
//!   7. 바뀐 파일을 작업 가지에 커밋하고(에이전트가 다른 가지로 옮겼으면 커밋하지 않는다) 결과(통과 여부, 실행 로그, 바뀐 파일, 실제 가지, 커밋, 마지막 답)를 돌려준다.
//!      커밋에는 코드 폴더 안의 변경만 담는다. 코드 폴더가 큰 저장소의 하위 폴더일 때 그 밖에서 바뀐 파일(사람이 고친 것 등)은 커밋하지 않고 따로 알린다(`outside_files`)
//!
//! 4~7의 진행(단계 · 에이전트와 검증 명령의 출력 줄)은 나오는 대로 `Watch` 로 넘긴다(`agents::run_streaming`).
//! [멈추기](`Watch` 의 손잡이)를 누르면 돌던 에이전트·검증 명령을 끊고, 검증·재시도 없이 7로 간다(결과는 `stopped`: 태스크 '막힘', 실행 기록 '멈춤')
//!
//! 외부 모델로 보내기 전 확인 창은 넘길 맥락 파일(`staged_context_files`)을 민감정보 검사에 넘긴다
//!
//! 끝난 뒤 [바뀐 내용 보기](`commit_stat`)와 [이 태스크 변경 버리기](`discard_plan` → `discard_task_branch`)를 쓴다

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use feedev_core::{ImplTaskRecord, design::review_gate::BundleFile, llm::Connection};

use crate::{
    agents,
    local_settings::{AgentSettings, CodeToolPolicy},
    workspace,
};

#[derive(Debug, Clone)]
pub struct VerifyOutcome {
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub summary: String,
    pub output_tail: String,
}

#[derive(Debug, Clone, Default)]
pub struct PipelineOutcome {
    /// 실제로 일한 가지(끝난 뒤 `HEAD` 의 가지)
    pub branch: String,
    pub attempts: usize,
    /// 마지막 코드를 검증한 결과. 검증 명령이 없었거나 검증까지 가지 못했으면 없다. [멈추기]로 멈췄거나 뒤 시도의 에이전트가 실패했으면
    /// 마지막 코드를 검증하지 않았으므로 없다(앞선 시도의 결과는 로그에 있다)
    pub verify: Option<VerifyOutcome>,
    pub agent_log: String,
    /// 리뷰에 올릴 수 있는지: 에이전트가 잘 끝났고, 검증을 통과했거나 검증 명령이 없다(`verify_skipped`)
    pub passed: bool,
    /// 검증 명령이 비어 검증하지 않았다. '검증 통과'가 아니다
    pub verify_skipped: bool,
    /// 검증 명령 자체가 돌지 않았다(명령 없음, 빌드 파일 없음 등). 에이전트에게 고치라고 넘기지 않았다
    pub command_error: Option<String>,
    /// 이 태스크에서 바뀐 파일(`git status` 기준, 코드 폴더 안의 것). 작업 가지의 커밋에 담는 것이다
    pub changed_files: Vec<String>,
    /// 코드 폴더 밖에서 바뀐 파일(같은 저장소의 다른 폴더). 실행하는 동안 사람이나 다른 도구가 고친 것일 수 있어 커밋하지 않고 알린다
    pub outside_files: Vec<String>,
    /// `git diff --stat` 요약 한 줄
    pub diff_stat: String,
    /// 작업 가지에 남긴 커밋. 바뀐 것이 없거나 커밋하지 못했으면 없다
    pub commit: Option<String>,
    /// 커밋하지 못한 까닭(있으면)
    pub commit_error: Option<String>,
    /// 실행 전에 있던 가지
    pub base_branch: String,
    /// 에이전트가 마지막에 남긴 답(한 일 · 확인하지 못한 것). 실행 기록의 summary 로 보낸다
    pub final_answer: String,
    /// 마지막 에이전트 실행의 종료 코드
    pub agent_exit_code: Option<i32>,
    /// 사용자가 [멈추기]로 멈췄다. 돌던 에이전트·검증 명령을 끊었고, 검증·재시도는 하지 않았다(그때까지 바뀐 파일은 작업 가지에 커밋한다)
    pub stopped: bool,
}

impl PipelineOutcome {
    /// 태스크의 다음 상태
    pub fn task_status(&self) -> &'static str {
        if self.passed { "review" } else { "blocked" }
    }
    /// 태스크 메모에 남길 짧은 검증 결과
    pub fn verify_label(&self) -> &'static str {
        if self.stopped {
            STOPPED_LABEL
        } else if self.command_error.is_some() {
            "검증 명령 오류"
        } else if self.verify_skipped && self.passed {
            "검증 안 함"
        } else if self.passed {
            "검증 통과"
        } else if self.verify.is_some() {
            "검증 실패"
        } else {
            "에이전트 실패"
        }
    }
    /// 화면 알림·실행 기록에 쓸 결과 설명(다음에 할 일 포함). 코드 폴더 밖에서 바뀐 파일이 있으면 커밋하지 않았다고 덧붙인다
    pub fn result_label(&self) -> String {
        let outside = if self.outside_files.is_empty() { String::new() } else { format!(" · 코드 폴더 밖에서 바뀐 파일 {}개는 커밋하지 않음(직접 확인)", self.outside_files.len()) };
        format!("{}{outside}", self.result_head())
    }

    /// `result_label` 에서 코드 폴더 밖 변경의 덧붙임을 뺀 것(화면 알림은 그 안내를 `outside_note` 로 따로 자세히 보인다)
    pub fn result_head(&self) -> String {
        let changed = if self.changed_files.is_empty() { "바뀐 파일 없음".to_string() } else { format!("바뀐 파일 {}개", self.changed_files.len()) };
        let commit = match (&self.commit, &self.commit_error) {
            (Some(c), _) => format!(" · 가지 {} 에 커밋 {}", self.branch, c.chars().take(8).collect::<String>()),
            (None, Some(e)) => format!(" · 커밋하지 못함: {e}"),
            _ => String::new(),
        };
        let what = match (self.command_error.as_ref(), self.passed, self.verify_skipped) {
            _ if self.stopped => format!("{STOPPED_LABEL} — 돌던 에이전트·검증 명령을 끊었고 검증하지 않았습니다"),
            (Some(err), _, _) => format!("검증 명령 오류 — {err}"),
            (None, true, true) => "리뷰 대기(검증 안 함: 검증 명령이 비어 있음)".into(),
            (None, true, false) => "검증 통과 — 리뷰 대기".into(),
            (None, false, _) if self.verify.is_some() => "검증 실패 — 로그를 보고 고치거나 다시 맡기십시오".into(),
            (None, false, _) => "에이전트가 끝까지 일하지 못했습니다 — 로그를 확인하십시오".into(),
        };
        format!("{what} · {changed}{commit}")
    }

    /// 코드 폴더 밖에서 바뀐 파일의 안내(없으면 없다): 무엇이 남았고 다음에 무엇을 하는지
    pub fn outside_note(&self) -> Option<String> {
        outside_note(&self.outside_files)
    }
}

/// 코드 폴더 밖에서 바뀐 파일의 안내. 그 파일은 작업 가지의 커밋에 넣지 않고 그대로 둔다(다음 실행 전 확인이 막으므로 사람이 보게 된다)
pub fn outside_note(files: &[String]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let shown: Vec<&str> = files.iter().take(3).map(String::as_str).collect();
    let more = if files.len() > shown.len() { format!(" 외 {}개", files.len() - shown.len()) } else { String::new() };
    Some(format!(
        "코드 폴더 밖에서 바뀐 파일 {}개({}{more})는 이 태스크의 커밋에 넣지 않고 그대로 두었습니다. 실행하는 동안 사람이나 다른 도구가 고친 것일 수 있으니 직접 확인해 커밋하거나 되돌리십시오. 그대로 두면 다음 [AI 구현+검증] 전 확인에서 멈춥니다",
        files.len(),
        shown.join(", ")
    ))
}

/// [멈추기]로 멈춘 실행의 태스크 메모·커밋 메시지·결과에 쓰는 말
pub const STOPPED_LABEL: &str = "사용자가 멈춤";

/// 에이전트 한 번 실행의 시간 한도
const AGENT_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// 검증 명령 한 번 실행의 시간 한도
const VERIFY_TIMEOUT: Duration = Duration::from_secs(300);

/// 파이프라인이 도는 동안 화면에 넘기는 것
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// 지금 하는 일(예: 'Claude Code 일하는 중 · 시도 1/2', '검증 명령 실행 중 · mvn -q test'). 화면의 진행 띠에 보인다
    Stage(String),
    /// 진행 줄 하나: 단계 표시 · 에이전트 출력 · 검증 명령 출력. 나오는 대로 넘긴다
    Line(String),
}

/// 파이프라인을 지켜보는 쪽: 진행을 나오는 대로 받고, [멈추기]로 멈추게 한다
pub struct Watch {
    stop: agents::WorkHandle,
    sink: Box<dyn Fn(Progress) + Send + Sync>,
}

impl Watch {
    /// `stop` 을 누르면 돌던 에이전트·검증 명령을 끊고 다음 단계(검증·재시도)로 가지 않는다. `sink` 는 파이프라인이 도는 줄기에서 진행을 받는다
    pub fn new(stop: agents::WorkHandle, sink: impl Fn(Progress) + Send + Sync + 'static) -> Self {
        Self { stop, sink: Box::new(sink) }
    }

    /// 진행을 받지 않고 멈추지도 않는다(한 번 돌리고 결과만 볼 때. 시험이 쓴다)
    #[cfg(test)]
    pub fn quiet() -> Self {
        Self::new(agents::WorkHandle::default(), |_| {})
    }

    /// [멈추기]를 눌렀는지
    pub fn stopped(&self) -> bool {
        self.stop.is_stopped()
    }

    /// 진행 줄 하나를 넘긴다
    pub fn line(&self, text: impl Into<String>) {
        (self.sink)(Progress::Line(text.into()));
    }

    /// 지금 하는 일을 넘긴다
    pub fn stage(&self, text: impl Into<String>) {
        (self.sink)(Progress::Stage(text.into()));
    }
}

/// 실행 로그에 남기고 화면에도 바로 흘린다
fn note(logs: &mut Vec<String>, watch: &Watch, line: impl Into<String>) {
    let line = line.into();
    watch.line(line.clone());
    logs.push(line);
}

/// 글의 끝부분 `max` 글자
fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count > max { text.chars().skip(count - max).collect() } else { text.to_string() }
}

/// 태스크의 최소 컨텍스트 슬라이스를 바탕으로 코드 에이전트 지시문을 조립한다
pub fn task_coding_prompt(task: &ImplTaskRecord, retry_error: Option<&str>) -> String {
    let refs = if task.refs.is_empty() { "-".to_string() } else { task.refs.join(", ") };
    let base = format!(
        "할 일: 구현 태스크 {key} [{layer}] — {title}\n\
         설명: {desc}\n\
         대상 설계 번호: {refs}\n\n\
         규칙:\n\
         1. `.feedev/task-context.json` 에 이 태스크에 필요한 설계 명세(OpenAPI/DDL/엔티티/규칙/화면)를 담아 두었다. 먼저 읽고 정확히 구현하라.\n\
         2. 구현한 코드와 테스트 파일 상단 또는 핸들러 주석에 `// @feedev {refs}` 형태로 설계 번호를 남겨 양방향 추적이 되게 하라.\n\
         3. 실제 개인정보·비밀키를 넣지 말고 예시 값만 사용하라.\n\
         4. 구현 후 자동 테스트가 통과하도록 단위/계약 테스트도 함께 작성·갱신하라.",
        key = task.task_key,
        layer = task.layer,
        title = task.title,
        desc = task.description,
    );
    match retry_error {
        Some(err) if !err.trim().is_empty() => format!(
            "{base}\n\n직전 검증 실행이 실패했다. 아래 오류를 분석해 고친 뒤 다시 통과시켜라:\n```\n{}\n```",
            err.chars().take(4000).collect::<String>()
        ),
        _ => base,
    }
}

/// 지정된 코드 폴더에서 검증 명령(빌드·린트·테스트)을 시간 제한 내에 실행한다
pub fn run_verify_command(code_root: &Path, command: &str, timeout: Duration) -> VerifyOutcome {
    let cmd_str = command.trim();
    if cmd_str.is_empty() {
        return empty_verify_command();
    }
    let started = Instant::now();
    let dirs = agents::search_dirs();
    let shell = Path::new("/bin/sh");
    let args = vec!["-c".to_string(), cmd_str.to_string()];
    let out = agents::run(shell, &args, &[], code_root, &dirs, timeout);
    verify_outcome(cmd_str, &out, started.elapsed().as_millis() as i64)
}

/// `run_verify_command` 와 같되, 출력을 나오는 대로 `watch` 에 흘리고 [멈추기]를 누르면 명령을 끊는다(파이프라인의 검증 단계)
fn run_verify_command_watched(code_root: &Path, command: &str, timeout: Duration, watch: &Watch) -> VerifyOutcome {
    let cmd_str = command.trim();
    if cmd_str.is_empty() {
        return empty_verify_command();
    }
    let started = Instant::now();
    let dirs = agents::search_dirs();
    let shell = Path::new("/bin/sh");
    let args = vec!["-c".to_string(), cmd_str.to_string()];
    let out = agents::run_streaming(shell, &args, &[], code_root, &dirs, timeout, &watch.stop, agents::parse_plain_events, &mut |event| {
        if let agents::WorkEvent::Line(line) = event {
            watch.line(line);
        }
    });
    verify_outcome(cmd_str, &out, started.elapsed().as_millis() as i64)
}

/// 검증 명령이 비었을 때의 결과
fn empty_verify_command() -> VerifyOutcome {
    VerifyOutcome { passed: false, exit_code: None, duration_ms: 0, summary: "실행할 검증 명령이 비어 있습니다".into(), output_tail: String::new() }
}

/// 검증 명령을 돌린 결과: 통과 여부·종료 코드·걸린 때·요약 한 줄·출력 끝 60줄
fn verify_outcome(cmd_str: &str, out: &agents::RunOutput, duration_ms: i64) -> VerifyOutcome {
    let lines: Vec<&str> = out.output.lines().collect();
    let tail = lines[lines.len().saturating_sub(60)..].join("\n");
    let summary = if out.ok {
        format!("검증 통과 ({:.1}초): {cmd_str}", duration_ms as f64 / 1000.0)
    } else if out.timed_out {
        format!("시간 초과 ({:.0}초): {cmd_str}", duration_ms as f64 / 1000.0)
    } else {
        format!("검증 실패 (종료 코드 {}): {cmd_str}", out.code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()))
    };
    VerifyOutcome { passed: out.ok, exit_code: out.code, duration_ms, summary, output_tail: tail }
}

/// 빌드 파일 → 검증 명령(차례대로 본다). 명령과 그 근거 파일을 함께 돌려준다
fn verify_basis(code_root: &Path) -> Option<(&'static str, &'static str)> {
    let has = |name: &str| code_root.join(name).is_file();
    if has("pom.xml") {
        return Some((if has("mvnw") { "./mvnw -q test" } else { "mvn -q test" }, "pom.xml"));
    }
    for file in ["build.gradle.kts", "build.gradle"] {
        if has(file) {
            return Some((if has("gradlew") { "./gradlew test" } else { "gradle test" }, file));
        }
    }
    [("package.json", "npm test"), ("Cargo.toml", "cargo test"), ("pyproject.toml", "pytest"), ("requirements.txt", "pytest"), ("setup.py", "pytest"), ("go.mod", "go test ./...")]
        .into_iter()
        .find(|(file, _)| has(file))
        .map(|(file, cmd)| (cmd, file))
}

/// 코드 폴더의 빌드 파일을 보고 검증 명령을 제안한다(정해 둔 기본값 없이). 알 수 없으면 없다.
/// [구현 · 추적]이 검증 명령 칸의 기본값으로 쓴다(근거 파일은 `verify_command_reason`)
pub fn suggest_verify_command(code_root: &Path) -> Option<&'static str> {
    verify_basis(code_root).map(|(cmd, _)| cmd)
}

/// `suggest_verify_command` 가 그 명령을 고른 근거 파일(예: `pom.xml`)
pub fn verify_command_reason(code_root: &Path) -> Option<&'static str> {
    verify_basis(code_root).map(|(_, file)| file)
}

/// 검증 명령 자체가 이 폴더에서 돌지 않은 경우의 까닭. 코드를 고쳐서 풀 문제가 아니라 에이전트에게 넘기지 않는다
pub fn verify_command_problem(command: &str, v: &VerifyOutcome) -> Option<String> {
    if v.passed {
        return None;
    }
    let out = v.output_tail.to_lowercase();
    let first = command.split_whitespace().next().unwrap_or(command);
    let why = if v.exit_code == Some(127) || out.contains("command not found") || out.contains(&format!("{first}: not found")) {
        format!("명령 '{first}' 을(를) 찾지 못했습니다")
    } else if v.exit_code == Some(126) {
        format!("명령 '{first}' 을(를) 실행할 수 없습니다(권한)")
    } else if out.contains("enoent") && out.contains("package.json") {
        "이 폴더에 package.json 이 없습니다(Node 프로젝트가 아님)".into()
    } else if out.contains("there is no pom in this directory") {
        "이 폴더에 pom.xml 이 없습니다(Maven 프로젝트가 아님)".into()
    } else if out.contains("does not contain a gradle build") {
        "이 폴더에 Gradle 빌드 파일이 없습니다".into()
    } else if out.contains("could not find `cargo.toml`") {
        "이 폴더에 Cargo.toml 이 없습니다".into()
    } else if v.exit_code.is_none() && v.summary.starts_with("실행할 검증 명령이 비어") {
        "검증 명령이 비어 있습니다".into()
    } else {
        return None;
    };
    Some(format!("{why}. 코드 문제가 아니라서 에이전트에게 고치라고 넘기지 않았습니다. 검증 명령을 고친 뒤 [검증 명령만 실행]으로 먼저 확인하십시오"))
}

/// git 명령 하나. 메시지가 로케일에 따라 바뀌지 않게(LC_ALL=C) 돌리고, 터미널에 묻지 않는다
fn git_command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(test)]
    tests::apply_git_env(&mut cmd);
    cmd
}

fn git_toplevel(code_root: &Path) -> Option<PathBuf> {
    let out = git_command(code_root).args(["rev-parse", "--show-toplevel"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// `.feedev/`(맥락·체크포인트)를 그 저장소에서만 무시하게 한다(저장소의 .gitignore 는 건드리지 않는다)
fn ensure_feedev_excluded_from_git(git_root: &Path) {
    let exclude = git(git_root, &["rev-parse", "--git-path", "info/exclude"])
        .map(PathBuf::from)
        .map(|p| if p.is_absolute() { p } else { git_root.join(p) })
        .unwrap_or_else(|_| git_root.join(".git/info/exclude"));
    let cur = fs::read_to_string(&exclude).unwrap_or_default();
    if !cur.lines().any(|l| l.trim() == ".feedev/" || l.trim() == ".feedev") {
        if let Some(parent) = exclude.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let head = cur.trim_end();
        let _ = fs::write(&exclude, if head.is_empty() { ".feedev/\n".to_string() } else { format!("{head}\n.feedev/\n") });
    }
}

/// git 을 돌려 표준 출력을 받는다. 실패하면 git 이 남긴 마지막 오류 줄을 돌려준다.
/// 파일 이름은 그대로 읽는다(`core.quotePath=false`: 한글 등 비ASCII 이름이 '\354\204…' 꼴로 바뀌지 않게)
fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = git_command(root).args(["-c", "core.quotePath=false"]).args(args).output().map_err(|_| "git 을 실행하지 못했습니다(설치 확인)".to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("git 이 오류로 끝났습니다").chars().take(300).collect())
    }
}

/// 지금 가지 이름(첫 커밋 전이어도 읽는다)
fn current_branch(root: &Path) -> String {
    git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).or_else(|_| git(root, &["rev-parse", "--abbrev-ref", "HEAD"])).unwrap_or_default()
}

/// 커밋하지 않은 변경(추적하지 않는 새 파일 포함, .gitignore 와 .feedev/ 는 뺀다). 경로는 저장소 맨 위 기준이고, 한글 등 비ASCII 이름도 그대로 읽는다
fn uncommitted(root: &Path) -> Vec<String> {
    changes(root).into_iter().map(|(path, _)| path).collect()
}

/// 커밋하지 않은 변경 하나하나: (경로, 이름을 바꿨으면 원래 이름). `uncommitted` 와 같은 목록이다
fn changes(root: &Path) -> Vec<(String, Option<String>)> {
    git(root, &["status", "--porcelain", "-z", "--untracked-files=all"]).map(|out| porcelain_entries(&out)).unwrap_or_default()
}

/// `git status --porcelain -z` 의 출력에서 (경로, 원래 이름)을 꺼낸다(칸마다 NUL 로 끝나고 이름을 감싸거나 바꾸지 않는다).
/// 이름 바꿈(R)은 그 뒤에 따로 오는 원래 이름도 함께 돌려준다. 복사(C)의 원래 이름은 바뀌지 않았으므로 건너뛰기만 한다
fn porcelain_entries(out: &str) -> Vec<(String, Option<String>)> {
    let mut entries = Vec::new();
    let mut fields = out.split('\0');
    while let Some(entry) = fields.next() {
        let (Some(xy), Some(path)) = (entry.get(..2), entry.get(3..)) else { continue };
        let orig = if xy.contains('R') || xy.contains('C') { fields.next().filter(|_| xy.contains('R')).map(str::to_string) } else { None };
        if !path.is_empty() {
            entries.push((path.to_string(), orig.filter(|o| !o.is_empty())));
        }
    }
    entries
}

/// 코드 폴더가 저장소 맨 위에서 어디에 있는지(`rebuild/` 꼴, 맨 위면 빈 글). 알 수 없으면 없다
fn folder_prefix(code_root: &Path) -> Option<String> {
    git(code_root, &["rev-parse", "--show-prefix"]).ok()
}

/// 저장소 맨 위 기준 변경들을 코드 폴더(`prefix`) 안의 것과 밖의 것으로 나눈다. 코드 폴더가 저장소 맨 위면 모두 안이다.
/// 이름 바꿈이 코드 폴더 경계를 넘으면 원래 이름도 그쪽에 센다(밖에서 지워진 원래 파일은 커밋하지 않으므로 알려야 한다)
fn split_by_folder(changes: Vec<(String, Option<String>)>, prefix: &str) -> (Vec<String>, Vec<String>) {
    let (mut inside, mut outside) = (Vec::new(), Vec::new());
    for (path, orig) in changes {
        let here = path.starts_with(prefix);
        if let Some(orig) = orig.filter(|o| o.starts_with(prefix) != here) {
            if here { outside.push(orig) } else { inside.push(orig) }
        }
        if here { inside.push(path) } else { outside.push(path) }
    }
    (inside, outside)
}

/// 태스크의 작업 가지 이름(`feedev/task-<key 소문자>`). 번호에 쓸 글자가 없으면 없다
pub fn task_branch_name(task_key: &str) -> Option<String> {
    let clean: String = task_key.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    (!clean.is_empty()).then(|| format!("{TASK_BRANCH_PREFIX}{}", clean.to_ascii_lowercase()))
}

/// 이 도구가 만드는 작업 가지의 머리. [이 태스크 변경 버리기]는 이 이름의 가지만 지운다
pub const TASK_BRANCH_PREFIX: &str = "feedev/task-";

/// 그 이름의 가지가 이 코드 폴더(의 저장소)에 있는지
pub fn local_branch_exists(code_root: &Path, branch: &str) -> bool {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return false;
    }
    git_toplevel(code_root).is_some_and(|root| git(&root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok())
}

/// 에이전트를 띄우기 전에 확인한다: Git 저장소인지, 커밋하지 않은 변경이 없는지(섞이면 태스크의 변경만 따로 보거나 되돌릴 수 없다).
/// 괜찮으면 저장소 맨 위 폴더를 돌려준다. 화면은 태스크를 '진행 중'으로 바꾸기 전에 이것을 먼저 부른다
pub fn preflight(code_root: &Path) -> Result<PathBuf, String> {
    if !code_root.is_dir() {
        return Err("로컬 코드 저장소 폴더가 없습니다".into());
    }
    let git_root = git_toplevel(code_root).ok_or("이 코드 폴더는 Git 저장소가 아닙니다. AI가 고친 코드를 태스크마다 따로 보고 되돌릴 수 있도록 `git init` 과 첫 커밋을 한 뒤 다시 실행하십시오")?;
    ensure_feedev_excluded_from_git(&git_root);
    let dirty = uncommitted(&git_root);
    if !dirty.is_empty() {
        return Err(dirty_message(&dirty, folder_prefix(code_root).as_deref()));
    }
    Ok(git_root)
}

/// 시작 전 확인이 커밋하지 않은 변경으로 멈출 때의 글. 확인은 저장소 전체를 보므로, 코드 폴더 밖의 파일(앞 실행이 커밋하지 않고 남긴 것 등)이 섞여 있으면
/// '코드 폴더에'라고 하지 않고 그 파일을 앞에 보인다. `prefix` 는 저장소 맨 위에서 본 코드 폴더(`rebuild/` 꼴, 맨 위면 빈 글)다
fn dirty_message(dirty: &[String], prefix: Option<&str>) -> String {
    let is_outside = |f: &String| prefix.is_some_and(|p| !p.is_empty() && !f.starts_with(p));
    let outside = dirty.iter().filter(|f| is_outside(f)).count();
    let sample = dirty.iter().filter(|f| is_outside(f)).chain(dirty.iter().filter(|f| !is_outside(f))).take(3).cloned().collect::<Vec<_>>().join(", ");
    if outside == 0 {
        format!("코드 폴더에 커밋하지 않은 변경이 {}개 있습니다(예: {sample}). 이 태스크의 변경과 섞이지 않게 커밋하거나 치운 뒤 다시 실행하십시오", dirty.len())
    } else {
        format!(
            "코드 폴더와 같은 저장소에 커밋하지 않은 변경이 {}개 있습니다(예: {sample}). 그 가운데 {outside}개는 코드 폴더 밖의 파일입니다(앞 실행이 커밋하지 않고 남긴 것일 수 있습니다). 이 태스크의 변경과 섞이지 않게 직접 확인해 커밋하거나 되돌린 뒤 다시 실행하십시오",
            dirty.len()
        )
    }
}

/// 코드 저장소가 Git 저장소이면 작업용 가지(`feedev/task-<KEY>`)를 준비한다(기준 가지 보호).
/// 이미 같은 이름의 작업 가지가 있으면 기존 로컬 커밋을 보존한 채 그 가지로 전환(`git checkout`)하고,
/// 새 가지일 때만 현재 HEAD 기준으로 가지를 생성해 선행 DAG 태스크의 커밋을 잃지 않는다.
/// 준비하지 못하면(Git 저장소가 아님, 전환 충돌 등) 까닭을 돌려준다. 그때는 에이전트를 돌리지 않는다
pub fn ensure_task_branch(code_root: &Path, task_key: &str) -> Result<String, String> {
    let branch = task_branch_name(task_key).ok_or("태스크 번호가 비어 작업 가지 이름을 정하지 못했습니다")?;
    let git_root = git_toplevel(code_root).ok_or("코드 폴더가 Git 저장소가 아니라 작업 가지를 만들지 못했습니다")?;
    ensure_feedev_excluded_from_git(&git_root);
    let exists = git(&git_root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
    let switched = if exists { git(&git_root, &["checkout", &branch]) } else { git(&git_root, &["checkout", "-b", &branch]) };
    switched.map_err(|e| format!("작업 가지 {branch} 로 옮기지 못해 에이전트를 돌리지 않았습니다: {e}"))?;
    let now = current_branch(&git_root);
    if now != branch {
        return Err(format!("작업 가지 {branch} 로 옮기지 못했습니다(지금 가지: {now}). 에이전트를 돌리지 않았습니다"));
    }
    Ok(branch)
}

/// `.feedev/task-context.json` 에 쓰는 내용
fn task_context_json(task: &ImplTaskRecord) -> serde_json::Value {
    serde_json::json!({
        "taskKey": task.task_key,
        "layer": task.layer,
        "title": task.title,
        "description": task.description,
        "refs": task.refs,
        "dependsOn": task.depends_on,
        "contextSlice": task.context_slice,
    })
}

/// 구현 태스크의 맥락(`.feedev/task-context.json`)을 코드 폴더에 쓴다. [지시문 복사]로 밖에서 돌릴 때도 먼저 부른다
pub fn write_task_context(code_root: &Path, task: &ImplTaskRecord) -> Result<PathBuf, String> {
    let ctx_dir = code_root.join(".feedev");
    fs::create_dir_all(&ctx_dir).map_err(|e| format!(".feedev 폴더를 만들지 못했습니다: {e}"))?;
    let path = ctx_dir.join("task-context.json");
    // 밖의 도구로 돌릴 때도 맥락 파일이 커밋에 섞이지 않게 한다
    if let Some(git_root) = git_toplevel(code_root) {
        ensure_feedev_excluded_from_git(&git_root);
    }
    fs::write(&path, task_context_text(task)).map_err(|e| format!("태스크 맥락을 쓰지 못했습니다: {e}"))?;
    Ok(path)
}

/// `.feedev/task-context.json` 에 쓰는 글
pub fn task_context_text(task: &ImplTaskRecord) -> String {
    serde_json::to_string_pretty(&task_context_json(task)).unwrap_or_default()
}

/// 태스크 맥락 파일의 크기(확인 창에 보인다)
pub fn task_context_bytes(task: &ImplTaskRecord) -> usize {
    task_context_text(task).len()
}

/// 이 실행이 코드 폴더에 두고 에이전트에게 넘기는 맥락 파일: 태스크 맥락 · 분석 요약 · AS-IS 원본 사본(`write_task_context`·`write_analysis_context` 가 쓰는 것과 같다).
/// 외부 모델로 보내기 전에 민감정보 검사(`review_gate::scan_outgoing`)에 넘긴다. 코드 폴더에 원래 있던 파일은 들어 있지 않다
pub fn staged_context_files(task: &ImplTaskRecord, analysis: Option<&workspace::AnalysisContext>) -> Vec<BundleFile> {
    let mut files = vec![BundleFile { path: ".feedev/task-context.json".into(), bytes: task_context_text(task).into_bytes() }];
    if let Some(a) = analysis {
        files.extend(a.scan_files());
    }
    files
}

/// 최근 분석 결과(`.feedev/context/analysis.md`)와 분석이 가리키는 AS-IS 원본 사본을 코드 폴더에 둔다. 원본 사본 수를 돌려준다.
/// 앞서 둔 요약·사본은 지우고 새로 쓴다(지난 분석의 사본이 섞이지 않게).
/// [구현 · 추적](develop_page)이 [AI 구현+검증]·[지시문 복사] 전에 부른다
pub fn write_analysis_context(code_root: &Path, analysis: &workspace::AnalysisContext) -> Result<usize, String> {
    clear_analysis_context(code_root)?;
    if let Some(git_root) = git_toplevel(code_root) {
        ensure_feedev_excluded_from_git(&git_root);
    }
    workspace::stage_analysis(&code_root.join(".feedev/context"), analysis).map(|(_, copies)| copies)
}

/// 코드 폴더에 둔 분석 요약과 AS-IS 사본을 지운다. '분석 결과를 AI 맥락으로 넘기기'를 끈 채 맡길 때 지난 요약을 에이전트가 읽지 않게 한다
pub fn clear_analysis_context(code_root: &Path) -> Result<(), String> {
    let ctx = code_root.join(".feedev/context");
    let md = ctx.join("analysis.md");
    if md.exists() {
        fs::remove_file(&md).map_err(|e| format!("지난 분석 요약을 지우지 못했습니다: {e}"))?;
    }
    let asis = ctx.join("asis");
    if asis.exists() {
        fs::remove_dir_all(&asis).map_err(|e| format!("지난 AS-IS 사본을 지우지 못했습니다: {e}"))?;
    }
    Ok(())
}

/// 분석 요약 안내 글. `with_copies` 는 AS-IS 원본 사본(`.feedev/context/asis/`)도 두었는지
fn analysis_note_text(with_copies: bool) -> String {
    let copies = if with_copies { " 분석이 가리키는 기존 코드(AS-IS)의 원본 사본은 `.feedev/context/asis/` 에 있다. 근거가 된 '파일:줄'은 이 사본에서 확인한다." } else { "" };
    format!(
        "\n\n기존 코드(AS-IS) 분석 요약은 `.feedev/context/analysis.md` 에 있다. `.feedev/task-context.json` 과 함께 먼저 읽고, 등급별 위험·규칙 후보와 '이 분석이 보지 않은 것'을 확인한 뒤 옮기는 동작이 기존과 같게 구현하라. 분석이 보지 않은 범위는 추측해 채우지 말고 마지막 답에 '확인하지 못한 것'으로 남겨라.{copies} `.feedev/` 안의 파일은 고치지 않는다."
    )
}

/// 코드 폴더에 분석 요약이 있으면 지시문에 알린다
fn analysis_note(code_root: &Path) -> Option<String> {
    let ctx = code_root.join(".feedev/context");
    ctx.join("analysis.md").is_file().then(|| analysis_note_text(ctx.join("asis").is_dir()))
}

/// 에이전트에게 줄 지시문의 글자 수(확인 창과 승인 기록에 보인다). `analysis_copies` 는 분석 요약을 함께 넘길 때의 AS-IS 원본 사본 수
pub fn task_prompt_chars(task: &ImplTaskRecord, analysis_copies: Option<usize>) -> usize {
    task_coding_prompt(task, None).chars().count() + analysis_copies.map(|n| analysis_note_text(n > 0).chars().count()).unwrap_or(0)
}

/// 에이전트에게 실제로 주는 지시문: 태스크 지시문 + (코드 폴더에 분석 요약이 있으면) 그 안내.
/// [AI 구현+검증]과 [지시문 복사]가 같은 글을 쓴다
pub fn task_prompt(code_root: Option<&Path>, task: &ImplTaskRecord, retry_error: Option<&str>) -> String {
    let note = code_root.and_then(analysis_note).unwrap_or_default();
    format!("{}{note}", task_coding_prompt(task, retry_error))
}

/// 코드 폴더 없이 복사할 때의 지시문: 맥락 파일을 쓸 곳이 없으므로 맥락 조각을 지시문 안에 함께 싣는다
pub fn task_prompt_inline(task: &ImplTaskRecord) -> String {
    let ctx = task_context_text(task);
    task_coding_prompt(task, None).replacen(
        "`.feedev/task-context.json` 에 이 태스크에 필요한 설계 명세(OpenAPI/DDL/엔티티/규칙/화면)를 담아 두었다. 먼저 읽고 정확히 구현하라.",
        "아래 '태스크 맥락'에 이 태스크에 필요한 설계 명세(OpenAPI/DDL/엔티티/규칙/화면)를 담았다. 먼저 읽고 정확히 구현하라.",
        1,
    ) + &format!("\n\n태스크 맥락(task-context.json):\n```json\n{ctx}\n```")
}

/// git 이 커밋할 이름·메일을 정하지 못할 때 채우는 FEEDEV 이름·메일. 빠진 쪽만 채우려고 이름만, 메일만, 둘 다의 차례로 해 본다
const FEEDEV_IDENTITY: [&[&str]; 3] = [&["-c", "user.name=FEEDEV"], &["-c", "user.email=feedev@localhost"], &["-c", "user.name=FEEDEV", "-c", "user.email=feedev@localhost"]];

/// git 이 (`extra` 설정을 더해) 작성자·커미터의 이름·메일을 정하는지. git commit 과 같은 기준(`git var`)이다:
/// git 설정이나 GIT_AUTHOR_*·GIT_COMMITTER_* 환경 변수에 없으면 컴퓨터 사용자 이름·호스트 이름으로 짐작하고, user.useConfigOnly 이거나 짐작하지 못하면 거절한다
fn commit_identity_ok(git_root: &Path, extra: &[&str]) -> bool {
    ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"].into_iter().all(|var| git(git_root, &[extra, &["var", var]].concat()).is_ok())
}

/// git 이 더 채우지 않아도 커밋할 이름·메일을 정한다(설정한 것이든 짐작한 것이든)
fn commit_identity_given(git_root: &Path) -> bool {
    commit_identity_ok(git_root, &[])
}

/// 커밋에 덧붙일 이름·메일 설정. git 이 스스로 정하면 없다(설정한 이름·메일이나 git 이 짐작한 것을 그대로 쓴다).
/// git 이 커밋을 거절할 때만 빠진 쪽을 FEEDEV 이름·메일로 채운다(있는 쪽은 그대로 둔다). git 의 오류 글은 읽지 않는다(판과 컴퓨터에 따라 다르다)
fn commit_identity(git_root: &Path) -> &'static [&'static str] {
    if commit_identity_given(git_root) {
        return &[];
    }
    FEEDEV_IDENTITY.into_iter().find(|extra| commit_identity_ok(git_root, extra)).unwrap_or(FEEDEV_IDENTITY[2])
}

/// 바뀐 파일을 작업 가지에 커밋한다. 커밋한 번호를 돌려준다. git 이 이름·메일을 정하지 못해 커밋을 거절하면 처음부터 빠진 쪽을 FEEDEV 이름·메일로 채운다(`commit_identity`).
/// `folder` 는 저장소 맨 위에서 본 코드 폴더(`rebuild/` 꼴, 맨 위면 빈 글)다. 그 안의 변경만 담고, 밖의 변경은 이미 올려 둔(staged) 것까지 커밋하지 않는다
fn commit_task(git_root: &Path, folder: &str, message: &str) -> Result<String, String> {
    // 폴더 이름의 `*`·`[` 같은 글자를 패턴으로 읽지 않는다
    let only: &[&str] = if folder.is_empty() { &[] } else { &["--", folder] };
    git(git_root, &[&["--literal-pathspecs", "add", "-A"][..], only].concat())?;
    let identity = commit_identity(git_root);
    git(git_root, &[identity, &["--literal-pathspecs", "commit", "-q", "-m", message], only].concat())?;
    git(git_root, &["rev-parse", "HEAD"])
}

/// 한 번에 커밋하기에는 바뀐 파일이 너무 많다(빌드 결과물이 .gitignore 에 없을 때 흔하다)
const MAX_COMMIT_FILES: usize = 500;

/// 실행 기록에 남길 마지막 답의 길이 상한(실행 기록 본문에 싣는 상한과 같음. 서버 summary 칸은 이보다 길게 받는다)
const MAX_ANSWER: usize = 4000;

/// 에이전트 출력에서 마지막 답을 꺼낸다. 사건 줄(JSON)로 내는 도구는 그 안의 마지막 답을, 아니면 출력의 끝부분(사람이 읽는 줄)을 쓴다
fn final_answer_of(agent_id: &str, output: &str) -> String {
    let parse = agents::event_parser(agent_id);
    let (mut last, mut shown) = (None, Vec::new());
    for event in output.lines().flat_map(parse) {
        match event {
            agents::WorkEvent::Final(text) => last = Some(text),
            agents::WorkEvent::Line(line) => shown.push(line),
            _ => {}
        }
    }
    // 사건의 마지막 답은 `agents` 가 이미 줄였다(앞부분을 남긴다). 사건이 없으면 출력의 끝부분을 남긴다
    last.unwrap_or_else(|| limit_answer(if shown.is_empty() { output.trim().to_string() } else { shown.join("\n") }))
}

/// 실행 기록에 남길 길이(`MAX_ANSWER`)로 마지막 답을 줄인다(끝부분을 남긴다)
fn limit_answer(text: String) -> String {
    let count = text.chars().count();
    if count > MAX_ANSWER { format!("…{}", text.chars().skip(count - MAX_ANSWER).collect::<String>()) } else { text }
}

/// 에이전트 출력 가운데 로그에 남기려고 들고 있는 줄 수(로그에는 끝 3000자만 남는다). 넘으면 오래된 줄을 버린다
const MAX_SHOWN_LINES: usize = 3000;

/// 에이전트 자체를 띄우지 못했다(실행 파일 없음·실행 권한 없음). 다시 맡겨도 같으므로 재시도하지 않는다
fn agent_cannot_start(run_out: &agents::RunOutput) -> bool {
    !run_out.ok && (matches!(run_out.code, Some(126 | 127)) || (run_out.code.is_none() && !run_out.timed_out && (run_out.output.starts_with("실행 파일이 없습니다") || run_out.output.starts_with("실행하지 못했습니다"))))
}

/// 태스크 1건에 대해 `시작 전 확인 → 컨텍스트 스테이징 → 에이전트 명령 확인 → 가지 준비 → AI 코딩 → 검증 실행 → 실패 시 자동 재시도 → 커밋` 파이프라인을 돌린다.
/// `claim` 은 이 코드 폴더를 맡았다는 표다. 부르는 쪽이 먼저 맡아(같은 폴더에 다른 에이전트가 있으면 그 자리에서 알리게) 넘기고, 파이프라인이 끝날 때까지 들고 있는다.
/// `watch` 는 진행(단계 · 에이전트와 검증 명령의 출력 줄)을 나오는 대로 받고, [멈추기]를 누르면 돌던 에이전트·검증 명령을 끊는다.
/// 멈추면 검증·재시도를 하지 않고, 그때까지 바뀐 파일을 작업 가지에 커밋한 뒤 `stopped` 로 돌려준다(태스크는 '막힘', 실행 기록은 '멈춤').
/// 오류(`Err`)는 작업 가지로 옮기기 전에만 돌려준다. 가지를 옮긴 뒤의 실패는 결과(`PipelineOutcome`)의 로그에 남긴다(지금 가지와 기록이 어긋나지 않게)
///
/// 기본 실행 정책(작업 공간 쓰기 + 빌드·테스트 허용)과 기본 제한 시간(`AGENT_TIMEOUT`)으로 돌린다. 앱 화면은 이 컴퓨터 설정의 정책을 넘기는 `run_task_pipeline_with_policy` 를 쓴다
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub fn run_task_pipeline(
    code_root: &Path,
    task: &ImplTaskRecord,
    agent_id: &'static str,
    program: &Path,
    agent_settings: &AgentSettings,
    llm: Option<(&Connection, &str)>,
    verify_cmd: &str,
    max_retries: usize,
    claim: agents::FolderClaim,
    watch: &Watch,
) -> Result<PipelineOutcome, String> {
    run_task_pipeline_with_policy(code_root, task, agent_id, program, agent_settings, llm, verify_cmd, max_retries, claim, watch, CodeToolPolicy::WorkspaceWrite, AGENT_TIMEOUT)
}

/// `run_task_pipeline` 과 같은 파이프라인을 실행 정책(`CodeToolPolicy`)과 에이전트 한 번 실행의 제한 시간을 정해 돌린다.
/// `StrictEditOnly` 이면 에이전트는 쉘(Bash) 없이 파일만 고치고, 검증 명령은 파이프라인이 따로 돌린다
#[allow(clippy::too_many_arguments)]
pub fn run_task_pipeline_with_policy(
    code_root: &Path,
    task: &ImplTaskRecord,
    agent_id: &'static str,
    program: &Path,
    agent_settings: &AgentSettings,
    llm: Option<(&Connection, &str)>,
    verify_cmd: &str,
    max_retries: usize,
    claim: agents::FolderClaim,
    watch: &Watch,
    policy: CodeToolPolicy,
    agent_timeout: Duration,
) -> Result<PipelineOutcome, String> {
    // 표는 이 함수가 끝날 때(에이전트·검증·커밋을 모두 마친 뒤) 놓인다
    if !claim.covers(code_root) {
        return Err("이 코드 폴더를 맡지 않은 채 구현을 돌리려 했습니다. 다시 실행하십시오".into());
    }
    let def = agents::agent(agent_id).ok_or_else(|| format!("알 수 없는 에이전트입니다: {agent_id}"))?;
    watch.stage("시작 전 확인 중(Git 상태 · 태스크 맥락)");
    let git_root = preflight(code_root)?;
    // 저장소 맨 위에서 본 코드 폴더(`rebuild/` 꼴). 커밋을 이 폴더 안으로 한정한다. 에이전트가 폴더를 지우거나 옮겨도 그 자리는 같으므로 돌리기 전에 읽어 둔다
    let folder = folder_prefix(code_root);
    // 맥락 파일은 가지를 옮기기 전에 쓴다(.feedev/ 는 Git 이 보지 않아 가지를 옮겨도 남는다)
    write_task_context(code_root, task)?;
    // 연결·키·추가 인자가 맞지 않으면 가지를 만들기 전에 멈춘다(작업 가지에 옮겨 놓고 아무것도 하지 않은 채 끝나지 않게)
    agents::plan_code_work_with_policy(def, agent_settings, &task_prompt(Some(code_root), task, None), llm, policy)?;
    let base_branch = current_branch(&git_root);
    let branch = ensure_task_branch(code_root, &task.task_key)?;

    let dirs = agents::search_dirs();
    let parse = agents::event_parser(agent_id);
    let mut logs = Vec::new();
    note(&mut logs, watch, if base_branch == branch { format!("--- 작업 가지 {branch} 에서 이어서 일합니다 ---") } else { format!("--- 작업 가지 {branch} 에서 일합니다(기준 가지 {base_branch}) ---") });
    let mut outcome = PipelineOutcome { base_branch, branch, ..Default::default() };
    let mut retry_err: Option<String> = None;
    let total_tries = max_retries.min(3) + 1;

    for attempt in 1..=total_tries {
        if watch.stopped() {
            note(&mut logs, watch, format!("--- {STOPPED_LABEL}: 에이전트를 띄우기 전에 멈췄습니다 ---"));
            outcome.stopped = true;
            break;
        }
        outcome.attempts = attempt;
        let prompt = task_prompt(Some(code_root), task, retry_err.as_deref());
        let plan = match agents::plan_code_work_with_policy(def, agent_settings, &prompt, llm, policy) {
            Ok(plan) => plan,
            Err(err) => {
                note(&mut logs, watch, format!("--- 멈춤: 에이전트 명령을 짜지 못했습니다: {err} ---"));
                break;
            }
        };
        // 이 시도의 에이전트가 코드를 고치므로, 앞 시도의 검증과 마지막 답은 이제 지금 코드의 것이 아니다(이 시도가 검증까지 가야 다시 채운다).
        // 그대로 두면 이 시도의 에이전트가 실패해도 앞 시도의 검증이 이 실행의 검증·시험 기록으로 남는다. 그 결과는 로그에 있다
        outcome.verify = None;
        outcome.final_answer.clear();
        watch.stage(format!("{} 일하는 중 · 시도 {attempt}/{total_tries}", def.label));
        note(&mut logs, watch, format!("=== 시도 {attempt}/{total_tries} ({}) ===", def.label));
        // 에이전트의 출력은 나오는 대로 화면에 흘리고, 사람이 읽는 줄로 로그에 남긴다.
        // 마지막 답(사건)도 나오는 대로 받아 둔다(출력이 길어 끝부분만 남아도 마지막 답을 잃지 않게)
        let (mut shown, mut answer): (Vec<String>, Option<String>) = (Vec::new(), None);
        let run_out = agents::run_streaming(program, &plan.args, &plan.env, code_root, &dirs, agent_timeout, &watch.stop, parse, &mut |event| match event {
            agents::WorkEvent::Line(line) => {
                watch.line(line.clone());
                shown.push(line);
                if shown.len() > 2 * MAX_SHOWN_LINES {
                    shown.drain(..MAX_SHOWN_LINES);
                }
            }
            agents::WorkEvent::Final(text) => answer = Some(text),
            _ => {}
        });
        logs.push(tail_chars(&shown.join("\n"), 3000));
        outcome.agent_exit_code = run_out.code;
        if watch.stopped() {
            note(&mut logs, watch, format!("--- {STOPPED_LABEL}: 에이전트를 끊었습니다. 검증과 재시도는 하지 않았습니다 ---"));
            outcome.stopped = true;
            break;
        }

        if !run_out.ok {
            let err_hint = agents::last_error(&run_out.output)
                .or_else(|| if run_out.timed_out { Some(format!("{}분 안에 끝나지 않아 멈췄습니다", agent_timeout.as_secs() / 60)) } else { None })
                .or_else(|| shown.iter().rev().map(|l| l.trim()).find(|l| !l.is_empty()).map(|l| l.chars().take(300).collect()))
                .unwrap_or_else(|| "에이전트 실행이 비정상 종료되었습니다".into());
            note(&mut logs, watch, format!("--- 에이전트 실패: {err_hint} ---"));
            if agent_cannot_start(&run_out) {
                // 실행 파일이 없거나(종료 코드 127·ENOENT) 실행할 수 없으면 다시 맡겨도 같다
                note(&mut logs, watch, format!("--- 멈춤: {} 을(를) 띄우지 못해 다시 시도하지 않았습니다. 왼쪽 아래 [사용자 이름 · 설정] → [{}]에서 설치와 실행 파일 자리를 확인하십시오 ---", def.label, crate::app::LOCAL_AGENTS_LABEL));
                break;
            }
            retry_err = Some(format!("이전 AI 실행 오류: {err_hint}"));
            continue;
        }
        // 사건으로 받은 마지막 답은 `agents` 가 이미 줄였다
        outcome.final_answer = answer.unwrap_or_else(|| final_answer_of(agent_id, &run_out.output));
        if verify_cmd.trim().is_empty() {
            // 검증 명령이 없으면 '검증 통과'가 아니라 '검증 안 함'이다
            note(&mut logs, watch, "--- 검증: 검증 명령이 비어 검증하지 않았습니다 ---");
            outcome.passed = true;
            outcome.verify_skipped = true;
            break;
        }
        watch.stage(format!("검증 명령 실행 중 · {}", verify_cmd.trim()));
        watch.line(format!("--- 검증 명령 실행: {} ---", verify_cmd.trim()));
        let v = run_verify_command_watched(code_root, verify_cmd, VERIFY_TIMEOUT, watch);
        if watch.stopped() {
            // 끊은 검증의 결과는 통과도 실패도 아니다(시험 기록으로 남기지 않는다)
            note(&mut logs, watch, format!("--- {STOPPED_LABEL}: 검증 명령을 끊었습니다. 재시도는 하지 않았습니다 ---"));
            outcome.stopped = true;
            break;
        }
        watch.line(format!("--- 검증: {} ---", v.summary));
        logs.push(format!("--- 검증: {} ---\n{}", v.summary, v.output_tail));
        let passed = v.passed;
        let problem = verify_command_problem(verify_cmd, &v);
        retry_err = Some(v.output_tail.clone());
        outcome.verify = Some(v);
        if passed {
            outcome.passed = true;
            break;
        }
        if let Some(problem) = problem {
            // 명령 자체가 돌지 않으면 에이전트에게 '고쳐서 통과시켜라'로 넘기지 않고 멈춘다
            note(&mut logs, watch, format!("--- 멈춤: {problem} ---"));
            outcome.command_error = Some(problem);
            break;
        }
    }
    // 멈춘 실행은 마지막 코드를 검증하지 않았다. 앞선 시도의 검증(실패)을 이 실행의 검증으로 남기지 않는다(시험 기록 · 실행 기록의 검증 칸). 그 결과는 로그에 있다
    if outcome.stopped {
        outcome.verify = None;
    }

    // 바뀐 파일을 작업 가지에 남긴다(다음 태스크의 변경과 섞이지 않게). 멈췄어도 그때까지 바뀐 파일을 남겨 [바뀐 내용 보기]·[이 태스크 변경 버리기]로 다룬다.
    // 코드 폴더 안의 변경만 담는다. 같은 저장소의 다른 폴더에서 바뀐 것(실행하는 동안 사람이 고친 것 등)은 커밋하지 않고 알린다
    watch.stage("바뀐 파일을 작업 가지에 남기는 중");
    let (inside, outside) = split_by_folder(changes(&git_root), folder.as_deref().unwrap_or_default());
    outcome.changed_files = inside;
    outcome.outside_files = outside;
    let mut stat_args = vec!["--literal-pathspecs", "diff", "--stat", "HEAD"];
    if let Some(f) = folder.as_deref().filter(|f| !f.is_empty()) {
        stat_args.extend(["--", f]);
    }
    outcome.diff_stat = git(&git_root, &stat_args).ok().and_then(|s| s.lines().last().map(|l| l.trim().to_string())).unwrap_or_default();
    if !outcome.outside_files.is_empty() {
        let shown: Vec<&str> = outcome.outside_files.iter().take(20).map(String::as_str).collect();
        let more = if outcome.outside_files.len() > shown.len() { format!(" 외 {}개", outcome.outside_files.len() - shown.len()) } else { String::new() };
        note(&mut logs, watch, format!("--- 코드 폴더 밖에서 바뀐 파일 {}개는 커밋하지 않았습니다(직접 확인해 커밋하거나 되돌리십시오): {}{more} ---", outcome.outside_files.len(), shown.join(", ")));
    }
    let now = current_branch(&git_root);
    if !outcome.changed_files.is_empty() {
        if folder.is_none() {
            // 코드 폴더가 저장소의 어디인지 모르면 폴더 밖의 변경까지 담을 수 있어 커밋하지 않는다
            outcome.commit_error = Some("코드 폴더가 저장소의 어느 폴더인지 알지 못해 커밋하지 않았습니다. 바뀐 파일을 직접 확인하십시오".into());
        } else if now != outcome.branch {
            // 에이전트가 일하는 사이에 다른 가지로 옮겼다. 그 가지(기준 가지일 수 있다)에 커밋하지 않는다
            outcome.commit_error = Some(format!("작업하는 사이에 지금 가지가 {now}(으)로 바뀌어 커밋하지 않았습니다. 바뀐 파일을 직접 확인하십시오"));
        } else if outcome.changed_files.len() > MAX_COMMIT_FILES {
            outcome.commit_error = Some(format!("바뀐 파일이 {}개라 커밋하지 않았습니다. 빌드 결과물이 .gitignore 에 있는지 확인하십시오", outcome.changed_files.len()));
        } else {
            let refs = if task.refs.is_empty() { "-".to_string() } else { task.refs.join(", ") };
            let message = format!("feedev: {} {}\n\n설계 번호: {refs}\n검증: {} · 시도 {}회", task.task_key, task.title, outcome.verify_label(), outcome.attempts);
            match commit_task(&git_root, folder.as_deref().unwrap_or_default(), &message) {
                Ok(hash) => {
                    // 새로 만든 파일까지 센 요약(커밋 기준)
                    if let Ok(stat) = git(&git_root, &["show", "--stat", "--format=", &hash]) {
                        outcome.diff_stat = stat.lines().last().map(|l| l.trim().to_string()).unwrap_or_default();
                    }
                    watch.line(format!("--- 바뀐 파일 {}개를 작업 가지 {}에 커밋했습니다({}) ---", outcome.changed_files.len(), outcome.branch, hash.chars().take(8).collect::<String>()));
                    outcome.commit = Some(hash);
                }
                Err(err) => outcome.commit_error = Some(err),
            }
        }
    }
    if let Some(err) = &outcome.commit_error {
        note(&mut logs, watch, format!("--- 커밋하지 못함: {err} ---"));
    }
    outcome.branch = current_branch(&git_root);
    outcome.agent_log = logs.join("\n");
    Ok(outcome)
}

// ---- 태스크 결과 보기 · 버리기 -------------------------------------------------------

/// 커밋 하나의 요약(`git show --stat`): 첫 줄에 커밋·제목·날짜, 그 아래 바뀐 파일과 줄 수
pub fn commit_stat(code_root: &Path, rev: &str) -> Result<String, String> {
    let rev = rev.trim();
    if rev.is_empty() || rev.starts_with('-') {
        return Err("볼 커밋이 없습니다".into());
    }
    let git_root = git_toplevel(code_root).ok_or("코드 폴더가 Git 저장소가 아닙니다")?;
    git(&git_root, &["show", "--stat", "--date=format:%Y-%m-%d %H:%M", "--format=%h %s (%ad)", rev, "--"]).map_err(|e| format!("바뀐 내용을 읽지 못했습니다: {e}"))
}

/// 그 가지에만 있고 기준 가지(`base`)에는 없는 커밋 수. 이름이 맞지 않거나 읽지 못하면 없다.
/// 가지에 제 커밋이 없으면 가지 끝은 기준 가지의 커밋이다([바뀐 내용 보기]가 그것을 이 태스크의 변경처럼 보이지 않게 쓴다)
pub fn commits_since(code_root: &Path, base: &str, branch: &str) -> Option<usize> {
    let (base, branch) = (base.trim(), branch.trim());
    if [base, branch].iter().any(|name| name.is_empty() || name.starts_with('-') || name.contains("..")) {
        return None;
    }
    let git_root = git_toplevel(code_root)?;
    git(&git_root, &["rev-list", "--count", &format!("{base}..{branch}"), "--"]).ok()?.trim().parse().ok()
}

/// 지금 가지(HEAD)가 그 커밋·가지를 이미 담고 있는지. 모르는 이름이면 없다
pub fn head_includes(code_root: &Path, rev: &str) -> Option<bool> {
    let rev = rev.trim();
    if rev.is_empty() || rev.starts_with('-') {
        return None;
    }
    let git_root = git_toplevel(code_root)?;
    git(&git_root, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]).ok()?;
    let status = git_command(&git_root).args(["merge-base", "--is-ancestor", rev, "HEAD"]).status().ok()?;
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// [이 태스크 변경 버리기] 전에 보일 것: 무엇이 없어지고 어디로 돌아가는지
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiscardPlan {
    /// 지울 작업 가지(`feedev/task-…`)
    pub branch: String,
    /// 지금 가지
    pub current: String,
    /// 지금 그 작업 가지에 있으면 먼저 옮겨 갈 가지
    pub switch_to: Option<String>,
    /// 이 가지에만 있어 함께 없어지는 커밋(`짧은 번호 제목`)
    pub lost_commits: Vec<String>,
    /// 그 커밋들이 바꾼 파일(저장소 맨 위 기준, 이름 차례). 버리면 이 파일들의 그 변경이 모든 가지에서 없어진다
    pub lost_files: Vec<String>,
    /// `lost_files` 가운데 코드 폴더 밖의 것. 예전 판이 저장소 전체를 커밋했으면 사람이 고친 파일이 섞여 있을 수 있다
    pub outside_files: Vec<String>,
    /// 이 가지의 마지막 커밋을 담고 있어 그대로 남는 다른 가지
    pub kept_in: Vec<String>,
    /// 확인할 때 받은 기준 가지(실행 전에 있던 가지). 버리기 직전에 다시 확인할 때 쓴다
    pub base_hint: Option<String>,
}

/// 커밋하지 않은 변경이 있어 버리지 않을 때의 글. 지금 가지가 버릴 작업 가지이면, 그 자리에서 커밋한 변경도 함께 버려지므로
/// 남길 변경은 기준 가지(`base`)로 옮겨 커밋하라고 알린다(실행하는 동안 사람이 고쳐 코드 폴더 밖에 남은 파일 등)
fn discard_dirty_message(dirty: &[String], on_task_branch: bool, base: Option<&str>) -> String {
    let sample = dirty.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    let what = match (on_task_branch, base) {
        (true, Some(base)) => format!(
            "지금 가지가 버릴 작업 가지라 여기서 커밋하면 그 변경도 함께 버려집니다. 남길 변경이면 기준 가지로 옮긴 뒤(git checkout {base}) 커밋하고, 필요 없으면 되돌린 뒤 다시 누르십시오"
        ),
        (true, None) => "지금 가지가 버릴 작업 가지라 여기서 커밋하면 그 변경도 함께 버려집니다. 남길 변경이면 기준 가지로 옮긴 뒤 커밋하고, 필요 없으면 되돌린 뒤 다시 누르십시오".to_string(),
        (false, _) => "먼저 커밋하거나 치우십시오".to_string(),
    };
    format!("커밋하지 않은 변경이 {}개 있어 버리지 않았습니다(예: {sample}). {what}", dirty.len())
}

/// 작업 가지를 버리기 전에 확인한다. `base_hint` 는 실행 전에 있던 가지(태스크 메모의 '기준 가지')
pub fn discard_plan(code_root: &Path, branch: &str, base_hint: Option<&str>) -> Result<DiscardPlan, String> {
    if !branch.starts_with(TASK_BRANCH_PREFIX) || branch.len() == TASK_BRANCH_PREFIX.len() || branch.contains("..") {
        return Err(format!("이 도구가 만든 작업 가지({TASK_BRANCH_PREFIX}…)만 지웁니다: {branch}"));
    }
    let git_root = git_toplevel(code_root).ok_or("코드 폴더가 Git 저장소가 아닙니다")?;
    let local = |name: &str| git(&git_root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).is_ok();
    if !local(branch) {
        return Err(format!("작업 가지({branch})가 이 코드 폴더에 없습니다(이미 지웠거나 다른 컴퓨터에서 만든 가지)"));
    }
    ensure_feedev_excluded_from_git(&git_root);
    let current = current_branch(&git_root);
    let base_hint = base_hint.map(str::trim).filter(|b| !b.is_empty()).map(str::to_string);
    let dirty = uncommitted(&git_root);
    if !dirty.is_empty() {
        return Err(discard_dirty_message(&dirty, current == branch, base_hint.as_deref().filter(|b| *b != branch && local(b))));
    }
    let switch_to = if current == branch {
        match base_hint.as_deref().filter(|b| *b != branch && local(b)) {
            Some(base) => Some(base.to_string()),
            None => return Err(format!("지금 작업 가지({branch})에 있는데 돌아갈 기준 가지를 알 수 없습니다. 다른 가지로 직접 옮긴(git checkout) 뒤 다시 누르십시오")),
        }
    } else {
        None
    };
    let exclude = format!("--exclude={branch}");
    let lost_commits = git(&git_root, &["log", "--format=%h %s", branch, "--not", &exclude, "--branches"])
        .map(|out| out.lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect())
        .unwrap_or_default();
    // 함께 없어지는 커밋이 바꾼 파일(이름 바꿈은 원래 이름과 새 이름을 모두 적는다). 확인 창에 보인다
    let mut lost_files: Vec<String> = git(&git_root, &["log", "-z", "--format=", "--name-only", "--no-renames", branch, "--not", &exclude, "--branches"])
        .map(|out| out.split('\0').map(|p| p.trim_start_matches('\n')).filter(|p| !p.trim().is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    lost_files.sort();
    lost_files.dedup();
    let prefix = folder_prefix(code_root).unwrap_or_default();
    let outside_files = lost_files.iter().filter(|p| !p.starts_with(&prefix)).cloned().collect();
    let kept_in = git(&git_root, &["branch", "--format=%(refname:short)", "--contains", branch])
        .map(|out| out.lines().map(str::trim).filter(|b| !b.is_empty() && *b != branch).map(str::to_string).collect())
        .unwrap_or_default();
    Ok(DiscardPlan { branch: branch.to_string(), current, switch_to, lost_commits, lost_files, outside_files, kept_in, base_hint })
}

/// 확인한 대로 작업 가지를 버린다: 그 가지에 있으면 기준 가지로 옮긴 뒤 가지를 지운다. 되돌릴 수 없다.
/// 확인 창을 띄운 사이에 옮겨 갈 가지나 함께 없어질 커밋이 달라졌으면 버리지 않는다(확인하지 않은 커밋을 지우지 않게)
pub fn discard_task_branch(code_root: &Path, plan: &DiscardPlan) -> Result<String, String> {
    let again = discard_plan(code_root, &plan.branch, plan.base_hint.as_deref())?;
    if again.switch_to != plan.switch_to || again.lost_commits != plan.lost_commits {
        return Err("확인 창을 띄운 사이에 가지가 바뀌어(지금 가지나 함께 없어질 커밋이 달라짐) 버리지 않았습니다. 다시 눌러 새로 확인하십시오".into());
    }
    let git_root = git_toplevel(code_root).ok_or("코드 폴더가 Git 저장소가 아닙니다")?;
    if let Some(base) = &again.switch_to {
        git(&git_root, &["checkout", base]).map_err(|e| format!("기준 가지({base})로 옮기지 못해 버리지 않았습니다: {e}"))?;
    }
    git(&git_root, &["branch", "-D", &again.branch]).map_err(|e| format!("작업 가지({})를 지우지 못했습니다: {e}", again.branch))?;
    let now = current_branch(&git_root);
    Ok(format!("작업 가지({})를 지웠습니다(커밋 {}개 버림) · 지금 가지 {now}", again.branch, again.lost_commits.len()))
}

/// 내보낼 파일 가운데 이미 있는 것(덮어쓰기 전에 묻는다). [Docker LocalStack 시작]·초안·인프라 내보내기(infra_page·analysis_page)가 쓴다
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpecWritePlan {
    pub new_files: Vec<String>,
    pub existing: Vec<String>,
}

/// 같은 이름 파일이 있을 때 어떻게 쓸지
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WriteMode {
    Overwrite,
    /// 옆에 `<이름>.new` 로 쓴다(있던 파일은 그대로)
    SideBySide,
    /// 있는 파일은 건너뛴다
    SkipExisting,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WriteReport {
    pub new_files: usize,
    pub overwritten: usize,
    pub side_by_side: usize,
    pub skipped: usize,
}

impl WriteReport {
    /// 결과 알림: 새로 쓴 파일과 덮어쓴 파일을 나눠 적는다
    pub fn summary(&self) -> String {
        let parts: Vec<String> = [(self.new_files, "새로 쓴 파일"), (self.overwritten, "덮어쓴 파일"), (self.side_by_side, "옆에 .new 로 쓴 파일"), (self.skipped, "건너뛴 파일")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, label)| format!("{label} {n}개"))
            .collect();
        if parts.is_empty() { "쓴 파일이 없습니다".into() } else { parts.join(" · ") }
    }
}

fn safe_spec_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
}

/// 쓰기 전에 새로 생길 파일과 이미 있는 파일을 나눈다. 허용하지 않는 경로가 있으면 오류다
pub fn spec_write_plan(dest: &Path, files: &[feedev_core::design::spec::SpecFile]) -> Result<SpecWritePlan, String> {
    let mut plan = SpecWritePlan::default();
    for f in files {
        if !safe_spec_path(&f.path) {
            return Err(format!("허용하지 않는 파일 경로입니다: {}", f.path));
        }
        if dest.join(&f.path).exists() { plan.existing.push(f.path.clone()) } else { plan.new_files.push(f.path.clone()) }
    }
    Ok(plan)
}

/// 고른 방식으로 `SpecFile` 묶음을 쓴다
pub fn write_spec_files_with(dest: &Path, files: &[feedev_core::design::spec::SpecFile], mode: WriteMode) -> Result<WriteReport, String> {
    let plan = spec_write_plan(dest, files)?;
    let mut report = WriteReport::default();
    for f in files {
        let exists = plan.existing.contains(&f.path);
        let target: PathBuf = match (exists, mode) {
            (true, WriteMode::SkipExisting) => {
                report.skipped += 1;
                continue;
            }
            (true, WriteMode::SideBySide) => dest.join(format!("{}.new", f.path)),
            _ => dest.join(&f.path),
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("폴더 생성 실패: {e}"))?;
        }
        fs::write(&target, &f.content).map_err(|e| format!("파일 쓰기 실패({}): {e}", f.path))?;
        match (exists, mode) {
            (false, _) => report.new_files += 1,
            (true, WriteMode::SideBySide) => report.side_by_side += 1,
            _ => report.overwritten += 1,
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn verify_command_captures_pass_and_fail_and_prompt_includes_refs() {
        let dir = std::env::temp_dir().join(format!("feedev-coderun-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let ok = run_verify_command(&dir, "echo 'all 3 tests passed'", Duration::from_secs(10));
        assert!(ok.passed && ok.exit_code == Some(0) && ok.output_tail.contains("all 3 tests passed"));
        let fail = run_verify_command(&dir, "echo 'assert failed' >&2; exit 2", Duration::from_secs(10));
        assert!(!fail.passed && fail.exit_code == Some(2) && fail.output_tail.contains("assert failed"));

        let task = ImplTaskRecord {
            id: "1".into(),
            task_key: "TASK-001".into(),
            from_version: "v0.1".into(),
            to_version: "v0.2".into(),
            layer: "backend".into(),
            title: "게시글 API 구현".into(),
            description: "목록 조회 구현".into(),
            depends_on: vec![],
            refs: vec!["RQ-AR-01".into(), "IF-AR-01".into()],
            context_slice: json!({}),
            status: "todo".into(),
            branch: String::new(),
            pr_url: String::new(),
            note: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let p = task_coding_prompt(&task, Some("ReferenceError: x is not defined"));
        assert!(p.contains("@feedev RQ-AR-01, IF-AR-01") && p.contains("ReferenceError"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn task(key: &str) -> ImplTaskRecord {
        ImplTaskRecord {
            id: key.into(),
            task_key: key.into(),
            from_version: "v0.1".into(),
            to_version: "v0.2".into(),
            layer: "backend".into(),
            title: format!("{key} 구현"),
            description: "설명".into(),
            depends_on: vec![],
            refs: vec!["IF-AR-01".into()],
            context_slice: json!({}),
            status: "todo".into(),
            branch: String::new(),
            pr_url: String::new(),
            note: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn sh(dir: &Path, cmd: &str) {
        let ok = Command::new("/bin/sh").args(["-c", cmd]).current_dir(dir).status().unwrap().success();
        assert!(ok, "{cmd}");
    }

    thread_local! {
        /// 이 줄기에서 돌리는 git 에 덧붙일 환경(값이 없으면 지운다). 사용자의 git 설정을 가린 시험이 쓴다
        static GIT_ENV: std::cell::RefCell<Vec<(&'static str, Option<std::ffi::OsString>)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// `git_command` 가 부른다: 이 줄기의 시험이 정한 환경을 git 에 준다(다른 줄기의 시험과 프로세스 환경은 건드리지 않는다)
    pub(super) fn apply_git_env(cmd: &mut Command) {
        GIT_ENV.with(|env| {
            for (key, value) in env.borrow().iter() {
                match value {
                    Some(value) => cmd.env(key, value),
                    None => cmd.env_remove(key),
                };
            }
        });
    }

    /// 사용자의 git 설정을 가린 동안. 사라지면 되돌린다
    struct HiddenGitConfig;

    impl Drop for HiddenGitConfig {
        fn drop(&mut self) {
            GIT_ENV.with(|env| env.borrow_mut().clear());
        }
    }

    /// 이 줄기의 git 이 사용자의 git 설정(전역·시스템)과 이름·메일 환경 변수를 보지 못하게 한다(git 을 처음 쓰는 컴퓨터처럼)
    fn hide_user_git_config(dir: &Path) -> HiddenGitConfig {
        let home = dir.join("empty-home");
        fs::create_dir_all(&home).unwrap();
        let global = dir.join("empty.gitconfig");
        fs::write(&global, "").unwrap();
        let mut env: Vec<(&'static str, Option<std::ffi::OsString>)> =
            vec![("HOME", Some(home.clone().into())), ("XDG_CONFIG_HOME", Some(home.join(".config").into())), ("GIT_CONFIG_GLOBAL", Some(global.into())), ("GIT_CONFIG_NOSYSTEM", Some("1".into()))];
        for key in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT"] {
            env.push((key, None));
        }
        GIT_ENV.with(|e| *e.borrow_mut() = env);
        HiddenGitConfig
    }

    /// 깃 저장소 하나(main 가지, 첫 커밋)와, 받은 지시를 무시하고 파일 하나를 쓰는 가짜 에이전트
    fn repo_with_agent(name: &str, writes: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("feedev-pipe-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let code = dir.join("code");
        fs::create_dir_all(&code).unwrap();
        sh(&code, "git init -q -b main && git config user.name 시험 && git config user.email t@example.com && echo base > README.md && git add -A && git commit -q -m init");
        let tool = dir.join("fake-claude");
        fs::write(&tool, format!("#!/bin/sh\nmkdir -p src && echo done >> {writes}\necho '구현 끝'\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        (code, tool)
    }

    /// 그 코드 폴더를 맡는다(화면이 [AI 구현+검증]을 누른 그 자리에서 하는 일)
    fn claim(code: &Path) -> agents::FolderClaim {
        agents::claim_folder(code, "시험 구현").unwrap()
    }

    #[test]
    fn the_pipeline_works_on_its_own_branch_and_commits_what_changed() {
        let (code, tool) = repo_with_agent("branch", "src/a.txt");
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 1, claim(&code), &Watch::quiet()).unwrap();
        // 검증 명령이 비면 '검증 통과'가 아니라 '검증 안 함'이다
        assert!(out.passed && out.verify_skipped && out.verify.is_none());
        assert_eq!(out.verify_label(), "검증 안 함");
        assert!(out.result_label().contains("검증 안 함") && out.result_label().contains("바뀐 파일 1개"), "{}", out.result_label());
        assert_eq!((out.base_branch.as_str(), out.branch.as_str()), ("main", "feedev/task-task-001"));
        assert_eq!(out.changed_files, ["src/a.txt"]);
        assert!(out.commit.is_some() && out.commit_error.is_none(), "{:?}", out.commit_error);
        assert!(uncommitted(&code).is_empty(), "태스크의 변경은 그 가지에 커밋되어 다음 태스크와 섞이지 않는다");
        assert!(git(&code, &["log", "-1", "--format=%s"]).unwrap().starts_with("feedev: TASK-001"));
        assert!(out.diff_stat.contains("1 file changed"), "{}", out.diff_stat);
        assert!(code.join(".feedev/task-context.json").is_file());
        // 에이전트의 마지막 답은 실행 기록에 남길 수 있게 따로 둔다
        assert_eq!((out.final_answer.as_str(), out.agent_exit_code), ("구현 끝", Some(0)));
        assert!(agents::folder_busy(&code).is_none(), "끝나면 폴더를 놓는다");
        // [바뀐 내용 보기]: 그 커밋의 파일 목록
        let stat = commit_stat(&code, out.commit.as_deref().unwrap()).unwrap();
        assert!(stat.contains("feedev: TASK-001") && stat.contains("src/a.txt") && stat.contains("1 file changed"), "{stat}");
        assert!(commit_stat(&code, "--all").is_err() && commit_stat(&code, "").is_err());
        assert_eq!(head_includes(&code, out.commit.as_deref().unwrap()), Some(true));
        // 다음 태스크는 새 가지에서, 검증 명령을 돌려 통과
        let (_, tool2) = repo_with_agent("branch2", "src/b.txt");
        let next = run_task_pipeline(&code, &task("TASK-002"), "claude", &tool2, &AgentSettings::default(), None, "test -f src/b.txt", 1, claim(&code), &Watch::quiet()).unwrap();
        assert!(next.passed && !next.verify_skipped && next.verify_label() == "검증 통과");
        assert_eq!((next.base_branch.as_str(), next.branch.as_str(), next.changed_files.clone()), ("feedev/task-task-001", "feedev/task-task-002", vec!["src/b.txt".to_string()]));
        sh(&code, "git checkout -q main");
        assert_eq!(head_includes(&code, "feedev/task-task-002"), Some(false), "main 은 태스크 가지의 변경을 담고 있지 않다");
        assert_eq!(head_includes(&code, "feedev/task-없음"), None);
        let _ = fs::remove_dir_all(code.parent().unwrap());
        let _ = fs::remove_dir_all(tool2.parent().unwrap());
    }

    #[test]
    fn the_pipeline_stops_before_the_agent_when_it_cannot_isolate_the_work() {
        let (code, tool) = repo_with_agent("guard", "src/a.txt");
        // 커밋하지 않은 변경이 있으면 돌리지 않는다(화면은 태스크를 '진행 중'으로 바꾸기 전에 같은 확인을 한다)
        fs::write(code.join("mine.txt"), "사람이 쓰던 것").unwrap();
        let early = preflight(&code).unwrap_err();
        let err = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap_err();
        assert_eq!(early, err);
        assert!(err.contains("커밋하지 않은 변경이 1개") && err.contains("mine.txt"), "{err}");
        assert!(!code.join("src/a.txt").exists(), "에이전트를 띄우지 않았다");
        fs::remove_file(code.join("mine.txt")).unwrap();
        // FEEDEV 가 쓰는 .feedev/ 는 변경으로 세지 않는다
        write_task_context(&code, &task("TASK-001")).unwrap();
        assert!(preflight(&code).is_ok());
        // 가지를 준비하지 못하면(태스크 번호가 비어 가지 이름이 없음) 돌리지 않는다
        let err = run_task_pipeline(&code, &task("@@"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap_err();
        assert!(err.contains("작업 가지"), "{err}");
        assert_eq!(current_branch(&code), "main");
        assert_eq!(task_branch_name("@@"), None);
        assert_eq!(task_branch_name("T-BE-core-api-8263").as_deref(), Some("feedev/task-t-be-core-api-8263"));
        // Git 저장소가 아니면 돌리지 않는다
        let plain = code.parent().unwrap().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let err = run_task_pipeline(&plain, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&plain), &Watch::quiet()).unwrap_err();
        assert!(err.contains("Git 저장소가 아닙니다"), "{err}");
        // 같은 폴더에 다른 실행이 있으면 맡을 수 없고, 다른 폴더를 맡은 표로는 돌리지 않는다
        let held = agents::claim_folder(&code, "다른 구현").unwrap();
        let err = agents::claim_folder(&code, "시험 구현").err().unwrap();
        assert!(err.contains("이미 다른 구현"), "{err}");
        let err = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&plain), &Watch::quiet()).unwrap_err();
        assert!(err.contains("맡지 않은"), "{err}");
        drop(held);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_broken_verify_command_is_not_handed_to_the_agent_to_fix() {
        let (code, tool) = repo_with_agent("verify", "src/a.txt");
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "feedev-no-such-tool-xyz test", 2, claim(&code), &Watch::quiet()).unwrap();
        assert!(!out.passed && out.attempts == 1, "명령 오류는 다시 시도하지 않는다: {}", out.attempts);
        let err = out.command_error.clone().unwrap();
        assert!(err.contains("찾지 못했습니다") && err.contains("[검증 명령만 실행]"), "{err}");
        assert_eq!(out.verify_label(), "검증 명령 오류");
        assert!(!out.agent_log.contains("직전 검증 실행이 실패했다"));
        // 시험이 실제로 실패하면(코드 문제) 다시 맡긴다
        sh(&code, "git checkout -q main");
        let (_, tool2) = repo_with_agent("verify2", "src/c.txt");
        let failing = run_task_pipeline(&code, &task("TASK-009"), "claude", &tool2, &AgentSettings::default(), None, "echo 'assert failed' >&2; exit 2", 1, claim(&code), &Watch::quiet()).unwrap();
        assert!(!failing.passed && failing.attempts == 2 && failing.command_error.is_none() && failing.verify_label() == "검증 실패");
        // 명령 오류를 알아보는 규칙(종료 코드 127 · ENOENT · 빌드 파일 없음)
        let v = |code: Option<i32>, out: &str| VerifyOutcome { passed: false, exit_code: code, duration_ms: 0, summary: String::new(), output_tail: out.into() };
        assert!(verify_command_problem("npm test", &v(Some(254), "npm error enoent Could not read package.json")).unwrap().contains("package.json"));
        assert!(verify_command_problem("mvn -q test", &v(Some(1), "[ERROR] The goal you specified requires a project to execute but there is no POM in this directory")).unwrap().contains("pom.xml"));
        assert!(verify_command_problem("./mvnw -q test", &v(Some(127), "/bin/sh: ./mvnw: No such file or directory")).unwrap().contains("찾지 못했습니다"));
        assert!(verify_command_problem("cargo test", &v(Some(101), "test result: FAILED. 1 passed; 1 failed")).is_none());
        let _ = fs::remove_dir_all(code.parent().unwrap());
        let _ = fs::remove_dir_all(tool2.parent().unwrap());
    }

    #[test]
    fn a_missing_agent_is_not_retried() {
        let (code, tool) = repo_with_agent("noagent", "src/a.txt");
        let gone = tool.with_file_name("없는-에이전트");
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &gone, &AgentSettings::default(), None, "true", 2, claim(&code), &Watch::quiet()).unwrap();
        assert!(!out.passed && out.attempts == 1 && out.verify.is_none(), "실행 파일이 없으면 다시 맡기지 않는다: {}", out.attempts);
        assert!(out.agent_log.contains("띄우지 못해 다시 시도하지 않았습니다") && out.verify_label() == "에이전트 실패", "{}", out.agent_log);
        // 띄웠는데 명령이 없어 127로 끝나도 같다
        let broken = tool.with_file_name("broken-agent");
        fs::write(&broken, "#!/bin/sh\nexit 127\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&broken, fs::Permissions::from_mode(0o755)).unwrap();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &broken, &AgentSettings::default(), None, "true", 2, claim(&code), &Watch::quiet()).unwrap();
        assert!(!out.passed && out.attempts == 1 && out.agent_exit_code == Some(127));
        // 에이전트가 오류로 끝났을 뿐이면(다른 종료 코드) 다시 맡긴다
        fs::write(&broken, "#!/bin/sh\necho 'Error: rate limited' >&2\nexit 1\n").unwrap();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &broken, &AgentSettings::default(), None, "true", 1, claim(&code), &Watch::quiet()).unwrap();
        assert_eq!(out.attempts, 2);
        assert!(final_answer_of("claude", "줄 1\n한 일: 목록 API").ends_with("한 일: 목록 API"));
        let codex = r#"{"type":"item.completed","item":{"type":"agent_message","text":"고친 파일: src/a.ts"}}"#;
        assert_eq!(final_answer_of("codex", codex), "고친 파일: src/a.ts");
        assert!(final_answer_of("aider", &"가".repeat(5000)).chars().count() <= MAX_ANSWER + 1);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_broken_agent_setting_stops_before_moving_to_the_task_branch() {
        let (code, tool) = repo_with_agent("badcfg", "src/a.txt");
        // 추가 인자가 잘못되면(따옴표가 닫히지 않음) 에이전트 명령을 짤 수 없다. 작업 가지로 옮기기 전에 멈춘다
        let bad = AgentSettings { extra_args: "--x '닫히지 않음".into(), ..Default::default() };
        let err = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &bad, None, "", 0, claim(&code), &Watch::quiet()).unwrap_err();
        assert!(err.contains("따옴표"), "{err}");
        assert_eq!(current_branch(&code), "main", "지금 가지를 그대로 둔다");
        assert!(!local_branch_exists(&code, "feedev/task-task-001"), "작업 가지를 만들지 않았다");
        assert!(!code.join("src/a.txt").exists() && agents::folder_busy(&code).is_none());
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn the_pipeline_does_not_commit_on_a_branch_the_agent_moved_to() {
        let (code, tool) = repo_with_agent("moved", "src/a.txt");
        // 에이전트가 일하다가 기준 가지(main)로 옮겨 가 파일을 고쳤다
        fs::write(&tool, "#!/bin/sh\ngit checkout -q main\nmkdir -p src && echo x > src/z.txt\necho '끝'\n").unwrap();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(out.commit.is_none() && out.commit_error.as_deref().is_some_and(|e| e.contains("main") && e.contains("커밋하지 않았습니다")), "{:?}", out.commit_error);
        assert_eq!(out.branch, "main");
        assert_eq!(git(&code, &["log", "-1", "--format=%s", "main"]).unwrap(), "init", "기준 가지에 커밋하지 않는다");
        assert!(out.result_label().contains("커밋하지 못함"), "{}", out.result_label());
        assert_eq!(out.changed_files, ["src/z.txt"]);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn the_prompt_points_to_the_task_context_and_the_analysis_and_copying_writes_them() {
        let (code, _) = repo_with_agent("prompt", "src/a.txt");
        let t = task("TASK-007");
        // 분석 요약이 없으면 태스크 맥락만 가리킨다
        let plain = task_prompt(Some(&code), &t, None);
        assert!(plain.contains(".feedev/task-context.json") && !plain.contains("analysis.md"), "{plain}");
        // 분석 요약과 AS-IS 사본을 두면 지시문이 둘 다 먼저 읽으라고 한다
        let legacy = code.parent().unwrap().join("legacy");
        fs::create_dir_all(legacy.join("src/main/java/order")).unwrap();
        fs::write(legacy.join("src/main/java/order/OrderService.java"), "class OrderService {}").unwrap();
        let ctx = workspace::analysis_context(&crate::workspace::tests::sample_report(), Some(&legacy));
        assert_eq!(write_analysis_context(&code, &ctx).unwrap(), 1);
        write_task_context(&code, &t).unwrap();
        let full = task_prompt(Some(&code), &t, None);
        assert!(full.contains(".feedev/context/analysis.md") && full.contains("`.feedev/task-context.json` 과 함께 먼저 읽고") && full.contains(".feedev/context/asis/"), "{full}");
        assert!(full.contains("이 분석이 보지 않은 것"));
        // 확인 창·승인 기록에 적는 지시문 크기는 실제로 주는 지시문과 같다
        assert_eq!(task_prompt_chars(&t, Some(1)), full.chars().count());
        assert_eq!(task_prompt_chars(&t, None), plain.chars().count());
        assert!(task_prompt_chars(&t, Some(0)) < task_prompt_chars(&t, Some(1)));
        assert_eq!(fs::read_to_string(code.join(".feedev/context/analysis.md")).unwrap(), ctx.markdown);
        // 다시 쓰면 지난 사본은 지운다(지난 분석의 파일이 섞이지 않게)
        fs::write(code.join(".feedev/context/asis/old.java"), "지난 사본").unwrap();
        write_analysis_context(&code, &ctx).unwrap();
        assert!(!code.join(".feedev/context/asis/old.java").exists());
        // 분석을 넘기지 않기로 하면 지난 요약을 지워 지시문도 가리키지 않는다
        clear_analysis_context(&code).unwrap();
        assert!(!code.join(".feedev/context/analysis.md").exists() && !code.join(".feedev/context/asis").exists());
        assert!(!task_prompt(Some(&code), &t, None).contains("analysis.md"));
        clear_analysis_context(&code).unwrap();
        // 맥락 파일은 커밋에 섞이지 않는다
        assert!(uncommitted(&code).is_empty(), "{:?}", uncommitted(&code));
        // 코드 폴더 없이 복사하면 맥락 조각을 지시문에 함께 싣는다(없는 파일을 가리키지 않는다)
        let inline = task_prompt_inline(&task("TASK-008"));
        assert!(!inline.contains("`.feedev/task-context.json` 에") && inline.contains("\"taskKey\": \"TASK-008\"") && inline.contains("@feedev IF-AR-01"), "{inline}");
        assert!(task_context_bytes(&t) > 0);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn the_context_handed_over_is_scanned_before_it_goes_out() {
        let dir = std::env::temp_dir().join(format!("feedev-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let legacy = dir.join("legacy");
        fs::create_dir_all(legacy.join("src/main/java/order")).unwrap();
        fs::create_dir_all(legacy.join("src/main/resources")).unwrap();
        fs::write(legacy.join("src/main/java/order/OrderService.java"), "class OrderService {}").unwrap();
        // 기존 코드의 설정 파일에 진짜처럼 보이는 토큰이 있고, 분석이 그 파일을 운영 의존성으로 가리킨다
        fs::write(legacy.join("src/main/resources/application.properties"), format!("app.name=order\ngithub.token={}{}\n", "ghp_", "1".repeat(24))).unwrap();
        let mut rep = crate::workspace::tests::sample_report();
        rep.as_is.ops_dependencies.push(feedev_core::design::analyze::OpsDependency { kind: "환경 변수".into(), name: "github.token".into(), file: "src/main/resources/application.properties".into(), line: 2, ..Default::default() });
        let ctx = workspace::analysis_context(&rep, Some(&legacy));
        let t = task("TASK-007");
        // 넘길 맥락 파일은 코드 폴더에 실제로 두는 것과 같다: 태스크 맥락 · 분석 요약 · 이 컴퓨터에 있는 AS-IS 원본 사본
        let files = staged_context_files(&t, Some(&ctx));
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, [".feedev/task-context.json", ".feedev/context/analysis.md", ".feedev/context/asis/src/main/java/order/OrderService.java", ".feedev/context/asis/src/main/resources/application.properties"]);
        assert_eq!(files[0].bytes, task_context_text(&t).into_bytes());
        assert_eq!(files[1].bytes, ctx.markdown.clone().into_bytes());
        let scan = feedev_core::design::review_gate::scan_outgoing(&files);
        assert!(scan.blocked && scan.blocks.len() == 1, "{:?}", scan.blocks);
        assert_eq!((scan.blocks[0].file.as_str(), scan.blocks[0].line), (".feedev/context/asis/src/main/resources/application.properties", 2));
        // 분석을 넘기지 않으면 태스크 맥락만 넘기고, 걸리는 값이 없으면 막지 않는다
        let bare = staged_context_files(&t, None);
        assert_eq!(bare.len(), 1);
        assert!(!feedev_core::design::review_gate::scan_outgoing(&bare).blocked);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_task_branch_is_discarded_only_after_saying_what_goes_away() {
        let (code, tool) = repo_with_agent("discard", "src/a.txt");
        let first = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        // 지금 그 가지에 있으면 실행 전 가지로 돌아간다. 그 가지에만 있는 커밋이 함께 없어진다
        let plan = discard_plan(&code, &first.branch, Some(&first.base_branch)).unwrap();
        assert_eq!((plan.current.as_str(), plan.switch_to.as_deref()), ("feedev/task-task-001", Some("main")));
        assert_eq!(plan.lost_commits.len(), 1, "{:?}", plan.lost_commits);
        assert!(plan.lost_commits[0].contains("feedev: TASK-001") && plan.kept_in.is_empty(), "{plan:?}");
        // 확인 창에는 함께 없어지는 파일도 보인다(코드 폴더가 저장소 맨 위면 밖의 파일은 없다)
        assert_eq!((plan.lost_files.clone(), plan.outside_files.is_empty()), (vec!["src/a.txt".to_string()], true));
        // 기준 가지를 모르면 버리지 않는다. 이 도구가 만든 가지가 아니어도 버리지 않는다
        assert!(discard_plan(&code, &first.branch, None).unwrap_err().contains("기준 가지"));
        assert!(discard_plan(&code, "main", Some("main")).is_err() && discard_plan(&code, "feedev/task-", None).is_err());
        // 이 가지 위에서 다음 태스크를 만들었으면 그 가지에는 커밋이 남는다
        let (_, tool2) = repo_with_agent("discard2", "src/b.txt");
        let second = run_task_pipeline(&code, &task("TASK-002"), "claude", &tool2, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        let chained = discard_plan(&code, &first.branch, Some(&first.base_branch)).unwrap();
        assert!(chained.switch_to.is_none() && chained.lost_commits.is_empty() && chained.lost_files.is_empty() && chained.kept_in == [second.branch.clone()], "{chained:?}");
        // 확인한 뒤 그 가지로 옮겨 오면(옮겨 갈 곳이 달라짐) 버리지 않고 다시 확인하게 한다
        sh(&code, "git checkout -q feedev/task-task-001");
        assert!(discard_task_branch(&code, &chained).unwrap_err().contains("다시 눌러"));
        assert!(local_branch_exists(&code, &first.branch));
        sh(&code, "git checkout -q feedev/task-task-002");
        // 커밋하지 않은 변경이 있으면 버리지 않는다
        fs::write(code.join("mine.txt"), "사람이 쓰던 것").unwrap();
        assert!(discard_plan(&code, &second.branch, Some(&second.base_branch)).unwrap_err().contains("커밋하지 않은 변경"));
        fs::remove_file(code.join("mine.txt")).unwrap();
        // 버리면 기준 가지로 옮기고 그 가지를 지운다
        let plan = discard_plan(&code, &second.branch, Some(&second.base_branch)).unwrap();
        assert_eq!(plan.switch_to.as_deref(), Some("feedev/task-task-001"));
        // 확인한 뒤 그 가지에 커밋이 더해졌으면(함께 없어질 커밋이 달라짐) 확인하지 않은 커밋을 지우지 않는다
        sh(&code, "echo more > src/b2.txt && git add -A && git commit -q -m more");
        assert!(discard_task_branch(&code, &plan).unwrap_err().contains("다시 눌러"));
        assert_eq!(current_branch(&code), "feedev/task-task-002");
        sh(&code, "git reset -q --hard HEAD~1");
        let done = discard_task_branch(&code, &plan).unwrap();
        assert!(done.contains("feedev/task-task-002") && done.contains("커밋 1개 버림") && done.contains("지금 가지 feedev/task-task-001"), "{done}");
        assert_eq!(current_branch(&code), "feedev/task-task-001");
        assert!(git(&code, &["rev-parse", "--verify", "--quiet", "refs/heads/feedev/task-task-002"]).is_err());
        assert!(!code.join("src/b.txt").exists() && code.join("src/a.txt").exists());
        assert!(discard_task_branch(&code, &plan).unwrap_err().contains("없습니다"), "두 번 버리지 않는다");
        assert!(!local_branch_exists(&code, "feedev/task-task-002") && local_branch_exists(&code, "main"));
        assert!(!local_branch_exists(&code, "") && !local_branch_exists(&code, "--all"));
        let _ = fs::remove_dir_all(code.parent().unwrap());
        let _ = fs::remove_dir_all(tool2.parent().unwrap());
    }

    /// 저장소 shop/ 안에 기존 코드(legacy/)와 새 코드(rebuild/)가 함께 있다. 코드 폴더는 shop/rebuild 다
    fn monorepo(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("feedev-mono-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let shop = dir.join("shop");
        fs::create_dir_all(shop.join("legacy/src")).unwrap();
        fs::create_dir_all(shop.join("rebuild")).unwrap();
        sh(&shop, "git init -q -b main && git config user.name 시험 && git config user.email t@example.com && echo a > legacy/src/Foo.java && echo b > rebuild/app.js && git add -A && git commit -q -m init");
        (shop.clone(), shop.join("rebuild"))
    }

    fn fake_agent(dir: &Path, script: &str) -> PathBuf {
        let tool = dir.join("fake-agent");
        fs::write(&tool, format!("#!/bin/sh\n{script}\necho '끝'\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        tool
    }

    #[test]
    fn the_task_commit_holds_only_the_code_folder_and_changes_outside_it_are_left_and_told() {
        let (shop, code) = monorepo("outside");
        // 에이전트가 일하는 동안 사람이 기존 코드(legacy/)를 고치고 올려 두었고(staged), 업로드 폴더에 새 파일이 생겼다
        let tool = fake_agent(
            shop.parent().unwrap(),
            "echo changed >> app.js\nmkdir -p src && echo new > src/주문목록.html\necho human >> ../legacy/src/Foo.java\n(cd .. && git add legacy/src/Foo.java)\nmkdir -p ../uploads && echo up > ../uploads/a.log",
        );
        let out = run_task_pipeline(&code, &task("T-BE-1"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        let commit = out.commit.clone().expect("코드 폴더 안의 변경은 커밋한다");
        let committed = git(&shop, &["show", "--name-only", "--format=", &commit]).unwrap();
        assert_eq!(committed.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>(), ["rebuild/app.js", "rebuild/src/주문목록.html"], "코드 폴더 밖의 변경은 커밋에 넣지 않는다");
        assert_eq!(out.changed_files, ["rebuild/app.js", "rebuild/src/주문목록.html"]);
        assert_eq!(out.outside_files, ["legacy/src/Foo.java", "uploads/a.log"]);
        // 폴더 밖 변경은 그대로 남는다(사람이 고친 것을 잃지 않는다). 올려 둔 것도 올린 채로 둔다
        assert_eq!(uncommitted(&shop), ["legacy/src/Foo.java", "uploads/a.log"]);
        assert!(fs::read_to_string(shop.join("legacy/src/Foo.java")).unwrap().contains("human"));
        assert_eq!(git(&shop, &["diff", "--cached", "--name-only"]).unwrap(), "legacy/src/Foo.java");
        // 결과·로그·실행 기록에 따로 알린다
        assert!(out.result_label().contains("코드 폴더 밖에서 바뀐 파일 2개는 커밋하지 않음"), "{}", out.result_label());
        assert!(out.result_label().starts_with(&out.result_head()) && !out.result_head().contains("코드 폴더 밖"), "{}", out.result_head());
        assert!(out.agent_log.contains("코드 폴더 밖에서 바뀐 파일 2개는 커밋하지 않았습니다(직접 확인해 커밋하거나 되돌리십시오): legacy/src/Foo.java, uploads/a.log"), "{}", out.agent_log);
        let told = out.outside_note().unwrap();
        assert!(told.contains("legacy/src/Foo.java, uploads/a.log") && told.contains("다음 [AI 구현+검증] 전 확인에서 멈춥니다"), "{told}");
        assert!(out.diff_stat.contains("2 files changed"), "{}", out.diff_stat);
        // 다음 실행 전 확인이 막으므로 사람이 보게 된다. 버리기도 막는다(사람이 고친 것을 지우지 않게)
        let refused = preflight(&code).unwrap_err();
        assert!(refused.contains("커밋하지 않은 변경이 2개"), "{refused}");
        // 확인은 저장소 전체를 본다: 코드 폴더 밖의 파일을 '코드 폴더에'라고 하지 않고, 앞 실행이 남긴 것일 수 있다고 알린다
        assert!(refused.starts_with("코드 폴더와 같은 저장소에") && refused.contains("(예: legacy/src/Foo.java, uploads/a.log)") && refused.contains("그 가운데 2개는 코드 폴더 밖의 파일입니다"), "{refused}");
        let kept = discard_plan(&code, &out.branch, Some("main")).unwrap_err();
        assert!(kept.contains("커밋하지 않은 변경이 2개"), "{kept}");
        // 지금 가지가 버릴 작업 가지다: 여기서 커밋하면 함께 버려지므로 남길 변경은 기준 가지로 옮겨 커밋하라고 한다
        assert!(kept.contains("함께 버려집니다") && kept.contains("git checkout main"), "{kept}");
        // 사람이 자기 변경을 치우면 버리기 확인 창에 이 태스크가 바꾼 파일만 보인다
        sh(&shop, "git reset -q && git checkout -q -- legacy && rm -rf uploads");
        let plan = discard_plan(&code, &out.branch, Some("main")).unwrap();
        assert_eq!((plan.lost_files.clone(), plan.outside_files.clone()), (vec!["rebuild/app.js".to_string(), "rebuild/src/주문목록.html".to_string()], vec![]));
        let _ = fs::remove_dir_all(shop.parent().unwrap());
    }

    #[test]
    fn a_discard_warns_when_the_branch_holds_changes_outside_the_code_folder() {
        let (shop, code) = monorepo("olddiscard");
        // 예전 판처럼 저장소 전체를 담은 작업 가지(사람이 고친 legacy/ 파일이 섞여 있다)
        sh(&shop, "git checkout -q -b feedev/task-t-be-1 && echo x >> rebuild/app.js && echo human >> legacy/src/Foo.java && git mv rebuild/app.js rebuild/main.js && git add -A && git commit -q -m 'feedev: T-BE-1 구현'");
        let plan = discard_plan(&code, "feedev/task-t-be-1", Some("main")).unwrap();
        assert_eq!(plan.lost_commits.len(), 1);
        // 이름을 바꾼 파일은 원래 이름과 새 이름을 함께 적는다(버리면 둘 다 돌아간다)
        assert_eq!(plan.lost_files, ["legacy/src/Foo.java", "rebuild/app.js", "rebuild/main.js"]);
        assert_eq!(plan.outside_files, ["legacy/src/Foo.java"], "코드 폴더 밖의 파일을 따로 알린다");
        let _ = fs::remove_dir_all(shop.parent().unwrap());
    }

    #[test]
    fn the_code_folder_is_known_even_when_the_agent_removes_it() {
        // 코드 폴더의 자리는 에이전트를 돌리기 전에 읽어 둔다: 에이전트가 코드 폴더를 지워도 커밋은 그 폴더 안으로 한정된다
        let (shop, code) = monorepo("gone");
        let tool = fake_agent(shop.parent().unwrap(), "echo human >> ../legacy/src/Foo.java\ncd .. && rm -rf rebuild");
        let out = run_task_pipeline(&code, &task("T-BE-2"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(out.commit_error.is_none(), "{:?}", out.commit_error);
        let commit = out.commit.clone().expect("지운 것도 이 태스크의 변경이다");
        assert_eq!(git(&shop, &["show", "--name-only", "--format=", &commit]).unwrap().trim(), "rebuild/app.js");
        assert_eq!((out.changed_files.clone(), out.outside_files.clone()), (vec!["rebuild/app.js".to_string()], vec!["legacy/src/Foo.java".to_string()]));
        assert_eq!(uncommitted(&shop), ["legacy/src/Foo.java"], "코드 폴더 밖의 변경은 그대로 남는다");
        let _ = fs::remove_dir_all(shop.parent().unwrap());
    }

    #[test]
    fn refusals_name_where_the_uncommitted_changes_are() {
        let files = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        // 코드 폴더 안(또는 저장소 맨 위가 코드 폴더)이면 지금 글 그대로다
        let inside = dirty_message(&files(&["rebuild/a.js"]), Some("rebuild/"));
        assert_eq!(inside, "코드 폴더에 커밋하지 않은 변경이 1개 있습니다(예: rebuild/a.js). 이 태스크의 변경과 섞이지 않게 커밋하거나 치운 뒤 다시 실행하십시오");
        assert!(dirty_message(&files(&["legacy/A.java"]), Some("")).starts_with("코드 폴더에"), "코드 폴더가 저장소 맨 위면 모두 안이다");
        assert!(dirty_message(&files(&["legacy/A.java"]), None).starts_with("코드 폴더에"), "자리를 모르면 나누지 않는다");
        // 코드 폴더 밖의 파일이 섞이면 그 파일을 앞에 보이고 몇 개인지 알린다
        let mixed = dirty_message(&files(&["rebuild/a.js", "rebuild/b.js", "rebuild/c.js", "legacy/A.java"]), Some("rebuild/"));
        assert!(mixed.contains("변경이 4개 있습니다(예: legacy/A.java, rebuild/a.js, rebuild/b.js)") && mixed.contains("그 가운데 1개는 코드 폴더 밖의 파일입니다"), "{mixed}");
        // 버리기: 작업 가지에 있지 않으면 지금 글, 작업 가지에 있으면 기준 가지로 옮겨 커밋하라고 한다(기준 가지를 모르면 이름 없이)
        assert_eq!(discard_dirty_message(&files(&["a.txt"]), false, Some("main")), "커밋하지 않은 변경이 1개 있어 버리지 않았습니다(예: a.txt). 먼저 커밋하거나 치우십시오");
        assert!(discard_dirty_message(&files(&["a.txt"]), true, Some("develop")).contains("기준 가지로 옮긴 뒤(git checkout develop) 커밋하고"));
        let unknown = discard_dirty_message(&files(&["a.txt"]), true, None);
        assert!(unknown.contains("함께 버려집니다") && !unknown.contains("git checkout"), "{unknown}");
    }

    #[test]
    fn non_ascii_file_names_are_read_as_they_are() {
        // `git status --porcelain -z`: 이름 바꿈(R)은 새 이름을 쓰고 원래 이름 칸을 건너뛴다. 이름에 빈칸·따옴표가 있어도 그대로 읽는다
        let out = "R  docs/새 이름.md\0docs/old.md\0 M src/a \"b\".ts\0?? 설계/화면.md\0C  c2.txt\0c1.txt\0";
        let entry = |p: &str, o: Option<&str>| (p.to_string(), o.map(str::to_string));
        assert_eq!(porcelain_entries(out), [entry("docs/새 이름.md", Some("docs/old.md")), entry("src/a \"b\".ts", None), entry("설계/화면.md", None), entry("c2.txt", None)]);
        assert!(porcelain_entries("").is_empty());
        // 이름 바꿈이 코드 폴더 경계를 넘으면 원래 이름도 그쪽에 센다(폴더 밖에서 지워진 원래 파일은 커밋하지 않는다)
        let moved = vec![entry("rebuild/Foo.java", Some("legacy/Foo.java")), entry("legacy/Bar.java", Some("rebuild/Bar.java")), entry("rebuild/b.js", Some("rebuild/a.js")), entry("README.md", None)];
        assert_eq!(split_by_folder(moved.clone(), "rebuild/"), (vec!["rebuild/Foo.java".to_string(), "rebuild/Bar.java".into(), "rebuild/b.js".into()], vec!["legacy/Foo.java".to_string(), "legacy/Bar.java".into(), "README.md".into()]));
        assert_eq!(split_by_folder(moved, "").1, Vec::<String>::new(), "코드 폴더가 저장소 맨 위면 모두 안이다");
        let (code, tool) = repo_with_agent("korean", "src/a.txt");
        fs::write(&tool, "#!/bin/sh\nmkdir -p docs && echo x > docs/설계.md\necho '끝'\n").unwrap();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        // 결과 로그와 서버에 남기는 실행 기록(changedFiles)에 이름이 그대로 남는다
        assert_eq!(out.changed_files, ["docs/설계.md"]);
        assert!(out.diff_stat.contains("1 file changed"), "{}", out.diff_stat);
        // [바뀐 내용 보기]도 이름을 그대로 보인다
        let stat = commit_stat(&code, out.commit.as_deref().unwrap()).unwrap();
        assert!(stat.contains("docs/설계.md") && !stat.contains("\\354"), "{stat}");
        // 시작 전 확인의 '예:'도 그대로 보인다
        fs::write(code.join("주문목록.html"), "x").unwrap();
        let err = preflight(&code).unwrap_err();
        assert!(err.contains("(예: 주문목록.html)"), "{err}");
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn the_verify_command_is_suggested_from_the_build_files() {
        let dir = std::env::temp_dir().join(format!("feedev-suggest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!((suggest_verify_command(&dir), verify_command_reason(&dir)), (None, None));
        fs::write(dir.join("package.json"), "{}").unwrap();
        assert_eq!((suggest_verify_command(&dir), verify_command_reason(&dir)), (Some("npm test"), Some("package.json")));
        fs::write(dir.join("build.gradle.kts"), "").unwrap();
        assert_eq!((suggest_verify_command(&dir), verify_command_reason(&dir)), (Some("gradle test"), Some("build.gradle.kts")));
        fs::write(dir.join("gradlew"), "").unwrap();
        assert_eq!(suggest_verify_command(&dir), Some("./gradlew test"));
        // Maven 레거시에는 npm test 를 권하지 않는다
        fs::write(dir.join("pom.xml"), "<project/>").unwrap();
        assert_eq!((suggest_verify_command(&dir), verify_command_reason(&dir)), (Some("mvn -q test"), Some("pom.xml")));
        fs::write(dir.join("mvnw"), "").unwrap();
        assert_eq!(suggest_verify_command(&dir), Some("./mvnw -q test"));
        let py = dir.join("py");
        fs::create_dir_all(&py).unwrap();
        fs::write(py.join("requirements.txt"), "").unwrap();
        assert_eq!((suggest_verify_command(&py), verify_command_reason(&py)), (Some("pytest"), Some("requirements.txt")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spec_files_are_not_overwritten_without_choosing() {
        let dir = std::env::temp_dir().join(format!("feedev-spec-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("infra/local-aws")).unwrap();
        fs::write(dir.join("docker-compose.yml"), "mine").unwrap();
        let file = |path: &str, content: &str| feedev_core::design::spec::SpecFile { path: path.into(), content: content.into() };
        let files = vec![file("docker-compose.yml", "generated"), file("infra/local-aws/main.tf", "tf")];
        let plan = spec_write_plan(&dir, &files).unwrap();
        assert_eq!((plan.existing.clone(), plan.new_files.clone()), (vec!["docker-compose.yml".to_string()], vec!["infra/local-aws/main.tf".to_string()]));
        let side = write_spec_files_with(&dir, &files, WriteMode::SideBySide).unwrap();
        assert_eq!((side.new_files, side.side_by_side, side.overwritten), (1, 1, 0));
        assert_eq!(fs::read_to_string(dir.join("docker-compose.yml")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(dir.join("docker-compose.yml.new")).unwrap(), "generated");
        let skip = write_spec_files_with(&dir, &files, WriteMode::SkipExisting).unwrap();
        assert_eq!((skip.skipped, skip.overwritten), (2, 0));
        let over = write_spec_files_with(&dir, &files, WriteMode::Overwrite).unwrap();
        assert_eq!(over.summary(), "덮어쓴 파일 2개");
        assert_eq!(fs::read_to_string(dir.join("docker-compose.yml")).unwrap(), "generated");
        assert!(spec_write_plan(&dir, &[file("../x", "")]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// 진행을 받은 때와 함께 모으는 지켜보기. 멈추기 손잡이도 돌려준다
    fn recording_watch() -> (Watch, agents::WorkHandle, std::sync::Arc<std::sync::Mutex<Vec<(Instant, Progress)>>>) {
        let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = got.clone();
        let stop = agents::WorkHandle::default();
        (Watch::new(stop.clone(), move |p| sink.lock().unwrap().push((Instant::now(), p))), stop, got)
    }

    /// 진행 줄이 흐르다 `at` 줄이 오면 [멈추기]를 누르는 지켜보기
    fn stop_at(at: &'static str) -> (Watch, agents::WorkHandle) {
        let stop = agents::WorkHandle::default();
        let presser = stop.clone();
        (Watch::new(stop.clone(), move |p| if matches!(&p, Progress::Line(l) if l == at) { presser.stop() }), stop)
    }

    #[test]
    fn the_pipeline_streams_its_progress_line_by_line() {
        let (code, tool) = repo_with_agent("stream", "src/a.txt");
        // 가짜 Claude Code: 사건 줄(stream-json)과 그냥 줄을 섞어, 한 줄 찍고 쉬었다가 더 찍는다
        let script = concat!(
            "#!/bin/sh\n",
            "mkdir -p src && echo done >> src/a.txt\n",
            "echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Edit\",\"input\":{\"file_path\":\"src/a.txt\"}}]}}'\n",
            "echo '첫 줄'\n",
            "sleep 1\n",
            "echo '둘째 줄'\n",
            "echo '{\"type\":\"result\",\"is_error\":false,\"num_turns\":2,\"duration_ms\":1000,\"result\":\"한 일: a.txt 고침\"}'\n",
        );
        fs::write(&tool, script).unwrap();
        let (watch, _stop, got) = recording_watch();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "echo 'verify ok'", 0, claim(&code), &watch).unwrap();
        assert!(out.passed && !out.stopped && out.verify_label() == "검증 통과", "{}", out.agent_log);
        let got = got.lock().unwrap().clone();
        let lines: Vec<(Instant, String)> = got.iter().filter_map(|(t, p)| if let Progress::Line(l) = p { Some((*t, l.clone())) } else { None }).collect();
        let at = |needle: &str| lines.iter().position(|(_, l)| l == needle).unwrap_or_else(|| panic!("'{needle}' 없음: {lines:?}"));
        // 단계 표시 → 에이전트가 한 일(사건 줄은 읽는 말로) → 출력 → 검증 명령 출력 → 커밋이 차례로 흐른다
        let order = ["=== 시도 1/1 (Claude Code) ===", "· Edit src/a.txt", "첫 줄", "둘째 줄", "끝남 · 2턴 · 1초", "--- 검증 명령 실행: echo 'verify ok' ---", "verify ok"];
        let positions: Vec<usize> = order.iter().map(|n| at(n)).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{lines:?}");
        assert!(lines.iter().any(|(_, l)| l.starts_with("--- 검증: 검증 통과")) && lines.iter().any(|(_, l)| l.starts_with("--- 바뀐 파일 1개를 작업 가지 feedev/task-task-001에 커밋했습니다")), "{lines:?}");
        // 끝난 뒤에 몰아서가 아니라 나오는 대로 넘긴다
        let (first, second) = (lines[at("첫 줄")].0, lines[at("둘째 줄")].0);
        assert!(second.duration_since(first) >= Duration::from_millis(500), "{:?}", second.duration_since(first));
        let stages: Vec<&str> = got.iter().filter_map(|(_, p)| if let Progress::Stage(s) = p { Some(s.as_str()) } else { None }).collect();
        assert!(stages.contains(&"Claude Code 일하는 중 · 시도 1/1") && stages.contains(&"검증 명령 실행 중 · echo 'verify ok'") && stages.last() == Some(&"바뀐 파일을 작업 가지에 남기는 중"), "{stages:?}");
        // 로그에는 사건 줄을 읽는 말로 남기고, 마지막 답은 사건에서 꺼낸다
        assert!(out.agent_log.contains("· Edit src/a.txt") && !out.agent_log.contains("\"tool_use\""), "{}", out.agent_log);
        assert_eq!(out.final_answer, "한 일: a.txt 고침");
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn stopping_kills_the_agent_and_keeps_what_changed_on_the_task_branch() {
        let (code, tool) = repo_with_agent("stop", "src/a.txt");
        fs::write(&tool, "#!/bin/sh\nmkdir -p src && echo part > src/a.txt\necho '시작'\nsleep 30\necho never > src/never.txt\n").unwrap();
        // '시작' 줄이 흐르면 [멈추기]를 누른다. 재시도를 켜 두어도 다시 맡기지 않는다
        let (watch, stop) = stop_at("시작");
        let begun = Instant::now();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "true", 2, claim(&code), &watch).unwrap();
        assert!(begun.elapsed() < Duration::from_secs(10), "{:?}", begun.elapsed());
        assert!(stop.is_stopped() && out.stopped && !out.passed && out.verify.is_none() && out.attempts == 1, "멈추면 검증·재시도를 하지 않는다: {}", out.agent_log);
        assert_eq!((out.verify_label(), out.task_status()), (STOPPED_LABEL, "blocked"));
        assert!(out.result_label().starts_with("사용자가 멈춤 — 돌던 에이전트·검증 명령을 끊었고") && out.result_label().contains("바뀐 파일 1개"), "{}", out.result_label());
        assert!(out.agent_log.contains("--- 사용자가 멈춤: 에이전트를 끊었습니다. 검증과 재시도는 하지 않았습니다 ---"), "{}", out.agent_log);
        // 끊긴 에이전트는 그 뒤의 일을 하지 못했다. 그때까지 바뀐 파일은 작업 가지에 커밋했다(기준 가지는 그대로)
        std::thread::sleep(Duration::from_millis(300));
        assert!(!code.join("src/never.txt").exists());
        assert_eq!((out.changed_files.clone(), out.branch.as_str(), out.base_branch.as_str()), (vec!["src/a.txt".to_string()], "feedev/task-task-001", "main"));
        assert!(out.commit.is_some() && git(&code, &["log", "-1", "--format=%B"]).unwrap().contains("검증: 사용자가 멈춤 · 시도 1회"));
        assert_eq!(git(&code, &["log", "-1", "--format=%s", "main"]).unwrap(), "init");
        assert!(uncommitted(&code).is_empty() && agents::folder_busy(&code).is_none());
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn stopping_during_the_verify_command_kills_it_and_keeps_no_result() {
        let (code, tool) = repo_with_agent("stopverify", "src/a.txt");
        let (watch, _stop) = stop_at("검증 시작");
        let begun = Instant::now();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "echo '검증 시작'; sleep 30; touch never.txt", 1, claim(&code), &watch).unwrap();
        assert!(begun.elapsed() < Duration::from_secs(10), "{:?}", begun.elapsed());
        // 끊은 검증은 통과도 실패도 아니다(시험 기록으로 남기지 않는다). 다시 맡기지도 않는다
        assert!(out.stopped && out.verify.is_none() && out.command_error.is_none() && out.attempts == 1, "{}", out.agent_log);
        assert!(out.agent_log.contains("사용자가 멈춤: 검증 명령을 끊었습니다"), "{}", out.agent_log);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!code.join("never.txt").exists());
        assert!(out.commit.is_some() && out.changed_files == ["src/a.txt"], "에이전트가 바꾼 파일은 작업 가지에 남긴다");
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_pipeline_stopped_before_it_starts_runs_no_agent() {
        let (code, tool) = repo_with_agent("stopfirst", "src/a.txt");
        let stop = agents::WorkHandle::default();
        stop.stop();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "true", 1, claim(&code), &Watch::new(stop, |_| {})).unwrap();
        assert!(out.stopped && out.attempts == 0 && out.commit.is_none() && !code.join("src/a.txt").exists());
        assert_eq!((out.branch.as_str(), out.verify_label()), ("feedev/task-task-001", STOPPED_LABEL));
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn stopping_a_retry_does_not_report_the_earlier_failed_check_as_this_runs_check() {
        let (code, tool) = repo_with_agent("stopretry", "src/a.txt");
        // 첫 시도는 바로 끝나고 검증에 떨어진다. 다시 맡긴 둘째 시도가 도는 중에 [멈추기]를 누른다
        fs::write(&tool, "#!/bin/sh\nmkdir -p src && echo more >> src/a.txt\nif [ -f .feedev/tried ]; then echo '다시 시도'; sleep 30; else touch .feedev/tried; echo '첫 시도'; fi\n").unwrap();
        let (watch, _stop) = stop_at("다시 시도");
        let begun = Instant::now();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "echo 'assert failed' >&2; exit 2", 1, claim(&code), &watch).unwrap();
        assert!(begun.elapsed() < Duration::from_secs(10), "{:?}", begun.elapsed());
        assert!(out.stopped && out.attempts == 2 && !out.passed, "{}", out.agent_log);
        // 마지막 코드는 검증하지 않았다: 앞선 시도의 실패를 이 실행의 검증으로 남기지 않는다(그 결과는 로그에 있다)
        assert!(out.verify.is_none() && out.verify_label() == STOPPED_LABEL && out.result_label().contains("검증하지 않았습니다"), "{}", out.result_label());
        assert!(out.agent_log.contains("--- 검증: 검증 실패") && out.agent_log.contains("사용자가 멈춤: 에이전트를 끊었습니다"), "{}", out.agent_log);
        assert!(out.commit.is_some() && out.changed_files == ["src/a.txt"]);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_retry_whose_agent_fails_does_not_report_the_earlier_check_as_this_runs_check() {
        let (code, tool) = repo_with_agent("agentfail", "src/a.txt");
        // 첫 시도는 끝나고 검증에 떨어진다. 다시 맡긴 둘째 시도는 파일을 조금 더 고치다 오류로 끝난다(시간 초과·API 오류 등)
        fs::write(&tool, "#!/bin/sh\nmkdir -p src && echo more >> src/a.txt\nif [ -f .feedev/tried ]; then echo 'Error: rate limited' >&2; exit 1; fi\ntouch .feedev/tried\necho '한 일: 첫 시도'\n").unwrap();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "echo 'assert failed' >&2; exit 2", 1, claim(&code), &Watch::quiet()).unwrap();
        assert!(!out.passed && !out.stopped && out.attempts == 2 && out.agent_exit_code == Some(1), "{}", out.agent_log);
        // 마지막 코드는 검증하지 않았다: 앞 시도의 검증 실패와 마지막 답을 이 실행의 것으로 남기지 않는다(그 결과는 로그에 있다)
        assert!(out.verify.is_none(), "{:?}", out.verify.as_ref().map(|v| v.summary.clone()));
        assert_eq!((out.verify_label(), out.task_status()), ("에이전트 실패", "blocked"));
        assert!(out.result_label().starts_with("에이전트가 끝까지 일하지 못했습니다 — 로그를 확인하십시오"), "{}", out.result_label());
        assert!(out.final_answer.is_empty(), "{}", out.final_answer);
        assert!(out.agent_log.contains("--- 검증: 검증 실패") && out.agent_log.contains("--- 에이전트 실패: rate limited ---"), "{}", out.agent_log);
        // 고치다 만 둘째 시도의 변경까지 커밋하고, 커밋 메시지도 에이전트 실패라고 적는다
        assert!(out.commit.is_some() && git(&code, &["log", "-1", "--format=%B"]).unwrap().contains("검증: 에이전트 실패 · 시도 2회"), "{:?}", out.commit_error);
        assert_eq!(fs::read_to_string(code.join("src/a.txt")).unwrap().lines().count(), 2);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_task_branch_counts_only_the_commits_it_added() {
        let (code, _) = repo_with_agent("since", "src/a.txt");
        sh(&code, "git checkout -q -b feedev/task-t-1");
        // 커밋하지 못한 실행의 작업 가지에는 제 커밋이 없다(가지 끝은 기준 가지의 커밋이다)
        assert_eq!(commits_since(&code, "main", "feedev/task-t-1"), Some(0));
        sh(&code, "echo x > a.txt && git add -A && git -c user.name=시험 -c user.email=t@example.com commit -q -m 'feedev: T-1'");
        assert_eq!(commits_since(&code, "main", "feedev/task-t-1"), Some(1));
        assert_eq!(commits_since(&code, "feedev/task-t-1", "main"), Some(0));
        // 모르는 이름이나 옵션처럼 보이는 이름은 읽지 않는다
        assert_eq!(commits_since(&code, "없는-가지", "feedev/task-t-1"), None);
        assert_eq!(commits_since(&code, "--all", "feedev/task-t-1"), None);
        assert_eq!(commits_since(&code, "main", " "), None);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_task_is_committed_under_feedev_when_no_name_or_email_is_set() {
        let (code, tool) = repo_with_agent("noident", "src/a.txt");
        // git 을 처음 쓰는 컴퓨터처럼 사용자의 git 설정을 가리고, 이 저장소에도 이름·메일이 없다.
        // git 이 이름·메일을 짐작하지도 않는다(user.useConfigOnly: 호스트 이름에 도메인이 없어 짐작하지 못할 때와 같다)
        sh(&code, "git config --unset user.name && git config --unset user.email && git config user.useConfigOnly true");
        let _hidden = hide_user_git_config(code.parent().unwrap());
        // 실제 git 의 오류: 'Author identity unknown'·'Please tell me who you are' 뒤 마지막 줄이 이것이라, 오류 글의 마지막 줄로는 알아보지 못한다
        let err = git(&code, &["commit", "--allow-empty", "-q", "-m", "x"]).unwrap_err();
        assert_eq!(err, "fatal: no email was given and auto-detection is disabled");
        assert!(!commit_identity_given(&code));
        assert_eq!(commit_identity(&code), FEEDEV_IDENTITY[2]);
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(out.commit.is_some() && out.commit_error.is_none(), "{:?}", out.commit_error);
        assert!(out.result_label().contains("에 커밋 ") && !out.result_label().contains("커밋하지 못함"), "{}", out.result_label());
        assert_eq!(git(&code, &["log", "-1", "--format=%an <%ae> · %cn <%ce>"]).unwrap(), "FEEDEV <feedev@localhost> · FEEDEV <feedev@localhost>");
        // 바뀐 파일은 작업 가지에 커밋되어 다음 [AI 구현+검증]이 시작 전 확인에서 멈추지 않는다
        assert!(uncommitted(&code).is_empty() && preflight(&code).is_ok(), "{:?}", uncommitted(&code));
        // 이름만 비어 있어도('empty ident name') FEEDEV 이름으로 커밋한다. 설정한 메일은 그대로 둔다(빠진 이름만 채운다)
        sh(&code, "git config user.name '' && git config user.email t@example.com");
        assert!(!commit_identity_given(&code));
        assert_eq!(commit_identity(&code), FEEDEV_IDENTITY[0]);
        let (_, tool2) = repo_with_agent("noident2", "src/b.txt");
        let next = run_task_pipeline(&code, &task("TASK-002"), "claude", &tool2, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(next.commit.is_some(), "{:?}", next.commit_error);
        assert_eq!(git(&code, &["log", "-1", "--format=%an <%ae>"]).unwrap(), "FEEDEV <t@example.com>");
        // 이름·메일이 설정에 있으면 그 이름으로 커밋한다(FEEDEV 이름으로 바꾸지 않는다)
        sh(&code, "git config user.name 시험");
        assert!(commit_identity_given(&code));
        assert!(commit_identity(&code).is_empty());
        let (_, tool3) = repo_with_agent("noident3", "src/c.txt");
        let third = run_task_pipeline(&code, &task("TASK-003"), "claude", &tool3, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(third.commit.is_some(), "{:?}", third.commit_error);
        assert_eq!(git(&code, &["log", "-1", "--format=%an <%ae>"]).unwrap(), "시험 <t@example.com>");
        let _ = fs::remove_dir_all(code.parent().unwrap());
        let _ = fs::remove_dir_all(tool2.parent().unwrap());
        let _ = fs::remove_dir_all(tool3.parent().unwrap());
    }

    /// git 이 커밋할 때와 같은 기준으로 본다: 메일만 설정하면 git 이 이름을 짐작해 그 메일로 커밋한다(FEEDEV 메일로 바꾸지 않는다)
    #[test]
    fn a_task_is_committed_with_the_configured_email_when_only_the_email_is_set() {
        let (code, tool) = repo_with_agent("emailonly", "src/a.txt");
        // 사용자의 git 설정을 가리고, 이 저장소에는 메일만 둔다(이름 설정도 user.useConfigOnly 도 없다)
        sh(&code, "git config --unset user.name && git config user.email me@corp.example");
        let _hidden = hide_user_git_config(code.parent().unwrap());
        // 이름은 git 이 이 컴퓨터의 사용자 이름에서 짐작한 것이다. 짐작하지 못하는 컴퓨터에서만 이름을 FEEDEV 로 채운다
        let guessed = git(&code, &["var", "GIT_AUTHOR_IDENT"]).ok().map(|ident| ident.split(" <").next().unwrap_or_default().to_string());
        assert_eq!(commit_identity(&code), if guessed.is_some() { &[][..] } else { FEEDEV_IDENTITY[0] });
        let name = guessed.unwrap_or_else(|| "FEEDEV".into());
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(out.commit.is_some() && out.commit_error.is_none(), "{:?}", out.commit_error);
        assert_eq!(git(&code, &["log", "-1", "--format=%an <%ae> · %cn <%ce>"]).unwrap(), format!("{name} <me@corp.example> · {name} <me@corp.example>"));
        // 설정이 하나도 없어도 git 이 이름·메일을 짐작해 커밋하는 컴퓨터면 FEEDEV 것으로 바꾸지 않는다
        sh(&code, "git config --unset user.email");
        assert_eq!(commit_identity(&code).is_empty(), ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"].into_iter().all(|var| git(&code, &["var", var]).is_ok()));
        // 메일 설정이 없어도 EMAIL 환경 변수가 있으면 git 처럼 그 메일로 커밋한다
        GIT_ENV.with(|env| env.borrow_mut().push(("EMAIL", Some("env@corp.example".into()))));
        fs::write(code.join("b.txt"), "b\n").unwrap();
        commit_task(&code, "", "feedev: EMAIL").unwrap();
        assert_eq!(git(&code, &["log", "-1", "--format=%ae · %ce"]).unwrap(), "env@corp.example · env@corp.example");
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    /// git 이 커밋을 거절하면 빠진 쪽만 FEEDEV 이름·메일로 채운다(설정한 이름이나 메일은 커밋에 그대로 남는다)
    #[test]
    fn only_the_missing_name_or_email_is_filled_in_when_git_refuses_to_commit() {
        let (code, _) = repo_with_agent("fillmissing", "src/a.txt");
        let _hidden = hide_user_git_config(code.parent().unwrap());
        // git 이 짐작하지 않는 저장소(user.useConfigOnly)에 이름만 있다: 메일만 채운다
        sh(&code, "git config --unset user.email && git config user.useConfigOnly true");
        assert_eq!(commit_identity(&code), FEEDEV_IDENTITY[1]);
        fs::write(code.join("a.txt"), "1\n").unwrap();
        commit_task(&code, "", "feedev: 1").unwrap();
        assert_eq!(git(&code, &["log", "-1", "--format=%an <%ae> · %cn <%ce>"]).unwrap(), "시험 <feedev@localhost> · 시험 <feedev@localhost>");
        // 메일만 있으면 이름만 채운다
        sh(&code, "git config --unset user.name && git config user.email me@corp.example");
        assert_eq!(commit_identity(&code), FEEDEV_IDENTITY[0]);
        fs::write(code.join("a.txt"), "2\n").unwrap();
        commit_task(&code, "", "feedev: 2").unwrap();
        assert_eq!(git(&code, &["log", "-1", "--format=%an <%ae> · %cn <%ce>"]).unwrap(), "FEEDEV <me@corp.example> · FEEDEV <me@corp.example>");
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    #[test]
    fn a_long_last_answer_is_kept_even_when_the_output_is_cut_to_its_end() {
        let (code, tool) = repo_with_agent("longanswer", "src/a.txt");
        // 마지막 답이 아주 길어 출력(끝 64KB만 남김)에서는 사건 줄이 잘린다. 나오는 대로 받은 사건에서 꺼낸다
        let answer = format!("한 일: {}끝", "가".repeat(30_000));
        let result = serde_json::json!({ "type": "result", "is_error": false, "num_turns": 1, "duration_ms": 1000, "result": answer });
        let event = code.parent().unwrap().join("result.json");
        fs::write(&event, format!("{result}\n")).unwrap();
        fs::write(&tool, format!("#!/bin/sh\nmkdir -p src && echo done >> src/a.txt\ncat '{}'\n", event.display())).unwrap();
        let out = run_task_pipeline(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "", 0, claim(&code), &Watch::quiet()).unwrap();
        assert!(out.passed, "{}", out.agent_log);
        assert!(out.final_answer.starts_with("한 일: 가가가") && out.final_answer.ends_with('…') && !out.final_answer.contains('"'), "{}", out.final_answer.chars().take(80).collect::<String>());
        assert!(out.final_answer.chars().count() <= MAX_ANSWER + 1);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }

    /// 이 컴퓨터 설정의 실행 정책과 제한 시간을 따른다: 엄격 제한이면 에이전트에게 쉘을 주지 않고(검증 명령은 파이프라인이 돌린다), 제한 시간을 넘기면 끊는다
    #[test]
    fn the_pipeline_follows_the_tool_policy_and_the_time_limit() {
        let (code, _) = repo_with_agent("policy", "src/a.txt");
        let args_file = code.parent().unwrap().join("args.txt");
        let tool = fake_agent(code.parent().unwrap(), &format!("for a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\nmkdir -p src && echo a > src/a.txt", args_file.display()));
        let out = run_task_pipeline_with_policy(&code, &task("TASK-001"), "claude", &tool, &AgentSettings::default(), None, "test -f src/a.txt", 0, claim(&code), &Watch::quiet(), CodeToolPolicy::StrictEditOnly, Duration::from_secs(60)).unwrap();
        assert!(out.passed && out.verify_label() == "검증 통과" && out.changed_files == ["src/a.txt"], "{}", out.agent_log);
        let args: Vec<String> = fs::read_to_string(&args_file).unwrap().lines().map(str::to_string).collect();
        let after = |flag: &str| args.iter().position(|a| a == flag).map(|ix| args[ix + 1].clone()).unwrap_or_default();
        assert!(after("--disallowedTools").split(',').any(|t| t == "Bash") && !after("--allowedTools").split(',').any(|t| t == "Bash"), "{args:?}");
        // 제한 시간을 넘긴 에이전트는 끊고, 다시 맡기지 않은 채(재시도 0회) 까닭을 남긴다
        let slow = fake_agent(code.parent().unwrap(), "sleep 30");
        let begun = Instant::now();
        let late = run_task_pipeline_with_policy(&code, &task("TASK-002"), "claude", &slow, &AgentSettings::default(), None, "true", 0, claim(&code), &Watch::quiet(), CodeToolPolicy::WorkspaceWrite, Duration::from_millis(1500)).unwrap();
        assert!(begun.elapsed() < Duration::from_secs(15), "{:?}", begun.elapsed());
        assert!(!late.passed && late.agent_log.contains("안에 끝나지 않아 멈췄습니다"), "{}", late.agent_log);
        let _ = fs::remove_dir_all(code.parent().unwrap());
    }
}
