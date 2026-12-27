//! 분석 · 설계 화면(개요의 1단계):
//!   1. 기존 코드(AS-IS) 폴더·저장소와 자료실 문서를 분석한다(코드는 읽기만 한다)
//!   2. 분석 결과로 새 설계 초안을 미리 보고, 설계 작업 폴더에 쓰고, 첫 버전(v0.1)을 만든다
//!   3. 구현 계약(OpenAPI 3.1 · DDL · 인수 시나리오 · 권한표)을 뽑아 내보낸다

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use feedev_core::{
    AnalysisReportRecord, AnalysisSource, ApplyDraftRequest, DesignStatus, FileEntry, ProjectDetail, ProjectRepo, RunAnalysisRequest, UpdateProject,
    design::{
        analyze::{self, AccessRule, AsIsReport, CodeFinding, DiscoveredEndpoint, DiscoveredScreen, DraftFile, IdCarry, OpsDependency, RebuildRisk, ScheduledJob, SkippedGroup, StackItem, SynthesizedDraft},
        checkpoint,
        diff::{self, SemanticDiff},
        spec::{SpecBundle, SpecFile},
        version::NewVersion,
    },
    perm,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    app::menu_label,
    client::Api,
    code_runner::{self, SpecWritePlan, WriteMode},
    local_settings,
    pages::{ProjectChanged, code_folder_signal, design_folder_problem},
    ui::{self, chip, error_banner, note},
};

/// 분석 화면에서 [설계 검토]나 [설계 작업] 등 다른 메뉴로 바로 이동할 때 보낸다
pub struct OpenMenu(pub &'static str);

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

// ---- 보내기 전 크기 검사(서버 한도 16MiB) ---------------------------------------------

/// 서버가 받는 분석 결과의 크기(16MiB)보다 조금 작게 잡아, 넘으면 보내지 않는다
pub const MAX_SEND_BYTES: usize = 15 * 1024 * 1024;

fn megabytes(bytes: usize) -> String {
    format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
}

pub fn too_big_message(bytes: usize) -> String {
    format!("보낼 분석 결과가 너무 큽니다(약 {}, 최대 16MB). 기존 코드 폴더를 하위 폴더로 나눠 분석하십시오.", megabytes(bytes))
}

/// 서버가 큰 본문을 받지 않았을 때(413)의 말을 같은 뜻의 앱 안내로 바꾼다. 다른 오류는 그대로 둔다
pub fn explain_send_error(err: String, bytes: usize) -> String {
    if err.contains("(413)") || err.to_ascii_lowercase().contains("length limit") {
        format!("보낼 분석 결과가 너무 큽니다(약 {}). 서버가 받을 수 있는 크기를 넘었습니다. 기존 코드 폴더를 하위 폴더로 나눠 분석하십시오.", megabytes(bytes))
    } else {
        err
    }
}

// ---- 분석 원천(폴더 · 커밋 · 가지) ---------------------------------------------------

/// 분석한 기존 코드 폴더의 원천: 폴더 이름(전체 경로가 아님), git 머리·가지, 커밋하지 않은 변경이 있는지.
/// 기존 코드는 남(고객)이 준 저장소일 수 있다. 그 `.git/config` 에 적힌 명령(core.fsmonitor · 필터 · 훅)이 이 컴퓨터 계정으로 돌지 않게,
/// 커밋 · 가지는 git 을 돌리지 않고 `.git` 의 파일(HEAD · refs · packed-refs)을 직접 읽고, 커밋하지 않은 변경은 그 명령들을 끈 `git status` 로 본다(`guarded_git`)
pub fn read_source(dir: &Path, git: Option<&Path>) -> AnalysisSource {
    let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    let Some(head) = read_git_head(dir) else { return AnalysisSource { folder, ..Default::default() } };
    let dirty = git.is_some_and(|git| git_dirty(dir, git));
    AnalysisSource { folder, commit: Some(head.commit.chars().take(7).collect()), branch: Some(head.branch.unwrap_or_else(|| "HEAD".into())), dirty }
}

/// `.git` 에서 직접 읽은 머리: 전체 커밋 번호와 가지 이름(떨어진 HEAD이면 없음)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHead {
    pub commit: String,
    pub branch: Option<String>,
}

fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 저장소 안의 이름만 받는다(`refs/…`, 위로 올라가거나 빈 마디가 없음). HEAD에 엉뚱한 경로를 적어 저장소 밖의 파일을 읽게 하지 못하게 한다
fn safe_ref_name(name: &str) -> bool {
    name.starts_with("refs/") && !name.split('/').any(|part| part.is_empty() || part == "." || part == "..") && !name.contains('\\') && !name.contains('\0')
}

/// `.git` 안의 작은 글 파일 하나를 읽는다. 보통 파일이 아니거나(이름 있는 파이프 · 장치 등. 읽다가 멈추지 않게) `max` 바이트보다 크면 읽지 않는다
fn read_git_file(path: &Path, max: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// HEAD · 따로 둔 ref · `.git` 파일 · commondir 의 크기 한도
const GIT_SMALL_FILE: u64 = 64 * 1024;
/// packed-refs 의 크기 한도(태그가 아주 많은 저장소도 담는다)
const GIT_PACKED_REFS: u64 = 256 * 1024 * 1024;

/// 그 폴더(또는 위 폴더)의 git 저장소 폴더와 refs 를 둔 공용 폴더. `.git` 이 파일(`gitdir: …`, 작업 트리 · 하위 저장소)이어도 따라간다
fn git_dirs(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut at = Some(dir);
    while let Some(here) = at {
        let dot = here.join(".git");
        let git_dir = if dot.is_dir() {
            Some(dot)
        } else if dot.is_file() {
            read_git_file(&dot, GIT_SMALL_FILE).and_then(|t| t.trim().strip_prefix("gitdir:").map(|p| here.join(p.trim())))
        } else {
            None
        };
        if let Some(git_dir) = git_dir.filter(|d| d.join("HEAD").is_file()) {
            let common = read_git_file(&git_dir.join("commondir"), GIT_SMALL_FILE).map(|c| git_dir.join(c.trim())).filter(|c| c.is_dir()).unwrap_or_else(|| git_dir.clone());
            return Some((git_dir, common));
        }
        at = here.parent();
    }
    None
}

/// 가지 이름이 가리키는 커밋: 따로 둔 ref 파일, 없으면 packed-refs. 다른 ref를 가리키는 ref도 몇 번까지 따라간다
fn resolve_ref(git_dir: &Path, common: &Path, name: &str) -> Option<String> {
    let mut name = name.to_string();
    for _ in 0..5 {
        if !safe_ref_name(&name) {
            return None;
        }
        let loose = [git_dir.join(&name), common.join(&name)].into_iter().find_map(|f| read_git_file(&f, GIT_SMALL_FILE));
        match loose.as_deref().map(str::trim) {
            Some(id) if is_object_id(id) => return Some(id.to_ascii_lowercase()),
            Some(text) if text.starts_with("ref:") => {
                name = text.trim_start_matches("ref:").trim().to_string();
                continue;
            }
            _ => {}
        }
        let packed = read_git_file(&common.join("packed-refs"), GIT_PACKED_REFS)?;
        return packed.lines().filter(|l| !l.starts_with('#') && !l.starts_with('^')).find_map(|l| l.split_once(' ').filter(|(_, r)| r.trim() == name).map(|(id, _)| id.trim().to_ascii_lowercase())).filter(|id| is_object_id(id));
    }
    None
}

/// git 을 돌리지 않고 `.git` 의 파일로 머리 커밋과 가지를 읽는다. 저장소가 아니거나 아직 커밋이 없으면 없다
pub fn read_git_head(dir: &Path) -> Option<GitHead> {
    let (git_dir, common) = git_dirs(dir)?;
    let head = read_git_file(&git_dir.join("HEAD"), GIT_SMALL_FILE)?;
    let head = head.trim();
    if let Some(name) = head.strip_prefix("ref:").map(str::trim) {
        let commit = resolve_ref(&git_dir, &common, name)?;
        let branch = name.strip_prefix("refs/heads/").map(str::to_string).unwrap_or_else(|| name.to_string());
        return Some(GitHead { commit, branch: Some(branch) });
    }
    is_object_id(head).then(|| GitHead { commit: head.to_ascii_lowercase(), branch: None })
}

/// 남이 준 저장소에서 git 을 돌릴 때의 보호: 이 컴퓨터 · 사용자의 git 설정을 읽지 않고(환경을 비우고 GIT_CONFIG_NOSYSTEM · GIT_CONFIG_GLOBAL),
/// 그 저장소 설정의 명령을 끈다(core.fsmonitor · 훅 · `blank` 로 받은 필터 키, 하위 저장소는 보지 않음). .git/index 를 고쳐 쓰지 않는다(GIT_OPTIONAL_LOCKS=0, 분석은 읽기만 한다)
fn guarded_git(git: &Path, dir: &Path, args: &[&str], blank: &[std::ffi::OsString]) -> Command {
    const NULL_FILE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut cmd = Command::new(git);
    cmd.env_clear();
    // git 을 띄우는 데 필요한 것만 물려받는다(Windows는 SYSTEMROOT가 있어야 뜬다)
    for key in ["PATH", "TMPDIR", "SYSTEMROOT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_FILE)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    // 필터 명령을 비운다. 키를 명령 줄(`-c 키=값`)이 아니라 환경으로 넘겨 이름에 '='가 들어 있어도 그대로 지운다
    if !blank.is_empty() {
        cmd.env("GIT_CONFIG_COUNT", blank.len().to_string());
        for (ix, key) in blank.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{ix}"), key).env(format!("GIT_CONFIG_VALUE_{ix}"), "");
        }
    }
    cmd.args(["-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false", "-c", "submodule.recurse=false", "-c", "protocol.allow=never"])
        .arg("-c")
        .arg(format!("core.hooksPath={NULL_FILE}"))
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    cmd
}

/// 보호한 git 을 한 번 돌린 결과
struct GuardedRun {
    /// 끝난 상태 코드. 시간 안에 끝나지 않아 끝냈거나 신호로 끝났으면 없다
    code: Option<i32>,
    /// 표준 출력(`limit` 바이트까지)
    out: Vec<u8>,
    /// 출력이 `limit` 를 넘었다(뒤는 받지 않았다)
    truncated: bool,
}

/// 보호한 git 을 돌려 표준 출력을 받는다(`limit` 바이트까지). 정해진 시간 안에 끝나지 않으면 끝내고 그때까지 받은 것을 돌려준다.
/// 끝난 뒤에도 출력이 닫히지 않으면(자식이 물려받아 쥐고 있음) 오래 기다리지 않고 못 본 것으로 한다
fn run_guarded(mut cmd: Command, limit: usize, timeout: std::time::Duration) -> Option<GuardedRun> {
    use std::io::Read as _;
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    // 출력이 많아도 막히지 않게 다른 줄기에서 받는다(한도를 넘으면 그만 읽는다. git 은 남은 출력을 쓰지 못하고 끝난다)
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut got = Vec::new();
        let _ = (&mut out).take(limit as u64 + 1).read_to_end(&mut got);
        let _ = send.send(got);
    });
    let deadline = std::time::Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let mut out = recv.recv_timeout(std::time::Duration::from_secs(2)).ok()?;
    let truncated = out.len() > limit;
    out.truncate(limit);
    Some(GuardedRun { code, out, truncated })
}

/// 설정 키 이름(바이트 그대로). 이름에 UTF-8 이 아닌 바이트가 있어도 그대로 넘겨야 그 필터를 비울 수 있다
#[cfg(unix)]
fn config_key(bytes: &[u8]) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStrExt as _;
    Some(std::ffi::OsStr::from_bytes(bytes).to_os_string())
}

#[cfg(not(unix))]
fn config_key(bytes: &[u8]) -> Option<std::ffi::OsString> {
    std::str::from_utf8(bytes).ok().map(std::ffi::OsString::from)
}

/// 필터 명령 키 목록의 크기 한도. 넘으면 다 비울 수 없으므로 git status 를 돌리지 않는다
const FILTER_KEYS_LIMIT: usize = 256 * 1024;

/// 그 저장소의 설정(따라 들인 파일 포함)에 적힌 필터 명령 키(`filter.<이름>.clean` · `smudge` · `process`). git status 전에 모두 비운다.
/// 다 알아내지 못하면(시간 넘김 · 오류 · 한도를 넘는 목록 · 넘길 수 없는 이름) 없다. 그때는 git status 를 돌리지 않는다(하나라도 빠지면 그 명령이 돈다)
fn filter_command_keys(dir: &Path, git: &Path) -> Option<Vec<std::ffi::OsString>> {
    // -z: 키 이름을 NUL 로 끊는다(이름 앞뒤의 빈칸도 그대로 받는다)
    let cmd = guarded_git(git, dir, &["config", "-z", "--name-only", "--get-regexp", r"^filter\..*\.(clean|smudge|process)$"], &[]);
    let run = run_guarded(cmd, FILTER_KEYS_LIMIT, std::time::Duration::from_secs(5))?;
    match run.code {
        // 1: 그런 키가 없다
        Some(1) if run.out.is_empty() => Some(Vec::new()),
        Some(0) if !run.truncated => run.out.split(|b| *b == 0).filter(|k| !k.is_empty()).map(config_key).collect(),
        _ => None,
    }
}

/// 커밋하지 않은 변경이 있는지. 그 저장소 설정의 명령(fsmonitor · 훅 · 필터)은 끈 채로 본다.
/// 보지 못하면(필터 키를 다 알아내지 못함 · 시간 넘김 · 오류) 없다고 본다(그 저장소의 명령을 돌릴 바에는 경고를 하나 놓친다)
fn git_dirty(dir: &Path, git: &Path) -> bool {
    let Some(blank) = filter_command_keys(dir, git) else { return false };
    let cmd = guarded_git(git, dir, &["status", "--porcelain", "--ignore-submodules=all"], &blank);
    // 한 글자만 받아도 변경이 있다(나머지는 읽지 않는다)
    run_guarded(cmd, 1, std::time::Duration::from_secs(20)).is_some_and(|run| !run.out.is_empty())
}

/// '폴더@커밋 (가지)'. git 저장소가 아니면 그렇다고 적는다
pub fn source_label(src: &AnalysisSource) -> String {
    let folder = if src.folder.is_empty() { "기존 코드 폴더".to_string() } else { src.folder.clone() };
    match (&src.commit, &src.branch) {
        (Some(commit), Some(branch)) if branch != "HEAD" => format!("{folder}@{commit} ({branch})"),
        (Some(commit), _) => format!("{folder}@{commit}"),
        _ => format!("{folder} (git 저장소 아님)"),
    }
}

/// 서버가 준 시각(UTC)을 이 컴퓨터의 시각으로 보인다
pub fn local_time(rfc3339: &str) -> String {
    time_in(rfc3339, &chrono::Local)
}

fn time_in<Tz: chrono::TimeZone>(rfc3339: &str, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    chrono::DateTime::parse_from_rfc3339(rfc3339).map(|t| t.with_timezone(tz).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|_| rfc3339.chars().take(16).collect())
}

#[derive(Serialize, Deserialize)]
struct RememberedSource {
    id: String,
    source: AnalysisSource,
}

fn sources_file() -> PathBuf {
    crate::local_server::app_dir().join("analysis-sources.json")
}

/// 이 컴퓨터에서 보낸 분석의 원천(분석 기록 번호별). 서버 기록에 원천이 없어도 이력에 보인다
pub fn remembered_sources() -> BTreeMap<String, AnalysisSource> {
    load_sources_from(&sources_file())
}

fn load_sources_from(file: &Path) -> BTreeMap<String, AnalysisSource> {
    let list: Vec<RememberedSource> = std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    list.into_iter().map(|r| (r.id, r.source)).collect()
}

fn remember_source_in(file: &Path, id: &str, source: &AnalysisSource) {
    let mut list: Vec<RememberedSource> = std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    list.retain(|r| r.id != id);
    list.insert(0, RememberedSource { id: id.to_string(), source: source.clone() });
    list.truncate(200);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(&list) {
        let _ = std::fs::write(file, text);
    }
}

/// 분석 기록의 원천. 서버가 돌려준 값(`source`)을 먼저 쓰고, 서버에 없을 때만(예전 기록) 이 컴퓨터가 기억해 둔 값을 쓴다
pub fn report_source<'a>(rep: &'a AnalysisReportRecord, remembered: &'a BTreeMap<String, AnalysisSource>) -> Option<&'a AnalysisSource> {
    rep.source.as_ref().or_else(|| remembered.get(&rep.id))
}

// ---- 분석 한 번 ---------------------------------------------------------------------

/// 분석을 한 번 돌린다(뒤쪽 실행기에서 부른다). 이 컴퓨터의 기존 코드 폴더(`local_folder`)가 있으면 이 컴퓨터에서 읽어 결과를 보내고(원격 서버도 같다),
/// 그 원천(폴더 이름·커밋·가지)을 이 컴퓨터에도 기억해 둔다. 고른 자료실 파일·AS-IS 저장소가 비어 있으면 서버가 있는 것 전체를 본다.
/// [분석 · 설계]의 [분석 실행]과 새 리빌드 프로젝트 마법사의 [만들고 분석 시작]이 이 함수 하나를 쓴다
pub fn analyze_now(api: &Api, slug: &str, file_ids: Vec<String>, repo_ids: Vec<String>, local_folder: Option<PathBuf>) -> Result<(AnalysisReportRecord, Option<AnalysisSource>), String> {
    let (client_as_is, client_source) = match local_folder {
        Some(dir) if dir.is_dir() => {
            let git = crate::settings_pages::usable_git(&crate::agents::search_dirs());
            (Some(analyze::analyze_codebase(&dir)), Some(read_source(&dir, git.as_deref())))
        }
        Some(dir) => return Err(format!("연결한 기존 코드 폴더를 찾지 못했습니다: {}", dir.display())),
        None => (None, None),
    };
    let body = RunAnalysisRequest { file_ids, repo_ids, local_code_paths: Vec::new(), client_as_is, client_source: client_source.clone() };
    // 보내기 전에 크기를 잰다(서버는 16MB까지 받는다)
    let size = serde_json::to_vec(&body).map(|b| b.len()).unwrap_or(0);
    if size > MAX_SEND_BYTES {
        return Err(too_big_message(size));
    }
    let rep = api.run_analysis(slug, &body).map_err(|err| explain_send_error(err, size))?;
    if let Some(src) = &client_source {
        remember_source_in(&sources_file(), &rep.id, src);
    }
    Ok((rep, client_source))
}

// ---- 이 앱에서 도는 분석(F-4) --------------------------------------------------------

/// 이 앱에서 지금 도는 분석 한 건. 서버 주소 · 프로젝트마다 하나다. 새 리빌드 프로젝트 마법사의 첫 분석과 [분석 · 설계]의 [분석 실행]이 적고,
/// [분석 · 설계]는 그동안 [분석 실행]을 끄고 진행을 보인다(같은 폴더를 두 번 분석해 기록이 둘 생기지 않게)
#[derive(Clone, Debug, PartialEq)]
pub struct RunningAnalysis {
    /// 무엇을 분석하는지(폴더 이름 또는 저장소 경로)
    pub what: String,
    /// 새 리빌드 프로젝트 마법사가 시작한 첫 분석
    pub first: bool,
    pub started: std::time::Instant,
    id: u64,
}

static RUNNING_ANALYSES: std::sync::Mutex<BTreeMap<(String, String), RunningAnalysis>> = std::sync::Mutex::new(BTreeMap::new());
static NEXT_RUN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn running_table() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), RunningAnalysis>> {
    RUNNING_ANALYSES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 분석이 도는 동안 쥐고 있는 표. 놓으면(끝나거나 실패하거나 그 일이 사라지면) 표에서 지운다
pub struct AnalysisRunMark {
    key: (String, String),
    id: u64,
}

impl AnalysisRunMark {
    /// 이 프로젝트의 분석을 시작했다고 적는다. 이미 도는 분석이 있으면 없다(같은 프로젝트를 동시에 두 번 분석하지 않는다)
    pub fn start(server: &str, slug: &str, what: &str, first: bool) -> Option<Self> {
        let key = (server.to_string(), slug.to_string());
        let mut table = running_table();
        if table.contains_key(&key) {
            return None;
        }
        let id = NEXT_RUN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        table.insert(key.clone(), RunningAnalysis { what: what.to_string(), first, started: std::time::Instant::now(), id });
        Some(Self { key, id })
    }
}

impl Drop for AnalysisRunMark {
    fn drop(&mut self) {
        let mut table = running_table();
        if table.get(&self.key).is_some_and(|r| r.id == self.id) {
            table.remove(&self.key);
        }
    }
}

/// 이 프로젝트에서 지금 도는 분석(없으면 없다)
pub fn running_analysis(server: &str, slug: &str) -> Option<RunningAnalysis> {
    running_table().get(&(server.to_string(), slug.to_string())).cloned()
}

/// [분석 · 설계]에 보일 진행 글. 그동안 분석 실행 단추는 '분석이 도는 중'으로 꺼져 있다
pub fn running_analysis_text(what: &str, first: bool, minutes: u64) -> String {
    if first {
        format!("첫 분석이 도는 중입니다 · {what} · {minutes}분째. 완료 전까지 분석 실행 단추는 꺼 둡니다.")
    } else {
        format!("이 프로젝트의 분석이 도는 중입니다 · {what} · {minutes}분째. 완료 전까지 분석 실행 단추는 꺼 둡니다.")
    }
}

/// 첫 버전 전의 설계 작업 폴더에 분석 초안이 아닌 design/(예: [설계 작업]의 [설계 원본 만들기]로 놓은 예시 한 벌)이 있을 때의 안내.
/// 그 design/으로는 '첫 설계 초안'(v0.1)을 만들지 않는다. 분석 초안으로 바꾸거나, 직접 쓴 설계면 [설계 작업]에서 버전을 만든다
pub fn sample_design_note() -> String {
    format!(
        "현재 design/은 분석 초안에서 나오지 않았습니다. 교체하려면 [다음 한 번 기존 design/ 덮어쓰기 허용]을 켜십시오. 기존 설계는 [{work}]의 [버전 만들기]로 검토할 수 있습니다.",
        work = menu_label("work")
    )
}

/// 설계 작업 에이전트가 그 설계 작업 폴더(또는 그 안·바깥)에서 일하는 동안에는 초안을 쓰거나 버전을 만들지 않는다.
/// 앱이 설계 작업 실행을 다른 메뉴에 가 있어도 이어 돌리므로, 여기서 쓰면 에이전트가 고치는 파일과 섞인다. 막는 까닭을 돌려준다
pub fn agent_busy_reason(design_folder: Option<&Path>) -> Option<String> {
    let other = crate::agents::folder_busy(design_folder?)?;
    Some(format!("설계 작업 폴더에서 {other} 이(가) 일하는 중입니다. 위쪽 띠의 [보기]에서 끝나기를 기다리거나 [멈추기]로 멈춘 뒤 다시 하십시오."))
}

// ---- 판단 도우미 --------------------------------------------------------------------

/// 두 폴더가 같거나 한쪽이 다른 쪽 안에 있다
pub fn folders_overlap(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let (a, b) = (norm(a), norm(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// 분석할 것이 하나도 없으면 [분석 실행]을 막는 까닭
pub fn analysis_block_reason(has_folder: bool, asis_repos: usize, files: usize) -> Option<String> {
    (!has_folder && asis_repos == 0 && files == 0).then(|| {
        format!(
            "기존 코드 폴더를 고르십시오. [{}]의 AS-IS 코드나 [{}]의 문서도 분석할 수 있습니다.",
            menu_label("repos"),
            menu_label("files")
        )
    })
}

/// 초안을 만들 만한 내용이 없는 분석이면 그 까닭(API·테이블·화면이 모두 0)
pub fn empty_report_reason(rep: &AnalysisReportRecord) -> Option<String> {
    let mut eps = rep.extracted.endpoints.clone();
    eps.extend(rep.as_is.endpoints.clone());
    let api = analyze::dedup_endpoints(&eps).len();
    (api == 0 && rep.as_is.entities.is_empty() && rep.as_is.screens.is_empty())
        .then(|| "이 분석에서 API·테이블·화면을 하나도 찾지 못해 초안을 만들 수 없습니다. 분석한 폴더나 문서가 맞는지 보고 다시 분석하십시오.".to_string())
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "P0" => 0,
        "P1" => 1,
        "P2" => 2,
        _ => 3,
    }
}

/// 위험을 급한 것부터(P0 → P1 → P2), 같은 급에서는 범주 차례로 늘어놓는다
pub fn sorted_risks(risks: &[RebuildRisk]) -> Vec<&RebuildRisk> {
    let mut out: Vec<&RebuildRisk> = risks.iter().collect();
    out.sort_by(|a, b| severity_rank(&a.severity).cmp(&severity_rank(&b.severity)).then_with(|| a.category.cmp(&b.category)));
    out
}

/// [P0, P1, P2(그 밖 포함)] 개수
pub fn severity_counts(risks: &[RebuildRisk]) -> [usize; 3] {
    let mut counts = [0usize; 3];
    for r in risks {
        match r.severity.as_str() {
            "P0" => counts[0] += 1,
            "P1" => counts[1] += 1,
            _ => counts[2] += 1,
        }
    }
    counts
}

/// '파일:줄' 꼴이면 파일과 줄로 나눈다
pub fn split_location(loc: &str) -> (String, Option<usize>) {
    if let Some((file, line)) = loc.rsplit_once(':')
        && !file.is_empty()
        && let Ok(n) = line.trim().parse::<usize>()
    {
        return (file.to_string(), Some(n));
    }
    (loc.to_string(), None)
}

pub fn location_label(file: &str, line: Option<usize>) -> String {
    match line {
        Some(l) if l > 0 => format!("{file}:{l}"),
        _ => file.to_string(),
    }
}

/// 연결한 기존 코드 폴더 안에 있는 파일이면 그 전체 경로(폴더 밖이나 `..`가 든 경로는 열지 않는다)
pub fn openable(as_is: Option<&Path>, file: &str) -> Option<PathBuf> {
    let base = as_is?;
    let rel = Path::new(file);
    if file.is_empty() || rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }
    let full = base.join(rel);
    full.is_file().then_some(full)
}

// ---- 분석 결과 읽기(화면 · 저장 · AI 맥락이 같은 말을 쓴다) --------------------------------

/// 글이 길면 앞부분만 남긴다(글자 수 기준)
fn clip_text(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max { text.to_string() } else { format!("{}…", text.chars().take(max).collect::<String>()) }
}

/// 결과를 일부만 담게 한 건너뛴 파일·폴더 수(결과에 영향을 준 묶음의 합)
pub fn missed_count(a: &AsIsReport) -> usize {
    a.skipped.iter().filter(|g| g.affects_result).map(|g| g.count).sum()
}

/// 부분 분석이면 분석 결과 맨 위에 보일 한 줄
pub fn partial_line(a: &AsIsReport) -> Option<String> {
    let missed = missed_count(a);
    (a.partial || missed > 0).then(|| if missed > 0 { format!("부분 분석: {missed}개 파일·폴더를 읽지 못했습니다") } else { "부분 분석: 일부 파일·폴더를 읽지 못했습니다".to_string() })
}

/// 건너뛴 묶음 한 줄: 까닭 · 수 · 예시 경로
pub fn skipped_label(g: &SkippedGroup) -> String {
    let examples = if g.examples.is_empty() { String::new() } else { format!(" (예: {})", g.examples.iter().take(3).cloned().collect::<Vec<_>>().join(", ")) };
    format!("{} {}개{examples}", g.reason, g.count)
}

/// 신호를 찾지 못했을 때의 말. 읽지 못한 파일이 있으면 거기 있을 수 있어 '감지 못함', 다 읽었으면 '없음'
pub fn empty_signal_word(a: &AsIsReport) -> &'static str {
    if partial_line(a).is_some() { "감지 못함" } else { "없음" }
}

/// 레거시 스택 칩: '프레임워크 Spring Boot 2.3.12.RELEASE · 지원 종료'
pub fn stack_label(it: &StackItem) -> String {
    let mut label = format!("{} {}", it.kind, it.name);
    if !it.version.is_empty() {
        label.push(' ');
        label.push_str(&it.version);
    }
    if !it.support.is_empty() {
        label.push_str(" · ");
        label.push_str(&it.support);
    }
    label
}

/// 보안 설정에서 읽은 접근 규칙: '/api/** 인증 필요', 'POST /admin/** 역할 필요(ADMIN)'.
/// 정규식 규칙은 메서드 뒤에 '정규식 '을 붙인다('GET 정규식 /api/admin/.* 역할 필요(ADMIN)', 09 보안·권한 설계서와 같은 차례)
pub fn access_rule_label(r: &AccessRule) -> String {
    let method = if r.method.is_empty() { String::new() } else { format!("{} ", r.method) };
    let kind = if r.regex { "정규식 " } else { "" };
    let roles = if r.roles.is_empty() { String::new() } else { format!("({})", r.roles.join(", ")) };
    format!("{method}{kind}{} {}{roles}", r.pattern, r.access)
}

/// 접근 규칙의 위치('파일:줄'). 병합에서 같은 상대 경로의 다른 원천 설정으로 가른 규칙이면 몇 번째 분석 대상인지 덧붙인다
fn access_rule_location(r: &AccessRule) -> String {
    let at = location_label(&r.file, Some(r.line));
    if r.origin > 0 { format!("{at}, {}번째 분석 대상", r.origin) } else { at }
}

/// 분석 화면에 칩으로 보이는 접근 규칙의 수
const ACCESS_RULE_CHIPS: usize = 6;

/// 분석 화면의 접근 규칙 칩 글: 보이는 글이 같은 규칙(보안 설정 파일마다 따로 남은 같은 규칙)은 한 번만, 앞에서부터 6개까지와
/// 남은 수('접근 규칙 +N건', 겹침을 뺀 수). 09 보안·권한 설계서와 같은 규칙이다. 위치를 함께 적는 분석 내보내기 글은 규칙마다 적는다
pub fn access_rule_chips(rules: &[AccessRule]) -> Vec<String> {
    let mut chips: Vec<String> = Vec::new();
    for label in rules.iter().map(access_rule_label) {
        if !chips.contains(&label) {
            chips.push(label);
        }
    }
    if chips.len() > ACCESS_RULE_CHIPS {
        let rest = chips.len() - ACCESS_RULE_CHIPS;
        chips.truncate(ACCESS_RULE_CHIPS);
        chips.push(format!("접근 규칙 +{rest}건"));
    }
    chips
}

/// 시험 수를 센 분석인지. 예전 분석 기록에는 시험 수가 없다(시험 파일은 있는데 시험 0개 · 빈 시험 파일 없음으로 읽힌다)
pub fn test_cases_known(a: &AsIsReport) -> bool {
    a.test_files.is_empty() || a.test_cases > 0 || !a.empty_test_files.is_empty()
}

/// '시험 파일 n개 · 시험 m개'
pub fn test_chip_label(a: &AsIsReport) -> String {
    if test_cases_known(a) {
        format!("시험 파일 {}개 · 시험 {}개", a.test_files.len(), a.test_cases)
    } else {
        format!("시험 파일 {}개 · 시험 수 모름(다시 분석하면 셉니다)", a.test_files.len())
    }
}

/// 기존 코드를 읽었는데 레거시 동작을 고정하는 시험이 하나도 없다
pub fn tests_missing(a: &AsIsReport) -> bool {
    a.files_scanned > 0 && test_cases_known(a) && a.test_cases == 0
}

/// TODO·규칙 후보·버전 올릴 곳 한 줄: '[물리 삭제] public void cancel(…) — cancel · 3곳'
pub fn finding_label(f: &CodeFinding) -> String {
    let mut s = format!("[{}] {}", f.kind, clip_text(&f.text, 160));
    if !f.symbol.is_empty() {
        s.push_str(&format!(" — {}", f.symbol));
    }
    if f.count > 1 {
        s.push_str(&format!(" · {}곳", f.count));
    }
    s
}

/// 예약 작업 한 줄: 'exportDailyOrders — 매일 02:00 (0 0 2 * * *)'
pub fn job_label(j: &ScheduledJob) -> String {
    let when = match (j.when.is_empty(), j.schedule.is_empty()) {
        (false, false) => format!("{} ({})", j.when, j.schedule),
        (false, true) => j.when.clone(),
        (true, false) => j.schedule.clone(),
        (true, true) => "주기 모름".into(),
    };
    format!("{} — {when}", j.name)
}

/// 옮길 운영 의존성 한 줄: '[메일] 메일 발송 — spring.mail.host=…'
pub fn ops_label(d: &OpsDependency) -> String {
    if d.detail.is_empty() { format!("[{}] {}", d.kind, d.name) } else { format!("[{}] {} — {}", d.kind, d.name, clip_text(&d.detail, 160)) }
}

/// 감지한 화면 한 줄. 화면 제목을 파일 이름보다 먼저 보인다: '[web] 주문 목록 (order-list) [/order-list]'
pub fn screen_label(sc: &DiscoveredScreen) -> String {
    let group = if sc.app_group.is_empty() { "web" } else { sc.app_group.as_str() };
    let route = if sc.route.is_empty() { String::new() } else { format!(" [{}]", sc.route) };
    if sc.title.trim().is_empty() || sc.title.trim() == sc.name { format!("[{group}] {}{route}", sc.name) } else { format!("[{group}] {} ({}){route}", sc.title.trim(), sc.name) }
}

/// 결정이 필요한 질문: 코드 분석에서 나온 것과 문서에서 뽑은 것을 함께(같은 글은 한 번만)
pub fn decision_questions(rep: &AnalysisReportRecord) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for q in rep.as_is.open_questions.iter().chain(rep.extracted.open_questions.iter()) {
        let q = q.trim();
        if !q.is_empty() && !out.iter().any(|o| o == q) {
            out.push(q.to_string());
        }
    }
    out
}

/// 환경 변수를 운영 의존성 목록(이름 · 기본값 · 위치)으로 읽은 분석인지. 그러면 이름만 늘어놓은 줄은 보이지 않는다
pub fn env_in_ops(a: &AsIsReport) -> bool {
    a.ops_dependencies.iter().any(|d| d.kind == "환경 변수")
}

/// 따로 보이는 칸(부분 분석 · 시험 수 · TODO 목록)과 겹치지 않는 참고 글
pub fn other_debt_notes(a: &AsIsReport) -> Vec<&str> {
    a.debt_notes
        .iter()
        .map(String::as_str)
        .filter(|n| !(n.starts_with("부분 분석") || n.starts_with("시험 파일 ") || *n == "자동화 테스트 파일이 감지되지 않음" || (!a.debt_items.is_empty() && n.starts_with("TODO/FIXME"))))
        .collect()
}

// ---- 초안 미리보기 -------------------------------------------------------------------

pub fn draft_model(files: &[DraftFile]) -> Option<Value> {
    files.iter().find(|f| f.path == "design/model.json").and_then(|f| serde_json::from_str(&f.content).ok())
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn items<'a>(model: &'a Value, key: &str) -> &'a [Value] {
    model.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn is_public(iface: &Value) -> bool {
    iface.pointer("/contract/auth").and_then(Value::as_str) == Some("public")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DraftTab {
    Screens,
    Requirements,
    Interfaces,
    Rules,
    Files,
}

impl DraftTab {
    const ALL: [DraftTab; 5] = [DraftTab::Screens, DraftTab::Requirements, DraftTab::Interfaces, DraftTab::Rules, DraftTab::Files];
    fn label(self) -> &'static str {
        match self {
            DraftTab::Screens => "화면",
            DraftTab::Requirements => "요구사항",
            DraftTab::Interfaces => "인터페이스",
            DraftTab::Rules => "동작 조건",
            DraftTab::Files => "파일",
        }
    }
}

/// 미리보기 표의 한 줄: 번호 · 이름 · 덧말 · 출처
#[derive(Clone, Debug, PartialEq)]
pub struct DraftRow {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub source: String,
    /// 눈여겨볼 줄(예: 로그인 없이 호출되는 API)
    pub warn: bool,
}

fn kb(bytes: usize) -> String {
    format!("{:.1}KB", bytes as f64 / 1024.0)
}

/// 초안 항목의 기존 코드 위치. 새 초안은 `internal` 아래에 두고(회의용 원본에서 빠진다), 예전 초안은 맨 위에 두었다
fn internal_or(v: &Value, internal_key: &str, legacy_keys: &[&str]) -> String {
    let inner = v.pointer(&format!("/internal/{internal_key}")).and_then(Value::as_str).unwrap_or_default();
    if !inner.is_empty() {
        return inner.to_string();
    }
    legacy_keys.iter().map(|k| text(v, k)).find(|s| !s.is_empty()).unwrap_or_default()
}

pub fn draft_rows(model: &Value, files: &[DraftFile], tab: DraftTab) -> Vec<DraftRow> {
    match tab {
        DraftTab::Screens => items(model, "screens").iter().map(|s| DraftRow { id: text(s, "id"), name: text(s, "title"), detail: text(s, "app"), source: internal_or(s, "asIsSource", &["asIsSource"]), warn: false }).collect(),
        DraftTab::Requirements => items(model, "requirements").iter().map(|r| DraftRow { id: text(r, "id"), name: text(r, "text"), detail: String::new(), source: text(r, "source"), warn: false }).collect(),
        DraftTab::Interfaces => items(model, "interfaces")
            .iter()
            .map(|i| {
                let public = is_public(i);
                let source = i
                    .get("asIs")
                    .map(|a| {
                        let route = format!("{} {}", text(a, "method"), text(a, "path")).trim().to_string();
                        let file = internal_or(a, "file", &["file", "source"]);
                        let line = a.pointer("/internal/line").and_then(Value::as_u64).unwrap_or(0);
                        let file = if line > 0 && !file.is_empty() { format!("{file}:{line}") } else { file };
                        if file.is_empty() { route } else { format!("{route} · {file}") }
                    })
                    .unwrap_or_default();
                DraftRow {
                    id: text(i, "id"),
                    name: text(i, "name"),
                    detail: format!("{} {} · {}", text(i, "method"), text(i, "path"), if public { "로그인 없이 호출(공개)" } else { "로그인 필요" }),
                    source,
                    warn: public,
                }
            })
            .collect(),
        DraftTab::Rules => items(model, "rules")
            .iter()
            .map(|r| {
                let ask = text(r, "ask");
                let body = text(r, "text");
                DraftRow { id: text(r, "id"), name: text(r, "name"), detail: if ask.is_empty() { body } else { format!("{body} · 확인할 것: {ask}") }, source: text(r, "status"), warn: false }
            })
            .collect(),
        DraftTab::Files => files.iter().map(|f| DraftRow { id: f.path.clone(), name: String::new(), detail: kb(f.content.len()), source: String::new(), warn: false }).collect(),
    }
}

fn route_key(method: &str, path: &str) -> String {
    let clean = path.split('?').next().unwrap_or(path).trim().trim_end_matches('/');
    let joined = clean.split('/').map(|seg| if seg.starts_with(':') || (seg.starts_with('{') && seg.ends_with('}')) { "{}" } else { seg }).collect::<Vec<_>>().join("/");
    format!("{} {}", method.trim().to_ascii_uppercase(), if joined.is_empty() { "/" } else { joined.as_str() })
}

/// 분석에서 찾은 기존 API 가운데 초안 인터페이스에 없는 것
pub fn missing_api(endpoints: &[DiscoveredEndpoint], model: &Value) -> Vec<String> {
    let mut covered = BTreeSet::new();
    for i in items(model, "interfaces") {
        covered.insert(route_key(&text(i, "method"), &text(i, "path")));
        if let Some(a) = i.get("asIs") {
            covered.insert(route_key(&text(a, "method"), &text(a, "path")));
        }
    }
    analyze::dedup_endpoints(endpoints).into_iter().filter(|ep| !covered.contains(&route_key(&ep.method, &ep.path))).map(|ep| format!("{} {}", ep.method, ep.path)).collect()
}

/// design/을 통째로 바꿀 때 파일이 어떻게 되는지
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileChanges {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub same: usize,
}

fn collect_files(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>, budget: &mut usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            collect_files(base, &path, out, budget);
        } else if kind.is_file()
            && let (Ok(rel), Ok(bytes)) = (path.strip_prefix(base), std::fs::read(&path))
        {
            out.insert(rel.to_string_lossy().replace('\\', "/"), bytes);
            *budget -= 1;
        }
    }
}

/// 초안 파일을 지금 design/ 폴더와 견준다
pub fn compare_draft_files(files: &[DraftFile], design_dir: &Path) -> FileChanges {
    let mut on_disk = BTreeMap::new();
    let mut budget = 20_000usize;
    collect_files(design_dir, design_dir, &mut on_disk, &mut budget);
    let mut changes = FileChanges::default();
    let mut seen = BTreeSet::new();
    for f in files {
        let Some(rel) = f.path.strip_prefix("design/") else { continue };
        seen.insert(rel.to_string());
        match on_disk.get(rel) {
            None => changes.added.push(rel.to_string()),
            Some(bytes) if bytes.as_slice() != f.content.as_bytes() => changes.changed.push(rel.to_string()),
            Some(_) => changes.same += 1,
        }
    }
    changes.removed = on_disk.keys().filter(|k| !seen.contains(k.as_str())).cloned().collect();
    changes
}

/// 초안과 지금 design/의 차이
#[derive(Clone, Debug, Default)]
pub struct DraftDiff {
    /// 이 컴퓨터에서 설계 작업 폴더를 볼 수 있을 때만 있다
    pub files: Option<FileChanges>,
    pub items: Option<SemanticDiff>,
    pub total_files: usize,
}

pub fn diff_against_current(draft: &SynthesizedDraft, current_model: Option<&Value>, design_dir: Option<&Path>) -> DraftDiff {
    let items = match (current_model, draft_model(&draft.files)) {
        (Some(cur), Some(new)) => Some(diff::semantic_diff("지금 design/", Some(cur), "새 초안", &new)),
        _ => None,
    };
    let files = design_dir.filter(|d| d.is_dir()).map(|d| compare_draft_files(&draft.files, d));
    DraftDiff { files, items, total_files: draft.files.len() }
}

fn change_label(change: &str) -> &'static str {
    match change {
        "added" => "추가",
        "removed" => "삭제",
        _ => "변경",
    }
}

// ---- 초안 · 첫 버전 결과 문구(서버가 돌려준 값으로 만든다) -----------------------------------

/// 첫 버전(v0.1)의 메모. 고객 화면에는 나가지 않지만 버전 기록에 남는다. 내부 표기(역공학·정적 분석 등)를 쓰지 않는다
pub const FIRST_VERSION_NOTE: &str = "기존 시스템을 바탕으로 만든 리빌드 설계 초안";

/// 기존 설계의 번호를 이어받은 결과: '같은 항목 60개 번호 유지, 새 항목 6개, 빠진 항목 2개는 보류 목록(IF-AN-07 주문 취소, …)'
pub fn carry_text(c: &IdCarry) -> String {
    let mut s = format!("같은 항목 {}개 번호 유지, 새 항목 {}개", c.kept, c.added);
    if !c.retired.is_empty() {
        let shown = c.retired.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let more = if c.retired.len() > 3 { format!(" 외 {}개", c.retired.len() - 3) } else { String::new() };
        s.push_str(&format!(", 빠진 항목 {}개는 보류 목록({shown}{more})", c.retired.len()));
    }
    s
}

/// 보류로 옮기는 기존 항목 칩. 쓰기 전(미리보기)과 쓴 뒤의 말이 다르다
pub fn retired_chip_label(count: usize, written: bool) -> String {
    format!("{} {count}개", if written { "보류로 옮긴 항목" } else { "보류로 옮길 항목" })
}

/// Git 설계 저장소면 번호를 어디 기준으로 이어받았는지(서버가 받아 둔 사본의 design/). 폴더 프로젝트면 없다
pub fn git_carry_note(status: Option<&DesignStatus>) -> Option<String> {
    let st = status.filter(|s| s.source == "git")?;
    let at = st.design_repo.as_ref().filter(|r| !r.head_commit.is_empty()).map(|r| format!("({}@{})", r.branch, r.head_commit.chars().take(7).collect::<String>())).unwrap_or_default();
    Some(format!("번호는 서버 사본{at}의 design/을 기준으로 이어받았습니다. 내 작업 공간에서 아직 올리지 않은 편집은 반영하지 않았습니다."))
}

/// 미리보기를 기다리는 사이 고른 분석이 바뀌지 않았는지. 바뀌었으면 그 미리보기를 보이지 않는다([폴더에 초안 저장]은 고른 분석으로 쓴다)
pub fn still_selected(reports: &[AnalysisReportRecord], active: usize, report_id: &str) -> bool {
    reports.get(active).is_some_and(|r| r.id == report_id)
}

/// 초안이 알린 것(잇지 못한 요구사항 · 접근 기준 모름 · 상한 등)을 한 줄로
fn warnings_text(warnings: &[String], cap: usize) -> String {
    let shown = warnings.iter().take(cap).cloned().collect::<Vec<_>>().join(" / ");
    let more = if warnings.len() > cap { format!(" 외 {}건", warnings.len() - cap) } else { String::new() };
    format!("확인할 것 {}건: {shown}{more}", warnings.len())
}

/// 초안을 설계 작업 폴더에 쓴 뒤의 완료 문구. 쓴 곳 · 이전 design/의 보관 위치 · 번호 이어받기 · 알릴 것은 서버가 돌려준 값을 쓴다
pub fn draft_written_message(draft: &SynthesizedDraft, fallback_folder: &str, next: &str) -> String {
    let place = if !draft.written_to.is_empty() {
        draft.written_to.clone()
    } else if fallback_folder.is_empty() {
        "설계 작업 폴더".to_string()
    } else {
        Path::new(fallback_folder).join("design").display().to_string()
    };
    let mut parts = vec![format!("초안을 {place}에 썼습니다")];
    if !draft.backup.is_empty() {
        parts.push(format!("이전 design/은 {}에 옮겨 두었습니다", draft.backup));
    }
    if let Some(c) = &draft.carry {
        parts.push(carry_text(c));
    }
    parts.push("검사를 통과했습니다".into());
    if !draft.warnings.is_empty() {
        parts.push(warnings_text(&draft.warnings, 3));
    }
    parts.push(next.to_string());
    parts.join(" · ")
}

/// 첫 버전을 만든 뒤의 결과 문구: 'v0.1을 만들었습니다 · 다음: [설계 검토]에서 고객과 함께 보기'
pub fn version_created_message(id: &str, place: Option<&Path>) -> String {
    let at = place.map(|p| format!("(쓴 곳: {})", p.display())).unwrap_or_default();
    format!("{id}을 만들었습니다{at} · 다음: [{}]에서 고객과 함께 보기", menu_label("review"))
}

// ---- 내보내기: 쓰기 전에 묻고, 설계 작업 공간에서 덮어쓰면 체크포인트를 남긴다 ----------------------

/// 같은 이름 파일이 있을 때 쓰기 전에 묻는 글: '이 폴더에 파일 n개를 씁니다(같은 이름 m개 있음)'
pub fn write_question(folder: &Path, plan: &SpecWritePlan) -> String {
    let total = plan.new_files.len() + plan.existing.len();
    let shown: Vec<&str> = plan.existing.iter().take(5).map(String::as_str).collect();
    let more = if plan.existing.len() > shown.len() { format!(" 외 {}개", plan.existing.len() - shown.len()) } else { String::new() };
    format!("{}에 파일 {total}개를 씁니다(같은 이름 {}개 있음: {}{more}). 같은 이름 파일을 어떻게 할까요?", folder.display(), plan.existing.len(), shown.join(", "))
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("체크포인트 폴더를 만들지 못했습니다: {e}"))?;
    let entries = std::fs::read_dir(from).map_err(|e| format!("{}를 읽지 못했습니다: {e}", from.display()))?;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|e| format!("체크포인트에 사본을 남기지 못했습니다({}): {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// 설계 작업 공간(design/이 있는 폴더)에서 같은 이름 파일을 덮어쓰기 전에, 지금 내용을 `.feedev/checkpoint/<종류>-<시각>/`에 남긴다.
/// 초안(`draft`)은 서버가 초안을 쓸 때와 같은 자리(`draft-<시각>/design`)에 design/ 전체를, 그 밖은 덮일 파일만 복사한다.
/// 남긴 자리(그 폴더 기준 상대 경로)를 돌려준다. 덮일 파일이 없거나 설계 작업 공간이 아니면 남기지 않는다
pub fn checkpoint_before_overwrite(folder: &Path, existing: &[String], draft: bool) -> Result<Option<String>, String> {
    if existing.is_empty() || !folder.join("design").is_dir() {
        return Ok(None);
    }
    let base = folder.join(".feedev").join("checkpoint");
    let prefix = if draft { "draft" } else { "export" };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut name = format!("{prefix}-{stamp}");
    let mut n = 2;
    while base.join(&name).exists() {
        name = format!("{prefix}-{stamp}-{n}");
        n += 1;
    }
    let slot = base.join(&name);
    std::fs::create_dir_all(&slot).map_err(|e| format!("체크포인트 폴더를 만들지 못했습니다: {e}"))?;
    if !base.join(".gitignore").exists() {
        let _ = std::fs::write(base.join(".gitignore"), "*\n");
    }
    if draft {
        copy_tree(&folder.join("design"), &slot.join("design"))?;
    } else {
        for rel in existing {
            let target = slot.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("체크포인트 폴더를 만들지 못했습니다: {e}"))?;
            }
            std::fs::copy(folder.join(rel), &target).map_err(|e| format!("체크포인트에 사본을 남기지 못했습니다({rel}): {e}"))?;
        }
    }
    let meta = json!({ "reason": if draft { "초안 내보내기로 design/ 을 덮어쓰기 전" } else { "내보내기로 파일을 덮어쓰기 전" }, "at": chrono::Utc::now().to_rfc3339(), "files": existing });
    let _ = std::fs::write(slot.join("checkpoint.json"), serde_json::to_string_pretty(&meta).unwrap_or_default());
    // 같은 종류는 최근 것만 남긴다. 서버가 초안을 쓸 때와 같은 규칙이다: 이름(지역 시각) 대신 만든 때(at)로 고르고, 방금 남긴 것은 지우지 않는다
    checkpoint::prune(&base, prefix, checkpoint::KEPT, &slot);
    Ok(Some(format!(".feedev/checkpoint/{name}")))
}

/// 고른 방식으로 파일을 쓰고 결과 알림 글을 돌려준다. 설계 작업 공간에서 덮어쓰면 먼저 체크포인트를 남긴다
pub fn write_files(folder: &Path, files: &[SpecFile], mode: WriteMode, draft: bool, what: &str) -> Result<String, String> {
    let plan = code_runner::spec_write_plan(folder, files)?;
    let kept = if mode == WriteMode::Overwrite { checkpoint_before_overwrite(folder, &plan.existing, draft)? } else { None };
    let report = code_runner::write_spec_files_with(folder, files, mode)?;
    let mut msg = format!("{what}을 {}에 썼습니다: {}", folder.display(), report.summary());
    if let Some(slot) = kept {
        msg.push_str(&format!(" · 덮어쓰기 전 내용은 {slot}에 남겼습니다"));
    }
    // 초안으로 design/을 덮어써도 초안에 없는 파일은 지우지 않는다(서버처럼 통째로 바꾸지 않음). 남은 파일을 알려 옛 화면·문서가 섞인 줄 알게 한다
    if draft && mode == WriteMode::Overwrite {
        let left = leftover_design_files(folder, files);
        if !left.is_empty() {
            let shown = left.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
            let more = if left.len() > 5 { format!(" 외 {}개", left.len() - 5) } else { String::new() };
            msg.push_str(&format!(" · design/에는 이 초안에 없는 파일 {}개가 그대로 남아 있습니다({shown}{more}). 쓰지 않는 파일이면 지우십시오", left.len()));
        }
    }
    msg.push('.');
    Ok(msg)
}

/// 폴더의 design/ 아래에 있지만 이 초안에는 없는 파일(폴더 기준 경로). 숨은 파일(.DS_Store 등)은 세지 않는다
pub fn leftover_design_files(folder: &Path, files: &[SpecFile]) -> Vec<String> {
    let wanted: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut out = Vec::new();
    let mut dirs = vec![folder.join("design")];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file()
                && let Ok(rel) = path.strip_prefix(folder)
            {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if !wanted.contains(rel.as_str()) && out.len() < 1000 {
                    out.push(rel);
                }
            }
        }
    }
    out.sort();
    out
}

// ---- 분석 결과를 글로(내보내기 · AI 맥락) ---------------------------------------------

fn joined_or(list: &[String], none: &str) -> String {
    if list.is_empty() { none.to_string() } else { list.join(", ") }
}

fn more_line(md: &mut String, total: usize, cap: usize) {
    more_line_at(md, "", total, cap);
}

/// 남은 수 줄('… N건 더'). 들여 쓴 목록이면 `indent` 로 목록과 같은 들여쓰기를 맞춘다
fn more_line_at(md: &mut String, indent: &str, total: usize, cap: usize) {
    if total > cap {
        md.push_str(&format!("{indent}- … {}건 더\n", total - cap));
    }
}

/// 분석 결과를 사람이 읽고 AI에게 맥락으로 넘길 수 있는 글로 만든다. `as_is_path`를 주면 기존 코드의 위치(이 컴퓨터)도 적는다
pub fn analysis_markdown(rep: &AnalysisReportRecord, source: Option<&AnalysisSource>, as_is_path: Option<&Path>) -> String {
    const CAP: usize = 200;
    let a = &rep.as_is;
    let mut md = String::from("# 기존 코드 분석 결과\n\n");
    md.push_str(&format!("- 분석 시각: {}\n", local_time(&rep.created_at)));
    if !rep.user_name.is_empty() {
        md.push_str(&format!("- 실행: {}\n", rep.user_name));
    }
    if let Some(src) = source {
        md.push_str(&format!("- 기준: {}\n", source_label(src)));
        if src.dirty {
            md.push_str("- 주의: 커밋하지 않은 변경이 있는 상태에서 분석했다\n");
        }
    }
    if let Some(path) = as_is_path {
        md.push_str(&format!("- 기존 코드 위치(이 컴퓨터, 읽기만 할 것): {}\n", path.display()));
    }
    md.push_str(&format!("- 요약: {}\n- 분석 번호: {}\n", rep.summary, rep.id));
    if let Some(line) = partial_line(a) {
        md.push_str(&format!("- 주의: {line}. 읽지 못한 범위는 맨 아래 '이 분석이 보지 않은 것'에 있다. 그 범위의 동작은 기존 코드에서 직접 확인할 것\n"));
    }
    md.push('\n');

    let none = empty_signal_word(a);
    md.push_str("## 스택과 신호\n\n");
    md.push_str(&format!("- 읽은 파일: {}개\n", a.files_scanned));
    if !a.languages.is_empty() {
        md.push_str(&format!("- 언어: {}\n", a.languages.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ")));
    }
    if a.stack.is_empty() {
        md.push_str(&format!("- 프레임워크: {}\n", joined_or(&a.frameworks, none)));
    } else {
        md.push_str("- 기존 스택:\n");
        for it in &a.stack {
            let note = if it.note.is_empty() { String::new() } else { format!(" ({})", it.note) };
            let at = if it.file.is_empty() { String::new() } else { format!(" — {}", location_label(&it.file, Some(it.line))) };
            md.push_str(&format!("  - {}{note}{at}\n", stack_label(it)));
        }
    }
    md.push_str(&format!("- 인증 신호: {}\n", joined_or(&a.auth_signals, none)));
    if !a.access_rules.is_empty() {
        md.push_str("- 접근 규칙(보안 설정에서 읽음):\n");
        // 같은 규칙·위치·원천의 줄은 한 번만 적고, 상한과 남은 수는 거른 뒤의 줄로 센다(남은 수 줄은 이 목록의 들여쓰기로)
        let mut seen = BTreeSet::new();
        let rows: Vec<String> = a.access_rules.iter().map(|r| format!("  - {} — {}\n", access_rule_label(r), access_rule_location(r))).filter(|row| seen.insert(row.clone())).collect();
        for row in rows.iter().take(CAP) {
            md.push_str(row);
        }
        more_line_at(&mut md, "  ", rows.len(), CAP);
    }
    md.push_str(&format!("- 외부 연계: {}\n", joined_or(&a.integrations, none)));
    md.push_str(&format!("- 주기·비동기 작업: {}\n", joined_or(&a.background_jobs, none)));
    if !env_in_ops(a) {
        md.push_str(&format!("- 환경 변수: {}\n", joined_or(&a.env_vars, none)));
    }
    if a.files_scanned > 0 {
        md.push_str(&format!("- 시험: {}\n", test_chip_label(a)));
        if tests_missing(a) {
            md.push_str("  - 먼저 레거시 동작을 고정하는 시험이 필요하다(다시 만들기 전에 지금 동작을 시험으로 잡아 둘 것)\n");
        }
        if !a.empty_test_files.is_empty() {
            md.push_str(&format!("  - 시험이 하나도 없는 시험 파일: {}\n", a.empty_test_files.iter().take(20).cloned().collect::<Vec<_>>().join(", ")));
        }
        if !a.test_files.is_empty() {
            md.push_str(&format!("  - 시험 파일: {}\n", a.test_files.iter().take(20).cloned().collect::<Vec<_>>().join(", ")));
        }
    }
    md.push('\n');

    let [p0, p1, p2] = severity_counts(&a.rebuild_risks);
    md.push_str(&format!("## 리빌드 위험 (P0 {p0} · P1 {p1} · P2 {p2})\n\n"));
    if a.rebuild_risks.is_empty() {
        md.push_str("- 찾은 위험이 없다\n");
    }
    for r in sorted_risks(&a.rebuild_risks).into_iter().take(CAP) {
        md.push_str(&format!("- [{}] {} — {} (위치: {}) → 권고: {}\n", r.severity, r.category, r.detail, r.location, r.recommendation));
    }
    more_line(&mut md, a.rebuild_risks.len(), CAP);

    let mut eps = rep.extracted.endpoints.clone();
    eps.extend(a.endpoints.clone());
    let eps = analyze::dedup_endpoints(&eps);
    md.push_str(&format!("\n## API ({}건)\n\n", eps.len()));
    for ep in eps.iter().take(CAP) {
        let summary = if ep.summary.is_empty() { String::new() } else { format!(" — {}", ep.summary) };
        md.push_str(&format!("- {} {} — {}{summary}\n", ep.method, ep.path, location_label(&ep.file, Some(ep.line))));
    }
    more_line(&mut md, eps.len(), CAP);

    md.push_str(&format!("\n## 데이터 테이블 ({}건)\n\n", a.entities.len()));
    for ent in a.entities.iter().take(CAP) {
        md.push_str(&format!("- {} ({}) — 컬럼: {} — {}\n", ent.table, ent.name, ent.columns.join(", "), ent.file));
    }
    more_line(&mut md, a.entities.len(), CAP);

    md.push_str(&format!("\n## 화면 ({}개)\n\n", a.screens.len()));
    for sc in a.screens.iter().take(CAP) {
        md.push_str(&format!("- {} — {}\n", screen_label(sc), sc.file));
    }
    more_line(&mut md, a.screens.len(), CAP);

    // 위치가 있는 근거 목록: '- 한 줄 — 파일:줄'
    let list = |md: &mut String, title: &str, rows: Vec<(String, String, usize)>| {
        if rows.is_empty() {
            return;
        }
        md.push_str(&format!("\n## {title} ({}건)\n\n", rows.len()));
        for (text, file, line) in rows.iter().take(CAP) {
            if file.is_empty() {
                md.push_str(&format!("- {text}\n"));
            } else {
                md.push_str(&format!("- {text} — {}\n", location_label(file, Some(*line))));
            }
        }
        more_line(md, rows.len(), CAP);
    };
    list(&mut md, "업무 규칙 후보(코드에서 찾음 · 설계의 동작 조건으로 옮길지 확인할 것)", a.rule_candidates.iter().map(|f| (finding_label(f), f.file.clone(), f.line)).collect());
    list(&mut md, "예약 작업", a.scheduled_jobs.iter().map(|j| (job_label(j), j.file.clone(), j.line)).collect());
    list(&mut md, "옮길 운영 의존성(새 인프라에 대응 리소스가 있어야 함)", a.ops_dependencies.iter().map(|d| (ops_label(d), d.file.clone(), d.line)).collect());
    list(&mut md, "버전을 올릴 때 고칠 곳", a.upgrade_items.iter().map(|f| (finding_label(f), f.file.clone(), f.line)).collect());

    if !rep.extracted.requirements.is_empty() {
        md.push_str(&format!("\n## 문서에서 뽑은 요구사항 ({}건)\n\n", rep.extracted.requirements.len()));
        for r in rep.extracted.requirements.iter().take(CAP) {
            md.push_str(&format!("- {} [{}] {} ({})\n", r.id, r.actor, r.text, r.source));
        }
        more_line(&mut md, rep.extracted.requirements.len(), CAP);
    }
    let questions = decision_questions(rep);
    if !questions.is_empty() {
        md.push_str("\n## 결정이 필요한 질문\n\n");
        for q in questions.iter().take(CAP) {
            md.push_str(&format!("- {q}\n"));
        }
    }
    list(&mut md, "TODO·FIXME 주석", a.debt_items.iter().map(|f| (finding_label(f), f.file.clone(), f.line)).collect());
    let notes = other_debt_notes(a);
    if !notes.is_empty() {
        md.push_str("\n## 참고\n\n");
        for d in notes {
            md.push_str(&format!("- {d}\n"));
        }
    }
    md.push_str("\n## 이 분석이 보지 않은 것\n\n- 코드를 실행하지 않고 파일만 읽었다. 실행 중 동작, DB 안의 데이터, 서버 밖 설정은 보지 않았다.\n- 위 목록에 없다고 기존 시스템에 없다는 뜻은 아니다. 중요한 동작은 기존 코드에서 직접 확인할 것.\n");
    for g in &a.skipped {
        let effect = if g.affects_result { "읽지 않음(결과에 빠짐)" } else { "참고로 뺌" };
        md.push_str(&format!("- {effect}: {}\n", skipped_label(g)));
    }
    md
}

pub fn analysis_json(rep: &AnalysisReportRecord, source: Option<&AnalysisSource>) -> String {
    serde_json::to_string_pretty(&json!({
        "id": rep.id,
        "createdAt": rep.created_at,
        "userName": rep.user_name,
        "summary": rep.summary,
        "source": source,
        "asIs": rep.as_is,
        "extracted": rep.extracted,
    }))
    .unwrap_or_default()
}

// ---- 화면 ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Draft,
    Spec,
}

/// 같은 이름 파일이 있어 쓰기 전에 묻는 중인 내보내기
struct PendingExport {
    kind: ExportKind,
    folder: PathBuf,
    files: Vec<SpecFile>,
    plan: SpecWritePlan,
}

/// 단계마다 다음 할 일. 그 단계의 단추를 주 단추로 보인다
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Analyze,
    Preview,
    Write,
    Version,
    Work,
    Review,
}

pub struct AnalysisView {
    api: Api,
    slug: String,
    can_work: bool,
    /// 이 화면에서 설계 작업 폴더를 정할 수 있다(이 컴퓨터의 서버 · 시스템 관리자 · 프로젝트 설정 권한)
    can_set_folder: bool,
    /// 처음 현황을 받았다. 그 전에는 '없음' 대신 '불러오는 중'을 보인다
    loaded: bool,
    status: Option<DesignStatus>,
    files: Vec<FileEntry>,
    selected_files: BTreeSet<String>,
    asis_repos: Vec<ProjectRepo>,
    selected_repos: BTreeSet<String>,
    /// 이 컴퓨터에 둔 기존 코드(AS-IS) 폴더(원격 서버에서도 로컬 분석 후 결과를 전달한다)
    as_is_folder: Option<PathBuf>,
    reports: Vec<AnalysisReportRecord>,
    active_report: usize,
    /// 분석 기록마다 이 컴퓨터가 보낸 원천(폴더 · 커밋 · 가지)
    sources: BTreeMap<String, AnalysisSource>,
    /// 다음 한 번의 [폴더에 초안 저장]에 기존 design/을 바꿔도 된다(쓰고 나면 꺼진다)
    force_overwrite: bool,
    draft: Option<SynthesizedDraft>,
    /// 보이는 초안을 설계 작업 폴더에 썼다(미리보기가 아니다)
    draft_written: bool,
    /// 초안이 나온 분석 기록 번호
    draft_report: Option<String>,
    /// 초안과 지금 design/의 차이(design/이 있을 때)
    draft_diff: Option<DraftDiff>,
    draft_tab: DraftTab,
    /// 기존 design/을 바꾸기 전에 바뀔 내용을 보이고 확인을 받는 중
    confirm_force: Option<DraftDiff>,
    /// 설계 작업 폴더를 바꾸기 전에 받는 확인(지금 폴더에 버전이 있을 때). 바꿀 폴더
    confirm_folder: Option<String>,
    /// 목록을 다 펼친 묶음
    expanded: BTreeSet<&'static str>,
    pending_export: Option<PendingExport>,
    /// 초안을 내보낸 폴더를 작업 공간으로 쓸지 묻는 중(그 폴더, 지금 작업 공간)
    offer_workspace: Option<(PathBuf, String)>,
    // 구현 계약
    spec_version: String,
    spec: Option<SpecBundle>,
    spec_tab: usize,
    /// 이 컴퓨터에 쓸 수 있는 코드 에이전트가 없다(찾는 중이면 `None`). AI 고도화 안내 옆에 경고를 보인다
    no_agents: Option<bool>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    /// 첫 버전 전의 작업본이 분석 초안에서 나왔는지(초안 출처 `meta.internal.draft`). [설계 작업]에서 만든 예시 한 벌이면 거짓, 모르면 없음
    drafted: Option<bool>,
    /// 이 화면 밖에서 도는 이 프로젝트의 분석(마법사의 첫 분석, 앞서 연 이 화면이 시작한 분석). 그동안 [분석 실행]을 끈다
    running: Option<RunningAnalysis>,
    /// 진행 글에 마지막으로 보인 경과 분(바뀔 때만 다시 그린다)
    running_minutes: u64,
    /// 설계 원본이 없을 때의 할 일과 열 메뉴(개요와 같은 처방. 이 화면에서 폴더를 정할 수 없는 사람에게 보인다)
    design_hint: (String, Vec<&'static str>),
    /// 이 화면 밖에서 도는 분석이 끝났는지 본다
    _watch: Task<()>,
}

impl EventEmitter<OpenMenu> for AnalysisView {}
impl EventEmitter<ProjectChanged> for AnalysisView {}

impl AnalysisView {
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, cx: &mut Context<Self>) -> Self {
        let as_is_folder = local_settings::load().as_is_workspace_for(&api.server, &project.summary.slug);
        let can_set_folder = api.is_local() && system_admin && feedev_core::has(&project.permissions, perm::PROJECT_SETTINGS);
        // 이 화면에서 폴더를 정할 수 없는 사람의 처방(이 화면을 다시 가리키지 않는다)
        let design_hint = match crate::app::design_source_hint(api.is_local(), system_admin, &project) {
            (_, menus) if menus.contains(&"analysis") => (crate::app::missing_design_hint(false), Vec::new()),
            hint => hint,
        };
        let running = running_analysis(&api.server, &project.summary.slug);
        // 이 화면 밖에서 도는 분석(마법사의 첫 분석 등)이 끝나면 목록을 다시 받고 [분석 실행]을 다시 켠다. 도는 동안 경과 분도 바꾼다
        let _watch = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                if this.update(cx, |this: &mut Self, cx| this.watch_running(cx)).is_err() {
                    break;
                }
            }
        });
        let this = Self {
            api,
            slug: project.summary.slug,
            can_work: feedev_core::has(&project.permissions, perm::DESIGN_WORK),
            can_set_folder,
            loaded: false,
            status: None,
            files: Vec::new(),
            selected_files: BTreeSet::new(),
            asis_repos: Vec::new(),
            selected_repos: BTreeSet::new(),
            as_is_folder,
            reports: Vec::new(),
            active_report: 0,
            sources: remembered_sources(),
            force_overwrite: false,
            draft: None,
            draft_written: false,
            draft_report: None,
            draft_diff: None,
            draft_tab: DraftTab::Screens,
            confirm_force: None,
            confirm_folder: None,
            expanded: BTreeSet::new(),
            pending_export: None,
            offer_workspace: None,
            spec_version: "work".into(),
            spec: None,
            spec_tab: 0,
            no_agents: None,
            busy: false,
            error: None,
            notice: None,
            drafted: None,
            running_minutes: running.as_ref().map(|r| r.started.elapsed().as_secs() / 60).unwrap_or(0),
            running,
            design_hint,
            _watch,
        };
        this.load(cx);
        // AI에게 맡길 수 있는지 미리 본다(에이전트마다 버전만 묻는다)
        ui::run(cx, || Ok::<_, String>(crate::settings_pages::usable_agents(&local_settings::load(), &crate::agents::search_dirs()).is_empty()), |this, res, _| this.no_agents = res.ok());
        this
    }

    fn pick_as_is_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("기존 코드(AS-IS) 폴더 고르기".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                let mut cfg = local_settings::load();
                cfg.set_as_is_workspace(&this.api.server, &this.slug, Some(path.to_string_lossy().into_owned()));
                let _ = local_settings::save(&cfg);
                this.as_is_folder = Some(path.clone());
                this.notice = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_as_is_folder(&mut self, cx: &mut Context<Self>) {
        let mut cfg = local_settings::load();
        cfg.set_as_is_workspace(&self.api.server, &self.slug, None);
        let _ = local_settings::save(&cfg);
        self.as_is_folder = None;
        self.notice = Some("기존 코드 폴더 연결을 해제했습니다.".into());
        cx.notify();
    }

    /// 화면 밖에서 도는 분석(마법사의 첫 분석 등)이 끝났을 때 앱 틀이 부른다: 목록을 다시 받고 [분석 실행]을 다시 켠다
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.running = running_analysis(&self.api.server, &self.slug).filter(|_| !self.busy);
        self.load(cx);
        cx.notify();
    }

    /// 화면 밖에서 도는 분석을 지켜본다: 끝났으면 목록을 다시 받고, 새로 시작했으면 [분석 실행]을 끄고, 도는 동안에는 경과 분이 바뀔 때만 다시 그린다.
    /// 이 화면이 돌리는 분석([분석 실행]을 누름)은 그 결과를 이 화면이 받으므로 따로 보지 않는다
    fn watch_running(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let now = running_analysis(&self.api.server, &self.slug);
        match (&self.running, &now) {
            (Some(_), None) => self.reload(cx),
            (None, Some(_)) => {
                self.running_minutes = now.as_ref().map(|r| r.started.elapsed().as_secs() / 60).unwrap_or(0);
                self.running = now;
                cx.notify();
            }
            (Some(_), Some(r)) => {
                let minutes = r.started.elapsed().as_secs() / 60;
                if minutes != self.running_minutes {
                    self.running_minutes = minutes;
                    self.running = now;
                    cx.notify();
                }
            }
            (None, None) => {}
        }
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        // 작업본이 분석 초안인지는 설계 원본을 볼 수 있는 사람만 묻는다(이 화면은 그 권한이 있는 사람에게 보인다)
        ui::run(
            cx,
            move || {
                let status = api.design_status(&slug).ok();
                let files = api.files(&slug).unwrap_or_default();
                let asis = api.project_git(&slug).map(|g| g.repos.into_iter().filter(|r| r.role == "as-is" && r.state == "ready").collect()).unwrap_or_default();
                let reports = api.list_analysis(&slug).unwrap_or_default();
                // 첫 버전 전의 설계 작업 폴더에서만 본다: [설계 작업]에서 만든 예시 한 벌을 리빌드 초안으로 여겨 첫 버전을 만들게 하지 않는다
                let drafted = status
                    .as_ref()
                    .filter(|s| s.source == "folder" && s.has_design && s.versions.is_empty())
                    .and_then(|_| api.internal_model_json(&slug, "work").ok())
                    .map(|model| crate::app::drafted_from_analysis(&model));
                Ok((status, files, asis, reports, drafted))
            },
            |this, res, _| {
                this.loaded = true;
                if let Ok((status, files, asis, reports, drafted)) = res {
                    if let Some(st) = &status
                        && !st.has_design
                        && let Some(last) = st.versions.last()
                    {
                        this.spec_version = last.id.clone();
                    }
                    this.drafted = drafted;
                    this.status = status;
                    this.files = files;
                    this.asis_repos = asis;
                    // 지금 보던 기록을 그대로 보인다(없어졌으면 가장 최근)
                    let active_id = this.reports.get(this.active_report).map(|r| r.id.clone());
                    this.active_report = active_id.and_then(|id| reports.iter().position(|r| r.id == id)).unwrap_or(0);
                    this.reports = reports;
                }
            },
        );
    }

    fn has_design(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.has_design)
    }
    fn is_folder(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.source == "folder" && s.can_work)
    }
    fn no_versions(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.versions.is_empty())
    }

    /// 첫 버전 전의 설계 작업 폴더의 작업본이 분석 초안이 아니다([설계 작업]에서 만든 예시 한 벌 등). 그러면 아직 초안을 만들 단계다.
    /// Git 설계 저장소는 저장소의 내용을 그대로 쓰므로 보지 않는다
    fn sample_design(&self) -> bool {
        self.is_folder() && self.has_design() && self.no_versions() && self.drafted == Some(false)
    }

    fn stage(&self) -> Stage {
        // 기존 설계를 연결했다면 서버 분석 이력이 없어도 작업본과 버전부터 이어 간다.
        if self.reports.is_empty() {
            return match &self.status {
                Some(s) if !s.versions.is_empty() => Stage::Review,
                Some(s) if s.has_design && self.is_folder() && !self.sample_design() => Stage::Version,
                Some(s) if s.has_design => Stage::Work,
                _ => Stage::Analyze,
            };
        }
        if !self.has_design() || self.sample_design() {
            if self.draft.is_some() { Stage::Write } else { Stage::Preview }
        } else if self.is_folder() && self.no_versions() {
            Stage::Version
        } else {
            Stage::Review
        }
    }

    /// 분석할 것이 없으면 그 까닭(현황을 받기 전에는 묻지 않는다)
    fn analysis_block(&self) -> Option<String> {
        // 이 화면 밖에서 이 프로젝트의 분석이 도는 중이면(마법사의 첫 분석 등) 끝날 때까지 막는다. '분석할 것이 없습니다'는 감춘다
        if let Some(r) = self.running.as_ref().filter(|_| !self.busy) {
            return Some(running_analysis_text(&r.what, r.first, self.running_minutes));
        }
        if !self.loaded {
            return Some("불러오는 중…".into());
        }
        analysis_block_reason(self.as_is_folder.is_some(), self.asis_repos.len(), self.files.len())
    }

    fn preview_block_reason(&self) -> Option<String> {
        let Some(rep) = self.reports.get(self.active_report) else {
            return Some("기존 코드나 자료를 먼저 분석해 주세요.".into());
        };
        empty_report_reason(rep)
    }

    /// 이 컴퓨터의 서버에서 설계 작업 폴더가 잘못 정해져 있으면 그 까닭(C-D: 기존 코드 폴더이거나 AS-IS 폴더와 겹침)
    fn target_problem(&self) -> Option<String> {
        let st = self.status.as_ref()?;
        if st.source != "folder" || !self.api.is_local() {
            return None;
        }
        let folder = PathBuf::from(st.folder.as_ref()?);
        if let Some(asis) = &self.as_is_folder
            && folders_overlap(&folder, asis)
        {
            return Some(format!(
                "설계 작업 폴더({})가 기존 코드(AS-IS) 폴더({})와 같거나 한쪽이 다른 쪽 안에 있습니다. 이대로 쓰면 기존 코드 저장소에 design/과 AGENTS.md가 섞입니다. 아래에서 다른 빈 폴더로 정하십시오.",
                folder.display(),
                asis.display()
            ));
        }
        code_folder_signal(&folder).map(|signal| format!("설계 작업 폴더({})가 기존 코드 저장소로 보입니다({signal}). 설계 작업 폴더는 기존 코드와 다른 빈 폴더로 정하십시오. 기존 코드는 위 1번에서 AS-IS 폴더로 연결합니다.", folder.display()))
    }

    /// [폴더에 초안 저장]을 막는 까닭과, 그것이 고쳐야 할 문제인지(`true`면 빨간 글)
    fn write_block_reason(&self) -> Option<(String, bool)> {
        if let Some(reason) = self.preview_block_reason() {
            return Some((reason, false));
        }
        if let Some(problem) = self.target_problem() {
            return Some((problem, true));
        }
        if self.has_design() && !self.force_overwrite {
            if self.sample_design() {
                return Some((format!("{} 쓰기 전에 바뀔 내용을 먼저 보여 드립니다.", sample_design_note()), false));
            }
            return Some(("기존 design/을 덮어쓰기 전에 변경 내용을 확인할 수 있습니다.".into(), false));
        }
        None
    }

    /// 이 컴퓨터에서 볼 수 있는 설계 작업 폴더의 design/
    fn local_design_dir(&self) -> Option<PathBuf> {
        let st = self.status.as_ref()?;
        if !self.api.is_local() || st.source != "folder" {
            return None;
        }
        st.folder.as_ref().map(|f| PathBuf::from(f).join("design"))
    }

    fn run_analysis(&mut self, cx: &mut Context<Self>) {
        if let Some(reason) = self.analysis_block() {
            self.error = Some(reason);
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let file_ids: Vec<String> = self.selected_files.iter().cloned().collect();
        let repo_ids: Vec<String> = self.selected_repos.iter().cloned().collect();
        let local_folder = self.as_is_folder.clone();
        // 이 프로젝트의 분석이 도는 중이라고 적는다(이 화면을 닫았다 다시 열어도 그동안 [분석 실행]을 끈다). 이미 도는 분석이 있으면 시작하지 않는다
        let what = local_folder.as_ref().and_then(|d| d.file_name()).and_then(|n| n.to_str()).map(str::to_string).unwrap_or_else(|| "기존 코드 저장소와 자료".into());
        let Some(mark) = AnalysisRunMark::start(&api.server, &slug, &what, false) else {
            self.running = running_analysis(&api.server, &slug);
            self.error = Some("이 프로젝트의 분석이 이미 도는 중입니다. 끝나면 결과가 여기에 들어오니 기다리십시오.".into());
            return cx.notify();
        };
        self.busy = true;
        self.error = None;
        self.notice = Some(if local_folder.is_some() { "이 컴퓨터의 기존 코드 폴더와 자료를 분석하는 중… 파일이 많으면 1~2분 걸립니다.".into() } else { "기존 코드 저장소와 자료를 분석하는 중…".into() });
        ui::run(
            cx,
            move || {
                let _running = mark;
                analyze_now(&api, &slug, file_ids, repo_ids, local_folder)
            },
            |this, res, _| {
                this.busy = false;
                match res {
                    Ok((rep, source)) => {
                        if let Some(src) = source {
                            this.sources.insert(rep.id.clone(), src);
                        }
                        this.notice = Some("분석을 마쳤습니다.".into());
                        this.reports.insert(0, rep);
                        this.active_report = 0;
                        // 앞선 분석으로 만든 초안 미리보기는 지운다
                        this.draft = None;
                        this.draft_written = false;
                        this.draft_report = None;
                        this.draft_diff = None;
                        this.confirm_force = None;
                        this.expanded.clear();
                    }
                    // 실패하면 '분석하는 중…' 알림을 지운다(오류 띠와 함께 끝난 일이 아직 도는 것처럼 보이지 않게)
                    Err(err) => {
                        this.notice = None;
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn create_initial_version(&mut self, cx: &mut Context<Self>) {
        // 에이전트가 고치는 중인 작업본으로 버전을 만들지 않는다
        if let Some(reason) = agent_busy_reason(self.local_design_folder().as_deref()) {
            self.error = Some(reason);
            return cx.notify();
        }
        // 예시 한 벌을 '첫 설계 초안'으로 고객 버전 고르기에 올리지 않는다
        if self.sample_design() {
            self.error = Some(sample_design_note());
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        // 버전 제목은 고객 화면의 버전 고르기에 보인다. 업무 말로 쓴다(메모는 버전 기록에만 남는다)
        let body = NewVersion { id: "v0.1".into(), title: "첫 설계 초안".into(), based_on: None, sessions: Vec::new(), note: FIRST_VERSION_NOTE.into() };
        let folder = self.status.as_ref().and_then(|s| s.folder.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.design_snapshot(&slug, &body), move |this, res, cx| {
            this.busy = false;
            match res {
                Ok(m) => {
                    let place = folder.map(|f| Path::new(&f).join("versions").join(&m.id));
                    // 다시 받으면 단계가 '검토'로 넘어가 [설계 검토]가 주 단추가 된다
                    this.notice = Some(version_created_message(&m.id, place.as_deref()));
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    /// 초안을 서버에서 합성해 미리 본다(아무 데도 쓰지 않는다). design/이 있으면 무엇이 바뀌는지 함께 계산한다
    fn preview_draft(&mut self, for_force: bool, cx: &mut Context<Self>) {
        if let Some(reason) = self.preview_block_reason() {
            self.error = Some(reason);
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let analysis_id = self.reports.get(self.active_report).map(|r| r.id.clone()).unwrap_or_default();
        let has_design = self.has_design();
        let design_dir = self.local_design_dir();
        let report_id = analysis_id.clone();
        self.busy = true;
        self.error = None;
        self.notice = None;
        self.confirm_force = None;
        ui::run(
            cx,
            move || {
                let draft = api.apply_draft(&slug, &ApplyDraftRequest { analysis_id, write_to_folder: false, force: false })?;
                let current = if has_design { api.internal_model_json(&slug, "work").ok() } else { None };
                let diff = diff_against_current(&draft, current.as_ref(), design_dir.as_deref());
                Ok((draft, diff))
            },
            move |this, res, _| {
                this.busy = false;
                // 기다리는 사이 다른 분석을 골랐으면 그 분석의 미리보기처럼 보이지 않게 버린다([폴더에 초안 저장]은 고른 분석으로 쓴다)
                if !still_selected(&this.reports, this.active_report, &report_id) {
                    if res.is_ok() {
                        this.notice = Some("선택한 분석이 바뀌었습니다. [초안 미리보기]를 다시 실행해 주세요.".into());
                    }
                    return;
                }
                match res {
                    Ok((draft, diff)) => {
                        let warned = if draft.warnings.is_empty() { String::new() } else { format!(" 확인할 것 {}건은 아래 미리보기에 있습니다.", draft.warnings.len()) };
                        this.notice = Some(if for_force { "기존 design/을 바꾸기 전에 아래에서 바뀔 내용을 확인하십시오.".into() } else { format!("초안 미리보기를 만들었습니다(아직 아무 데도 쓰지 않음): {}.{warned}", draft.summary) });
                        this.draft = Some(draft);
                        this.draft_written = false;
                        this.draft_report = Some(report_id);
                        if for_force {
                            this.confirm_force = Some(diff.clone());
                        }
                        this.draft_diff = has_design.then_some(diff);
                        this.draft_tab = DraftTab::Screens;
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    /// 이 컴퓨터 서버의 설계 작업 폴더(서버가 초안과 버전을 쓰는 곳). 원격 서버는 서버 컴퓨터의 폴더라 이 컴퓨터의 에이전트와 겹치지 않는다
    fn local_design_folder(&self) -> Option<PathBuf> {
        let st = self.status.as_ref()?;
        (self.api.is_local() && st.source == "folder").then(|| st.folder.as_ref().map(PathBuf::from)).flatten()
    }

    /// [폴더에 초안 저장]. design/이 이미 있으면 바뀔 내용을 먼저 보이고 확인을 받는다
    fn write_draft(&mut self, cx: &mut Context<Self>) {
        if let Some((reason, _)) = self.write_block_reason() {
            self.error = Some(reason);
            return cx.notify();
        }
        if let Some(reason) = agent_busy_reason(self.local_design_folder().as_deref()) {
            self.error = Some(reason);
            return cx.notify();
        }
        if self.has_design() { self.preview_draft(true, cx) } else { self.apply_to_folder(false, cx) }
    }

    fn apply_to_folder(&mut self, force: bool, cx: &mut Context<Self>) {
        // 바뀔 내용을 확인하는 사이 설계 작업 에이전트가 이 폴더에서 일을 시작했을 수 있다
        if let Some(reason) = agent_busy_reason(self.local_design_folder().as_deref()) {
            self.error = Some(reason);
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let analysis_id = self.reports.get(self.active_report).map(|r| r.id.clone()).unwrap_or_default();
        let body = ApplyDraftRequest { analysis_id: analysis_id.clone(), write_to_folder: true, force };
        let folder = self.status.as_ref().and_then(|s| s.folder.clone()).unwrap_or_default();
        let had_versions = !self.no_versions();
        self.busy = true;
        self.error = None;
        self.notice = None;
        ui::run(cx, move || api.apply_draft(&slug, &body), move |this, res, cx| {
            this.busy = false;
            // 덮어쓰기 허용은 한 번만 쓴다
            this.force_overwrite = false;
            this.confirm_force = None;
            match res {
                Ok(draft) => {
                    let next = if had_versions {
                        format!("다음: 바뀐 초안은 아직 버전이 아닙니다. [{}]에서 확인한 뒤 새 버전을 만드십시오", menu_label("work"))
                    } else {
                        "다음은 첫 버전(v0.1) 만들기입니다".into()
                    };
                    this.notice = Some(draft_written_message(&draft, &folder, &next));
                    this.draft = Some(draft);
                    this.draft_written = true;
                    this.draft_report = Some(analysis_id);
                    this.draft_diff = None;
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    // ---- 초안을 둘 곳(설계 작업 폴더) ----

    fn pick_target_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("이 폴더에 초안 두기".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| this.set_target(path.to_string_lossy().into_owned(), false, cx));
        })
        .detach();
    }

    /// 앱 폴더 안에 이 프로젝트의 새 설계 작업 폴더를 만든다(서버가 폴더를 비운 프로젝트에 만드는 곳과 같다)
    fn create_target_folder(&mut self, cx: &mut Context<Self>) {
        let dir = crate::local_server::app_dir().join("server").join("projects").join(&self.slug);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.error = Some(format!("폴더를 만들지 못했습니다: {} ({err})", dir.display()));
            return cx.notify();
        }
        self.set_target(dir.to_string_lossy().into_owned(), false, cx);
    }

    /// 설계 작업 폴더를 정하고 바로 반영한다. 지금 폴더에 버전이 있으면 먼저 확인을 받는다(`confirmed`)
    fn set_target(&mut self, path: String, confirmed: bool, cx: &mut Context<Self>) {
        self.confirm_folder = None;
        if let Some(problem) = design_folder_problem(&path) {
            self.error = Some(problem);
            return cx.notify();
        }
        if let Some(asis) = &self.as_is_folder
            && folders_overlap(Path::new(&path), asis)
        {
            self.error = Some(format!("고른 폴더가 기존 코드(AS-IS) 폴더({})와 같거나 한쪽이 다른 쪽 안에 있습니다. 설계 작업 폴더는 기존 코드와 다른 빈 폴더로 정하십시오.", asis.display()));
            return cx.notify();
        }
        let st = self.status.as_ref();
        if st.and_then(|s| s.folder.as_deref()) == Some(path.as_str()) {
            self.notice = Some("이미 그 폴더를 설계 작업 폴더로 쓰고 있습니다.".into());
            return cx.notify();
        }
        let has_versions = st.is_some_and(|s| s.source == "folder" && !s.versions.is_empty());
        if has_versions && !confirmed {
            self.confirm_folder = Some(path);
            self.error = None;
            return cx.notify();
        }
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = UpdateProject { root_path: Some(path.clone()), ..Default::default() };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.update_project(&slug, &body), move |this, res, cx| {
            this.busy = false;
            match res {
                Ok(_) => {
                    this.notice = Some(format!("초안을 둘 설계 작업 폴더를 {path}(으)로 정했습니다. 다시 열지 않아도 바로 씁니다."));
                    this.load(cx);
                    // 앱 틀(왼쪽 메뉴의 설계 원본, 개요)도 바로 바뀌게 한다
                    cx.emit(ProjectChanged);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    // ---- 내보내기 ----

    fn export_draft_to_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.clone() else { return };
        let files: Vec<SpecFile> = draft.files.into_iter().map(|f| SpecFile { path: f.path, content: f.content }).collect();
        self.pick_and_export(ExportKind::Draft, files, "초안을 쓸 폴더 고르기", window, cx);
    }

    fn export_spec(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = self.spec.clone() else { return };
        self.pick_and_export(ExportKind::Spec, spec.files, "구현 계약을 내보낼 폴더", window, cx);
    }

    fn pick_and_export(&mut self, kind: ExportKind, files: Vec<SpecFile>, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(prompt.to_string().into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                this.error = None;
                match code_runner::spec_write_plan(&folder, &files) {
                    Err(err) => this.error = Some(err),
                    Ok(plan) if plan.existing.is_empty() => this.finish_export(kind, folder, files, WriteMode::Overwrite),
                    // 같은 이름 파일이 있으면 쓰기 전에 묻는다
                    Ok(plan) => this.pending_export = Some(PendingExport { kind, folder, files, plan }),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_export(&mut self, kind: ExportKind, folder: PathBuf, files: Vec<SpecFile>, mode: WriteMode) {
        let what = if kind == ExportKind::Draft { "초안 파일" } else { "구현 계약 파일" };
        match write_files(&folder, &files, mode, kind == ExportKind::Draft, what) {
            Ok(msg) => {
                self.notice = Some(msg);
                if kind == ExportKind::Draft {
                    let current = local_settings::load().workspace_for(&self.api.server, &self.slug);
                    if current.as_deref() != Some(folder.as_path()) {
                        let shown = current.map(|p| p.display().to_string()).unwrap_or_else(|| "없음".into());
                        self.offer_workspace = Some((folder, shown));
                    }
                }
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn resolve_export(&mut self, mode: Option<WriteMode>, cx: &mut Context<Self>) {
        if let Some(p) = self.pending_export.take() {
            match mode {
                Some(mode) => self.finish_export(p.kind, p.folder, p.files, mode),
                None => self.notice = Some("내보내기를 그만두었습니다. 아무 파일도 쓰지 않았습니다.".into()),
            }
        }
        cx.notify();
    }

    /// 초안을 내보낸 폴더를 이 프로젝트의 로컬 설계 작업 공간으로 쓴다(물어본 뒤에만)
    fn accept_workspace(&mut self, cx: &mut Context<Self>) {
        let Some((folder, _)) = self.offer_workspace.take() else { return };
        let agents_md = folder.join("AGENTS.md");
        if !agents_md.exists() {
            let _ = std::fs::write(&agents_md, "# AGENTS.md\n\n이 폴더는 FEEDEV 설계 작업 공간입니다. `design/` 을 고치고 `versions/` 와 `data/sessions/` 는 수정하지 마십시오.\n");
        }
        let mut cfg = local_settings::load();
        cfg.set_workspace(&self.api.server, &self.slug, Some(folder.to_string_lossy().into_owned()));
        match local_settings::save(&cfg) {
            Ok(()) => self.notice = Some(format!("로컬 설계 작업 공간을 {}(으)로 바꿨습니다. [{}]가 이제 이 폴더에서 일합니다.", folder.display(), menu_label("work"))),
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    fn export_report(&mut self, as_json: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rep) = self.reports.get(self.active_report).cloned() else { return };
        // 서버가 돌려준 원천을 먼저 쓴다(예전 기록만 이 컴퓨터가 기억해 둔 값)
        let source = report_source(&rep, &self.sources).cloned();
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let stamp = local_time(&rep.created_at).replace([' ', ':'], "-");
        let suggested = format!("{}-analysis-{stamp}.{}", self.slug, if as_json { "json" } else { "md" });
        // 저장 창이 같은 이름 파일을 바꿀지 묻는다
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let body = if as_json { analysis_json(&rep, source.as_ref()) } else { analysis_markdown(&rep, source.as_ref(), None) };
            let _ = this.update_in(cx, |this, _, cx| {
                match std::fs::write(&path, body) {
                    Ok(()) => this.notice = Some(format!("분석 결과를 저장했습니다: {}", path.display())),
                    Err(err) => this.error = Some(format!("저장하지 못했습니다: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_spec(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.spec_version.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.version_spec(&slug, &ver), |this, res, _| {
            this.busy = false;
            match res {
                Ok(bundle) => {
                    this.notice = None;
                    this.spec = Some(bundle);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    // ---- 그리는 도우미 ----

    fn disclosure(&self, key: &'static str, label: impl Into<SharedString>, cx: &mut Context<Self>) -> Button {
        ui::disclosure(key, label, self.expanded.contains(key), cx, |view| &mut view.expanded)
    }

    /// 펼친 묶음이면 모두, 아니면 `default`개만 보인다
    fn limit(&self, key: &'static str, default: usize) -> usize {
        if self.expanded.contains(key) { usize::MAX } else { default }
    }

    /// 잘린 목록 끝의 '+N건 · 전체 보기' / '접기'
    fn more_toggle(&self, key: &'static str, total: usize, default: usize, cx: &mut Context<Self>) -> Option<Button> {
        let open = self.expanded.contains(key);
        if total <= default && !open {
            return None;
        }
        let label = if open { "접기".to_string() } else { format!("+{}건 · 전체 보기", total - default) };
        Some(self.disclosure(key, label, cx).xsmall())
    }

    /// 근거 위치. 연결한 기존 코드 폴더 안의 파일이면 눌러서 기본 앱으로 열고, 경로를 복사할 수 있다
    fn location_el(&self, prefix: &'static str, ix: usize, file: &str, line: Option<usize>, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let label = location_label(file, line);
        let mut row = h_flex().gap_1().items_center().flex_wrap();
        match openable(self.as_is_folder.as_deref(), file) {
            Some(full) => {
                let shown = file.to_string();
                row = row.child(Button::new(format!("{prefix}-open-{ix}")).xsmall().ghost().label(label.clone()).on_click(cx.listener(move |this, _, _, cx| {
                    cx.open_with_system(&full);
                    this.notice = Some(match line {
                        Some(l) if l > 0 => format!("{shown} 파일을 기본 앱으로 열었습니다. {l}번째 줄을 보십시오."),
                        _ => format!("{shown} 파일을 기본 앱으로 열었습니다."),
                    });
                    cx.notify();
                })));
            }
            None => row = row.child(div().text_xs().text_color(muted).child(label.clone())),
        }
        if file.contains('/') || file.contains('.') {
            row = row.child(Button::new(format!("{prefix}-copy-{ix}")).xsmall().ghost().icon(IconName::Copy).accessibility_label(format!("{label} 경로 복사")).tooltip("경로 복사").on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(label.clone()));
                this.notice = Some(format!("경로를 복사했습니다: {label}"));
                cx.notify();
            })));
        }
        row
    }

    /// 제목이 있는 근거 목록: 한 줄 글과 파일:줄 단추. `default`개보다 많으면 '+N건 · 전체 보기'. 비어 있으면 그리지 않는다
    fn located_list(&self, key: &'static str, prefix: &'static str, title: String, rows: &[(String, String, usize)], default: usize, cx: &mut Context<Self>) -> Option<Div> {
        if rows.is_empty() {
            return None;
        }
        let limit = self.limit(key, default);
        let mut b = v_flex().gap_1().pt_1().child(div().text_xs().font_semibold().child(title));
        for (ix, (text, file, line)) in rows.iter().take(limit).enumerate() {
            let mut row = h_flex().gap_2().items_center().flex_wrap().child(div().text_xs().child(format!("· {text}")));
            if !file.is_empty() {
                row = row.child(self.location_el(prefix, ix, file, Some(*line), cx));
            }
            b = b.child(row);
        }
        Some(b.children(self.more_toggle(key, rows.len(), default, cx)))
    }

    fn report_el(&self, rep: &AnalysisReportRecord, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let a = &rep.as_is;
        // 원천은 서버가 돌려준 값을 먼저 쓴다(예전 기록만 이 컴퓨터가 기억해 둔 값)
        let source = report_source(rep, &self.sources);
        let mut basis = Vec::new();
        if let Some(src) = source {
            basis.push(format!("기준: {}", source_label(src)));
        }
        if !rep.user_name.is_empty() {
            basis.push(format!("실행: {}", rep.user_name));
        }
        basis.push(local_time(&rep.created_at));

        let none = empty_signal_word(a);
        let mut meta = h_flex().gap_2().flex_wrap().child(chip(format!("읽은 파일 {}개", a.files_scanned), cx)).children(a.languages.iter().take(6).map(|(lang, cnt)| chip(format!("{lang} {cnt}"), cx)));
        // 레거시 스택(버전 · 지원 종료). 예전 분석은 프레임워크 이름만 있다
        if a.stack.is_empty() {
            meta = meta.children(a.frameworks.iter().map(|fw| chip(fw.clone(), cx)));
        } else {
            for it in &a.stack {
                let c = chip(stack_label(it), cx);
                meta = meta.child(if it.support == "지원 종료" { c.border_color(danger).text_color(danger) } else { c });
            }
        }
        meta = if a.auth_signals.is_empty() { meta.child(chip(format!("인증 신호: {none}"), cx)) } else { meta.children(a.auth_signals.iter().map(|s| chip(format!("인증: {s}"), cx))) };
        // 보안 설정에서 읽은 접근 규칙은 인증 칩 옆에 둔다
        meta = meta.children(access_rule_chips(&a.access_rules).into_iter().map(|label| chip(label, cx)));
        meta = if a.integrations.is_empty() { meta.child(chip(format!("외부 연계: {none}"), cx)) } else { meta.children(a.integrations.iter().map(|s| chip(format!("연계: {s}"), cx))) };
        meta = meta.children(a.background_jobs.iter().map(|job| chip(format!("비동기: {job}"), cx)));
        if a.files_scanned > 0 {
            let c = chip(test_chip_label(a), cx);
            meta = meta.child(if tests_missing(a) { c.border_color(danger).text_color(danger) } else { c });
        }

        let mut detail = v_flex().gap_2().pt_3().border_t_1().border_color(border);
        // 부분 분석은 맨 위에 빨간 줄로 알린다. 결과에 빠진 묶음은 까닭과 예시를, 일부러 뺀 묶음은 참고로 보인다
        if let Some(line) = partial_line(a) {
            detail = detail.child(div().text_sm().font_semibold().text_color(danger).child(line));
            for g in a.skipped.iter().filter(|g| g.affects_result) {
                detail = detail.child(div().text_xs().text_color(danger).child(format!("· {}", skipped_label(g))));
            }
            detail = detail.child(note("빠진 파일은 해당 폴더를 따로 분석해 주세요.", cx));
        }
        detail = detail.child(div().text_sm().font_semibold().child(rep.summary.clone())).child(div().text_xs().text_color(muted).child(basis.join(" · ")));
        if source.is_some_and(|s| s.dirty) {
            detail = detail.child(div().text_xs().text_color(danger).child("커밋하지 않은 변경도 분석에 포함했습니다."));
        }
        // 지원이 끝난 스택은 까닭과 위치를 함께 보인다
        for (ix, it) in a.stack.iter().enumerate().filter(|(_, it)| it.support == "지원 종료") {
            let why = if it.note.is_empty() { String::new() } else { format!(": {}", it.note) };
            let mut row = h_flex().gap_1().items_center().flex_wrap().child(div().text_xs().text_color(danger).child(format!("지원 종료 · {} {}{why}", it.name, it.version)));
            if !it.file.is_empty() {
                row = row.child(self.location_el("stack", ix, &it.file, Some(it.line), cx));
            }
            detail = detail.child(row);
        }
        if tests_missing(a) {
            detail = detail.child(div().text_xs().font_semibold().text_color(danger).child("리빌드 전에 기존 동작을 검증할 테스트가 필요합니다."));
            if !a.empty_test_files.is_empty() {
                let limit = self.limit("more-empty-tests", 5);
                detail = detail.child(div().text_xs().text_color(muted).child(format!("시험이 하나도 없는 시험 파일 {}개", a.empty_test_files.len())));
                for (ix, f) in a.empty_test_files.iter().take(limit).enumerate() {
                    detail = detail.child(self.location_el("emptytest", ix, f, None, cx));
                }
                detail = detail.children(self.more_toggle("more-empty-tests", a.empty_test_files.len(), 5, cx));
            }
        }

        // 위험: 급한 것부터
        if !a.rebuild_risks.is_empty() {
            let [p0, p1, p2] = severity_counts(&a.rebuild_risks);
            let risks = sorted_risks(&a.rebuild_risks);
            let limit = self.limit("more-risks", p0.max(2));
            detail = detail.child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .items_center()
                    .flex_wrap()
                    .child(div().text_xs().font_semibold().child(format!("리빌드 위험 및 주의사항 {}건", risks.len())))
                    .child(chip(format!("P0 {p0}"), cx))
                    .child(chip(format!("P1 {p1}"), cx))
                    .child(chip(format!("P2 {p2}"), cx)),
            );
            for (ix, rk) in risks.iter().take(limit).enumerate() {
                let bar = match rk.severity.as_str() {
                    "P0" => danger,
                    "P1" => warning,
                    _ => border,
                };
                let (file, line) = split_location(&rk.location);
                detail = detail.child(
                    v_flex()
                        .gap_1()
                        .pl_2()
                        .border_l_2()
                        .border_color(bar)
                        .child(div().text_xs().font_semibold().text_color(if rk.severity == "P0" { danger } else { cx.theme().foreground }).child(format!("[{}] {} — {}", rk.severity, rk.category, rk.detail)))
                        .child(h_flex().gap_1().items_center().flex_wrap().child(div().text_xs().text_color(muted).child("위치:")).child(self.location_el("risk", ix, &file, line, cx)))
                        .child(div().text_xs().text_color(muted).child(format!("권고: {}", rk.recommendation))),
                );
            }
            detail = detail.children(self.more_toggle("more-risks", risks.len(), p0.max(2), cx));
        }

        // 요약과 위험은 항상 남기고, 근거 파일과 세부 항목만 필요할 때 펼친다.
        let view = cx.weak_entity();
        let export = Button::new("report-export").small().ghost().icon(IconName::ChevronDown).label("분석 결과 저장").dropdown_menu(move |mut menu, _, _| {
            for (label, json) in [("Markdown", false), ("JSON", true)] {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.export_report(json, window, cx));
                }));
            }
            menu
        });
        detail = detail.child(ui::row().child(self.disclosure("report-detail", "분석 상세 · 근거 파일", cx)).child(export));
        if !self.expanded.contains("report-detail") {
            return detail;
        }

        detail = detail.child(meta);
        for g in a.skipped.iter().filter(|g| !g.affects_result) {
            detail = detail.child(div().text_xs().text_color(muted).child(format!("참고로 뺀 것: {}", skipped_label(g))));
        }
        if a.auth_signals.is_empty() || a.integrations.is_empty() {
            detail = detail.child(note(
                if none == "감지 못함" {
                    "‘감지 못함’은 일부 파일을 읽지 못한 결과입니다."
                } else {
                    "‘없음’은 분석한 파일에서 찾지 못했다는 의미입니다."
                },
                cx,
            ));
        }
        if !a.domains.is_empty() {
            let limit = self.limit("more-domains", 12);
            detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("도메인별 리빌드 전략 ({}개 영역)", a.domains.len())));
            for dm in a.domains.iter().take(limit) {
                detail = detail.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(chip(dm.strategy.clone(), cx))
                        .child(div().text_xs().font_semibold().child(format!("{} ({})", dm.label, dm.name)))
                        .child(div().text_xs().text_color(muted).child(format!("API {} · 테이블 {} · 화면 {}", dm.endpoints, dm.entities, dm.screens))),
                );
            }
            detail = detail.children(self.more_toggle("more-domains", a.domains.len(), 12, cx));
        }

        if !a.screens.is_empty() {
            let limit = self.limit("more-screens", 10);
            detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("찾은 기존 화면 · 경로 ({}건)", a.screens.len())));
            for (ix, sc) in a.screens.iter().take(limit).enumerate() {
                // 화면 제목(<title>·<h1>)을 파일 이름보다 먼저 보인다
                detail = detail.child(h_flex().gap_2().items_center().flex_wrap().child(div().text_xs().child(format!("· {}", screen_label(sc)))).child(self.location_el("screen", ix, &sc.file, None, cx)));
            }
            detail = detail.children(self.more_toggle("more-screens", a.screens.len(), 10, cx));
        }

        if !rep.extracted.requirements.is_empty() {
            let limit = self.limit("more-reqs", 12);
            detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("문서에서 뽑은 요구사항 ({}건)", rep.extracted.requirements.len())));
            for r in rep.extracted.requirements.iter().take(limit) {
                detail = detail.child(div().text_xs().child(format!("· {} [{}] {} ({})", r.id, r.actor, r.text, r.source)));
            }
            detail = detail.children(self.more_toggle("more-reqs", rep.extracted.requirements.len(), 12, cx));
        }

        let mut all_eps = rep.extracted.endpoints.clone();
        all_eps.extend(a.endpoints.clone());
        let unique_eps = analyze::dedup_endpoints(&all_eps);
        if !unique_eps.is_empty() {
            let limit = self.limit("more-eps", 12);
            detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("찾은 API (중복을 뺀 {}건)", unique_eps.len())));
            for (ix, ep) in unique_eps.iter().take(limit).enumerate() {
                let summary = if ep.summary.is_empty() { String::new() } else { format!(" — {}", ep.summary) };
                detail = detail.child(h_flex().gap_2().items_center().flex_wrap().child(div().text_xs().child(format!("· {} {}{summary}", ep.method, ep.path))).child(self.location_el("ep", ix, &ep.file, Some(ep.line), cx)));
            }
            detail = detail.children(self.more_toggle("more-eps", unique_eps.len(), 12, cx));
        }

        if !a.entities.is_empty() {
            let limit = self.limit("more-ents", 10);
            detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("찾은 데이터 테이블 ({}건)", a.entities.len())));
            for (ix, ent) in a.entities.iter().take(limit).enumerate() {
                detail = detail.child(h_flex().gap_2().items_center().flex_wrap().child(div().text_xs().child(format!("· {} ({}) — 컬럼: {}", ent.name, ent.table, ent.columns.join(", ")))).child(self.location_el("ent", ix, &ent.file, None, cx)));
            }
            detail = detail.children(self.more_toggle("more-ents", a.entities.len(), 10, cx));
        }

        // 코드에서 찾은 근거 목록(파일:줄 단추)
        let rows = |list: &[CodeFinding]| list.iter().map(|f| (finding_label(f), f.file.clone(), f.line)).collect::<Vec<_>>();
        detail = detail.children(self.located_list("more-rules", "rule", format!("규칙 후보 ({}건) — 설계의 동작 조건으로 옮길지 확인하십시오", a.rule_candidates.len()), &rows(&a.rule_candidates), 8, cx));
        detail = detail.children(self.located_list("more-jobs", "job", format!("예약 작업 ({}건)", a.scheduled_jobs.len()), &a.scheduled_jobs.iter().map(|j| (job_label(j), j.file.clone(), j.line)).collect::<Vec<_>>(), 8, cx));
        detail = detail.children(self.located_list(
            "more-ops",
            "ops",
            format!("옮길 운영 의존성 ({}건) — 새 인프라에 대응할 리소스가 있어야 합니다", a.ops_dependencies.len()),
            &a.ops_dependencies.iter().map(|d| (ops_label(d), d.file.clone(), d.line)).collect::<Vec<_>>(),
            10,
            cx,
        ));
        detail = detail.children(self.located_list("more-upgrade", "upgrade", format!("버전을 올릴 때 고칠 곳 ({}건)", a.upgrade_items.len()), &rows(&a.upgrade_items), 6, cx));
        // 환경 변수를 운영 의존성(기본값 · 위치)으로 읽은 분석이면 이름만 늘어놓지 않는다
        if !a.env_vars.is_empty() && !env_in_ops(a) {
            let limit = self.limit("more-env", 16);
            detail = detail.child(div().pt_1().text_xs().text_color(muted).child(format!("환경 변수({}개): {}", a.env_vars.len(), a.env_vars.iter().take(limit).cloned().collect::<Vec<_>>().join(", "))));
            detail = detail.children(self.more_toggle("more-env", a.env_vars.len(), 16, cx));
        }
        let questions = decision_questions(rep);
        if !questions.is_empty() {
            let limit = self.limit("more-questions", 8);
            detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("결정이 필요한 질문 ({}건)", questions.len())));
            for q in questions.iter().take(limit) {
                detail = detail.child(div().text_xs().text_color(muted).child(format!("? {q}")));
            }
            detail = detail.children(self.more_toggle("more-questions", questions.len(), 8, cx));
        }
        // TODO·FIXME 는 '부채 n건' 한 줄 대신 파일:줄 목록으로 보인다
        detail = detail.children(self.located_list("more-todo", "todo", format!("TODO·FIXME 주석 ({}건)", a.debt_items.len()), &rows(&a.debt_items), 8, cx));
        for d in other_debt_notes(a) {
            detail = detail.child(div().text_xs().text_color(muted).child(format!("참고: {d}")));
        }
        detail
    }

    fn draft_target_el(&self, cx: &mut Context<Self>) -> Div {
        let danger = cx.theme().danger;
        let mut b = v_flex().gap_2();
        let Some(st) = &self.status else {
            return b.child(note(if self.loaded { "설계 원본 상태를 받지 못했습니다. 화면을 다시 여십시오." } else { "불러오는 중…" }, cx));
        };
        match st.source.as_str() {
            "folder" => {
                let folder = st.folder.clone().unwrap_or_default();
                let place = if self.api.is_local() { "이 컴퓨터" } else { "서버 컴퓨터" };
                b = b.child(div().text_sm().child(format!("설계 작업 폴더 · {place} · {folder}")));
                if !self.reports.is_empty() {
                    b = b.child(note("초안은 design/에 저장합니다. AGENTS.md, versions/, data/가 없으면 함께 만듭니다.", cx));
                }
            }
            "git" => {
                let repo = st.design_repo.as_ref().map(|r| format!("{} ({})", r.path, r.branch)).unwrap_or_else(|| "연결한 Git 설계 저장소".into());
                b = b.child(div().text_sm().child(format!("설계 저장소 · {repo}"))).child(note(format!("초안을 로컬로 내보낸 뒤 [{}]에서 병합 요청을 올려 주세요.", menu_label("work")), cx));
            }
            _ if self.can_set_folder => {
                b = b.child(note("초안을 저장할 빈 폴더를 선택하거나 새로 만드세요.", cx));
            }
            // 이 화면에서 폴더를 정할 수 없다(원격 서버 등): 개요와 같은 처방과 그 메뉴로 가는 단추
            _ => {
                let (hint, menus) = &self.design_hint;
                b = b.child(div().text_sm().text_color(danger).child(hint.clone()));
                if !menus.is_empty() {
                    let mut row = ui::row().flex_wrap();
                    for (ix, menu) in menus.iter().copied().enumerate() {
                        let open = Button::new(("target-go", ix)).xsmall().label(format!("{} 열기", menu_label(menu))).on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenMenu(menu))));
                        row = row.child(if ix == 0 { open.primary() } else { open });
                    }
                    b = b.child(row);
                }
            }
        }
        let problem = self.target_problem();
        if let Some(p) = &problem {
            b = b.child(error_banner(p, cx));
        }
        if self.can_set_folder && st.source != "git" {
            let label = if st.source == "folder" { "폴더 변경" } else { "폴더 고르기" };
            let mut row = ui::row().flex_wrap().child(Button::new("target-pick").small().ghost().icon(IconName::FolderOpen).label(label).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.pick_target_folder(window, cx))));
            if st.source != "folder" || problem.is_some() {
                row = row.child(Button::new("target-new").xsmall().label("앱 폴더 안에 새로 만들기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.create_target_folder(cx))));
            }
            b = b.child(row);
        }
        if let Some(next) = &self.confirm_folder {
            let versions: Vec<String> = st.versions.iter().map(|v| v.id.clone()).collect();
            let next_path = next.clone();
            b = b.child(
                v_flex()
                    .gap_2()
                    .p_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(danger)
                    .child(div().text_sm().text_color(danger).child(format!(
                        "지금 설계 작업 폴더에 버전 {}개({})가 있습니다. 폴더를 {next}(으)로 바꾸면 이 버전들은 이 프로젝트의 검토와 설계 작업에서 보이지 않습니다. 예전 폴더의 versions/에는 그대로 남고, 폴더를 되돌리면 다시 보입니다.",
                        versions.len(),
                        versions.join(", ")
                    )))
                    .child(
                        ui::row()
                            .child(Button::new("target-confirm").small().danger().label("설계 폴더 변경").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.set_target(next_path.clone(), true, cx))))
                            .child(Button::new("target-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_folder = None;
                                cx.notify();
                            }))),
                    ),
            );
        }
        b
    }

    fn force_confirm_el(&self, diff: &DraftDiff, cx: &mut Context<Self>) -> Div {
        let danger = cx.theme().danger;
        let files_line = match &diff.files {
            Some(f) => format!("파일: 새로 생김 {} · 바뀜 {} · 없어짐 {} (그대로 {})", f.added.len(), f.changed.len(), f.removed.len(), f.same),
            None => format!("파일 {}개를 새로 씁니다. 설계 작업 폴더가 서버 컴퓨터에 있어 지금 파일과 견주지 못했습니다.", diff.total_files),
        };
        let items_line = diff.items.as_ref().map(|d| format!("항목: 추가 {} · 변경 {} · 삭제 {}", d.added, d.modified, d.removed)).unwrap_or_else(|| "항목 차이는 계산하지 못했습니다.".into());
        let mut b = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(4.))
            .border_1()
            .border_color(danger)
            .child(div().text_sm().font_semibold().text_color(danger).child("지금 설계 작업 폴더의 design/을 새 초안으로 통째로 바꿉니다."))
            .child(div().text_sm().child(files_line))
            .child(div().text_sm().child(items_line));
        if let Some(d) = &diff.items {
            for e in d.entries.iter().take(8) {
                b = b.child(div().text_xs().child(format!("· [{}] {} {} — {}", change_label(&e.change), e.id, e.label, e.summary)));
            }
            if d.entries.len() > 8 {
                b = b.child(div().text_xs().child(format!("… 외 {}건", d.entries.len() - 8)));
            }
        }
        if let Some(f) = &diff.files
            && !f.removed.is_empty()
        {
            let more = if f.removed.len() > 6 { format!(" 외 {}개", f.removed.len() - 6) } else { String::new() };
            b = b.child(div().text_xs().child(format!("없어질 파일: {}{more}", f.removed.iter().take(6).cloned().collect::<Vec<_>>().join(", "))));
        }
        // 서버는 바꾸기 전의 design/을 지우지 않고 설계 작업 폴더의 .feedev/checkpoint/draft-<시각>/에 옮겨 둔다(최근 5개)
        let keep = match self.status.as_ref().and_then(|s| s.same_as.clone()) {
            Some(v) => format!("지금 design/은 지우지 않고 설계 작업 폴더의 .feedev/checkpoint/에 옮겨 둡니다. {v}와 같은 내용이라 {v}에서도 되살릴 수 있습니다."),
            None => format!(
                "지금 design/은 지우지 않고 설계 작업 폴더의 .feedev/checkpoint/draft-<시각>/에 옮겨 둡니다(최근 5개까지). 버전으로도 남기려면 [그만두기] 뒤 [{}]에서 먼저 버전을 만드십시오.",
                menu_label("work")
            ),
        };
        b.child(div().text_sm().child(keep)).child(
            ui::row()
                .child(Button::new("force-confirm").small().danger().label("정말 design/ 바꾸기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.apply_to_folder(true, cx))))
                .child(Button::new("force-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                    this.confirm_force = None;
                    this.force_overwrite = false;
                    this.notice = Some("design/을 바꾸지 않았습니다.".into());
                    cx.notify();
                }))),
        )
    }

    fn draft_preview_el(&self, draft: &SynthesizedDraft, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let warning = cx.theme().warning;
        let danger = cx.theme().danger;
        let base = self.draft_report.as_ref().and_then(|id| self.reports.iter().position(|r| &r.id == id).map(|ix| format!(" — #{} 분석({}) 기준", ix + 1, local_time(&self.reports[ix].created_at)))).unwrap_or_default();
        let total_bytes: usize = draft.files.iter().map(|f| f.content.len()).sum();
        let heading = if self.draft_written { "설계 작업 폴더에 쓴 초안" } else { "초안 미리보기" };
        let mut b = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(div().text_sm().font_semibold().child(format!("{heading}{base}"))).child(div().text_sm().child(draft.summary.clone()));
        // 서버가 알린 것: 잇지 못한 요구사항, 접근 기준을 모르는 API, 상한 때문에 일부만 옮긴 항목 등
        if !draft.warnings.is_empty() {
            let limit = self.limit("more-draft-warnings", 6);
            let mut w = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(warning).child(div().text_xs().font_semibold().child(format!("확인할 것 {}건", draft.warnings.len())));
            for line in draft.warnings.iter().take(limit) {
                w = w.child(div().text_xs().child(format!("· {line}")));
            }
            b = b.child(w.children(self.more_toggle("more-draft-warnings", draft.warnings.len(), 6, cx)));
        }
        // 기존 design/의 번호를 이어받은 결과(다시 만들어도 같은 항목은 같은 번호)
        if let Some(c) = &draft.carry {
            let verb = if self.draft_written { "옮겼습니다" } else { "옮깁니다" };
            let mut row = h_flex().gap_2().flex_wrap().items_center().child(chip(format!("번호 유지 {}개", c.kept), cx)).child(chip(format!("새 번호 {}개", c.added), cx));
            if !c.retired.is_empty() {
                row = row.child(chip(retired_chip_label(c.retired.len(), self.draft_written), cx));
            }
            b = b.child(row);
            // Git 설계 저장소: 번호는 서버가 받아 둔 사본의 design/을 기준으로 이어받는다(내 작업 공간의 올리지 않은 편집은 모른다)
            if let Some(n) = git_carry_note(self.status.as_ref()) {
                b = b.child(note(n, cx));
            }
            if !c.retired.is_empty() {
                let more = if c.retired.len() > 6 { format!(" 외 {}개", c.retired.len() - 6) } else { String::new() };
                b = b.child(div().text_xs().text_color(muted).child(format!("이번 분석에서 찾지 못한 기존 항목은 지우지 않고 보류 목록으로 {verb}: {}{more}", c.retired.iter().take(6).cloned().collect::<Vec<_>>().join(", "))));
            }
        }
        let Some(model) = draft_model(&draft.files) else {
            return b.child(note("초안에서 design/model.json을 읽지 못했습니다.", cx));
        };
        let public = items(&model, "interfaces").iter().filter(|i| is_public(i)).count();
        let screens = items(&model, "screens").len();
        b = b.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(chip(format!("파일 {}개 · {}", draft.files.len(), kb(total_bytes)), cx))
                .child(chip(format!("화면 {screens}개"), cx))
                .child(chip(format!("요구사항 {}건", items(&model, "requirements").len()), cx))
                .child(chip(format!("인터페이스 {}건", items(&model, "interfaces").len()), cx))
                .child(chip(format!("동작 조건 {}건", items(&model, "rules").len()), cx))
                .child(chip(format!("공개 API {public}건"), cx)),
        );
        // 분석과 견주어 빠지거나 약해진 곳을 먼저 알린다
        if let Some(rep) = self.draft_report.as_ref().and_then(|id| self.reports.iter().find(|r| &r.id == id)) {
            if screens < rep.as_is.screens.len() {
                b = b.child(div().text_xs().text_color(danger).child(format!("분석에서 찾은 기존 화면 {}개가 초안에서는 {screens}개입니다. 빠진 화면이 없는지 확인하십시오.", rep.as_is.screens.len())));
            }
            let mut eps = rep.extracted.endpoints.clone();
            eps.extend(rep.as_is.endpoints.clone());
            let total = analyze::dedup_endpoints(&eps).len();
            let missing = missing_api(&eps, &model);
            if !missing.is_empty() {
                let more = if missing.len() > 6 { format!(" 외 {}건", missing.len() - 6) } else { String::new() };
                b = b.child(div().text_xs().text_color(danger).child(format!("기존 API {total}건 가운데 {}건이 초안 인터페이스에 없습니다: {}{more}", missing.len(), missing.iter().take(6).cloned().collect::<Vec<_>>().join(", "))));
            }
        }
        if public > 0 {
            b = b.child(div().text_xs().text_color(danger).child(format!("로그인 없이 호출되는 공개 API가 {public}건 있습니다. 기존 시스템이 인증을 요구했다면 설계 검토 전에 고치십시오.")));
        }
        if let Some(d) = &self.draft_diff {
            let files_line = d.files.as_ref().map(|f| format!("파일 새로 생김 {} · 바뀜 {} · 없어짐 {}", f.added.len(), f.changed.len(), f.removed.len())).unwrap_or_else(|| "파일 차이는 서버 컴퓨터의 폴더라 계산하지 못했습니다".into());
            let items_line = d.items.as_ref().map(|i| format!("항목 추가 {} · 변경 {} · 삭제 {}", i.added, i.modified, i.removed)).unwrap_or_default();
            b = b.child(div().pt_1().text_xs().font_semibold().text_color(warning).child(format!("지금 design/과 견주면: {files_line} · {items_line}")));
            if let Some(i) = &d.items {
                let limit = self.limit("more-diff", 10);
                for e in i.entries.iter().take(limit) {
                    b = b.child(div().text_xs().child(format!("· [{}] {} {} — {}", change_label(&e.change), e.id, e.label, e.summary)));
                }
                b = b.children(self.more_toggle("more-diff", i.entries.len(), 10, cx));
            }
        }
        // 번호 · 이름 · AS-IS 출처 표
        let tabs = h_flex().gap_1().flex_wrap().pt_1().children(DraftTab::ALL.iter().enumerate().map(|(ix, tab)| {
            let tab = *tab;
            Button::new(("draft-tab", ix)).xsmall().label(tab.label()).selected(self.draft_tab == tab).on_click(cx.listener(move |this, _, _, cx| {
                this.draft_tab = tab;
                this.expanded.remove("more-draft-rows");
                cx.notify();
            }))
        }));
        b = b.child(tabs);
        let rows = draft_rows(&model, &draft.files, self.draft_tab);
        if rows.is_empty() {
            b = b.child(note("이 묶음에는 항목이 없습니다.", cx));
        }
        let limit = self.limit("more-draft-rows", 15);
        for row in rows.iter().take(limit) {
            let source = match self.draft_tab {
                DraftTab::Files => String::new(),
                DraftTab::Rules => row.source.clone(),
                _ if row.source.is_empty() => "AS-IS 출처 없음".into(),
                _ => format!("AS-IS: {}", row.source),
            };
            b = b.child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().w(px(120.)).flex_none().text_xs().font_semibold().child(row.id.clone()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .children((!row.name.is_empty()).then(|| div().text_xs().child(row.name.clone())))
                            .children((!row.detail.is_empty()).then(|| div().text_xs().text_color(if row.warn { danger } else { muted }).child(row.detail.clone())))
                            .children((!source.is_empty()).then(|| div().text_xs().text_color(muted).child(source))),
                    ),
            );
        }
        b.children(self.more_toggle("more-draft-rows", rows.len(), 15, cx))
    }

    fn export_panel(&self, kind: ExportKind, cx: &mut Context<Self>) -> Option<Div> {
        let p = self.pending_export.as_ref().filter(|p| p.kind == kind)?;
        let workspace = p.folder.join("design").is_dir();
        let keep = if kind == ExportKind::Draft {
            "이 폴더는 설계 작업 공간(design/이 있음)입니다. 덮어쓰면 지금 design/ 전체를 .feedev/checkpoint/draft-<시각>/에 먼저 남깁니다. 초안에 없는 design/ 파일은 지우지 않고 그대로 둡니다."
        } else {
            "이 폴더는 설계 작업 공간(design/이 있음)입니다. 덮어쓰면 덮일 파일의 지금 내용을 .feedev/checkpoint/export-<시각>/에 먼저 남깁니다."
        };
        Some(
            v_flex()
                .gap_2()
                .p_3()
                .rounded(px(4.))
                .border_1()
                .border_color(cx.theme().warning)
                .child(div().text_sm().child(write_question(&p.folder, &p.plan)))
                .children(workspace.then(|| note(keep, cx)))
                .child(
                    ui::row()
                        .flex_wrap()
                        .child(Button::new("export-replace").small().danger().label("덮어쓰기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(Some(WriteMode::Overwrite), cx))))
                        .child(Button::new("export-side").small().label("옆에 .new로 쓰기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(Some(WriteMode::SideBySide), cx))))
                        .child(Button::new("export-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(None, cx)))),
                ),
        )
    }
}

impl Render for AnalysisView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let stage = self.stage();
        // 화면 제목은 왼쪽 메뉴, 개요의 1단계 카드와 같은 이름이다
        let mut page = ui::page("analysis", menu_label("analysis"), cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().child(msg.clone()));
        }

        // 카드 1: 기존 코드 · 자료 분석
        let mut c1 = card("1. 기존 코드 · 자료 분석", cx);
        let empty = self.as_is_folder.is_none() && self.files.is_empty() && self.asis_repos.is_empty();
        let pick = Button::new("pick-asis-folder").small().icon(IconName::FolderOpen)
            .label(if self.as_is_folder.is_some() { "폴더 변경" } else { "기존 코드 폴더 선택" })
            .tooltip("기존 코드(AS-IS)는 읽기만 합니다")
            .on_click(cx.listener(|this, _, window, cx| this.pick_as_is_folder(window, cx)));
        let mut inputs = ui::row().flex_wrap();
        if let Some(path) = &self.as_is_folder {
            inputs = inputs.child(div().text_sm().child(format!("AS-IS · {}", path.display())));
        }
        inputs = inputs.child(if empty && self.loaded && stage == Stage::Analyze && self.running.is_none() { pick.primary() } else { pick });
        if self.as_is_folder.is_some() {
            inputs = inputs.child(Button::new("clear-asis-folder").small().ghost().icon(IconName::Close)
                .accessibility_label("기존 코드 폴더 연결 해제").tooltip("기존 코드 폴더 연결 해제")
                .on_click(cx.listener(|this, _, _, cx| this.clear_as_is_folder(cx))));
        }
        // 서버에서 선택이 비어 있는 그룹은 전체를 분석한다. 접은 상태에서도 각 그룹의 실제 범위를 보인다.
        let scope = |name: &str, selected: usize, total: usize| {
            if selected == 0 { format!("{name} 전체 {total}개") } else { format!("{name} {selected}/{total}개") }
        };
        if !self.files.is_empty() {
            inputs = inputs.child(self.disclosure("an-files", scope("자료실", self.selected_files.len(), self.files.len()), cx));
        }
        if !self.asis_repos.is_empty() {
            inputs = inputs.child(self.disclosure("an-repos", scope("AS-IS 저장소", self.selected_repos.len(), self.asis_repos.len()), cx));
        }
        c1 = c1.child(inputs);
        if !self.files.is_empty() && self.expanded.contains("an-files") {
            let mut list = v_flex().gap_2().child(note("선택한 문서만 분석합니다. 선택을 모두 해제하면 전체 문서를 분석합니다.", cx));
            for (ix, f) in self.files.iter().enumerate() {
                let id = f.id.clone();
                list = list.child(Checkbox::new(("an-file", ix)).small().label(format!("[{}] {}", f.category, f.name)).checked(self.selected_files.contains(&id)).on_change(cx.listener(move |this, checked: &bool, _, cx| {
                    if *checked { this.selected_files.insert(id.clone()); } else { this.selected_files.remove(&id); }
                    cx.notify();
                })));
            }
            c1 = c1.child(div().id("an-file-list").max_h(px(216.)).overflow_y_scroll().child(list));
        }
        if !self.asis_repos.is_empty() && self.expanded.contains("an-repos") {
            let mut list = v_flex().gap_2().child(note("선택한 저장소만 분석합니다. 선택을 모두 해제하면 전체 저장소를 분석합니다.", cx));
            for (ix, r) in self.asis_repos.iter().enumerate() {
                let id = r.id.clone();
                list = list.child(Checkbox::new(("an-repo", ix)).small().label(format!("{} ({})", r.path, r.branch)).checked(self.selected_repos.contains(&id)).on_change(cx.listener(move |this, checked: &bool, _, cx| {
                    if *checked { this.selected_repos.insert(id.clone()); } else { this.selected_repos.remove(&id); }
                    cx.notify();
                })));
            }
            c1 = c1.child(div().id("an-repo-list").max_h(px(216.)).overflow_y_scroll().child(list));
        }
        if self.can_work && self.loaded {
            let mut actions = ui::row().flex_wrap();
            if let Some(reason) = self.analysis_block() {
                actions = actions.child(note(reason, cx));
            } else {
                let btn = Button::new("run-analysis").small().icon(IconName::Search).label("분석 실행")
                    .disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_analysis(cx)));
                actions = actions.child(if stage == Stage::Analyze { btn.primary() } else { btn }).child(note("원본 코드는 변경하지 않습니다.", cx));
            }
            c1 = c1.child(actions);
        }
        if self.reports.len() > 1 {
            c1 = c1.child(ui::row().child(self.disclosure("report-history", format!("분석 이력 {}건", self.reports.len()), cx)));
        }
        if self.reports.len() > 1 && self.expanded.contains("report-history") {
            let mut rep_row = v_flex().gap_1().items_start();
            for (ix, r) in self.reports.iter().enumerate() {
                let who = if r.user_name.is_empty() { String::new() } else { format!(" · {}", r.user_name) };
                // 어느 커밋을 분석했는지(서버가 돌려준 원천, 없으면 이 컴퓨터가 기억해 둔 값)
                let what = report_source(r, &self.sources).map(|s| format!(" · {}{}", source_label(s), if s.dirty { " · 변경 있음" } else { "" })).unwrap_or_default();
                let label = format!("#{} {}{who}{what}", ix + 1, local_time(&r.created_at));
                // 분석·초안을 기다리는 동안에는 다른 기록으로 바꾸지 않는다(결과가 다른 기록에 붙지 않게)
                rep_row = rep_row.child(Button::new(("an-rep", ix)).xsmall().label(label).selected(self.active_report == ix).disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| {
                    if this.active_report != ix {
                        this.active_report = ix;
                        // 다른 분석의 초안 미리보기는 지운다
                        this.draft = None;
                        this.draft_written = false;
                        this.draft_report = None;
                        this.draft_diff = None;
                        this.confirm_force = None;
                        this.expanded.clear();
                    }
                    cx.notify();
                })));
            }
            c1 = c1.child(div().id("an-report-list").max_h(px(216.)).overflow_y_scroll().child(rep_row));
        }
        if let Some(rep) = self.reports.get(self.active_report) {
            c1 = c1.child(self.report_el(rep, cx));
        } else if !self.loaded {
            c1 = c1.child(note("분석 기록을 불러오는 중…", cx));
        }
        page = page.child(c1);

        // 카드 2: 새 설계 초안 · 첫 버전
        let is_folder = self.is_folder();
        let has_design = self.has_design();
        let no_versions = self.no_versions();
        let mut c2 = card("2. 설계 초안 · 첫 버전", cx).child(self.draft_target_el(cx));
        if self.can_work {
            let preview_block = self.preview_block_reason();
            let write_block = self.write_block_reason();
            let can_version = is_folder && has_design && no_versions && !self.sample_design();
            let mut row = ui::row().flex_wrap();
            if preview_block.is_none() {
                let preview = Button::new("draft-preview").small().icon(IconName::Eye).label("초안 미리보기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.preview_draft(false, cx)));
                row = row.child(if stage == Stage::Preview { preview.primary() } else { preview });
                if is_folder {
                    let write = Button::new("draft-apply-folder").small().label("폴더에 초안 저장").disabled(self.busy || write_block.is_some() || self.confirm_force.is_some()).on_click(cx.listener(|this, _, _, cx| this.write_draft(cx)));
                    row = row.child(if stage == Stage::Write { write.primary() } else { write });
                }
            }
            // 예시 한 벌(분석 초안이 아님)로는 '첫 설계 초안'을 만들지 않는다. 먼저 분석 초안을 쓴다
            if can_version {
                let version = Button::new("draft-snapshot-v01").small().label("첫 버전(v0.1) 만들기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.create_initial_version(cx)));
                row = row.child(if stage == Stage::Version { version.primary() } else { version });
            }
            if is_folder && has_design && preview_block.is_none() {
                row = row.child(Switch::new("draft-force").label("다음 한 번 기존 design/ 덮어쓰기 허용").checked(self.force_overwrite).on_change(cx.listener(|this, v: &bool, _, cx| {
                    this.force_overwrite = *v;
                    if !*v {
                        this.confirm_force = None;
                    }
                    cx.notify();
                })));
            }
            if preview_block.is_none() || can_version {
                c2 = c2.child(row);
            }
            // 폴더 오류는 저장 위치에 이미 보인다.
            if let Some(reason) = preview_block {
                if !self.reports.is_empty() || (!has_design && no_versions && self.loaded && self.running.is_none()) {
                    c2 = c2.child(note(reason, cx));
                }
            } else if is_folder && let Some((reason, false)) = write_block {
                c2 = c2.child(note(reason, cx));
            }
        }
        if let Some(diff) = &self.confirm_force {
            c2 = c2.child(self.force_confirm_el(diff, cx));
        }
        if has_design || self.status.as_ref().is_some_and(|s| !s.versions.is_empty()) {
            let review = Button::new("draft-open-review").small().icon(IconName::ArrowRight).label(menu_label("review")).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("review"))));
            let work = Button::new("draft-open-work").small().label(menu_label("work")).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("work"))));
            c2 = c2.child(ui::row().flex_wrap().child(if stage == Stage::Review { review.primary() } else { review }).child(if stage == Stage::Work { work.primary() } else { work.ghost() }));
        }
        if let Some(draft) = &self.draft {
            let prompt = draft.ai_prompt.clone();
            let export = Button::new("draft-export").small().label("초안 내보내기").on_click(cx.listener(|this, _, window, cx| this.export_draft_to_folder(window, cx)));
            c2 = c2.child(self.draft_preview_el(draft, cx)).child(
                ui::row()
                    .flex_wrap()
                    .child(if stage == Stage::Write && !is_folder { export.primary() } else { export })
                    .child(Button::new("draft-copy-ai").small().ghost().label("AI 지시문 복사").on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(prompt.clone()));
                        this.notice = Some(format!("AI 지시문을 복사했습니다. [{}]의 직접 지시에 붙여 넣으세요.", menu_label("work")));
                        cx.notify();
                    }))),
            );
            // AI에게 맡길 에이전트가 없으면 설계 작업에 가기 전에 알린다
            if self.no_agents == Some(true) {
                c2 = c2.child(
                    ui::row()
                        .flex_wrap()
                        .child(div().text_sm().text_color(danger).child(format!("[{}]에서 실행하려면 [{}]에서 에이전트 설치를 확인해 주세요.", menu_label("work"), crate::app::LOCAL_AGENTS_LABEL)))
                        .child(Button::new("draft-open-agents").xsmall().label(format!("{} 열기", crate::app::LOCAL_AGENTS_LABEL)).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("local-agents"))))),
                );
            }
        }
        c2 = c2.children(self.export_panel(ExportKind::Draft, cx));
        if let Some((folder, current)) = &self.offer_workspace {
            c2 = c2.child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .child(div().text_sm().child(format!("이 폴더({})를 이 프로젝트의 로컬 설계 작업 공간으로 쓸까요? 지금 작업 공간: {current}. 바꾸면 [{}]가 이 폴더에서 일합니다.", folder.display(), menu_label("work"))))
                    .child(
                        ui::row()
                            .child(Button::new("workspace-accept").small().primary().label("작업 공간으로 쓰기").on_click(cx.listener(|this, _, _, cx| this.accept_workspace(cx))))
                            .child(Button::new("workspace-keep").small().ghost().label("그대로 두기").on_click(cx.listener(|this, _, _, cx| {
                                this.offer_workspace = None;
                                this.notice = Some("작업 공간은 그대로 두었습니다.".into());
                                cx.notify();
                            }))),
                    ),
            );
        }
        page = page.child(c2);

        // 카드 3: 구현 계약
        let mut c3 = card("3. 구현 계약", cx);
        if self.status.is_some() && !has_design && no_versions && self.spec.is_none() && self.pending_export.is_none() {
            return page.child(c3.child(note("설계 초안을 저장하면 OpenAPI, DDL, 인수 시나리오와 권한표를 만들 수 있습니다.", cx)));
        }
        let mut ver_row = ui::row().flex_wrap().child(div().text_sm().text_color(muted).child("대상 버전"));
        let mut versions = vec!["work".to_string()];
        if let Some(st) = &self.status {
            versions.extend(st.versions.iter().rev().map(|v| v.id.clone()));
        }
        let label = |v: &str| if v == "work" { "작업본".to_string() } else { v.to_string() };
        if !self.loaded {
            ver_row = ver_row.child(note("불러오는 중…", cx));
        } else if versions.len() == 1 {
            ver_row = ver_row.child(div().text_sm().child(label(&self.spec_version)));
        } else {
            let view = cx.weak_entity();
            let selected = self.spec_version.clone();
            let locked = self.busy || self.pending_export.as_ref().is_some_and(|p| p.kind == ExportKind::Spec);
            ver_row = ver_row.child(Button::new("spec-ver").small().icon(IconName::ChevronsUpDown).label(label(&selected)).disabled(locked)
                .dropdown_menu(move |mut menu, _, _| {
                    for v in &versions {
                        let view = view.clone();
                        let version = v.clone();
                        menu = menu.item(PopupMenuItem::new(label(v)).checked(*v == selected).on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if !this.busy && this.spec_version != version {
                                    this.spec_version = version.clone();
                                    // 다른 버전의 미리보기와 내보내기를 남기지 않는다.
                                    this.spec = None;
                                    cx.notify();
                                }
                            });
                        }));
                    }
                    menu.scrollable(true)
                }));
        }
        c3 = c3.child(ver_row
            .child(Button::new("load-spec").small().label("구현 계약 생성").disabled(!self.loaded || self.busy).on_click(cx.listener(|this, _, _, cx| this.load_spec(cx))))
            .children(self.spec.is_some().then(|| Button::new("export-spec").small().icon(IconName::FolderOpen).label("폴더에 내보내기").on_click(cx.listener(|this, _, window, cx| this.export_spec(window, cx))))));
        c3 = c3.children(self.export_panel(ExportKind::Spec, cx));
        if let Some(spec) = &self.spec {
            let cov = &spec.coverage;
            c3 = c3.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(chip(format!("API 계약 {}/{}", cov.interfaces_with_contract, cov.interfaces_total), cx))
                    .child(chip(format!("엔티티 {}건", cov.entities_total), cx))
                    .child(chip(format!("인수 시나리오 {}건 (RQ {}/{})", cov.scenarios_total, cov.requirements_with_scenarios, cov.requirements_total), cx))
                    .child(chip(format!("설정값 {}건", cov.settings_total), cx)),
            );
            let tabs = ["OpenAPI YAML", "PostgreSQL DDL", "Gherkin", "권한 매트릭스"];
            let tab_row = h_flex().gap_1().children(tabs.iter().enumerate().map(|(ix, label)| {
                Button::new(("spec-tab", ix)).xsmall().label(*label).selected(self.spec_tab == ix).on_click(cx.listener(move |this, _, _, cx| {
                    this.spec_tab = ix;
                    cx.notify();
                }))
            }));
            let preview_text = match self.spec_tab {
                0 => spec.openapi_yaml.clone(),
                1 => spec.ddl_sql.clone(),
                2 => spec.features.iter().map(|f| format!("### {}\n{}", f.path, f.content)).collect::<Vec<_>>().join("\n"),
                _ => feedev_core::design::spec::render_permission_markdown(&spec.permissions),
            };
            let total_lines = preview_text.lines().count();
            let mut lines: Vec<String> = preview_text.lines().take(160).map(str::to_string).collect();
            if total_lines > 160 {
                lines.push(format!("… (+{}줄 더 있음 · [폴더에 내보내기]로 전체 확인)", total_lines - 160));
            }
            let copy_text = preview_text.clone();
            c3 = c3
                .child(h_flex().gap_2().items_center().justify_between().child(tab_row).child(Button::new("spec-copy").xsmall().ghost().label("전체 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    this.notice = Some("선택한 구현 계약 전문을 클립보드에 복사했습니다.".into());
                    cx.notify();
                }))))
                .child(div().id("spec-preview").max_h(px(340.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(lines.into_iter().map(|l| div().text_xs().child(if l.is_empty() { " ".into() } else { l }))));
        }
        page.child(c3)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        process::Command,
    };

    use std::collections::BTreeMap;

    use feedev_core::{
        AnalysisReportRecord, AnalysisSource,
        design::{
            analyze::{
                AccessRule, AsIsReport, CodeFinding, DiscoveredEndpoint, DiscoveredEntity, DiscoveredScreen, DocExtractResult, DraftFile, IdCarry, OpsDependency, RebuildRisk, ScheduledJob, SkippedGroup, StackItem,
                SynthesizedDraft,
            },
            check::CheckPolicy,
            spec::SpecFile,
        },
    };
    use serde_json::{Value, json};

    use crate::code_runner::{self, WriteMode};

    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{
        DraftTab, FIRST_VERSION_NOTE, MAX_SEND_BYTES, access_rule_chips, access_rule_label, analysis_block_reason, analysis_json, analysis_markdown, carry_text, checkpoint_before_overwrite, compare_draft_files, decision_questions,
        draft_model, draft_rows, draft_written_message, empty_report_reason, empty_signal_word, env_in_ops, explain_send_error, finding_label, folders_overlap, job_label, leftover_design_files, load_sources_from, location_label, missed_count,
        git_carry_note, missing_api, openable, ops_label, other_debt_notes, partial_line, read_source, remember_source_in, report_source, retired_chip_label, screen_label, severity_counts, skipped_label, sorted_risks,
        source_label, split_location, stack_label, still_selected, test_cases_known, test_chip_label, tests_missing, time_in, too_big_message, version_created_message, write_files, write_question,
    };
    use super::{AnalysisRunMark, GitHead, read_git_head, running_analysis, running_analysis_text};

    /// server-sec-1(데스크톱 몫): 고객이 준 기존 코드 저장소의 .git/config 에 적힌 명령(core.fsmonitor · 필터)이 원천을 읽을 때 이 컴퓨터 계정으로 돌지 않는다
    #[test]
    fn reading_the_source_runs_no_commands_from_the_legacy_repository() {
        let Some(git) = crate::settings_pages::usable_git(&crate::agents::search_dirs()) else { return };
        let dir = temp_dir("evil-repo");
        let marks = temp_dir("evil-marks");
        let run = |args: &[&str]| Command::new(&git).args(args).current_dir(&dir).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        run(&["add", "."]);
        run(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
        // 그 저장소 설정에 명령을 적는다: fsmonitor 스크립트와 clean 필터(.git/info/attributes 로 모든 파일에 건다)
        let (fsmonitor_mark, filter_mark) = (marks.join("fsmonitor-ran"), marks.join("filter-ran"));
        let script = marks.join("fsmonitor.sh");
        std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", fsmonitor_mark.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        run(&["config", "core.fsmonitor", &script.to_string_lossy()]);
        run(&["config", "filter.evil.clean", &format!("sh -c 'touch {}; cat'", filter_mark.display())]);
        std::fs::write(dir.join(".git/info/attributes"), "* filter=evil\n").unwrap();
        // 압축을 푼 직후처럼 파일 시각만 바뀌었다: 그대로 git status 를 돌리면 내용을 다시 읽으며 필터가 돈다
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap().set_modified(later).unwrap();
        let src = read_source(&dir, Some(&git));
        assert!(!fsmonitor_mark.exists(), "core.fsmonitor 스크립트가 돌았다");
        assert!(!filter_mark.exists(), "필터 명령이 돌았다");
        assert_eq!(src.branch.as_deref(), Some("main"));
        let full = String::from_utf8_lossy(&run(&["rev-parse", "HEAD"]).stdout).trim().to_string();
        assert_eq!(src.commit.as_deref(), Some(&full[..7]));
        assert!(!src.dirty, "내용은 그대로다: {src:?}");
        // 내용을 바꾸면 커밋하지 않은 변경으로 본다(그래도 명령은 돌지 않는다)
        std::fs::write(dir.join("a.txt"), "2").unwrap();
        assert!(read_source(&dir, Some(&git)).dirty);
        assert!(!fsmonitor_mark.exists() && !filter_mark.exists());
        // 분석은 읽기만 한다: 원천을 읽어도 그 저장소의 .git/index 를 고쳐 쓰지 않는다
        let index = std::fs::metadata(dir.join(".git/index")).unwrap().modified().unwrap();
        let _ = read_source(&dir, Some(&git));
        assert_eq!(std::fs::metadata(dir.join(".git/index")).unwrap().modified().unwrap(), index);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&marks);
    }

    /// 커밋 · 가지는 git 을 돌리지 않고 .git 의 파일에서 읽는다: 따로 둔 ref, packed-refs, 떨어진 HEAD, 작업 트리의 .git 파일. 저장소 밖을 가리키는 HEAD는 읽지 않는다
    #[test]
    fn the_head_is_read_from_the_git_files() {
        let dir = temp_dir("git-files");
        let id = "0123456789abcdef0123456789abcdef01234567";
        let other = "89abcdef0123456789abcdef0123456789abcdef";
        std::fs::create_dir_all(dir.join(".git/refs/heads/feature")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(read_git_head(&dir), None, "아직 커밋이 없다");
        std::fs::write(dir.join(".git/packed-refs"), format!("# pack-refs with: peeled fully-peeled sorted\n{other} refs/heads/feature/x\n{id} refs/heads/main\n^{other}\n")).unwrap();
        assert_eq!(read_git_head(&dir), Some(GitHead { commit: id.into(), branch: Some("main".into()) }));
        std::fs::write(dir.join(".git/refs/heads/main"), format!("{other}\n")).unwrap();
        assert_eq!(read_git_head(&dir).unwrap().commit, other, "따로 둔 ref가 packed-refs보다 먼저다");
        // 하위 폴더를 골라도 위의 저장소를 찾는다
        std::fs::create_dir_all(dir.join("src/main")).unwrap();
        assert_eq!(read_git_head(&dir.join("src/main")).unwrap().branch.as_deref(), Some("main"));
        // 떨어진 HEAD
        std::fs::write(dir.join(".git/HEAD"), format!("{id}\n")).unwrap();
        assert_eq!(read_git_head(&dir), Some(GitHead { commit: id.into(), branch: None }));
        assert_eq!(super::read_source(&dir, None).branch.as_deref(), Some("HEAD"));
        // 저장소 밖의 파일을 가리키는 HEAD는 읽지 않는다
        std::fs::write(dir.join("secret"), format!("{id}\n")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/../../secret\n").unwrap();
        assert_eq!(read_git_head(&dir), None);
        // 작업 트리(.git 이 'gitdir:' 파일)도 따라간다. refs 는 공용 폴더(commondir)에 있다
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let wt = temp_dir("git-files-worktree");
        std::fs::create_dir_all(dir.join(".git/worktrees/wt")).unwrap();
        std::fs::write(dir.join(".git/worktrees/wt/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        std::fs::write(dir.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", dir.join(".git/worktrees/wt").display())).unwrap();
        assert_eq!(read_git_head(&wt), Some(GitHead { commit: other.into(), branch: Some("feature/x".into()) }));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wt);
    }

    /// server-sec-1: .git 안의 ref 가 이름 있는 파이프(압축본에 들어 있을 수 있다)여도 읽다가 멈추지 않는다(분석이 끝나지 않아 [분석 실행]이 계속 꺼져 있지 않게)
    #[test]
    fn a_pipe_in_the_git_folder_does_not_hang_the_source_reading() {
        let dir = temp_dir("git-fifo");
        std::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let made = Command::new("mkfifo").arg(dir.join(".git/refs/heads/main")).status().is_ok_and(|s| s.success());
        if made {
            let (send, recv) = std::sync::mpsc::channel();
            let at = dir.clone();
            std::thread::spawn(move || {
                let _ = send.send(read_git_head(&at));
            });
            assert_eq!(recv.recv_timeout(std::time::Duration::from_secs(5)).expect("파이프를 읽다가 멈췄다"), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// server-sec-1: 비울 필터 키를 다 알아내지 못하면(목록이 한도를 넘음) git status 를 돌리지 않는다. UTF-8 이 아닌 이름의 필터도 그 바이트 그대로 비운다
    #[test]
    fn the_dirty_check_never_runs_a_filter_it_could_not_blank() {
        use std::io::Write as _;
        let Some(git) = crate::settings_pages::usable_git(&crate::agents::search_dirs()) else { return };
        let marks = temp_dir("evil-marks-2");
        // 커밋한 저장소의 설정 끝에 `config` 를 덧붙이고 모든 파일에 `attributes` 를 건 뒤, 압축을 푼 직후처럼 파일 시각만 바꾼다(그대로 git status 를 돌리면 필터가 돈다)
        let repo = |name: &str, config: &[u8], attributes: &[u8]| -> PathBuf {
            let dir = temp_dir(name);
            let run = |args: &[&str]| Command::new(&git).args(args).current_dir(&dir).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
            run(&["init", "-q", "-b", "main"]);
            std::fs::write(dir.join("a.txt"), "1").unwrap();
            run(&["add", "."]);
            run(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
            std::fs::OpenOptions::new().append(true).open(dir.join(".git/config")).unwrap().write_all(config).unwrap();
            std::fs::write(dir.join(".git/info/attributes"), attributes).unwrap();
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
            std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap().set_modified(later).unwrap();
            dir
        };
        // 이 필터가 돌면 표시 파일이 생긴다
        let evil = |driver: &[u8], mark: &Path| -> Vec<u8> { [b"[filter \"".as_slice(), driver, format!("\"]\n\tclean = \"sh -c \\\"touch {}; cat\\\"\"\n", mark.display()).as_bytes()].concat() };

        // UTF-8 이 아닌 이름(0xff)의 필터: 이름을 글자로 바꾸면 다른 키가 되어 비우지 못한다. 바이트 그대로 비우고 git status 는 돈다
        let mark = marks.join("odd-name-ran");
        let dir = repo("odd-filter", &evil(b"\xff", &mark), b"* filter=\xff\n");
        assert!(!read_source(&dir, Some(&git)).dirty, "내용은 그대로다");
        std::fs::write(dir.join("a.txt"), "2").unwrap();
        assert!(read_source(&dir, Some(&git)).dirty, "필터를 비운 채 git status 를 돌렸다");
        assert!(!mark.exists(), "UTF-8 이 아닌 이름의 필터가 돌았다");
        let _ = std::fs::remove_dir_all(&dir);

        // 필터 키가 한도보다 많으면 다 비울 수 없으므로 git status 를 돌리지 않는다(맨 뒤의 필터가 돌지 않게). 변경 없음으로 본다
        let mark = marks.join("last-filter-ran");
        let mut config: Vec<u8> = (0..3000).flat_map(|ix| format!("[filter \"noise-{ix:04}-{}\"]\n\tclean = cat\n", "x".repeat(96)).into_bytes()).collect();
        config.extend(evil(b"evil", &mark));
        let dir = repo("many-filters", &config, b"* filter=evil\n");
        std::fs::write(dir.join("a.txt"), "2").unwrap();
        let src = read_source(&dir, Some(&git));
        assert!(!mark.exists(), "다 비우지 못한 채 git status 를 돌려 필터가 돌았다");
        assert!(!src.dirty && src.branch.as_deref() == Some("main"), "커밋 · 가지는 그대로 읽고, 변경은 보지 않는다: {src:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&marks);
    }

    /// F-4 · desktop-shell-6 · journey-4: 마법사의 첫 분석이 도는 동안 [분석 · 설계]는 그것을 알고 [분석 실행]을 끈다. 끝나면 표에서 빠진다
    #[test]
    fn a_running_first_analysis_is_known_to_the_analysis_screen() {
        let server = format!("http://127.0.0.1:1/test-{}", std::process::id());
        assert_eq!(running_analysis(&server, "order-admin"), None);
        let mark = AnalysisRunMark::start(&server, "order-admin", "legacy-order", true).expect("처음 시작");
        let running = running_analysis(&server, "order-admin").expect("도는 중");
        assert!(running.first && running.what == "legacy-order");
        // 같은 프로젝트를 동시에 또 분석하지 않는다(다른 프로젝트 · 다른 서버는 따로 센다)
        assert!(AnalysisRunMark::start(&server, "order-admin", "legacy-order", false).is_none());
        let other = AnalysisRunMark::start(&server, "billing", "billing-legacy", false).expect("다른 프로젝트");
        assert!(running_analysis(&format!("{server}/other"), "order-admin").is_none());
        drop(mark);
        assert_eq!(running_analysis(&server, "order-admin"), None, "끝나면(실패해도) 표에서 빠진다");
        assert!(running_analysis(&server, "billing").is_some());
        drop(other);
        let first = running_analysis_text("legacy-order", true, 3);
        // 단추 이름을 지어내지 않는다(그동안 단추는 '분석이 도는 중'으로 꺼져 있다)
        assert!(first.starts_with("첫 분석이 도는 중입니다 · legacy-order · 3분째") && first.contains("분석 실행 단추는 꺼 둡니다") && !first.contains("[분석 실행]"), "{first}");
        assert!(running_analysis_text("기존 코드 저장소와 자료", false, 0).starts_with("이 프로젝트의 분석이 도는 중입니다"));
    }

    /// 설계 작업 에이전트가 설계 작업 폴더에서 일하는 동안(앱이 다른 메뉴에서도 실행을 이어 간다)에는 초안 쓰기와 첫 버전 만들기를 막는다
    #[test]
    fn drafts_wait_while_a_design_agent_works_in_the_folder() {
        let dir = temp_dir("busy-design");
        std::fs::create_dir_all(dir.join("design")).unwrap();
        assert_eq!(super::agent_busy_reason(None), None, "원격 서버이거나 폴더가 없으면 보지 않는다");
        assert_eq!(super::agent_busy_reason(Some(&dir)), None);
        let claim = crate::agents::claim_folder(&dir, "Claude Code").unwrap();
        let reason = super::agent_busy_reason(Some(&dir)).expect("에이전트가 일하는 폴더");
        assert!(reason.contains("Claude Code") && reason.contains("[보기]") && reason.contains("[멈추기]"), "{reason}");
        // 그 폴더 안(design/)을 가리켜도 막는다
        assert!(super::agent_busy_reason(Some(&dir.join("design"))).is_some());
        drop(claim);
        assert_eq!(super::agent_busy_reason(Some(&dir)), None, "끝나면 다시 쓴다");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-analysis-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn risk(sev: &str, cat: &str) -> RebuildRisk {
        RebuildRisk { severity: sev.into(), category: cat.into(), location: "src/a.java".into(), detail: "d".into(), recommendation: "r".into() }
    }

    fn report(endpoints: Vec<DiscoveredEndpoint>, screens: usize) -> AnalysisReportRecord {
        AnalysisReportRecord {
            id: "rep-1".into(),
            summary: "요약".into(),
            as_is: AsIsReport {
                files_scanned: 12,
                endpoints,
                entities: vec![DiscoveredEntity { name: "Orders".into(), table: "orders".into(), file: "src/main/resources/schema.sql".into(), columns: vec!["id".into()] }],
                screens: (0..screens).map(|i| DiscoveredScreen { name: format!("s{i}"), file: format!("templates/s{i}.html"), route: String::new(), app_group: String::new(), title: String::new() }).collect(),
                rebuild_risks: vec![risk("P2", "참고"), risk("P0", "보안"), risk("P1", "복잡도")],
                ..Default::default()
            },
            extracted: DocExtractResult::default(),
            user_name: "개발자".into(),
            created_at: "2026-11-29T10:34:00+00:00".into(),
            source: None,
        }
    }

    fn ep(method: &str, path: &str, file: &str, line: usize) -> DiscoveredEndpoint {
        DiscoveredEndpoint { method: method.into(), path: path.into(), file: file.into(), line, summary: String::new(), ..Default::default() }
    }

    #[test]
    fn risks_come_most_urgent_first_with_counts() {
        let risks = vec![risk("P2", "나"), risk("P1", "다"), risk("P0", "가"), risk("P1", "가")];
        let sorted: Vec<(&str, &str)> = sorted_risks(&risks).iter().map(|r| (r.severity.as_str(), r.category.as_str())).collect();
        assert_eq!(sorted, vec![("P0", "가"), ("P1", "가"), ("P1", "다"), ("P2", "나")]);
        assert_eq!(severity_counts(&risks), [1, 2, 1]);
    }

    #[test]
    fn locations_open_only_inside_the_as_is_folder() {
        assert_eq!(split_location("src/A.java:42"), ("src/A.java".to_string(), Some(42)));
        assert_eq!(split_location("API 라우트"), ("API 라우트".to_string(), None));
        assert_eq!(location_label("src/A.java", Some(0)), "src/A.java");
        let dir = temp_dir("open");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/A.java"), "class A {}").unwrap();
        assert_eq!(openable(Some(&dir), "src/A.java"), Some(dir.join("src/A.java")));
        assert_eq!(openable(Some(&dir), "../etc/passwd"), None);
        assert_eq!(openable(Some(&dir), "/etc/hosts"), None);
        assert_eq!(openable(None, "src/A.java"), None);
        assert_eq!(openable(Some(&dir), "src/없음.java"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_or_nested_folders_overlap() {
        let dir = temp_dir("overlap");
        std::fs::create_dir_all(dir.join("legacy/design")).unwrap();
        std::fs::create_dir_all(dir.join("legacy2")).unwrap();
        assert!(folders_overlap(&dir.join("legacy"), &dir.join("legacy")));
        assert!(folders_overlap(&dir.join("legacy"), &dir.join("legacy/design")));
        assert!(folders_overlap(&dir.join("legacy/design"), &dir.join("legacy")));
        assert!(!folders_overlap(&dir.join("legacy"), &dir.join("legacy2")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn big_results_are_stopped_before_sending_and_413_is_explained() {
        let msg = too_big_message(17 * 1024 * 1024);
        assert!(msg.contains("17.0MB") && msg.contains("최대 16MB") && msg.contains("하위 폴더"));
        let from_server = explain_send_error("요청을 처리하지 못했습니다(413)".into(), 300_000);
        assert!(from_server.contains("너무 큽니다") && from_server.contains("0.3MB"));
        // 서버가 한국어로 까닭을 주면 그대로 보인다
        assert_eq!(explain_send_error("권한이 없습니다".into(), 10), "권한이 없습니다");
        assert!(MAX_SEND_BYTES < 16 * 1024 * 1024);
    }

    #[test]
    fn nothing_to_analyze_blocks_the_button_and_empty_reports_block_the_draft() {
        assert!(analysis_block_reason(false, 0, 0).unwrap().contains("기존 코드 폴더를 고르십시오"));
        assert!(analysis_block_reason(true, 0, 0).is_none());
        assert!(analysis_block_reason(false, 1, 0).is_none());
        assert!(analysis_block_reason(false, 0, 2).is_none());
        let mut empty = report(Vec::new(), 0);
        empty.as_is.entities.clear();
        assert!(empty_report_reason(&empty).is_some());
        assert!(empty_report_reason(&report(vec![ep("GET", "/api/a", "A.java", 3)], 0)).is_none());
    }

    #[test]
    fn source_is_read_from_git_and_shown_with_local_time() {
        let src = AnalysisSource { folder: "legacy-order".into(), commit: Some("a5ac5b2".into()), branch: Some("main".into()), dirty: true };
        assert_eq!(source_label(&src), "legacy-order@a5ac5b2 (main)");
        assert_eq!(source_label(&AnalysisSource { folder: "x".into(), ..Default::default() }), "x (git 저장소 아님)");
        let seoul = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
        assert_eq!(time_in("2026-11-29T10:34:00+00:00", &seoul), "2026-11-29 19:34");
        assert_eq!(time_in("엉뚱한 값", &seoul), "엉뚱한 값");

        let dir = temp_dir("git");
        let plain = read_source(&dir, None);
        assert_eq!(plain.folder, dir.file_name().unwrap().to_str().unwrap());
        assert!(plain.commit.is_none() && !plain.dirty);
        if let Some(git) = crate::settings_pages::usable_git(&crate::agents::search_dirs()) {
            let run = |args: &[&str]| Command::new(&git).args(args).current_dir(&dir).output().unwrap();
            run(&["init", "-q", "-b", "main"]);
            std::fs::write(dir.join("a.txt"), "1").unwrap();
            run(&["add", "."]);
            run(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
            let clean = read_source(&dir, Some(&git));
            assert!(clean.commit.as_ref().is_some_and(|c| c.len() >= 7), "{clean:?}");
            assert_eq!(clean.branch.as_deref(), Some("main"));
            assert!(!clean.dirty);
            std::fs::write(dir.join("a.txt"), "2").unwrap();
            assert!(read_source(&dir, Some(&git)).dirty);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembered_sources_keep_the_newest() {
        let dir = temp_dir("remember");
        let file = dir.join("analysis-sources.json");
        let a = AnalysisSource { folder: "a".into(), ..Default::default() };
        let b = AnalysisSource { folder: "b".into(), dirty: true, ..Default::default() };
        remember_source_in(&file, "1", &a);
        remember_source_in(&file, "2", &b);
        remember_source_in(&file, "1", &b);
        let all = load_sources_from(&file);
        assert_eq!(all.len(), 2);
        assert_eq!(all["1"], b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn draft_preview_lists_items_and_what_is_missing() {
        let model = json!({
            "screens": [{ "id": "UI-AN-010", "title": "주문 목록", "app": "user", "asIsSource": "templates/order-list.html" }],
            "requirements": [{ "id": "RQ-AN-01", "text": "주문을 본다", "source": "OrderController.java" }],
            "interfaces": [
                { "id": "IF-AN-01", "name": "주문 목록", "method": "GET", "path": "/api/orders", "asIs": { "method": "GET", "path": "/api/orders", "file": "OrderController.java" }, "contract": { "auth": "public" } },
                { "id": "IF-AN-02", "name": "주문 상세", "method": "GET", "path": "/api/orders/{orderId}", "contract": { "auth": "bearer" } }
            ],
            "rules": [{ "id": "RL-AN-01", "name": "주문 기준", "text": "권한 확인", "status": "기본안", "ask": "예외 기준 확인" }]
        });
        let files = vec![DraftFile { path: "design/model.json".into(), content: model.to_string() }];
        let ifs = draft_rows(&model, &files, DraftTab::Interfaces);
        assert_eq!(ifs.len(), 2);
        assert!(ifs[0].warn && ifs[0].detail.contains("공개") && ifs[0].source.contains("OrderController.java"));
        assert!(!ifs[1].warn && ifs[1].source.is_empty());
        assert_eq!(draft_rows(&model, &files, DraftTab::Screens)[0].source, "templates/order-list.html");
        assert!(draft_rows(&model, &files, DraftTab::Rules)[0].detail.contains("확인할 것: 예외 기준 확인"));
        assert_eq!(draft_rows(&model, &files, DraftTab::Files)[0].id, "design/model.json");
        let eps = vec![ep("GET", "/api/orders", "A.java", 1), ep("GET", "/api/orders/:id", "A.java", 2), ep("POST", "/api/orders", "A.java", 3)];
        assert_eq!(missing_api(&eps, &model), vec!["POST /api/orders".to_string()]);
        assert!(draft_model(&files).is_some());
    }

    #[test]
    fn draft_files_are_compared_with_the_design_folder() {
        let dir = temp_dir("compare");
        let design = dir.join("design");
        std::fs::create_dir_all(design.join("screens")).unwrap();
        std::fs::write(design.join("model.json"), "{}").unwrap();
        std::fs::write(design.join("screens/old.html"), "x").unwrap();
        std::fs::write(design.join("feedev.json"), "same").unwrap();
        let files = vec![
            DraftFile { path: "design/model.json".into(), content: "{\"a\":1}".into() },
            DraftFile { path: "design/feedev.json".into(), content: "same".into() },
            DraftFile { path: "design/screens/new.html".into(), content: "y".into() },
        ];
        let ch = compare_draft_files(&files, &design);
        assert_eq!(ch.added, vec!["screens/new.html".to_string()]);
        assert_eq!(ch.changed, vec!["model.json".to_string()]);
        assert_eq!(ch.removed, vec!["screens/old.html".to_string()]);
        assert_eq!(ch.same, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exports_ask_before_replacing_and_can_write_side_by_side() {
        let dir = temp_dir("export");
        std::fs::write(dir.join("a.txt"), "old").unwrap();
        let files = vec![SpecFile { path: "a.txt".into(), content: "new".into() }, SpecFile { path: "b/c.txt".into(), content: "c".into() }];
        let plan = code_runner::spec_write_plan(&dir, &files).unwrap();
        assert_eq!(plan.existing, vec!["a.txt".to_string()]);
        let q = write_question(&dir, &plan);
        assert!(q.contains("파일 2개를 씁니다(같은 이름 1개 있음: a.txt)"), "{q}");
        let side = write_files(&dir, &files, WriteMode::SideBySide, false, "구현 계약 파일").unwrap();
        assert!(side.contains("옆에 .new 로 쓴 파일 1개") && side.contains("새로 쓴 파일 1개"), "{side}");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt.new")).unwrap(), "new");
        let replaced = write_files(&dir, &files, WriteMode::Overwrite, false, "구현 계약 파일").unwrap();
        assert!(replaced.contains("덮어쓴 파일 2개"), "{replaced}");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new");
        // 설계 작업 공간이 아니면 체크포인트를 남기지 않는다
        assert!(!replaced.contains("덮어쓰기 전 내용은") && !dir.join(".feedev").exists(), "{replaced}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwriting_in_a_design_folder_keeps_a_checkpoint_like_the_server() {
        let dir = temp_dir("checkpoint");
        std::fs::create_dir_all(dir.join("design/screens")).unwrap();
        std::fs::write(dir.join("design/model.json"), "{\"old\":true}").unwrap();
        std::fs::write(dir.join("design/screens/a.html"), "old screen").unwrap();
        std::fs::write(dir.join("design/.DS_Store"), "finder").unwrap();
        // 초안: design/ 전체를 서버와 같은 자리(draft-<시각>/design)에 남긴다
        let draft = vec![SpecFile { path: "design/model.json".into(), content: "{\"new\":true}".into() }];
        let msg = write_files(&dir, &draft, WriteMode::Overwrite, true, "초안 파일").unwrap();
        assert!(msg.contains("덮어쓰기 전 내용은 .feedev/checkpoint/draft-"), "{msg}");
        // 초안에 없는 design/ 파일은 지우지 않고, 남아 있다고 알린다(숨은 파일은 세지 않는다)
        assert!(msg.contains("design/에는 이 초안에 없는 파일 1개가 그대로 남아 있습니다(design/screens/a.html)"), "{msg}");
        assert!(dir.join("design/screens/a.html").is_file());
        assert_eq!(leftover_design_files(&dir, &[SpecFile { path: "design/model.json".into(), content: String::new() }, SpecFile { path: "design/screens/a.html".into(), content: String::new() }]), Vec::<String>::new());
        let base = dir.join(".feedev/checkpoint");
        let slot = std::fs::read_dir(&base).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir()).unwrap();
        assert_eq!(std::fs::read_to_string(slot.join("design/model.json")).unwrap(), "{\"old\":true}");
        assert_eq!(std::fs::read_to_string(slot.join("design/screens/a.html")).unwrap(), "old screen");
        assert!(slot.join("checkpoint.json").is_file() && base.join(".gitignore").is_file());
        assert_eq!(std::fs::read_to_string(dir.join("design/model.json")).unwrap(), "{\"new\":true}");
        // 다른 내보내기: 덮일 파일만 남긴다. 옆에 .new로 쓰거나 덮일 파일이 없으면 남기지 않는다
        std::fs::create_dir_all(dir.join("infra")).unwrap();
        std::fs::write(dir.join("infra/main.tf"), "old tf").unwrap();
        let infra = vec![SpecFile { path: "infra/main.tf".into(), content: "new tf".into() }];
        assert_eq!(checkpoint_before_overwrite(&dir, &[], false).unwrap(), None);
        let kept = checkpoint_before_overwrite(&dir, &["infra/main.tf".into()], false).unwrap().unwrap();
        assert!(kept.starts_with(".feedev/checkpoint/export-"), "{kept}");
        assert_eq!(std::fs::read_to_string(dir.join(&kept).join("infra/main.tf")).unwrap(), "old tf");
        let side = write_files(&dir, &infra, WriteMode::SideBySide, false, "인프라 파일").unwrap();
        assert!(!side.contains("덮어쓰기 전 내용은"), "{side}");
        // 같은 종류는 최근 5개만 남긴다
        for _ in 0..7 {
            checkpoint_before_overwrite(&dir, &["infra/main.tf".into()], false).unwrap();
        }
        let exports = std::fs::read_dir(&base).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("export-")).count();
        assert_eq!(exports, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 앞서 남긴 체크포인트의 이름이 지금보다 늦어도(시간대를 서쪽으로 옮김·서머타임 끝·시계 역보정) 방금 남긴 백업과
    /// 서버가 방금 옮긴 최신 슬롯은 남는다. 오래된 것은 이름이 아니라 만든 때(checkpoint.json 의 at)로 고른다(서버와 같은 규칙)
    #[test]
    fn the_backup_just_made_and_the_servers_latest_slot_survive_pruning() {
        let dir = temp_dir("checkpoint-order");
        std::fs::create_dir_all(dir.join("design")).unwrap();
        std::fs::write(dir.join("design/model.json"), "{\"before\":true}").unwrap();
        let base = dir.join(".feedev/checkpoint");
        let slot = |name: &str, at: &str| {
            std::fs::create_dir_all(base.join(name).join("design")).unwrap();
            std::fs::write(base.join(name).join("checkpoint.json"), json!({ "reason": "앞서 남긴 것", "at": at }).to_string()).unwrap();
        };
        // 동쪽 시간대에서 남긴 다섯: 이름은 지금보다 늦지만 만든 때는 이르다
        for i in 0..5 {
            slot(&format!("draft-29991231-23590{i}"), &format!("2001-01-01T00:00:0{i}Z"));
        }
        // 서버가 방금 옮긴 슬롯(서쪽으로 옮긴 뒤라 이름이 가장 이르다)
        slot("draft-20000101-000000", &chrono::Utc::now().to_rfc3339());
        let draft = vec![SpecFile { path: "design/model.json".into(), content: "{\"after\":true}".into() }];
        let msg = write_files(&dir, &draft, WriteMode::Overwrite, true, "초안 파일").unwrap();
        let kept = msg.split("덮어쓰기 전 내용은 ").nth(1).and_then(|t| t.split("에 남겼습니다").next()).unwrap_or_default().to_string();
        assert!(kept.starts_with(".feedev/checkpoint/draft-"), "{msg}");
        assert_eq!(std::fs::read_to_string(dir.join(&kept).join("design/model.json")).ok().as_deref(), Some("{\"before\":true}"), "방금 남긴 백업이 남아 있음: {msg}");
        assert_eq!(std::fs::read_to_string(dir.join("design/model.json")).unwrap(), "{\"after\":true}");
        let mut drafts: Vec<String> = std::fs::read_dir(&base).unwrap().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.starts_with("draft-")).collect();
        drafts.sort();
        assert!(base.join("draft-20000101-000000").is_dir(), "서버가 방금 옮긴 슬롯이 남아 있음: {drafts:?}");
        // 방금 남긴 것 + 만든 때가 늦은 넷(서버 슬롯, 2001-01-01 의 02·03·04초). 이른 둘만 지움
        assert_eq!(drafts.len(), 5, "{drafts:?}");
        assert!(!base.join("draft-29991231-235900").exists() && !base.join("draft-29991231-235901").exists() && base.join("draft-29991231-235902").is_dir(), "{drafts:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_source_comes_before_the_local_cache() {
        let mut rep = report(Vec::new(), 0);
        let mut cache = BTreeMap::new();
        cache.insert("rep-1".to_string(), AnalysisSource { folder: "cached".into(), ..Default::default() });
        assert_eq!(report_source(&rep, &cache).unwrap().folder, "cached");
        rep.source = Some(AnalysisSource { folder: "legacy-order".into(), commit: Some("a5ac5b2".into()), branch: Some("main".into()), dirty: false });
        assert_eq!(report_source(&rep, &cache).unwrap().folder, "legacy-order");
        assert!(report_source(&report(Vec::new(), 0), &BTreeMap::new()).is_none());
    }

    #[test]
    fn partial_analysis_names_what_was_not_read() {
        let mut a = AsIsReport::default();
        assert!(partial_line(&a).is_none());
        assert_eq!(empty_signal_word(&a), "없음");
        a.partial = true;
        a.skipped = vec![
            SkippedGroup { reason: "크기 상한(512KB)을 넘어 읽지 않은 파일".into(), count: 2, examples: vec!["src/Big.java".into()], affects_result: true },
            SkippedGroup { reason: "폴더 깊이 상한(16단계)을 넘어 들어가지 않은 폴더".into(), count: 1, examples: vec![], affects_result: true },
            SkippedGroup { reason: "빌드 산출물·설계 폴더로 보고 뺀 폴더".into(), count: 9, examples: vec!["target".into()], affects_result: false },
        ];
        assert_eq!(missed_count(&a), 3);
        assert_eq!(partial_line(&a).unwrap(), "부분 분석: 3개 파일·폴더를 읽지 못했습니다");
        assert_eq!(skipped_label(&a.skipped[0]), "크기 상한(512KB)을 넘어 읽지 않은 파일 2개 (예: src/Big.java)");
        assert_eq!(empty_signal_word(&a), "감지 못함");
    }

    /// 보안 설정 파일마다 따로 남은 같은 규칙은 칩 하나로 보이고, '접근 규칙 +N건'도 겹침을 뺀 수로 센다(09 보안·권한 설계서와 같은 규칙)
    #[test]
    fn access_rule_chips_show_each_rule_text_once() {
        let rule = |method: &str, pattern: &str, access: &str, file: &str, line: usize| AccessRule { method: method.into(), pattern: pattern.into(), access: access.into(), file: file.into(), line, ..Default::default() };
        let two_files = [rule("", "/api/**", "인증 필요", "ApiSecurity.java", 12), rule("", "/api/**", "인증 필요", "NoticeSecurity.java", 9), rule("GET", "/api/notices/**", "공개", "NoticeSecurity.java", 8)];
        assert_eq!(access_rule_chips(&two_files), vec!["/api/** 인증 필요".to_string(), "GET /api/notices/** 공개".into()]);
        // 규칙 글 8가지가 두 파일에 한 번씩(16건): 앞 6가지와 남은 2가지
        let many: Vec<AccessRule> = ["A", "B"].into_iter().flat_map(|file| (1..=8).map(move |k| rule("", &format!("/p{k}/**"), "인증 필요", file, k))).collect();
        let chips = access_rule_chips(&many);
        assert_eq!(chips.len(), 7, "{chips:?}");
        assert_eq!(chips[..6], (1..=6).map(|k| format!("/p{k}/** 인증 필요")).collect::<Vec<_>>()[..]);
        assert_eq!(chips[6], "접근 규칙 +2건");
        // 메서드·접근·역할이 다르면 다른 규칙이다
        let roles = AccessRule { roles: vec!["ADMIN".into()], ..rule("", "/api/**", "역할 필요", "A", 3) };
        assert_eq!(access_rule_chips(&[rule("", "/api/**", "인증 필요", "A", 1), rule("POST", "/api/**", "인증 필요", "A", 2), roles]).len(), 3);
        assert!(access_rule_chips(&[]).is_empty());
        // 정규식 규칙은 메서드 뒤에 '정규식 '을 붙여 같은 글의 경로 패턴 규칙과 가른다(두 파일에 따로 남은 같은 정규식 규칙은 한 번만)
        let regex = |file: &str, line: usize| AccessRule { regex: true, roles: vec!["ADMIN".into()], ..rule("GET", "/api/admin/.*", "역할 필요", file, line) };
        let plain = AccessRule { roles: vec!["ADMIN".into()], ..rule("GET", "/api/admin/.*", "역할 필요", "A", 6) };
        assert_eq!(access_rule_chips(&[regex("A", 4), regex("B", 4), plain]), vec!["GET 정규식 /api/admin/.* 역할 필요(ADMIN)".to_string(), "GET /api/admin/.* 역할 필요(ADMIN)".into()]);
    }

    /// 정규식 규칙은 분석 화면의 칩과 분석 내보내기 글에서도 09 보안·권한 설계서처럼 메서드 뒤에 '정규식 '을 붙여 보인다(경로 패턴 규칙처럼 보이지 않는다)
    #[test]
    fn regex_access_rules_read_the_same_on_chips_export_and_the_security_doc() {
        let cfg = "src/main/java/com/acme/config/SecurityConfig.java";
        let rules = vec![
            AccessRule { pattern: "/api/admin/.*".into(), method: "GET".into(), access: "역할 필요".into(), roles: vec!["ADMIN".into()], file: cfg.into(), line: 4, regex: true, ..Default::default() },
            AccessRule { pattern: "/api/**".into(), access: "공개".into(), file: cfg.into(), line: 5, ..Default::default() },
        ];
        let label = "GET 정규식 /api/admin/.* 역할 필요(ADMIN)";
        assert_eq!(access_rule_label(&rules[0]), label);
        assert_eq!(access_rule_chips(&rules), vec![label.to_string(), "/api/** 공개".into()]);
        let mut rep = report(Vec::new(), 0);
        rep.as_is.access_rules = rules;
        rep.as_is.access_rules_ordered = true;
        let md = analysis_markdown(&rep, None, None);
        assert!(md.contains(&format!("  - {label} — {cfg}:4\n  - /api/** 공개 — {cfg}:5\n")), "{md}");
        // 09 보안·권한 설계서의 규칙 줄과 같은 글이다
        let draft = feedev_core::design::analyze::synthesize_rebuild_design("주문", &rep.as_is, &DocExtractResult::default());
        let doc09 = draft.files.iter().find(|f| f.path.ends_with("09-보안-권한-설계서.md")).map(|f| f.content.clone()).expect("09 보안·권한 설계서");
        assert!(doc09.contains(&format!("기존 보안 설정의 경로 규칙: {label}, /api/** 공개")), "{doc09}");
    }

    #[test]
    fn new_analysis_fields_get_readable_labels() {
        let st = StackItem { kind: "프레임워크".into(), name: "Spring Boot".into(), version: "2.3.12.RELEASE".into(), support: "지원 종료".into(), ..Default::default() };
        assert_eq!(stack_label(&st), "프레임워크 Spring Boot 2.3.12.RELEASE · 지원 종료");
        assert_eq!(stack_label(&StackItem { kind: "빌드 도구".into(), name: "Maven".into(), ..Default::default() }), "빌드 도구 Maven");
        assert_eq!(access_rule_label(&AccessRule { pattern: "/api/**".into(), access: "인증 필요".into(), ..Default::default() }), "/api/** 인증 필요");
        assert_eq!(access_rule_label(&AccessRule { pattern: "/admin/**".into(), method: "POST".into(), access: "역할 필요".into(), roles: vec!["ADMIN".into()], ..Default::default() }), "POST /admin/** 역할 필요(ADMIN)");
        assert_eq!(access_rule_label(&AccessRule { pattern: "/api/reports/\\d{4}".into(), access: "인증 필요".into(), regex: true, ..Default::default() }), "정규식 /api/reports/\\d{4} 인증 필요");
        let f = CodeFinding { kind: "물리 삭제".into(), text: "public void cancel(Long id) { orders.deleteById(id); }".into(), symbol: "cancel".into(), count: 3, file: "src/OrderService.java".into(), line: 40 };
        assert_eq!(finding_label(&f), "[물리 삭제] public void cancel(Long id) { orders.deleteById(id); } — cancel · 3곳");
        assert_eq!(job_label(&ScheduledJob { name: "exportDailyOrders".into(), schedule: "0 0 2 * * *".into(), when: "매일 02:00".into(), ..Default::default() }), "exportDailyOrders — 매일 02:00 (0 0 2 * * *)");
        assert_eq!(ops_label(&OpsDependency { kind: "메일".into(), name: "메일 발송".into(), detail: "spring.mail.host=${SMTP_HOST:smtp.example.com}".into(), ..Default::default() }), "[메일] 메일 발송 — spring.mail.host=${SMTP_HOST:smtp.example.com}");
        let sc = DiscoveredScreen { name: "order-list".into(), file: "templates/order-list.html".into(), route: "/order-list".into(), app_group: String::new(), title: "주문 목록".into() };
        assert_eq!(screen_label(&sc), "[web] 주문 목록 (order-list) [/order-list]");
        assert_eq!(screen_label(&DiscoveredScreen { title: String::new(), ..sc }), "[web] order-list [/order-list]");

        // 시험 수: 새 분석은 센다. 예전 기록(시험 파일은 있는데 시험 수 칸이 없음)은 모른다고 적는다
        let mut a = AsIsReport { files_scanned: 10, test_files: vec!["src/test/ATest.java".into()], ..Default::default() };
        assert!(!test_cases_known(&a) && !tests_missing(&a));
        assert!(test_chip_label(&a).contains("시험 수 모름"));
        a.empty_test_files = vec!["src/test/ATest.java".into()];
        assert!(tests_missing(&a));
        assert_eq!(test_chip_label(&a), "시험 파일 1개 · 시험 0개");
        a.test_cases = 4;
        a.empty_test_files.clear();
        assert!(!tests_missing(&a));
        assert!(tests_missing(&AsIsReport { files_scanned: 3, ..Default::default() }));
        assert!(!tests_missing(&AsIsReport::default()), "코드를 읽지 않은 분석(문서만)은 시험을 따지지 않는다");

        // 질문은 코드 분석과 문서에서 함께, 같은 글은 한 번
        let mut rep = report(Vec::new(), 0);
        rep.as_is.open_questions = vec!["목표 스택 확인".into(), "예약 작업을 옮길 방법".into()];
        rep.extracted.open_questions = vec!["목표 스택 확인".into(), "결제 연동 범위".into()];
        assert_eq!(decision_questions(&rep), vec!["목표 스택 확인".to_string(), "예약 작업을 옮길 방법".into(), "결제 연동 범위".into()]);

        // 따로 보이는 칸과 겹치는 참고 글은 뺀다
        let a = AsIsReport {
            debt_notes: vec!["TODO/FIXME 주석 4건 발견".into(), "부분 분석: 2개 파일·폴더를 읽지 못함(건너뛴 목록 참고)".into(), "시험 파일 1개 · 시험 0개".into(), "600줄 초과 대형 소스 파일 1개".into()],
            debt_items: vec![CodeFinding { kind: "TODO".into(), text: "정리".into(), file: "A.java".into(), line: 3, ..Default::default() }],
            ops_dependencies: vec![OpsDependency { kind: "환경 변수".into(), name: "DB_URL".into(), ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(other_debt_notes(&a), vec!["600줄 초과 대형 소스 파일 1개"]);
        assert!(env_in_ops(&a) && !env_in_ops(&AsIsReport::default()));
    }

    #[test]
    fn analysis_markdown_carries_the_new_fields_for_the_agent() {
        let mut rep = report(vec![ep("GET", "/api/orders", "src/OrderController.java", 12)], 0);
        let a = &mut rep.as_is;
        a.partial = true;
        a.skipped = vec![
            SkippedGroup { reason: "크기 상한(512KB)을 넘어 읽지 않은 파일".into(), count: 1, examples: vec!["src/Big.java".into()], affects_result: true },
            SkippedGroup { reason: "빌드 산출물·설계 폴더로 보고 뺀 폴더".into(), count: 2, examples: vec!["target".into()], affects_result: false },
        ];
        a.stack = vec![StackItem { kind: "프레임워크".into(), name: "Spring Boot".into(), version: "2.3.12.RELEASE".into(), support: "지원 종료".into(), note: "3 이상으로 올리려면 Java 17".into(), file: "pom.xml".into(), line: 9 }];
        a.access_rules = vec![
            AccessRule { pattern: "/api/admin/.*".into(), method: "DELETE".into(), access: "역할 필요".into(), roles: vec!["ADMIN".into()], file: "src/SecurityConfig.java".into(), line: 20, regex: true, ..Default::default() },
            AccessRule { pattern: "/api/**".into(), access: "인증 필요".into(), file: "src/SecurityConfig.java".into(), line: 21, ..Default::default() },
        ];
        a.rule_candidates = vec![CodeFinding { kind: "물리 삭제".into(), text: "orders.deleteById(id)".into(), symbol: "cancel".into(), file: "src/OrderService.java".into(), line: 40, count: 1 }];
        a.scheduled_jobs = vec![ScheduledJob { name: "exportDailyOrders".into(), schedule: "0 0 2 * * *".into(), when: "매일 02:00".into(), file: "src/Jobs.java".into(), line: 7 }];
        a.ops_dependencies = vec![OpsDependency { kind: "메일".into(), name: "메일 발송".into(), detail: "spring.mail.host".into(), file: "src/main/resources/application.properties".into(), line: 4 }];
        a.upgrade_items = vec![CodeFinding { kind: "javax 사용".into(), text: "javax.persistence".into(), file: "src/Order.java".into(), line: 3, ..Default::default() }];
        a.debt_items = vec![CodeFinding { kind: "FIXME".into(), text: "할인 규칙 확인".into(), file: "src/Price.java".into(), line: 88, ..Default::default() }];
        a.open_questions = vec!["목표 스택 확인".into()];
        a.screens = vec![DiscoveredScreen { name: "order-list".into(), file: "templates/order-list.html".into(), route: "/order-list".into(), app_group: String::new(), title: "주문 목록".into() }];
        a.test_files = vec!["src/test/OrderTest.java".into()];
        a.empty_test_files = vec!["src/test/OrderTest.java".into()];
        let md = analysis_markdown(&rep, None, None);
        for want in [
            "주의: 부분 분석: 1개 파일·폴더를 읽지 못했습니다",
            "프레임워크 Spring Boot 2.3.12.RELEASE · 지원 종료 (3 이상으로 올리려면 Java 17) — pom.xml:9",
            "인증 신호: 감지 못함",
            "DELETE 정규식 /api/admin/.* 역할 필요(ADMIN) — src/SecurityConfig.java:20",
            "/api/** 인증 필요 — src/SecurityConfig.java:21",
            "시험: 시험 파일 1개 · 시험 0개",
            "먼저 레거시 동작을 고정하는 시험이 필요하다",
            "시험이 하나도 없는 시험 파일: src/test/OrderTest.java",
            "[물리 삭제] orders.deleteById(id) — cancel — src/OrderService.java:40",
            "exportDailyOrders — 매일 02:00 (0 0 2 * * *) — src/Jobs.java:7",
            "[메일] 메일 발송 — spring.mail.host — src/main/resources/application.properties:4",
            "[javax 사용] javax.persistence — src/Order.java:3",
            "[FIXME] 할인 규칙 확인 — src/Price.java:88",
            "- 목표 스택 확인",
            "[web] 주문 목록 (order-list) [/order-list] — templates/order-list.html",
            "읽지 않음(결과에 빠짐): 크기 상한(512KB)을 넘어 읽지 않은 파일 1개 (예: src/Big.java)",
            "참고로 뺌: 빌드 산출물·설계 폴더로 보고 뺀 폴더 2개 (예: target)",
        ] {
            assert!(md.contains(want), "{want} 이(가) 없음:\n{md}");
        }
        let unseen = md.find("## 이 분석이 보지 않은 것").unwrap();
        assert!(md.find("읽지 않음(결과에 빠짐)").unwrap() > unseen, "건너뛴 범위는 '이 분석이 보지 않은 것'에 든다");
    }

    /// 병합에서 같은 상대 경로의 두 원천 보안 설정을 가르면 두 원천에 공통인 규칙도 둘 다 남는다. 분석 글은 뒤 원천의 규칙에 몇 번째
    /// 분석 대상인지 덧붙여 가르고, 같은 규칙·위치·원천의 줄은 한 번만 적는다(앞 200줄 상한과 남은 수 줄도 거른 뒤로 센다). 원천 표시가 없는 분석의 글은 예전과 같다
    #[test]
    fn analysis_markdown_tells_apart_merged_sources_of_the_same_security_file() {
        let cfg = "src/main/java/com/acme/config/SecurityConfig.java";
        let rule = |pattern: &str, access: &str, line: usize| AccessRule { pattern: pattern.into(), access: access.into(), file: cfg.into(), line, ..Default::default() };
        let part = |rules: Vec<AccessRule>| AsIsReport { access_rules: rules, access_rules_ordered: true, ..Default::default() };
        // 분석 글의 접근 규칙 줄만 꺼낸다
        let rule_lines = |as_is: &AsIsReport| -> Vec<String> {
            let mut rep = report(Vec::new(), 0);
            rep.as_is = as_is.clone();
            let md = analysis_markdown(&rep, None, None);
            md.split_once("- 접근 규칙(보안 설정에서 읽음):\n").map(|(_, rest)| rest.lines().take_while(|l| l.starts_with("  - ")).map(str::to_string).collect()).unwrap_or_default()
        };
        let a = part(vec![rule("/login", "공개", 4), rule("/api/**", "인증 필요", 5)]);
        let b = part(vec![rule("/login", "공개", 4), rule("/api/**", "공개", 5)]);
        let merged = feedev_core::design::analyze::merge_as_is_reports(vec![a.clone(), b.clone()]);
        assert_eq!(merged.access_rules.len(), 4, "두 원천에 공통인 규칙도 병합 결과에는 둘 다 남는다: {:?}", merged.access_rules);
        assert_eq!(
            rule_lines(&merged),
            [
                format!("  - /login 공개 — {cfg}:4"),
                format!("  - /api/** 인증 필요 — {cfg}:5"),
                format!("  - /login 공개 — {cfg}:4, 2번째 분석 대상"),
                format!("  - /api/** 공개 — {cfg}:5, 2번째 분석 대상"),
            ]
        );
        // 반대 차례도 줄마다 한 번씩이고, 뒤 원천의 규칙에만 원천 표시가 붙는다
        let reversed = rule_lines(&feedev_core::design::analyze::merge_as_is_reports(vec![b.clone(), a.clone()]));
        assert_eq!(reversed.iter().collect::<std::collections::BTreeSet<_>>().len(), 4, "{reversed:?}");
        assert_eq!(reversed.iter().filter(|l| l.ends_with(", 2번째 분석 대상")).cloned().collect::<Vec<_>>(), [format!("  - /login 공개 — {cfg}:4, 2번째 분석 대상"), format!("  - /api/** 인증 필요 — {cfg}:5, 2번째 분석 대상")]);
        // 같은 규칙·위치·원천의 줄은 한 번만
        let mut twice = merged.clone();
        twice.access_rules.extend(merged.access_rules.clone());
        assert_eq!(rule_lines(&twice), rule_lines(&merged));
        // 원천 표시가 없는 분석의 글은 예전과 같다(규칙마다 '규칙 — 파일:줄')
        let plain = part(vec![
            rule("/login", "공개", 4),
            AccessRule { method: "POST".into(), roles: vec!["ADMIN".into()], ..rule("/api/admin/**", "역할 필요", 5) },
            AccessRule { any_request: true, ..rule("/**", "인증 필요", 6) },
        ]);
        let before: Vec<String> = plain.access_rules.iter().map(|r| format!("  - {} — {}", access_rule_label(r), location_label(&r.file, Some(r.line)))).collect();
        assert_eq!(rule_lines(&plain), before);
        assert_eq!(rule_lines(&feedev_core::design::analyze::merge_as_is_reports(vec![plain.clone(), plain.clone()])), before, "같은 원천을 두 번 합쳐도 같다");
        // 앞 200줄만 적는 상한은 겹침을 거른 뒤의 줄로 세고, 남은 수는 목록과 같은 들여쓰기의 '… N건 더' 줄로 적는다(500건을 넣어도 겹침을 거른 250줄에서 센다)
        let rows = |n: usize| -> AsIsReport { part((1..=n).flat_map(|k| [rule(&format!("/p{k}/**"), "인증 필요", k), rule(&format!("/p{k}/**"), "인증 필요", k)]).collect()) };
        let first = |n: usize| -> Vec<String> { (1..=n).map(|k| format!("  - /p{k}/** 인증 필요 — {cfg}:{k}")).collect() };
        let many = rows(250);
        assert_eq!(rule_lines(&many), [first(200), vec!["  - … 50건 더".to_string()]].concat());
        let mut rep = report(Vec::new(), 0);
        rep.as_is = many.clone();
        let md = analysis_markdown(&rep, None, None);
        assert!(md.contains(&format!("  - /p200/** 인증 필요 — {cfg}:200\n  - … 50건 더\n- 외부 연계:")), "남은 수 줄은 목록 끝에 같은 들여쓰기로 온다:\n{md}");
        assert_eq!(rule_lines(&rows(201)), [first(200), vec!["  - … 1건 더".to_string()]].concat());
        // 겹침을 거른 뒤 200줄 이하면 남은 수 줄이 없다
        assert_eq!(rule_lines(&rows(200)), first(200));
        assert!(!rule_lines(&rows(3)).iter().any(|l| l.contains("건 더")));
    }

    #[test]
    fn draft_results_are_told_with_the_server_values() {
        let mut draft = SynthesizedDraft { files: Vec::new(), summary: "화면 4개".into(), ai_prompt: String::new(), warnings: Vec::new(), carry: None, written_to: String::new(), backup: String::new() };
        // 예전 서버(쓴 곳을 돌려주지 않음)면 설계 작업 폴더의 design/을 적는다
        let old = draft_written_message(&draft, "/work/order", "다음: 첫 버전 만들기");
        assert!(old.starts_with("초안을 /work/order/design에 썼습니다") && old.ends_with("다음: 첫 버전 만들기"), "{old}");
        draft.written_to = "/data/projects/order-rebuild".into();
        draft.backup = ".feedev/checkpoint/draft-20261130-001421".into();
        draft.carry = Some(IdCarry { kept: 60, added: 6, retired: vec!["IF-AN-07 주문 취소".into()] });
        draft.warnings = vec!["잇지 못한 요구사항 2건".into(), "접근 기준을 모르는 API 1건".into()];
        let msg = draft_written_message(&draft, "/work/order", "다음: 첫 버전 만들기");
        assert!(msg.starts_with("초안을 /data/projects/order-rebuild에 썼습니다"), "{msg}");
        assert!(msg.contains("이전 design/은 .feedev/checkpoint/draft-20261130-001421에 옮겨 두었습니다"), "{msg}");
        assert!(msg.contains("같은 항목 60개 번호 유지, 새 항목 6개, 빠진 항목 1개는 보류 목록(IF-AN-07 주문 취소)"), "{msg}");
        assert!(msg.contains("확인할 것 2건: 잇지 못한 요구사항 2건 / 접근 기준을 모르는 API 1건"), "{msg}");
        assert_eq!(carry_text(&IdCarry { kept: 3, added: 0, retired: vec![] }), "같은 항목 3개 번호 유지, 새 항목 0개");
        let v = version_created_message("v0.1", Some(std::path::Path::new("/work/order/versions/v0.1")));
        assert_eq!(v, "v0.1을 만들었습니다(쓴 곳: /work/order/versions/v0.1) · 다음: [설계 검토]에서 고객과 함께 보기");
        // 버전 메모 기본값에는 내부 표기가 없다(서버의 버전 메모 검사에 걸리지 않는다)
        assert!(!FIRST_VERSION_NOTE.contains("역공학") && !FIRST_VERSION_NOTE.contains("정적 분석"));
        assert_eq!(CheckPolicy::default().visible_text_hit(FIRST_VERSION_NOTE), None);
    }

    #[test]
    fn a_preview_belongs_to_the_analysis_it_was_made_from() {
        // 미리보기를 기다리는 사이 다른 분석을 고르거나 새 분석이 맨 앞에 들어오면, 늦게 온 미리보기는 보이지 않는다
        let a = report(Vec::new(), 0);
        let b = AnalysisReportRecord { id: "rep-2".into(), ..report(Vec::new(), 0) };
        let reports = vec![a, b];
        assert!(still_selected(&reports, 0, "rep-1"));
        assert!(!still_selected(&reports, 1, "rep-1"));
        assert!(!still_selected(&[], 0, "rep-1"));
        // 보류 칩은 쓰기 전과 쓴 뒤의 말이 다르다
        assert_eq!(retired_chip_label(2, false), "보류로 옮길 항목 2개");
        assert_eq!(retired_chip_label(2, true), "보류로 옮긴 항목 2개");
        // Git 설계 저장소면 번호를 서버 사본 기준으로 이어받았다고 알린다(폴더 프로젝트는 알리지 않는다)
        let status = |source: &str| feedev_core::DesignStatus { source: source.into(), can_work: true, folder: None, design_repo: None, has_design: true, same_as: None, versions: vec![], show_work: false, can_init: false };
        assert_eq!(git_carry_note(Some(&status("folder"))), None);
        assert_eq!(git_carry_note(None), None);
        let mut git = status("git");
        assert!(git_carry_note(Some(&git)).unwrap().starts_with("번호는 서버 사본의 design/을"));
        git.design_repo = Some(
            serde_json::from_value(json!({
                "id": "r1", "connectionId": "c1", "connectionLabel": "GitHub", "hostName": "github.com", "role": "design", "path": "acme/order-design",
                "branch": "main", "subdir": "", "webUrl": "", "state": "ready", "error": "", "headCommit": "c260e10abcdef", "headSubject": "초안"
            }))
            .unwrap(),
        );
        assert!(git_carry_note(Some(&git)).unwrap().contains("서버 사본(main@c260e10)의 design/"));
    }

    #[test]
    fn draft_rows_read_the_paths_moved_under_internal() {
        let model = json!({
            "screens": [{ "id": "UI-AN-010", "title": "주문 목록", "app": "user", "internal": { "asIsSource": "templates/order-list.html" } }],
            "interfaces": [{ "id": "IF-AN-01", "name": "주문 목록", "method": "GET", "path": "/api/orders", "asIs": { "method": "GET", "path": "/api/orders", "internal": { "file": "OrderController.java", "line": 12, "handler": "list" } }, "contract": { "auth": "bearer" } }]
        });
        let files = vec![DraftFile { path: "design/model.json".into(), content: model.to_string() }];
        assert_eq!(draft_rows(&model, &files, DraftTab::Screens)[0].source, "templates/order-list.html");
        assert_eq!(draft_rows(&model, &files, DraftTab::Interfaces)[0].source, "GET /api/orders · OrderController.java:12");
    }

    #[test]
    fn analysis_markdown_carries_risks_locations_and_limits() {
        let rep = report(vec![ep("GET", "/api/customers", "src/CustomerController.java", 11)], 1);
        let src = AnalysisSource { folder: "legacy-order".into(), commit: Some("a5ac5b2".into()), branch: Some("main".into()), dirty: true };
        let md = analysis_markdown(&rep, Some(&src), Some(Path::new("/tmp/legacy-order")));
        assert!(md.contains("기준: legacy-order@a5ac5b2 (main)") && md.contains("커밋하지 않은 변경"));
        assert!(md.contains("기존 코드 위치(이 컴퓨터, 읽기만 할 것): /tmp/legacy-order"));
        assert!(md.contains("## 리빌드 위험 (P0 1 · P1 1 · P2 1)"));
        let p0 = md.find("[P0]").unwrap();
        let p2 = md.find("[P2]").unwrap();
        assert!(p0 < p2, "급한 위험이 먼저 나온다");
        assert!(md.contains("GET /api/customers — src/CustomerController.java:11"));
        assert!(md.contains("시험: 시험 파일 0개 · 시험 0개") && md.contains("먼저 레거시 동작을 고정하는 시험이 필요하다"), "{md}");
        assert!(md.contains("## 이 분석이 보지 않은 것"));
        let js: Value = serde_json::from_str(&analysis_json(&rep, Some(&src))).unwrap();
        assert_eq!(js["source"]["commit"], "a5ac5b2");
        assert_eq!(js["asIs"]["filesScanned"], 12);
    }
}
