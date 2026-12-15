//! 이 컴퓨터에 설치된 코드 에이전트(명령 줄 도구)를 찾고, 대화 없이 한 번 시켜 본다.
//!
//! 에이전트마다 대화 없이 돌리는 명령이 다르다. 그 차이를 표(`AGENTS`)에 적어 두고 나머지는 같은 길로 다룬다.
//! Claude Code, Codex, OpenCode의 명령은 이 컴퓨터에 설치된 것의 도움말에서 확인했고, 나머지는 각 도구의 공개 문서를 따랐다.
//!
//! 에이전트는 사용자의 계정으로 돌고 파일을 고칠 수 있는 도구다. 돌리는 길은 두 가지다.
//!   - 시험 실행: 빈 임시 폴더에서, 파일을 고치지 않는 설정으로, 짧은 질문 하나를 보낸다.
//!   - 작업 맡기기: 사용자가 [실행]을 누른 프로젝트의 설계 폴더에서, 그 폴더 안의 파일만 고칠 수 있는 설정으로 지시문을 준다.
//!     출력은 나오는 대로 화면에 보이고, 사용자가 멈출 수 있다. 명령을 확인한 에이전트(Claude Code, Codex)만 맡는다.

use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use feedev_core::llm::{Connection, ModelTier, Wire};

use crate::local_settings::{AgentSettings, CodeToolPolicy};

/// 에이전트를 다른 LLM 연결로 돌리는 방법
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Routing {
    /// 에이전트 자신의 설정만 쓴다
    None,
    /// Claude Code: Messages API 방식의 주소를 환경 변수로 받는다(Anthropic, 호환 서버, Ollama 0.14 이상)
    ClaudeEnv,
    /// Codex: 이 컴퓨터의 Ollama·LM Studio를 `--oss` 로 쓴다
    CodexOss,
}

#[derive(Debug)]
pub struct AgentDef {
    pub id: &'static str,
    pub label: &'static str,
    pub maker: &'static str,
    pub binary: &'static str,
    /// 설치하는 명령 한 줄
    pub install: &'static str,
    pub docs: &'static str,
    /// 대화 없이 한 번 시키는 명령의 인자. `{prompt}` 자리에 질문이 들어간다.
    /// 시험 실행용이라 파일을 고치지 않는 설정을 넣었다
    pub run_args: &'static [&'static str],
    /// 작업을 맡길 때의 인자. 설계 폴더 안의 파일을 고칠 수 있는 설정이다
    pub work_args: &'static [&'static str],
    /// 격리된 임시 폴더에서 읽기 전용 독립 리뷰를 맡길 때의 인자. 읽기 전용이 보장된 도구만 채운다
    pub review_args: &'static [&'static str],
    /// 모델을 정하는 선택지. 없으면 비어 있다
    pub model_flag: &'static str,
    pub routing: Routing,
    /// 명령을 이 컴퓨터에 설치된 도구의 도움말에서 확인했는지(아니면 공개 문서 기준). 에이전트 고르기가 모델 선택기로 바뀌어 지금은 화면에 보이지 않는다(표의 근거로 남긴다)
    #[allow(dead_code)]
    pub verified: bool,
    pub note: &'static str,
}

pub const AGENTS: &[AgentDef] = &[
    AgentDef {
        id: "claude",
        label: "Claude Code",
        maker: "Anthropic",
        binary: "claude",
        install: "curl -fsSL https://claude.ai/install.sh | bash",
        docs: "https://code.claude.com/docs",
        // 도구를 하나도 주지 않는다: 질문에 답만 한다
        run_args: &["-p", "{prompt}", "--output-format", "text", "--tools", ""],
        // 파일 고치기는 묻지 않고 받고(작업 폴더 안), 읽고 찾고 고치는 도구만 허락한다.
        // 명령 실행, 웹, 다른 에이전트 띄우기, 예약·알림 같은 도구는 아예 빼 둔다(설계 폴더의 파일을 고치는 일에 필요하지 않다).
        // 출력은 한 줄에 사건 하나(stream-json)로 받아 진행을 보인다.
        work_args: &[
            "-p",
            "{prompt}",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            "acceptEdits",
            "--allowedTools",
            "Read,Edit,Write,Glob,Grep",
            "--disallowedTools",
            "Bash,WebFetch,WebSearch,Task,Agent,Workflow,Skill,CronCreate,CronDelete,RemoteTrigger,SendMessage,EnterWorktree,ExitWorktree,PushNotification,ScheduleWakeup,Monitor,NotebookEdit",
        ],
        review_args: &[
            "-p",
            "{prompt}",
            "--output-format",
            "text",
            "--strict-mcp-config",
            "--allowedTools",
            "Read,Glob,Grep",
            "--disallowedTools",
            "Edit,Write,Bash,WebFetch,WebSearch,Task,Agent,Workflow,Skill,CronCreate,CronDelete,RemoteTrigger,SendMessage,EnterWorktree,ExitWorktree,PushNotification,ScheduleWakeup,Monitor,NotebookEdit",
        ],
        model_flag: "--model",
        routing: Routing::ClaudeEnv,
        verified: true,
        note: "모델은 fable, opus, sonnet 같은 별칭이나 전체 이름. LLM 연결을 고르면 그 주소와 키로 돕니다(Anthropic, Anthropic 호환 서버, Ollama 0.14 이상).",
    },
    AgentDef {
        id: "codex",
        label: "Codex CLI",
        maker: "OpenAI",
        binary: "codex",
        install: "npm install -g @openai/codex",
        docs: "https://developers.openai.com/codex/cli",
        // 읽기만 하는 샌드박스, 기록을 남기지 않음, Git 저장소가 아니어도 실행
        run_args: &["exec", "--skip-git-repo-check", "--sandbox", "read-only", "--ephemeral", "{prompt}"],
        // 작업 폴더 안에서만 쓸 수 있는 샌드박스, JSONL 사건 출력
        work_args: &["exec", "--skip-git-repo-check", "--sandbox", "workspace-write", "--json", "{prompt}"],
        review_args: &["exec", "--skip-git-repo-check", "--sandbox", "read-only", "--ephemeral", "{prompt}"],
        model_flag: "-m",
        routing: Routing::CodexOss,
        verified: true,
        note: "이 컴퓨터의 Ollama나 LM Studio 연결을 고르면 로컬 모델로 돕니다(--oss).",
    },
    AgentDef {
        id: "opencode",
        label: "OpenCode",
        maker: "SST",
        binary: "opencode",
        install: "npm install -g opencode-ai",
        docs: "https://opencode.ai/docs",
        run_args: &["run", "{prompt}"],
        work_args: &["run", "{prompt}"],
        review_args: &[],
        model_flag: "-m",
        routing: Routing::None,
        verified: true,
        note: "모델은 '공급자/모델' 꼴(예: ollama/qwen2.5-coder). 공급자 설정은 OpenCode의 설정 파일(opencode.json)을 따릅니다.",
    },
    AgentDef {
        id: "gemini",
        label: "Gemini CLI",
        maker: "Google",
        binary: "gemini",
        install: "npm install -g @google/gemini-cli",
        docs: "https://geminicli.com/docs",
        run_args: &["-p", "{prompt}"],
        work_args: &["-p", "{prompt}", "--yolo"],
        review_args: &[],
        model_flag: "-m",
        routing: Routing::None,
        verified: false,
        note: "Google 계정이나 Gemini API 키로 로그인해 둔 상태를 씁니다. --yolo 로 파일 편집을 자동 승인하므로 작업 전 체크포인트와 Diff 를 확인하십시오.",
    },
    AgentDef {
        id: "cline",
        label: "Cline CLI",
        maker: "Cline",
        binary: "cline",
        install: "npm install -g cline",
        docs: "https://docs.cline.bot/cline-cli",
        // -y: 묻지 않고 진행하고 끝나면 나간다(대화 없이 돌리는 방법)
        run_args: &["-y", "{prompt}"],
        work_args: &["-y", "{prompt}"],
        review_args: &[],
        model_flag: "",
        routing: Routing::None,
        verified: false,
        note: "공급자와 모델은 Cline의 설정(cline auth)을 따릅니다. -y 는 승인 없이 진행하는 방식이라, 실제 작업에는 깨끗한 가지에서 쓰십시오.",
    },
    AgentDef {
        id: "aider",
        label: "Aider",
        maker: "Aider",
        binary: "aider",
        install: "python -m pip install aider-install && aider-install",
        docs: "https://aider.chat/docs",
        run_args: &["--message", "{prompt}", "--yes", "--no-git"],
        work_args: &["--message", "{prompt}", "--yes", "--no-git"],
        review_args: &[],
        model_flag: "--model",
        routing: Routing::None,
        verified: false,
        note: "모델은 ollama_chat/모델, sonnet 같은 Aider의 이름. 키는 Aider의 설정이나 환경 변수를 따릅니다.",
    },
];

pub fn agent(id: &str) -> Option<&'static AgentDef> {
    AGENTS.iter().find(|a| a.id == id)
}

/// CLI 에이전트별 추천 모델 별칭·식별자 카탈로그 (모델 선택기에서 원클릭으로 고른다)
#[derive(Debug, Clone, Copy)]
pub struct AgentModelPreset {
    pub agent_id: &'static str,
    pub model: &'static str,
    pub label: &'static str,
    pub tier: ModelTier,
    pub reasoning: bool,
    pub summary: &'static str,
}

pub const AGENT_MODEL_PRESETS: &[AgentModelPreset] = &[
    // Claude Code
    AgentModelPreset { agent_id: "claude", model: "sonnet", label: "Claude Sonnet (권장 별칭)", tier: ModelTier::Balanced, reasoning: true, summary: "속도·설계 정밀도 균형 기본형" },
    AgentModelPreset { agent_id: "claude", model: "opus", label: "Claude Opus (심층 설계)", tier: ModelTier::Deep, reasoning: true, summary: "복합 도메인 리빌드·교차 검증" },
    AgentModelPreset { agent_id: "claude", model: "claude-opus-5-5", label: "Claude Opus 5.5", tier: ModelTier::Deep, reasoning: true, summary: "1M 컨텍스트 고정밀 아키텍처" },
    AgentModelPreset { agent_id: "claude", model: "claude-sonnet-5-5", label: "Claude Sonnet 5.5", tier: ModelTier::Balanced, reasoning: true, summary: "표준 화면·문서·코드 작성" },
    AgentModelPreset { agent_id: "claude", model: "haiku", label: "Claude Haiku (경량·고속)", tier: ModelTier::Fast, reasoning: false, summary: "빠른 오타·레이아웃·검사 오류 수정" },
    // Codex CLI
    AgentModelPreset { agent_id: "codex", model: "gpt-5-codex", label: "GPT-5 Codex", tier: ModelTier::Balanced, reasoning: true, summary: "Codex 전용 에이전틱 코딩 표준" },
    AgentModelPreset { agent_id: "codex", model: "o3", label: "OpenAI o3", tier: ModelTier::Deep, reasoning: true, summary: "심층 추론·계약 정합성 검증" },
    AgentModelPreset { agent_id: "codex", model: "o4-mini", label: "OpenAI o4-mini", tier: ModelTier::Fast, reasoning: true, summary: "빠른 반복 수정·테스트 통과" },
    // Gemini CLI
    AgentModelPreset { agent_id: "gemini", model: "gemini-3.1-pro-preview", label: "Gemini 3.1 Pro", tier: ModelTier::Deep, reasoning: true, summary: "대규모 코드베이스·다중 문서 합성" },
    AgentModelPreset { agent_id: "gemini", model: "gemini-2.5-pro", label: "Gemini 2.5 Pro", tier: ModelTier::Balanced, reasoning: true, summary: "1M 컨텍스트 설계·코드 반영" },
    AgentModelPreset { agent_id: "gemini", model: "gemini-2.5-flash", label: "Gemini 2.5 Flash", tier: ModelTier::Fast, reasoning: true, summary: "빠른 초안·단순 수정" },
    // OpenCode
    AgentModelPreset { agent_id: "opencode", model: "anthropic/claude-sonnet-5-5", label: "Anthropic / Sonnet 5.5", tier: ModelTier::Balanced, reasoning: true, summary: "OpenCode 경유 Claude 표준" },
    AgentModelPreset { agent_id: "opencode", model: "openai/gpt-5.4", label: "OpenAI / GPT-5.4", tier: ModelTier::Balanced, reasoning: true, summary: "OpenCode 경유 OpenAI 표준" },
    AgentModelPreset { agent_id: "opencode", model: "ollama/qwen3-coder:30b", label: "Ollama / Qwen3 Coder 30B", tier: ModelTier::Deep, reasoning: true, summary: "로컬 Ollama 코딩 모델" },
    // Aider
    AgentModelPreset { agent_id: "aider", model: "sonnet", label: "Claude Sonnet (Aider)", tier: ModelTier::Balanced, reasoning: true, summary: "Aider 기본 권장 모델" },
    AgentModelPreset { agent_id: "aider", model: "o3", label: "OpenAI o3 (Aider)", tier: ModelTier::Deep, reasoning: true, summary: "심층 아키텍처 리팩터링" },
    AgentModelPreset { agent_id: "aider", model: "ollama_chat/qwen2.5-coder:14b", label: "Ollama / Qwen2.5 Coder", tier: ModelTier::Balanced, reasoning: false, summary: "로컬 Aider 실행" },
];

pub fn presets_for_agent(agent_id: &str) -> Vec<&'static AgentModelPreset> {
    AGENT_MODEL_PRESETS.iter().filter(|p| p.agent_id == agent_id).collect()
}

// ---- 실행 파일 찾기 ---------------------------------------------------------

/// 실행 파일을 찾아볼 폴더. Finder에서 연 앱은 PATH 가 짧아서, 도구가 흔히 설치되는 자리를 더한다.
pub fn search_dirs() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for extra in [".local/bin", ".bun/bin", ".cargo/bin", ".npm-global/bin", ".volta/bin", ".deno/bin", "bin", ".lmstudio/bin", ".opencode/bin"] {
        dirs.push(home.join(extra));
    }
    // nvm 으로 깐 node 의 가장 새 버전
    if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path().join("bin")).filter(|p| p.is_dir()).collect();
        versions.sort();
        dirs.extend(versions.into_iter().rev().take(1));
    }
    for fixed in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(PathBuf::from(fixed));
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    dirs
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub fn find_binary(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join(name)).find(|candidate| is_executable(candidate))
}

/// 띄울 도구에 넘길 PATH. 도구가 node 같은 다른 프로그램을 찾을 수 있어야 한다
fn child_path(dirs: &[PathBuf]) -> OsString {
    std::env::join_paths(dirs).unwrap_or_default()
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // ESC [ ... 글자 하나로 끝나는 꾸밈 표시를 건너뛴다
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if c == '\r' {
            continue;
        } else {
            out.push(c);
        }
    }
    out
}

// ---- 띄우기 ----------------------------------------------------------------

/// 앱을 끝내는 중이라 도구를 띄우지 않았을 때의 글
const QUITTING: &str = "앱을 끝내는 중이라 실행하지 않았습니다";

/// 이 앱이 띄운 도구(에이전트 · 검증 명령 · 독립 리뷰)의 프로세스 묶음 표. 도구는 묶음 하나로 띄우므로(`process_group(0)`) 묶음 번호는 그 도구의 번호다.
/// 앱을 끝낼 때(`stop_all_children`) 남은 묶음을 그 도구가 띄운 것까지 모두 끝낸다. 그러지 않으면 앱이 닫힌 뒤에도 에이전트가 남아 폴더의 파일을 고친다
pub struct ChildTable {
    /// (앱을 끝내는 중인지, 도는 묶음 번호)
    inner: Mutex<(bool, Vec<u32>)>,
}

impl ChildTable {
    pub const fn new() -> Self {
        Self { inner: Mutex::new((false, Vec::new())) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (bool, Vec<u32>)> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 앱을 끝내는 중이라 새로 띄우지 않는지
    fn closing(&self) -> bool {
        self.lock().0
    }

    /// 띄운 묶음을 적는다. 그 사이 앱을 끝내기 시작했으면 적지 않고 거짓이다(부르는 쪽이 그 묶음을 바로 끝낸다)
    fn add(&self, pgid: u32) -> bool {
        let mut table = self.lock();
        if table.0 {
            return false;
        }
        table.1.push(pgid);
        true
    }

    fn remove(&self, pgid: u32) {
        self.lock().1.retain(|p| *p != pgid);
    }

    /// 앞으로 띄우지 않게 하고, 적힌 묶음을 모두 끝낸다(그 도구가 띄운 것까지). 끝낸 묶음 수
    fn stop_all(&self) -> usize {
        let groups = {
            let mut table = self.lock();
            table.0 = true;
            std::mem::take(&mut table.1)
        };
        for pgid in &groups {
            kill_group(*pgid);
        }
        groups.len()
    }

    #[cfg(test)]
    fn contains(&self, pgid: u32) -> bool {
        self.lock().1.contains(&pgid)
    }
}

/// 이 앱이 띄운 도구의 묶음(앱 전체에 하나)
static CHILDREN: ChildTable = ChildTable::new();

/// 앱을 끝낼 때: 도는 도구(설계 작업 에이전트 · 구현 에이전트와 검증 명령 · 독립 리뷰)의 묶음을 모두 끝내고, 그 뒤로는 새로 띄우지 않는다. 끝낸 묶음 수
pub fn stop_all_children() -> usize {
    CHILDREN.stop_all()
}

/// 그 묶음(도구와 그 도구가 띄운 것)을 바로 끝낸다
fn kill_group(pgid: u32) {
    #[cfg(unix)]
    let _ = Command::new("/bin/kill").args(["-9", &format!("-{pgid}")]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    #[cfg(not(unix))]
    let _ = pgid;
}

/// 띄운 도구 하나가 표에 있다는 표시. 그 도구를 거둔(끝난) 뒤 버리면 표에서 지운다
struct Tracked {
    table: &'static ChildTable,
    pgid: u32,
}

impl Tracked {
    /// 띄운 도구를 표에 적는다. 그 사이 앱을 끝내기 시작했으면 그 묶음을 바로 끝낸다(앱이 끝난 뒤에 남아 일하지 않게)
    fn new(table: &'static ChildTable, child: &std::process::Child) -> Self {
        let pgid = child.id();
        if !table.add(pgid) {
            kill_group(pgid);
        }
        Self { table, pgid }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.table.remove(self.pgid);
    }
}

/// 도구를 띄우고 표에 적는다. 앱을 끝내는 중이면 띄우지 않는다.
/// 방금 쓴 실행 파일은 잠깐 '쓰는 중'으로 잡혀 있을 수 있다(ETXTBSY: 다른 줄기가 그 사이에 프로그램을 띄우면 생긴다). 조금 기다려 다시 띄운다
fn launch(table: &'static ChildTable, cmd: &mut Command) -> Result<(std::process::Child, Tracked), String> {
    let program = PathBuf::from(cmd.get_program());
    if table.closing() {
        return Err(QUITTING.to_string());
    }
    let mut tries = 0;
    loop {
        match cmd.spawn() {
            Ok(child) => {
                let tracked = Tracked::new(table, &child);
                return Ok((child, tracked));
            }
            Err(err) if err.raw_os_error() == Some(26) && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(format!("실행 파일이 없습니다: {}", program.display())),
            Err(_) => return Err(format!("실행하지 못했습니다: {}", program.display())),
        }
    }
}

pub struct RunOutput {
    pub ok: bool,
    pub code: Option<i32>,
    /// 화면에 보일 출력(꾸밈 표시를 뺀 것). 길면 끝부분만
    pub output: String,
    pub millis: u128,
    pub timed_out: bool,
}

const MAX_OUTPUT: usize = 64 * 1024;

/// 출력을 모으는 그릇과, 다 받았는지 알리는 표시
type Collected = (Arc<Mutex<Vec<u8>>>, Arc<std::sync::atomic::AtomicBool>);

fn collect(mut stream: impl Read + Send + 'static) -> Collected {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (sink, done) = (buffer.clone(), finished.clone());
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stream.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut all = sink.lock().unwrap();
            all.extend_from_slice(&chunk[..n]);
            // 출력이 끝없이 길어도 기억을 다 쓰지 않게 끝부분만 남긴다
            if all.len() > MAX_OUTPUT * 2 {
                let cut = all.len() - MAX_OUTPUT;
                all.drain(..cut);
            }
        }
        done.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    (buffer, finished)
}

/// 도구를 띄워 끝날 때까지 기다린다. 시간이 지나면 그 도구가 띄운 것들까지 함께 끝낸다.
/// 입력은 주지 않는다(도구가 물음을 띄우고 기다리지 않게).
pub fn run(program: &Path, args: &[String], env: &[(String, String)], cwd: &Path, dirs: &[PathBuf], timeout: Duration) -> RunOutput {
    let started = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).env("PATH", child_path(dirs)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // 색과 진행 표시를 끄게 한다
    cmd.env("NO_COLOR", "1").env("TERM", "dumb");
    for (key, value) in env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0); // 한 묶음으로 띄워서, 끝낼 때 딸린 것들도 함께 끝낸다
    }
    let fail = |message: String| RunOutput { ok: false, code: None, output: message, millis: started.elapsed().as_millis(), timed_out: false };
    // 앱을 끝내는 중이면 띄우지 않는다. 띄운 도구는 앱을 끝낼 때 함께 끝낸다(`stop_all_children`)
    let (mut child, tracked) = match launch(&CHILDREN, &mut cmd) {
        Ok(launched) => launched,
        Err(message) => return fail(message),
    };
    let (out, err) = (collect(child.stdout.take().expect("stdout")), collect(child.stderr.take().expect("stderr")));
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() > timeout => {
                timed_out = true;
                #[cfg(unix)]
                let _ = Command::new("/bin/kill").args(["-9", &format!("-{}", child.id())]).status();
                let _ = child.kill();
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => break None,
        }
    };
    // 도구를 거뒀다: 앱을 끝낼 때 끝낼 표에서 뺀다
    drop(tracked);
    // 남은 출력을 마저 받는다. 도구가 띄워 놓고 간 것이 출력을 붙잡고 있을 수 있어서 끝없이 기다리지는 않는다
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(out.1.load(std::sync::atomic::Ordering::SeqCst) && err.1.load(std::sync::atomic::Ordering::SeqCst)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let read = |collected: &Collected| strip_ansi(&String::from_utf8_lossy(&collected.0.lock().unwrap())).trim().to_string();
    let (stdout, stderr) = (read(&out), read(&err));
    let ok = !timed_out && status.is_some_and(|s| s.success());
    // 잘 끝났으면 답만, 아니면 오류 출력도 함께 보인다
    let mut output = if ok || stderr.is_empty() { stdout } else if stdout.is_empty() { stderr } else { format!("{stdout}\n{stderr}") };
    if output.len() > MAX_OUTPUT {
        let mut cut = output.len() - MAX_OUTPUT;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        output = format!("…{}", &output[cut..]);
    }
    RunOutput { ok, code: status.and_then(|s| s.code()), output, millis: started.elapsed().as_millis(), timed_out }
}

/// `run` 과 같되, 출력을 나오는 대로 한 줄씩 넘긴다. 표준 출력 한 줄은 `parse` 로 사건으로 바꾸고, 표준 오류 한 줄은 그대로 보인다(`start_work` 와 같다).
/// `stop` 을 누르거나 시간이 지나면 그 도구가 띄운 것들까지 함께 끝낸다(누른 것은 `stop.is_stopped()` 로 안다. 그때는 `ok` 가 아니다). 이미 눌렀으면 띄우지 않는다.
/// 돌려주는 `output` 은 `run` 과 같은 꼴이다(잘 끝났으면 표준 출력, 아니면 오류 출력도. 길면 끝부분만). [AI 구현+검증]이 에이전트와 검증 명령을 이것으로 돌린다
#[allow(clippy::too_many_arguments)]
pub fn run_streaming(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
    dirs: &[PathBuf],
    timeout: Duration,
    stop: &WorkHandle,
    parse: fn(&str) -> Vec<WorkEvent>,
    on_event: &mut dyn FnMut(WorkEvent),
) -> RunOutput {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc::{RecvTimeoutError, Sender};
    let started = Instant::now();
    // 이미 멈추라고 했으면 띄우지 않는다(멈춘 뒤에 다음 단계의 명령이 잠깐이라도 돌지 않게)
    if stop.is_stopped() {
        return RunOutput { ok: false, code: None, output: String::new(), millis: 0, timed_out: false };
    }
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).env("PATH", child_path(dirs)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.env("NO_COLOR", "1").env("TERM", "dumb");
    for (key, value) in env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0); // 한 묶음으로 띄워서, 멈출 때 딸린 것들도 함께 끝낸다
    }
    let mut fail = |message: String| {
        on_event(WorkEvent::Line(message.clone()));
        RunOutput { ok: false, code: None, output: message, millis: started.elapsed().as_millis(), timed_out: false }
    };
    // 앱을 끝내는 중이면 띄우지 않는다(멈춘 에이전트 뒤의 다시 시도 · 검증 명령도). 띄운 도구는 앱을 끝낼 때 함께 끝낸다
    let (mut child, tracked) = match launch(&CHILDREN, &mut cmd) {
        Ok(launched) => launched,
        Err(message) => return fail(message),
    };
    // 두 줄기가 읽은 줄을 이 줄기로 보낸다(true 면 표준 오류)
    let (tx, rx) = std::sync::mpsc::channel::<(bool, String)>();
    fn read_lines(stream: impl Read + Send + 'static, is_err: bool, tx: Sender<(bool, String)>) {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut raw = Vec::new();
            while reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
                if tx.send((is_err, String::from_utf8_lossy(&raw).trim_end_matches(['\n', '\r']).to_string())).is_err() {
                    break;
                }
                raw.clear();
            }
        });
    }
    if let Some(out) = child.stdout.take() {
        read_lines(out, false, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        read_lines(err, true, tx.clone());
    }
    drop(tx);
    let (mut stdout, mut stderr) = (String::new(), String::new());
    let mut take = |(is_err, line): (bool, String)| {
        let buf = if is_err { &mut stderr } else { &mut stdout };
        buf.push_str(&line);
        buf.push('\n');
        // 출력이 끝없이 길어도 기억을 다 쓰지 않게 끝부분만 남긴다
        if buf.len() > MAX_OUTPUT * 2 {
            let mut cut = buf.len() - MAX_OUTPUT;
            while !buf.is_char_boundary(cut) {
                cut += 1;
            }
            buf.drain(..cut);
        }
        if is_err {
            let shown = strip_ansi(&line);
            if !shown.trim().is_empty() {
                on_event(WorkEvent::Line(clip(&shown)));
            }
        } else {
            for event in parse(&line) {
                on_event(match event {
                    WorkEvent::Line(text) => WorkEvent::Line(clip(&text)),
                    other => other,
                });
            }
        }
    };
    let mut killed = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if stop.is_stopped() || started.elapsed() > timeout => {
                killed = true;
                #[cfg(unix)]
                let _ = Command::new("/bin/kill").args(["-9", &format!("-{}", child.id())]).status();
                let _ = child.kill();
                break child.wait().ok();
            }
            Ok(None) => match rx.recv_timeout(Duration::from_millis(40)) {
                Ok(item) => {
                    take(item);
                    while let Ok(more) = rx.try_recv() {
                        take(more);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                // 출력을 닫고도 아직 끝나지 않았다
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(40)),
            },
            Err(_) => break None,
        }
    };
    // 도구를 거뒀다: 앱을 끝낼 때 끝낼 표에서 뺀다
    drop(tracked);
    // 남은 출력을 마저 넘긴다. 도구가 띄워 놓고 간 것이 출력을 붙잡고 있으면 끝없이 기다리지 않는다
    let deadline = Instant::now() + Duration::from_secs(2);
    while let Ok(item) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        take(item);
    }
    let timed_out = killed && !stop.is_stopped();
    let ok = !killed && status.is_some_and(|s| s.success());
    let (stdout, stderr) = (strip_ansi(&stdout).trim().to_string(), strip_ansi(&stderr).trim().to_string());
    // 잘 끝났으면 답만, 아니면 오류 출력도 함께 보인다(`run` 과 같다)
    let mut output = if ok || stderr.is_empty() { stdout } else if stdout.is_empty() { stderr } else { format!("{stdout}\n{stderr}") };
    if output.len() > MAX_OUTPUT {
        let mut cut = output.len() - MAX_OUTPUT;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        output = format!("…{}", &output[cut..]);
    }
    RunOutput { ok, code: status.and_then(|s| s.code()), output, millis: started.elapsed().as_millis(), timed_out }
}

/// 도구의 출력에서 까닭을 가장 잘 말해 주는 줄을 고른다: 맨 뒤의 오류 줄.
/// 오류를 JSON으로 찍는 도구(Codex)는 그 안의 말만 꺼낸다.
pub fn last_error(output: &str) -> Option<String> {
    let line = output.lines().rev().map(str::trim).find_map(|line| ["ERROR:", "Error:", "error:", "TypeError:", "fatal:"].iter().find_map(|mark| line.strip_prefix(mark).map(|rest| (*mark, rest.trim()))))?;
    let (mark, rest) = line;
    let message = serde_json::from_str::<serde_json::Value>(rest)
        .ok()
        .and_then(|v| v.pointer("/error/message").or_else(|| v.get("message")).and_then(|m| m.as_str()).map(str::to_string))
        .unwrap_or_else(|| if mark == "TypeError:" { format!("TypeError: {rest}") } else { rest.to_string() });
    (!message.is_empty()).then(|| message.chars().take(300).collect())
}

// ---- 찾은 에이전트 ----------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detected {
    pub path: Option<PathBuf>,
    /// `--version` 의 첫 줄
    pub version: String,
    /// 찾았지만 실행이 안 될 때의 까닭
    pub problem: String,
}

/// 에이전트의 실행 파일을 찾고 버전을 물어본다. 자리를 직접 정해 두었으면 그것만 본다.
pub fn detect(def: &AgentDef, settings: &AgentSettings, dirs: &[PathBuf]) -> Detected {
    let custom = settings.path.trim();
    let path = if custom.is_empty() { find_binary(def.binary, dirs) } else { Some(PathBuf::from(custom)).filter(|p| is_executable(p)) };
    let Some(path) = path else {
        return Detected { problem: if custom.is_empty() { String::new() } else { "적어 둔 자리에 실행 파일이 없습니다".into() }, ..Default::default() };
    };
    let cwd = std::env::temp_dir();
    let done = run(&path, &["--version".to_string()], &[], &cwd, dirs, Duration::from_secs(15));
    let version = done.output.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(80).collect::<String>();
    let problem = match (done.ok, done.timed_out) {
        (true, _) => String::new(),
        (false, true) => "버전을 묻는 데 답이 없습니다".into(),
        (false, false) => format!("실행했지만 오류로 끝났습니다: {}", done.output.lines().last().unwrap_or("").chars().take(160).collect::<String>()),
    };
    Detected { path: Some(path), version: if done.ok { version } else { String::new() }, problem }
}

/// 따옴표를 지키며 인자를 나눈다. 예: `--add-dir "/a b" -x`
pub fn split_args(text: &str) -> Result<Vec<String>, String> {
    let (mut out, mut current, mut quote, mut started) = (Vec::new(), String::new(), None::<char>, false);
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => current.push(c),
        }
    }
    if quote.is_some() {
        return Err("덧붙일 인자의 따옴표가 닫히지 않았습니다".into());
    }
    if started || !current.is_empty() {
        out.push(current);
    }
    Ok(out)
}

/// 이 에이전트를 그 연결로 돌릴 수 있는지
pub fn can_route(def: &AgentDef, conn: &Connection) -> bool {
    match def.routing {
        Routing::None => false,
        Routing::ClaudeEnv => conn.wire() == Wire::Anthropic || conn.preset == "ollama",
        // Codex의 --oss 는 이 컴퓨터의 기본 주소에 붙는다
        Routing::CodexOss => matches!((conn.preset.as_str(), conn.base_url.as_str()), ("ollama", "http://localhost:11434" | "http://127.0.0.1:11434") | ("lmstudio", "http://localhost:1234/v1" | "http://127.0.0.1:1234/v1")),
    }
}

pub struct RunPlan {
    pub args: Vec<String>,
    /// 띄울 때만 넘기는 환경 변수. 키가 여기 들어간다(명령 줄에는 싣지 않는다)
    pub env: Vec<(String, String)>,
    /// 화면에 보일 명령. 키는 적지 않는다
    pub display: String,
}

/// 대화 없이 한 번 시키는 명령을 짠다(시험 실행).
/// `llm` 은 에이전트를 돌릴 연결과 그 키. 없으면 에이전트 자신의 로그인을 쓴다.
pub fn plan_run(def: &AgentDef, settings: &AgentSettings, prompt: &str, llm: Option<(&Connection, &str)>) -> Result<RunPlan, String> {
    plan(def, def.run_args, settings, prompt, llm)
}

/// 작업을 맡기는 명령을 짠다. 작업 폴더 안의 파일을 고칠 수 있는 설정이다.
/// `resume` 이 있고 Claude Code 이면 이전 대화(`--resume`)를 이어 간다.
pub fn plan_work(def: &AgentDef, settings: &AgentSettings, prompt: &str, llm: Option<(&Connection, &str)>, resume: Option<&str>) -> Result<RunPlan, String> {
    if def.work_args.is_empty() {
        return Err(format!("{} 에 작업을 맡기는 명령은 아직 지원하지 않습니다. 지시문을 복사해 그 도구에 직접 주십시오", def.label));
    }
    let mut built = plan(def, def.work_args, settings, prompt, llm)?;
    if def.id == "claude"
        && let Some(session_id) = resume.map(str::trim).filter(|s| !s.is_empty())
    {
        built.args.extend(["--resume".to_string(), session_id.to_string()]);
        built.display.push_str(&format!(" --resume {session_id}"));
    }
    Ok(built)
}

/// 코드 구현 저장소(`code`) 작업용 명령을 짠다.
/// 설계 작업과 달리 빌드·테스트 실행이 필요하므로 기본 정책(`WorkspaceWrite`)에서는 Claude Code 에 Bash 도구를 허용한다(격리된 작업 가지에서 실행).
/// 출력은 한 줄에 사건 하나(stream-json)로 받아, 도는 동안 한 일(고친 파일·돌린 명령)을 흘려 보인다(`run_streaming` · `parse_claude_events`).
/// 앱은 이 컴퓨터 설정의 실행 정책을 넘기는 `plan_code_work_with_policy` 를 쓴다
#[cfg_attr(not(test), allow(dead_code))]
pub fn plan_code_work(def: &AgentDef, settings: &AgentSettings, prompt: &str, llm: Option<(&Connection, &str)>) -> Result<RunPlan, String> {
    plan_code_work_with_policy(def, settings, prompt, llm, CodeToolPolicy::WorkspaceWrite)
}

/// 실행 정책(`CodeToolPolicy`)에 맞춰 코드 구현 에이전트 명령을 짠다.
/// `StrictEditOnly` 이면 에이전트의 직접 쉘(Bash) 실행을 차단하고 파일 편집만 허용한다(검증 명령은 앱이 따로 돌린다).
pub fn plan_code_work_with_policy(
    def: &AgentDef,
    settings: &AgentSettings,
    prompt: &str,
    llm: Option<(&Connection, &str)>,
    policy: CodeToolPolicy,
) -> Result<RunPlan, String> {
    if policy == CodeToolPolicy::StrictEditOnly {
        return plan_work(def, settings, prompt, llm, None);
    }
    if def.id == "claude" {
        const CLAUDE_CODE_ARGS: &[&str] = &[
            "-p",
            "{prompt}",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            "acceptEdits",
            "--allowedTools",
            "Read,Edit,Write,Glob,Grep,Bash",
            "--disallowedTools",
            "WebFetch,WebSearch,Task,Agent,Workflow,Skill,CronCreate,CronDelete,RemoteTrigger,SendMessage",
        ];
        return plan_with_extra(def, CLAUDE_CODE_ARGS, settings, prompt, llm, true);
    }
    plan_work(def, settings, prompt, llm, None)
}

/// 이 에이전트에게 실제로 걸리는 코드 구현 도구 범위. 엄격 제한(쉘 제외)은 Claude Code 에만 걸 수 있다:
/// 다른 에이전트는 두 정책 모두 작업 명령 그대로 돈다(`plan_code_work_with_policy`. Codex 는 작업 폴더 샌드박스 안에서 명령을 실행할 수 있다).
/// 확인 창과 실행 기록에 '명령 실행은 막음'이라고 적을지는 이것으로 정한다
pub fn applied_code_policy(def: &AgentDef, policy: CodeToolPolicy) -> CodeToolPolicy {
    if def.id == "claude" { policy } else { CodeToolPolicy::WorkspaceWrite }
}

/// 격리된 임시 폴더에서 읽기 전용 독립 리뷰를 맡기는 명령을 짠다(extra_args 무시로 권한 우회 차단)
pub fn plan_review(def: &AgentDef, settings: &AgentSettings, prompt: &str, llm: Option<(&Connection, &str)>) -> Result<RunPlan, String> {
    if def.review_args.is_empty() {
        return Err(format!("{} 은(는) 읽기 전용 독립 리뷰를 지원하지 않습니다. Claude Code, Codex CLI 또는 LLM 연결을 고르십시오", def.label));
    }
    plan_with_extra(def, def.review_args, settings, prompt, llm, false)
}

fn plan(def: &AgentDef, template: &[&str], settings: &AgentSettings, prompt: &str, llm: Option<(&Connection, &str)>) -> Result<RunPlan, String> {
    plan_with_extra(def, template, settings, prompt, llm, true)
}

fn plan_with_extra(def: &AgentDef, template: &[&str], settings: &AgentSettings, prompt: &str, llm: Option<(&Connection, &str)>, include_extra: bool) -> Result<RunPlan, String> {
    let mut args: Vec<String> = template.iter().map(|a| a.replace("{prompt}", prompt)).collect();
    let mut env: Vec<(String, String)> = Vec::new();
    let mut shown_env: Vec<String> = Vec::new();
    let mut model = settings.model.trim().to_string();
    if let Some((conn, key)) = llm {
        if !can_route(def, conn) {
            return Err(format!("{} 은(는) '{}' 연결로 돌릴 수 없습니다", def.label, conn.label));
        }
        if model.is_empty() {
            model = conn.model.clone();
        }
        match def.routing {
            Routing::ClaudeEnv if conn.preset == "anthropic" => {
                if key.is_empty() {
                    return Err("이 연결에 API 키가 없습니다".into());
                }
                env.push(("ANTHROPIC_API_KEY".into(), key.into()));
                shown_env.push("ANTHROPIC_API_KEY=(키)".into());
            }
            Routing::ClaudeEnv => {
                // 호환 서버와 Ollama: 주소를 바꾸고, 토큰은 Bearer 로 보낸다. 키가 없는 로컬 서버에는 아무 글자나 넣는다(서버가 보지 않는다)
                let token = if key.is_empty() { "local" } else { key };
                env.push(("ANTHROPIC_BASE_URL".into(), conn.base_url.clone()));
                env.push(("ANTHROPIC_AUTH_TOKEN".into(), token.into()));
                env.push(("ANTHROPIC_API_KEY".into(), String::new()));
                shown_env.push(format!("ANTHROPIC_BASE_URL={}", conn.base_url));
                shown_env.push(if key.is_empty() { "ANTHROPIC_AUTH_TOKEN=local".into() } else { "ANTHROPIC_AUTH_TOKEN=(키)".into() });
            }
            Routing::CodexOss => {
                args.extend(["--oss".to_string(), "--local-provider".to_string(), conn.preset.clone()]);
            }
            Routing::None => {}
        }
    }
    if !model.is_empty() && !def.model_flag.is_empty() {
        args.extend([def.model_flag.to_string(), model]);
    }
    if let Some(level) = settings.effort.wire_value() {
        match def.id {
            "codex" => {
                args.extend(["-c".to_string(), format!("model_reasoning_effort=\"{level}\"")]);
            }
            "claude" => {
                env.push(("CLAUDE_CODE_EFFORT_LEVEL".into(), level.into()));
                shown_env.push(format!("CLAUDE_CODE_EFFORT_LEVEL={level}"));
            }
            _ => {}
        }
    }
    if include_extra {
        args.extend(split_args(&settings.extra_args)?);
    }
    // 화면에 보일 명령에서 긴 지시문은 줄여 적는다
    let brief = |a: &String| if a.chars().count() > 80 { format!("{}…", a.chars().take(60).collect::<String>().replace('\n', " ")) } else { a.clone() };
    let quoted: Vec<String> = args.iter().map(brief).map(|a| if a.is_empty() || a.contains(|c: char| c.is_whitespace() || c == '"') { format!("'{a}'") } else { a }).collect();
    let display = [shown_env.join(" "), def.binary.to_string(), quoted.join(" ")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    Ok(RunPlan { args, env, display })
}

/// 시험 실행: 빈 임시 폴더에서 짧은 질문 하나를 시켜 본다. 끝나면 그 폴더를 지운다.
pub fn trial(def: &AgentDef, settings: &AgentSettings, detected: &Detected, llm: Option<(&Connection, &str)>, dirs: &[PathBuf], scratch: &Path, timeout: Duration) -> Result<(RunPlan, RunOutput), String> {
    let program = detected.path.as_ref().ok_or_else(|| format!("{} 의 실행 파일을 찾지 못했습니다", def.label))?;
    let plan = plan_run(def, settings, feedev_core::llm::TEST_PROMPT, llm)?;
    let mut name = [0u8; 8];
    getrandom::fill(&mut name).map_err(|_| "임시 폴더 이름을 만들지 못했습니다".to_string())?;
    let cwd = scratch.join(format!("trial-{}", name.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    std::fs::create_dir_all(&cwd).map_err(|_| "임시 폴더를 만들지 못했습니다".to_string())?;
    let output = run(program, &plan.args, &plan.env, &cwd, dirs, timeout);
    let _ = std::fs::remove_dir_all(&cwd);
    Ok((plan, output))
}

// ---- 같은 폴더에서 두 번 돌지 않게 ------------------------------------------------

/// 지금 에이전트가 일하고 있는 폴더(정규화한 경로)와 무엇이 일하는지
static BUSY_FOLDERS: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

/// 폴더를 맡았다는 표. 버리면(drop) 풀린다. 에이전트가 실제로 끝날 때까지 들고 있는다
pub struct FolderClaim {
    path: PathBuf,
}

impl FolderClaim {
    /// 이 표가 그 폴더(또는 그 바깥 폴더)를 맡았는지. 맡은 폴더 안에서만 일하게 확인할 때 쓴다
    pub fn covers(&self, path: &Path) -> bool {
        normal_path(path).starts_with(&self.path)
    }
}

impl Drop for FolderClaim {
    fn drop(&mut self) {
        if let Ok(mut busy) = BUSY_FOLDERS.lock() {
            busy.retain(|(p, _)| p != &self.path);
        }
    }
}

fn normal_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// 그 폴더(또는 그 안·바깥 폴더)에서 다른 에이전트가 일하고 있으면 무엇이 일하는지
pub fn folder_busy(path: &Path) -> Option<String> {
    let path = normal_path(path);
    BUSY_FOLDERS.lock().ok()?.iter().find(|(p, _)| path.starts_with(p) || p.starts_with(&path)).map(|(_, what)| what.clone())
}

/// 같은 폴더에서 다른 에이전트가 일하고 있을 때의 안내. 화면마다 같은 말을 쓴다
pub fn busy_message(other: &str) -> String {
    format!("이 폴더에서 이미 {other} 이(가) 일하고 있습니다. 그 작업이 끝나거나 멈춘 뒤 다시 실행하십시오")
}

/// 폴더를 맡는다. 이미 다른 에이전트가 그 폴더(또는 그 안·바깥 폴더)에서 일하고 있으면 까닭을 돌려준다
pub fn claim_folder(path: &Path, what: &str) -> Result<FolderClaim, String> {
    let path = normal_path(path);
    let mut busy = BUSY_FOLDERS.lock().map_err(|_| "작업 상태를 확인하지 못했습니다".to_string())?;
    if let Some((_, other)) = busy.iter().find(|(p, _)| path.starts_with(p) || p.starts_with(&path)) {
        return Err(busy_message(other));
    }
    busy.push((path.clone(), what.to_string()));
    Ok(FolderClaim { path })
}

// ---- 외부 모델로 보내기 전 확인 ------------------------------------------------------

/// 이번 앱 실행 동안 '다시 묻지 않기'를 고른 보낼 곳(에이전트 · 연결과 그 주소 · 모델)
static APPROVED_OUTGOING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 작성·구현 에이전트가 지시문과 폴더의 내용을 보내는 곳
#[derive(Debug, Clone, PartialEq)]
pub struct Outgoing {
    pub agent: String,
    /// 공급자. 예: 'Anthropic(에이전트 자체 로그인)', '사내 게이트웨이 연결(https://…)'
    pub provider: String,
    pub model: String,
    /// 이 컴퓨터 밖의 모델 서비스로 나가는지(모르면 나가는 것으로 본다)
    pub external: bool,
    /// 에이전트에게 주는 권한
    pub permissions: String,
    /// '이 세션 동안 다시 묻지 않기'를 기억하는 열쇠(에이전트 · 연결 · 연결의 종류와 주소 · 모델 · 용도)
    pub key: String,
}

/// 그 에이전트를 그 설정·연결로 돌릴 때 무엇이 어디로 나가는지. `code_work` 는 구현 파이프라인(명령 실행 허용)
pub fn outgoing(def: &AgentDef, settings: &AgentSettings, conn: Option<&Connection>, code_work: bool) -> Outgoing {
    let model = if !settings.model.trim().is_empty() {
        settings.model.trim().to_string()
    } else {
        conn.map(|c| c.model.trim().to_string()).filter(|m| !m.is_empty()).unwrap_or_else(|| "에이전트 기본 모델".into())
    };
    let (provider, external) = match conn {
        Some(c) => (format!("{} 연결({})", c.label, c.base_url), !c.is_local()),
        None if def.routing == Routing::None => (format!("{}(에이전트 자체 설정 · 외부일 수 있음)", def.maker), true),
        None => (format!("{}(에이전트 자체 로그인)", def.maker), true),
    };
    let permissions = match (def.id, code_work) {
        ("claude", false) => "작업 폴더 안의 파일 읽기·고치기 자동 승인 · 명령 실행과 웹 접근은 막음",
        ("claude", true) => "코드 폴더 안의 파일 읽기·고치기 자동 승인 · 빌드·시험 명령 실행 허용",
        ("codex", _) => "작업 폴더 안에서만 쓰기(workspace-write 샌드박스)",
        ("gemini", _) => "모든 동작 자동 승인(--yolo)",
        ("cline", _) => "승인 없이 진행(-y)",
        ("aider", _) => "모든 변경 자동 승인(--yes)",
        _ => "에이전트 설정을 따름",
    };
    // 연결의 종류와 주소도 넣는다: [LLM 연결]에서 같은 연결(같은 id)을 다른 주소로 고치면 보낼 곳이 바뀐 것이라 다시 묻는다
    let key = format!("{}|{}|{}|{}|{}", def.id, conn.map(|c| c.id.as_str()).unwrap_or(""), conn.map(destination_of).unwrap_or_default(), model, if code_work { "code" } else { "design" });
    Outgoing { agent: def.label.to_string(), provider, model, external, permissions: permissions.into(), key }
}

/// '다시 묻지 않기' 열쇠에 넣을 연결의 보낼 곳: 종류와 주소. 같은 주소를 달리 적은 것(앞뒤 빈칸 · 끝 빗금 · scheme 과 호스트의 대소문자)은 같은 곳으로 본다
fn destination_of(conn: &Connection) -> String {
    let url = conn.base_url.trim().trim_end_matches('/');
    let address = match url.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_once('/').map_or((rest, ""), |(host, path)| (host, path));
            let path = if path.is_empty() { String::new() } else { format!("/{path}") };
            format!("{}://{}{path}", scheme.to_ascii_lowercase(), host.to_ascii_lowercase())
        }
        None => url.to_ascii_lowercase(),
    };
    format!("{}@{address}", conn.preset.trim())
}

/// 이번 앱 실행 동안 다시 묻지 않기로 한 보낼 곳인지
pub fn outgoing_approved(key: &str) -> bool {
    APPROVED_OUTGOING.lock().is_ok_and(|keys| keys.iter().any(|k| k == key))
}

/// 이번 앱 실행 동안 그 보낼 곳은 다시 묻지 않는다(앱을 다시 열면 다시 묻는다)
pub fn approve_outgoing(key: &str) {
    if let Ok(mut keys) = APPROVED_OUTGOING.lock()
        && !keys.iter().any(|k| k == key)
    {
        keys.push(key.to_string());
    }
}

/// 실행 기록에 남길 승인. 외부로 나가지 않으면 없다. `context` 는 확인 창에 보인(보냈을) 맥락 요약,
/// `earlier` 는 이 세션 동안 다시 묻지 않기로 앞서 승인해 이번에는 묻지 않았는지다. 승인한 사람은 서버가 로그인한 사람으로 적는다
pub fn run_approval(o: &Outgoing, folder: &Path, context: &[String], earlier: bool) -> Option<feedev_core::RunApproval> {
    if !o.external {
        return None;
    }
    let how = if earlier { " · 이 세션 동안 다시 묻지 않기로 앞서 승인함" } else { "" };
    let text = format!("{} · {} · {} · 권한: {} · 폴더: {} · 보낸 맥락: {}{how}", o.agent, o.model, o.provider, o.permissions, folder.display(), context.join(" · "));
    Some(feedev_core::RunApproval { approved_by: String::new(), approved_at: chrono::Utc::now().to_rfc3339(), provider: o.provider.clone(), external: true, text: text.chars().take(2000).collect() })
}

// ---- 작업 맡기기: 출력을 나오는 대로 받는다 -------------------------------------

pub enum WorkEvent {
    /// 화면에 보일 한 줄
    Line(String),
    /// 에이전트가 알려 준 세션 ID · 모델 · 비용 · 턴 수
    Meta {
        session_id: Option<String>,
        model: Option<String>,
        cost_usd: Option<f64>,
        turns: Option<i32>,
    },
    /// 에이전트가 마지막에 남긴 답(한 일 · 확인하지 못한 것). 여러 번 오면 마지막 것을 쓴다
    Final(String),
    Done {
        ok: bool,
        code: Option<i32>,
        millis: u128,
        /// 사용자가 멈췄거나 시간이 다 됐다
        stopped: bool,
    },
}

/// 돌고 있는 작업을 멈추는 손잡이. 새로 만들면(`default`) 아직 멈추지 않은 손잡이다(`run_streaming` 에 넘긴다)
#[derive(Clone, Debug, Default)]
pub struct WorkHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl WorkHandle {
    pub fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 멈추라고 했는지
    pub fn is_stopped(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::SeqCst)
    }
}

const MAX_LINE: usize = 1200;

fn clip(line: &str) -> String {
    if line.chars().count() > MAX_LINE { format!("{}…", line.chars().take(MAX_LINE).collect::<String>()) } else { line.to_string() }
}

/// 에이전트를 띄우고 출력을 한 줄씩 보낸다. 멈추라고 하거나 시간이 지나면 그 도구가 띄운 것들까지 함께 끝낸다.
/// `parse` 는 도구의 출력 한 줄을 `WorkEvent` 목록으로 바꾼다.
/// `claim` 은 그 폴더를 맡았다는 표다. 도구가 실제로 끝날 때까지 들고 있다가 놓는다(화면이 먼저 사라져도 같은 폴더에 새로 띄우지 못한다)
pub fn start_work(
    program: PathBuf,
    plan: RunPlan,
    cwd: PathBuf,
    dirs: Vec<PathBuf>,
    timeout: Duration,
    parse: fn(&str) -> Vec<WorkEvent>,
    claim: Option<FolderClaim>,
) -> (async_channel::Receiver<WorkEvent>, WorkHandle) {
    use std::io::{BufRead, BufReader};
    let (tx, rx) = async_channel::unbounded::<WorkEvent>();
    let handle = WorkHandle { stop: Arc::new(std::sync::atomic::AtomicBool::new(false)) };
    let stop = handle.stop.clone();
    std::thread::spawn(move || {
        let claim_guard = claim;
        let started = Instant::now();
        let mut cmd = Command::new(&program);
        cmd.args(&plan.args).current_dir(&cwd).env("PATH", child_path(&dirs)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.env("NO_COLOR", "1").env("TERM", "dumb");
        for (key, value) in &plan.env {
            cmd.env(key, value);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        // 앱을 끝내는 중이면 띄우지 않는다. 띄운 도구는 앱을 끝낼 때 함께 끝낸다(`stop_all_children`)
        let (mut child, tracked) = match launch(&CHILDREN, &mut cmd) {
            Ok(launched) => launched,
            Err(message) => {
                let _ = tx.send_blocking(WorkEvent::Line(message));
                drop(claim_guard);
                let _ = tx.send_blocking(WorkEvent::Done { ok: false, code: None, millis: 0, stopped: false });
                return;
            }
        };
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            let tx = tx.clone();
            readers.push(std::thread::spawn(move || {
                let mut reader = BufReader::new(out);
                let mut raw = Vec::new();
                while reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
                    for event in parse(String::from_utf8_lossy(&raw).trim_end()) {
                        let event = match event {
                            WorkEvent::Line(line) => WorkEvent::Line(clip(&line)),
                            other => other,
                        };
                        let _ = tx.send_blocking(event);
                    }
                    raw.clear();
                }
            }));
        }
        if let Some(err) = child.stderr.take() {
            let tx = tx.clone();
            readers.push(std::thread::spawn(move || {
                let mut reader = BufReader::new(err);
                let mut raw = Vec::new();
                while reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
                    let line = strip_ansi(String::from_utf8_lossy(&raw).trim_end());
                    if !line.trim().is_empty() {
                        let _ = tx.send_blocking(WorkEvent::Line(clip(&line)));
                    }
                    raw.clear();
                }
            }));
        }
        let mut stopped = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if stop.load(std::sync::atomic::Ordering::SeqCst) || started.elapsed() > timeout => {
                    stopped = true;
                    #[cfg(unix)]
                    let _ = Command::new("/bin/kill").args(["-9", &format!("-{}", child.id())]).status();
                    let _ = child.kill();
                    break child.wait().ok();
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(60)),
                Err(_) => break None,
            }
        };
        // 도구를 거뒀다: 앱을 끝낼 때 끝낼 표에서 뺀다
        drop(tracked);
        // 남은 출력을 마저 보낸다. 도구가 띄워 놓고 간 것이 출력을 붙잡고 있으면 끝없이 기다리지 않는다
        let deadline = Instant::now() + Duration::from_secs(2);
        while readers.iter().any(|r| !r.is_finished()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let ok = !stopped && status.is_some_and(|s| s.success());
        // 도구가 끝났으니 폴더를 놓는다(끝났다는 알림을 받은 화면이 바로 다시 띄울 수 있게 알림보다 먼저)
        drop(claim_guard);
        let _ = tx.send_blocking(WorkEvent::Done { ok, code: status.and_then(|s| s.code()), millis: started.elapsed().as_millis(), stopped });
    });
    (rx, handle)
}

/// 도구의 출력 한 줄을 그대로 보인다(꾸밈 표시만 뺀다)
pub fn render_plain(line: &str) -> Vec<String> {
    let line = strip_ansi(line);
    if line.trim().is_empty() { vec![] } else { vec![line] }
}

/// Claude Code 의 사건 한 줄(stream-json)을 사람이 읽는 줄로 바꾼다: 한 말, 쓴 도구, 끝난 결과.
/// 사건이 아닌 줄은 그대로 보인다.
pub fn render_claude(line: &str) -> Vec<String> {
    use serde_json::Value;
    let Ok(v) = serde_json::from_str::<Value>(line) else { return render_plain(line) };
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    // 도구에 준 것에서 무엇을 다루는지 알 수 있는 값 하나
    let about = |input: &Value| ["file_path", "path", "pattern", "command", "description", "query"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).map(|s| s.chars().take(140).collect::<String>()).unwrap_or_default();
    match v.get("type").and_then(Value::as_str) {
        Some("system") if v.get("subtype").and_then(Value::as_str) == Some("init") => vec![format!("시작 · 모델 {}", text(&v, "model"))],
        Some("assistant") => v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .flat_map(|b| match b.get("type").and_then(Value::as_str) {
                        Some("text") => text(b, "text").lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>(),
                        Some("tool_use") => vec![format!("· {} {}", text(b, "name"), about(b.get("input").unwrap_or(&Value::Null))).trim_end().to_string()],
                        _ => vec![],
                    })
                    .collect()
            })
            .unwrap_or_default(),
        // 도구가 실패했을 때만 알린다(성공한 결과는 길어서 보이지 않는다)
        Some("user") => v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result") && b.get("is_error").and_then(Value::as_bool) == Some(true))
                    .map(|b| {
                        let why = match b.get("content") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(" "),
                            _ => String::new(),
                        };
                        format!("  ↳ 실패: {}", why.lines().next().unwrap_or("").chars().take(200).collect::<String>())
                    })
                    .collect()
            })
            .unwrap_or_default(),
        Some("result") => {
            let turns = v.get("num_turns").and_then(Value::as_u64).unwrap_or(0);
            let secs = v.get("duration_ms").and_then(Value::as_f64).unwrap_or(0.0) / 1000.0;
            let cost = v.get("total_cost_usd").and_then(Value::as_f64).map(|c| format!(" · ${c:.2}")).unwrap_or_default();
            let failed = v.get("is_error").and_then(Value::as_bool) == Some(true);
            let mut lines = vec![format!("{} · {turns}턴 · {secs:.0}초{cost}", if failed { "오류로 끝남" } else { "끝남" })];
            if failed {
                lines.push(text(&v, "result").chars().take(600).collect());
            }
            lines
        }
        _ => vec![],
    }
}

/// Claude Code 사건 줄에서 화면 줄 + 메타데이터(세션 ID, 모델, 비용, 턴 수)를 함께 뽑는다
pub fn parse_claude_events(line: &str) -> Vec<WorkEvent> {
    use serde_json::Value;
    let mut events: Vec<WorkEvent> = render_claude(line).into_iter().map(WorkEvent::Line).collect();
    if let Ok(v) = serde_json::from_str::<Value>(line) {
        let str_opt = |key: &str| v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        match v.get("type").and_then(Value::as_str) {
            Some("system") if v.get("subtype").and_then(Value::as_str) == Some("init") => {
                let session_id = str_opt("session_id");
                let model = str_opt("model");
                if session_id.is_some() || model.is_some() {
                    events.push(WorkEvent::Meta { session_id, model, cost_usd: None, turns: None });
                }
            }
            Some("result") => {
                let session_id = str_opt("session_id");
                let cost_usd = v.get("total_cost_usd").and_then(Value::as_f64);
                let turns = v.get("num_turns").and_then(Value::as_i64).map(|n| n as i32);
                if session_id.is_some() || cost_usd.is_some() || turns.is_some() {
                    events.push(WorkEvent::Meta { session_id, model: None, cost_usd, turns });
                }
                // 잘 끝났으면 마지막 답(한 일 · 확인하지 못한 것)을 따로 남긴다
                if v.get("is_error").and_then(Value::as_bool) != Some(true)
                    && let Some(answer) = str_opt("result")
                {
                    events.push(WorkEvent::Final(final_answer(&answer)));
                }
            }
            _ => {}
        }
    }
    events
}

/// Codex CLI (`--json`) 의 JSONL 사건을 화면 줄과 메타데이터로 바꾼다. JSON 이 아닌 줄은 그대로 보인다
pub fn parse_codex_events(line: &str) -> Vec<WorkEvent> {
    use serde_json::Value;
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return render_plain(line).into_iter().map(WorkEvent::Line).collect();
    };
    let mut events = Vec::new();
    match v.get("type").and_then(Value::as_str) {
        Some("thread.started") => {
            let sid = v.get("thread_id").and_then(Value::as_str).map(str::to_string);
            events.push(WorkEvent::Line("시작 · Codex".into()));
            if sid.is_some() {
                events.push(WorkEvent::Meta { session_id: sid, model: None, cost_usd: None, turns: None });
            }
        }
        Some("item.completed") => {
            if let Some(item) = v.get("item") {
                match item.get("type").and_then(Value::as_str) {
                    Some("agent_message") => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            for l in text.lines().filter(|l| !l.trim().is_empty()) {
                                events.push(WorkEvent::Line(l.to_string()));
                            }
                            // 마지막 메시지가 마지막 답이다(앞의 것은 뒤의 것이 덮는다)
                            if !text.trim().is_empty() {
                                events.push(WorkEvent::Final(final_answer(text)));
                            }
                        }
                    }
                    Some("command_execution") => {
                        let cmd = item.get("command").and_then(Value::as_str).unwrap_or("");
                        events.push(WorkEvent::Line(format!("· 명령 {}", cmd.chars().take(140).collect::<String>())));
                    }
                    Some("file_change") => {
                        let paths: Vec<&str> = item.get("changes").and_then(Value::as_array).map(|a| a.iter().filter_map(|c| c.get("path").and_then(Value::as_str)).collect()).unwrap_or_default();
                        let detail = if paths.is_empty() { "파일 수정".to_string() } else { paths.join(", ") };
                        events.push(WorkEvent::Line(format!("· 파일 변경 {detail}")));
                    }
                    _ => {}
                }
            }
        }
        Some("turn.completed") => {
            events.push(WorkEvent::Meta { session_id: None, model: None, cost_usd: None, turns: Some(1) });
            events.push(WorkEvent::Line("턴 완료".into()));
        }
        Some("error") | Some("turn.failed") => {
            let msg = v.pointer("/error/message").or_else(|| v.get("message")).and_then(Value::as_str).unwrap_or("오류");
            events.push(WorkEvent::Line(format!("오류: {msg}")));
        }
        _ => {}
    }
    events
}

/// 마지막 답은 실행 기록에 따로 남기므로 너무 길면 자른다
const MAX_FINAL: usize = 4000;

fn final_answer(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() > MAX_FINAL { format!("{}…", text.chars().take(MAX_FINAL).collect::<String>()) } else { text.to_string() }
}

pub fn parse_plain_events(line: &str) -> Vec<WorkEvent> {
    render_plain(line).into_iter().map(WorkEvent::Line).collect()
}

/// 그 에이전트의 출력을 사건으로 읽는 방법
pub fn event_parser(agent: &str) -> fn(&str) -> Vec<WorkEvent> {
    match agent {
        "claude" => parse_claude_events,
        "codex" => parse_codex_events,
        _ => parse_plain_events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feedev_core::llm::ReasoningEffort;

    fn conn(preset: &str, base: &str, model: &str) -> Connection {
        Connection { id: "c".into(), preset: preset.into(), label: "시험 연결".into(), base_url: base.into(), model: model.into(), context_window: 0, timeout_secs: 0 }
    }

    /// 인자와 환경 변수를 그대로 찍어 주는 가짜 도구를 만든다
    fn fake_tool(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-agents-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn dirs_with(dir: &Path) -> Vec<PathBuf> {
        vec![dir.to_path_buf(), PathBuf::from("/usr/bin"), PathBuf::from("/bin")]
    }

    #[test]
    fn every_agent_has_a_prompt_slot_and_unique_id() {
        for def in AGENTS {
            assert_eq!(def.run_args.iter().filter(|a| a.contains("{prompt}")).count(), 1, "{}", def.id);
            assert_eq!(AGENTS.iter().filter(|a| a.id == def.id).count(), 1, "{}", def.id);
            assert!(def.docs.starts_with("https://") && !def.install.is_empty() && agent(def.id).is_some());
        }
    }

    #[test]
    fn finds_tools_and_reads_versions() {
        let dir = fresh("detect");
        fake_tool(&dir, "claude", r#"[ "$1" = "--version" ] && printf '\033[32m9.9.9 (Fake Code)\033[0m\n'"#);
        let found = detect(agent("claude").unwrap(), &AgentSettings::default(), &dirs_with(&dir));
        assert_eq!((found.path.as_deref(), found.version.as_str(), found.problem.as_str()), (Some(dir.join("claude").as_path()), "9.9.9 (Fake Code)", ""));
        // 없는 도구
        assert_eq!(detect(agent("codex").unwrap(), &AgentSettings::default(), &dirs_with(&dir)), Detected::default());
        // 자리를 직접 정했는데 거기 없으면 그렇게 알린다(다른 자리에서 찾은 것을 대신 쓰지 않는다)
        let wrong = AgentSettings { path: dir.join("nope").to_string_lossy().into_owned(), ..Default::default() };
        assert_eq!(detect(agent("claude").unwrap(), &wrong, &dirs_with(&dir)).problem, "적어 둔 자리에 실행 파일이 없습니다");
        // 실행은 되지만 오류로 끝나는 도구
        fake_tool(&dir, "gemini", "echo 'node: not found' >&2; exit 127");
        let broken = detect(agent("gemini").unwrap(), &AgentSettings::default(), &dirs_with(&dir));
        assert!(broken.path.is_some() && broken.version.is_empty() && broken.problem.contains("node: not found"), "{broken:?}");
        // 실행 권한이 없는 파일은 도구로 보지 않는다
        std::fs::write(dir.join("aider"), "x").unwrap();
        assert!(find_binary("aider", &dirs_with(&dir)).is_none());
    }

    #[test]
    fn claude_runs_with_no_tools_and_takes_a_connection_through_env() {
        let def = agent("claude").unwrap();
        let own = plan_run(def, &AgentSettings::default(), "질문", None).unwrap();
        assert_eq!(own.args, ["-p", "질문", "--output-format", "text", "--tools", ""]);
        assert!(own.env.is_empty());
        assert_eq!(own.display, "claude -p 질문 --output-format text --tools ''");

        // Anthropic에 바로: 키만 넘긴다. 키는 화면에 적지 않는다
        let direct = plan_run(def, &AgentSettings::default(), "q", Some((&conn("anthropic", "https://api.anthropic.com", "claude-opus-5-5"), "sk-ant-secret"))).unwrap();
        assert_eq!(direct.env, [("ANTHROPIC_API_KEY".to_string(), "sk-ant-secret".to_string())]);
        assert_eq!(&direct.args[direct.args.len() - 2..], ["--model", "claude-opus-5-5"]);
        assert!(!direct.display.contains("sk-ant-secret") && direct.display.starts_with("ANTHROPIC_API_KEY=(키) claude "));
        assert!(plan_run(def, &AgentSettings::default(), "q", Some((&conn("anthropic", "https://api.anthropic.com", "m"), ""))).is_err(), "키 없는 Anthropic 연결");

        // 이 컴퓨터의 Ollama: 주소를 바꾸고, 서버가 보지 않는 토큰을 채운다
        let local = plan_run(def, &AgentSettings::default(), "q", Some((&conn("ollama", "http://localhost:11434", "qwen3-coder"), ""))).unwrap();
        assert_eq!(local.env, [("ANTHROPIC_BASE_URL".to_string(), "http://localhost:11434".to_string()), ("ANTHROPIC_AUTH_TOKEN".to_string(), "local".to_string()), ("ANTHROPIC_API_KEY".to_string(), String::new())]);
        assert!(local.args.ends_with(&["--model".to_string(), "qwen3-coder".to_string()]));
        // 에이전트에 정해 둔 모델이 연결의 모델보다 먼저다
        let pinned = AgentSettings { model: "sonnet".into(), extra_args: "--add-dir \"/tmp/a b\" --verbose".into(), ..Default::default() };
        let plan = plan_run(def, &pinned, "q", Some((&conn("anthropic-compatible", "https://gw.corp.example", "x"), "gw-key"))).unwrap();
        assert!(plan.args.ends_with(&["--model".to_string(), "sonnet".to_string(), "--add-dir".to_string(), "/tmp/a b".to_string(), "--verbose".to_string()]), "{:?}", plan.args);
        assert!(plan.env.contains(&("ANTHROPIC_AUTH_TOKEN".to_string(), "gw-key".to_string())) && !plan.display.contains("gw-key"));
        // 방식이 다른 연결로는 돌리지 않는다
        assert!(plan_run(def, &AgentSettings::default(), "q", Some((&conn("openai", "https://api.openai.com/v1", "m"), "k"))).is_err());
    }

    #[test]
    fn codex_uses_local_models_only_at_their_default_address() {
        let def = agent("codex").unwrap();
        let plan = plan_run(def, &AgentSettings::default(), "q", Some((&conn("ollama", "http://localhost:11434", "llama3.2"), ""))).unwrap();
        assert_eq!(plan.args, ["exec", "--skip-git-repo-check", "--sandbox", "read-only", "--ephemeral", "q", "--oss", "--local-provider", "ollama", "-m", "llama3.2"]);
        assert!(can_route(def, &conn("lmstudio", "http://localhost:1234/v1", "m")));
        assert!(!can_route(def, &conn("ollama", "http://192.168.0.9:11434", "m")), "다른 컴퓨터의 Ollama는 --oss 로 못 쓴다");
        assert!(!can_route(agent("opencode").unwrap(), &conn("ollama", "http://localhost:11434", "m")));
        assert!(split_args("a 'b c' \"d e\" ''").unwrap() == ["a", "b c", "d e", ""] && split_args("'열린 따옴표").is_err());
    }

    #[test]
    fn trial_runs_in_an_empty_folder_with_the_key_in_env_only() {
        let dir = fresh("trial");
        // 받은 인자, 키가 환경 변수로 왔는지, 지금 폴더가 비었는지를 찍는다
        fake_tool(&dir, "claude", r#"[ "$1" = "--version" ] && { echo 1.0.0; exit 0; }
echo "args:$*"; echo "key:${ANTHROPIC_API_KEY}"; echo "files:$(ls -A | wc -l | tr -d ' ')"; echo "stdin:$(cat | wc -c | tr -d ' ')""#);
        let def = agent("claude").unwrap();
        let dirs = dirs_with(&dir);
        let found = detect(def, &AgentSettings::default(), &dirs);
        let scratch = dir.join("scratch");
        let (plan, done) = trial(def, &AgentSettings::default(), &found, Some((&conn("anthropic", "https://api.anthropic.com", "claude-opus-5-5"), "sk-ant-trial")), &dirs, &scratch, Duration::from_secs(10)).unwrap();
        assert!(done.ok && done.code == Some(0), "{}", done.output);
        assert!(done.output.contains("key:sk-ant-trial") && done.output.contains("files:0") && done.output.contains("stdin:0"), "{}", done.output);
        assert!(done.output.contains("--model claude-opus-5-5") && !plan.display.contains("sk-ant-trial"));
        assert!(!plan.args.iter().any(|a| a.contains("sk-ant-trial")), "키는 명령 인자에 싣지 않는다");
        assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0, "시험 폴더는 지운다");
        // 찾지 못한 에이전트는 시험할 수 없다
        assert!(trial(agent("codex").unwrap(), &AgentSettings::default(), &Detected::default(), None, &dirs, &scratch, Duration::from_secs(1)).is_err());
    }

    fn events(rx: async_channel::Receiver<WorkEvent>) -> (Vec<String>, Option<String>, Option<f64>, Option<i32>, bool, bool) {
        let mut lines = Vec::new();
        let (mut sid, mut cost, mut turns) = (None, None, None);
        loop {
            match rx.recv_blocking().expect("끝났다는 알림") {
                WorkEvent::Line(line) => lines.push(line),
                WorkEvent::Meta { session_id, cost_usd, turns: t, .. } => {
                    if session_id.is_some() {
                        sid = session_id;
                    }
                    if cost_usd.is_some() {
                        cost = cost_usd;
                    }
                    if t.is_some() {
                        turns = t;
                    }
                }
                WorkEvent::Final(_) => {}
                WorkEvent::Done { ok, stopped, .. } => return (lines, sid, cost, turns, ok, stopped),
            }
        }
    }

    #[test]
    fn work_runs_in_the_project_folder_and_streams_readable_lines() {
        let dir = fresh("work");
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        // 가짜 claude: 받은 인자와 폴더를 사건 줄로 찍고, 파일 하나를 고친다
        let tool = fake_tool(
            &dir,
            "claude",
            r#"echo '{"type":"system","subtype":"init","session_id":"sess-abc","model":"fake-model"}'
echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"cwd=$(pwd -P) key=$ANTHROPIC_API_KEY args=$*\"},{\"type\":\"tool_use\",\"name\":\"Edit\",\"input\":{\"file_path\":\"design/model.json\"}}]}}"
echo edited > touched.txt
echo '{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"Permission denied: Bash"}]}}'
echo '{"type":"user","message":{"content":[{"type":"tool_result","content":"아주 긴 성공 결과"}]}}'
echo 'warning on stderr' >&2
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"sess-abc","num_turns":3,"duration_ms":4200,"total_cost_usd":0.1234,"result":"done"}'"#,
        );
        let def = agent("claude").unwrap();
        let plan = plan_work(def, &AgentSettings::default(), "한 줄 지시", Some((&conn("anthropic", "https://api.anthropic.com", "claude-opus-5-5"), "sk-secret")), Some("prev-sid")).unwrap();
        assert!(plan.args.contains(&"acceptEdits".to_string()) && plan.args.contains(&"stream-json".to_string()));
        assert!(plan.args.windows(2).any(|w| w == ["--resume", "prev-sid"]), "{:?}", plan.args);
        assert!(plan.args.contains(&"Read,Edit,Write,Glob,Grep".to_string()), "{:?}", plan.args);
        // 명령 실행과 다른 에이전트 띄우기는 빼 둔다
        let blocked = &plan.args[plan.args.iter().position(|a| a == "--disallowedTools").unwrap() + 1];
        assert!(blocked.split(',').any(|t| t == "Bash") && blocked.split(',').any(|t| t == "Task"), "{blocked}");
        assert!(!plan.display.contains("sk-secret") && plan.display.contains("claude -p"));
        let (rx, _handle) = start_work(tool, plan, project.clone(), dirs_with(&dir), Duration::from_secs(20), event_parser("claude"), None);
        let (lines, sid, cost, turns, ok, stopped) = events(rx);
        assert!(ok && !stopped, "{lines:?}");
        assert_eq!(sid.as_deref(), Some("sess-abc"));
        assert_eq!(turns, Some(3));
        assert!(cost.is_some_and(|c| (c - 0.1234).abs() < 1e-6));
        // 표준 오류는 다른 실행 줄기에서 읽으므로 그 줄의 자리는 정해져 있지 않다. 표준 출력에서 온 줄의 차례만 본다
        let from_stdout: Vec<&String> = lines.iter().filter(|l| l.as_str() != "warning on stderr").collect();
        assert_eq!(from_stdout[0], "시작 · 모델 fake-model");
        let real = project.canonicalize().unwrap();
        assert!(lines.iter().any(|l| l.contains(&format!("cwd={}", real.display())) && l.contains("key=sk-secret") && l.contains("--permission-mode acceptEdits")), "{lines:?}");
        assert!(lines.contains(&"· Edit design/model.json".to_string()), "{lines:?}");
        assert!(lines.contains(&"  ↳ 실패: Permission denied: Bash".to_string()), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("아주 긴 성공 결과")));
        assert!(lines.contains(&"warning on stderr".to_string()));
        assert_eq!(from_stdout.last().unwrap().as_str(), "끝남 · 3턴 · 4초 · $0.12");
        assert_eq!(std::fs::read_to_string(project.join("touched.txt")).unwrap().trim(), "edited");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn work_can_be_stopped_and_all_agents_have_work_plans_and_review_is_read_only() {
        let dir = fresh("stop");
        let tool = fake_tool(&dir, "codex", "echo started; sleep 30; echo never");
        let plan = plan_work(agent("codex").unwrap(), &AgentSettings::default(), "지시", None, None).unwrap();
        assert!(plan.args.windows(2).any(|w| w == ["--sandbox", "workspace-write"]) && plan.args.contains(&"--json".to_string()));
        let (rx, handle) = start_work(tool, plan, dir.clone(), dirs_with(&dir), Duration::from_secs(60), event_parser("codex"), None);
        assert!(matches!(rx.recv_blocking().unwrap(), WorkEvent::Line(l) if l == "started"));
        let begun = Instant::now();
        handle.stop();
        let (lines, _, _, _, ok, stopped) = events(rx);
        assert!(!ok && stopped && begun.elapsed() < Duration::from_secs(5), "{lines:?}");
        assert!(!lines.contains(&"never".to_string()));
        // 여섯 에이전트 모두 작업 명령이 준비되어 있다
        for id in ["claude", "codex", "opencode", "gemini", "cline", "aider"] {
            assert!(plan_work(agent(id).unwrap(), &AgentSettings::default(), "지시", None, None).is_ok(), "{id}");
        }
        // 읽기 전용 독립 리뷰는 Claude Code와 Codex만 지원한다
        let claude_rev = plan_review(agent("claude").unwrap(), &AgentSettings::default(), "리뷰", None).unwrap();
        assert!(claude_rev.args.contains(&"Read,Glob,Grep".to_string()));
        let codex_rev = plan_review(agent("codex").unwrap(), &AgentSettings::default(), "리뷰", None).unwrap();
        assert!(codex_rev.args.windows(2).any(|w| w == ["--sandbox", "read-only"]));
        assert!(plan_review(agent("opencode").unwrap(), &AgentSettings::default(), "리뷰", None).is_err());
        // 없는 실행 파일
        let plan = plan_work(agent("codex").unwrap(), &AgentSettings::default(), "지시", None, None).unwrap();
        let (rx, _) = start_work(dir.join("없는-도구"), plan, dir.clone(), dirs_with(&dir), Duration::from_secs(5), parse_plain_events, None);
        let (lines, _, _, _, ok, _) = events(rx);
        assert!(!ok && lines[0].starts_with("실행 파일이 없습니다"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stream_lines_that_are_not_events_are_shown_as_they_are() {
        assert_eq!(render_claude("그냥 글자"), ["그냥 글자"]);
        assert!(render_claude(r#"{"type":"stream_event"}"#).is_empty());
        assert_eq!(render_claude(r#"{"type":"result","is_error":true,"num_turns":1,"duration_ms":900,"result":"Credit balance is too low"}"#), ["오류로 끝남 · 1턴 · 1초", "Credit balance is too low"]);
        assert_eq!(render_plain("\u{1b}[31m빨강\u{1b}[0m"), ["빨강"]);
        assert!(render_plain("   ").is_empty());
    }

    #[test]
    fn the_telling_error_line_is_picked_out() {
        // Codex가 실제로 찍은 꼴: 같은 오류를 두 번, JSON으로
        let codex = "hook: UserPromptSubmit Completed\nERROR: {\"type\":\"error\",\"status\":400,\"error\":{\"type\":\"invalid_request_error\",\"message\":\"The 'gpt-6-astra' model requires a newer version of Codex.\"}}";
        assert_eq!(last_error(codex).as_deref(), Some("The 'gpt-6-astra' model requires a newer version of Codex."));
        // OpenCode가 실제로 찍은 꼴: 뒤쪽의 더 구체적인 줄을 고른다
        let opencode = "Error: Unexpected error, check log file at /x.log for more details\n\nTypeError: fn3 is not a function.\n      at src/plugin/index.ts:45:28";
        assert_eq!(last_error(opencode).as_deref(), Some("TypeError: fn3 is not a function."));
        assert_eq!(last_error("Not logged in\nerror: please run login"), Some("please run login".to_string()));
        assert_eq!(last_error("OK"), None);
    }

    #[test]
    fn one_agent_per_folder_until_the_tool_really_ends() {
        let dir = fresh("claim");
        let design = dir.join("ws");
        std::fs::create_dir_all(design.join("design")).unwrap();
        let first = claim_folder(&design, "Claude Code").unwrap();
        // 같은 폴더, 그 안의 폴더, 그 바깥 폴더 모두 막는다
        let err = claim_folder(&design, "Codex CLI").err().unwrap();
        assert!(err.contains("이미 Claude Code") && err.contains("멈춘 뒤 다시"), "{err}");
        assert!(claim_folder(&design.join("design"), "x").is_err() && claim_folder(&dir, "x").is_err());
        assert_eq!(folder_busy(&design).as_deref(), Some("Claude Code"));
        // 옆 폴더는 따로 돌 수 있다
        let other = dir.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let side = claim_folder(&other, "구현").unwrap();
        drop(first);
        assert!(folder_busy(&design).is_none());
        // 띄운 도구가 끝나야 놓는다: 도구가 도는 동안은 막히고, 끝났다는 알림을 받으면 다시 맡을 수 있다
        let tool = fake_tool(&dir, "codex", "sleep 1; echo done");
        let plan = plan_work(agent("codex").unwrap(), &AgentSettings::default(), "지시", None, None).unwrap();
        let claim = claim_folder(&design, "Codex CLI").unwrap();
        let (rx, _h) = start_work(tool, plan, design.clone(), dirs_with(&dir), Duration::from_secs(20), parse_plain_events, Some(claim));
        assert!(claim_folder(&design, "Claude Code").is_err(), "도는 동안은 같은 폴더에 띄우지 않는다");
        let (_, _, _, _, ok, _) = events(rx);
        assert!(ok);
        drop(claim_folder(&design, "Claude Code").expect("끝난 뒤에는 맡을 수 있다"));
        drop(side);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn outgoing_tells_where_the_work_goes_and_remembers_only_for_this_run_of_the_app() {
        let claude = agent("claude").unwrap();
        let own = outgoing(claude, &AgentSettings::default(), None, false);
        assert!(own.external && own.provider.contains("Anthropic") && own.model == "에이전트 기본 모델", "{own:?}");
        assert!(own.permissions.contains("명령 실행") && own.permissions.contains("막음"));
        let local = outgoing(claude, &AgentSettings::default(), Some(&conn("ollama", "http://localhost:11434", "qwen3-coder")), false);
        assert!(!local.external && local.model == "qwen3-coder", "{local:?}");
        let pinned = outgoing(claude, &AgentSettings { model: "sonnet".into(), ..Default::default() }, Some(&conn("anthropic", "https://api.anthropic.com", "x")), true);
        assert!(pinned.external && pinned.model == "sonnet" && pinned.permissions.contains("시험 명령 실행 허용"));
        assert_ne!(own.key, pinned.key, "에이전트·연결·모델·용도가 다르면 따로 묻는다");
        assert!(!outgoing_approved(&own.key));
        approve_outgoing(&own.key);
        approve_outgoing(&own.key);
        assert!(outgoing_approved(&own.key) && !outgoing_approved(&pinned.key));
        // 설정을 따르는 도구는 나가는 것으로 본다(모르면 묻는다)
        assert!(outgoing(agent("opencode").unwrap(), &AgentSettings::default(), None, false).external);
    }

    /// '다시 묻지 않기'로 승인한 뒤 같은 연결을 다른 주소나 종류로 고치면 보낼 곳이 바뀐 것이다: 다시 묻는다
    #[test]
    fn a_remembered_destination_is_asked_again_when_the_connection_points_elsewhere() {
        let claude = agent("claude").unwrap();
        let gw = conn("anthropic-compatible", "https://llm-gw.example.com", "sonnet");
        let approved = outgoing(claude, &AgentSettings::default(), Some(&gw), false);
        approve_outgoing(&approved.key);
        assert!(outgoing_approved(&approved.key));
        // [LLM 연결]에서 같은 연결(같은 id)의 주소를 다른 외부 공급자로 고쳤다
        let moved = Connection { base_url: "https://other-provider.example.net".into(), ..gw.clone() };
        let now = outgoing(claude, &AgentSettings::default(), Some(&moved), false);
        assert_ne!(now.key, approved.key);
        assert!(!outgoing_approved(&now.key), "보낼 곳이 바뀌면 다시 묻는다");
        // 연결의 종류(공급자)를 바꿔도 다시 묻는다
        let other_kind = Connection { preset: "anthropic".into(), ..gw.clone() };
        assert!(!outgoing_approved(&outgoing(claude, &AgentSettings::default(), Some(&other_kind), false).key));
        // 같은 주소를 달리 적었을 뿐이면(대소문자 · 끝 빗금 · 앞뒤 빈칸) 같은 곳이다
        let same = Connection { base_url: " HTTPS://LLM-GW.Example.com/ ".into(), ..gw.clone() };
        assert_eq!(outgoing(claude, &AgentSettings::default(), Some(&same), false).key, approved.key);
    }

    #[test]
    fn the_approval_records_where_it_went_and_whether_it_was_asked_this_time() {
        let claude = agent("claude").unwrap();
        let ext = outgoing(claude, &AgentSettings { model: "sonnet".into(), ..Default::default() }, None, true);
        let context = vec!["태스크 T-BE-core-api-8263 · 지시문 900자".to_string(), "분석 요약 .feedev/context/analysis.md (4 KB)".to_string()];
        let asked = run_approval(&ext, Path::new("/tmp/new-order"), &context, false).unwrap();
        assert!(asked.external && asked.provider.contains("Anthropic") && asked.approved_by.is_empty(), "{asked:?}");
        assert!(chrono::DateTime::parse_from_rfc3339(&asked.approved_at).is_ok(), "서버가 받는 꼴(RFC 3339)");
        assert!(asked.text.contains("Claude Code · sonnet") && asked.text.contains("빌드·시험 명령 실행 허용") && asked.text.contains("/tmp/new-order") && asked.text.contains("analysis.md"), "{}", asked.text);
        assert!(!asked.text.contains("앞서 승인"));
        assert!(run_approval(&ext, Path::new("/tmp/x"), &context, true).unwrap().text.contains("앞서 승인"));
        // 이 컴퓨터의 모델로만 돌면 승인을 남기지 않는다
        let local = outgoing(claude, &AgentSettings::default(), Some(&conn("ollama", "http://localhost:11434", "qwen3-coder")), true);
        assert!(run_approval(&local, Path::new("/tmp/x"), &context, false).is_none());
    }

    #[test]
    fn a_claim_covers_its_folder_and_the_busy_message_is_shared() {
        let dir = fresh("covers");
        std::fs::create_dir_all(dir.join("code/src")).unwrap();
        let claim = claim_folder(&dir.join("code"), "Claude Code 구현(T-1)").unwrap();
        assert!(claim.covers(&dir.join("code")) && claim.covers(&dir.join("code/src")) && !claim.covers(&dir));
        let err = claim_folder(&dir.join("code/src"), "x").err().unwrap();
        assert_eq!(err, busy_message("Claude Code 구현(T-1)"));
        assert!(err.starts_with("이 폴더에서 이미 Claude Code 구현(T-1)"), "{err}");
        drop(claim);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_last_answer_is_kept_apart_from_the_log() {
        let finals = |events: Vec<WorkEvent>| events.into_iter().filter_map(|e| if let WorkEvent::Final(t) = e { Some(t) } else { None }).collect::<Vec<_>>();
        let ok = parse_claude_events(r#"{"type":"result","is_error":false,"num_turns":2,"duration_ms":1000,"result":"한 일: 로그인 화면 수정\n확인하지 못한 것: 모바일 폭"}"#);
        assert_eq!(finals(ok), ["한 일: 로그인 화면 수정\n확인하지 못한 것: 모바일 폭"]);
        let failed = parse_claude_events(r#"{"type":"result","is_error":true,"num_turns":1,"duration_ms":900,"result":"Credit balance is too low"}"#);
        assert!(finals(failed).is_empty(), "오류로 끝난 답은 마지막 답으로 남기지 않는다");
        let codex = parse_codex_events(r#"{"type":"item.completed","item":{"type":"agent_message","text":"고친 파일: design/model.json"}}"#);
        assert_eq!(finals(codex), ["고친 파일: design/model.json"]);
        assert!(final_answer(&"가".repeat(5000)).chars().count() <= MAX_FINAL + 1);
    }

    #[test]
    fn a_stuck_tool_is_stopped_and_failures_show_the_error_output() {
        let dir = fresh("stuck");
        let slow = fake_tool(&dir, "slow", "printf '시작\\n'; sleep 30 & wait");
        let done = run(&slow, &[], &[], &dir, &dirs_with(&dir), Duration::from_millis(2500));
        assert!(done.timed_out && !done.ok && done.millis < 10_000 && done.output.contains("시작"), "{} {}", done.millis, done.output);
        let bad = fake_tool(&dir, "bad", "echo 답의 일부; echo 'Not logged in' >&2; exit 3");
        let done = run(&bad, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(5));
        assert_eq!((done.ok, done.code, done.output.as_str()), (false, Some(3), "답의 일부\nNot logged in"));
        assert!(run(&dir.join("없는-도구"), &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(1)).output.contains("실행 파일이 없습니다"));
    }

    #[test]
    fn streaming_runs_pass_lines_as_they_come_and_stop_on_request() {
        let dir = fresh("streaming");
        let tool = fake_tool(&dir, "tool", "echo '하나'; echo '경고' >&2; sleep 1; echo '둘'; exit 3");
        let mut got: Vec<(Instant, String)> = Vec::new();
        let out = run_streaming(&tool, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(10), &WorkHandle::default(), parse_plain_events, &mut |ev| {
            if let WorkEvent::Line(l) = ev {
                got.push((Instant::now(), l));
            }
        });
        // 표준 출력의 차례는 지키고, 끝난 뒤에 몰아서가 아니라 나오는 대로 넘긴다. 표준 오류도 한 줄씩 넘긴다
        let stdout: Vec<&(Instant, String)> = got.iter().filter(|(_, l)| l != "경고").collect();
        assert_eq!(stdout.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>(), ["하나", "둘"]);
        assert!(stdout[1].0.duration_since(stdout[0].0) >= Duration::from_millis(500));
        assert!(got.iter().any(|(_, l)| l == "경고"));
        // 결과는 `run` 과 같은 꼴이다(오류로 끝나면 표준 출력과 오류 출력)
        assert_eq!((out.ok, out.code, out.output.as_str(), out.timed_out), (false, Some(3), "하나\n둘\n경고", false));
        assert_eq!(run(&tool, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(10)).output, out.output);
        // 멈추면 그 도구가 띄운 것까지 끝낸다(누른 줄기에서 바로 알 수 있다)
        let slow = fake_tool(&dir, "slow", "echo started; sleep 30 & wait; echo never");
        let stop = WorkHandle::default();
        let presser = stop.clone();
        let mut lines = Vec::new();
        let begun = Instant::now();
        let stopped = run_streaming(&slow, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(60), &stop, parse_plain_events, &mut |ev| {
            if let WorkEvent::Line(l) = ev {
                if l == "started" {
                    presser.stop();
                }
                lines.push(l);
            }
        });
        assert!(!stopped.ok && !stopped.timed_out && stop.is_stopped() && begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
        assert_eq!(lines, ["started"]);
        // 시간이 지나도 끝낸다(멈춘 것과 나눈다)
        let late = run_streaming(&slow, &[], &[], &dir, &dirs_with(&dir), Duration::from_millis(1200), &WorkHandle::default(), parse_plain_events, &mut |_| {});
        assert!(late.timed_out && !late.ok && late.output.contains("started"));
        // 사건 줄로 내는 도구는 읽는 말로 넘기고, 사건(마지막 답)도 넘긴다
        let claude = fake_tool(&dir, "claude", r#"echo '{"type":"result","is_error":false,"num_turns":1,"duration_ms":2000,"result":"한 일: 목록 API"}'"#);
        let mut events = Vec::new();
        let done = run_streaming(&claude, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(10), &WorkHandle::default(), event_parser("claude"), &mut |ev| match ev {
            WorkEvent::Line(l) => events.push(l),
            WorkEvent::Final(t) => events.push(format!("마지막 답: {t}")),
            _ => {}
        });
        assert!(done.ok && done.output.starts_with("{\"type\":\"result\""));
        assert_eq!(events, ["끝남 · 1턴 · 2초", "마지막 답: 한 일: 목록 API"]);
        // 없는 실행 파일
        let mut seen = Vec::new();
        let gone = run_streaming(&dir.join("없는-도구"), &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(1), &WorkHandle::default(), parse_plain_events, &mut |ev| {
            if let WorkEvent::Line(l) = ev {
                seen.push(l);
            }
        });
        assert!(!gone.ok && gone.code.is_none() && gone.output.starts_with("실행 파일이 없습니다") && seen[0].starts_with("실행 파일이 없습니다"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_handle_stopped_beforehand_starts_nothing() {
        let dir = fresh("prestopped");
        let marker = dir.join("ran.txt");
        let tool = fake_tool(&dir, "tool", &format!("touch '{}'\necho ran", marker.display()));
        let stop = WorkHandle::default();
        stop.stop();
        let mut lines = Vec::new();
        let out = run_streaming(&tool, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(10), &stop, parse_plain_events, &mut |ev| {
            if let WorkEvent::Line(l) = ev {
                lines.push(l);
            }
        });
        // 멈춘 뒤에는(예: 에이전트를 끊은 뒤의 검증 명령) 잠깐이라도 띄우지 않는다
        assert!(!out.ok && !out.timed_out && out.code.is_none() && out.output.is_empty() && lines.is_empty());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 앱을 끝낼 때: 표에 적힌 도구 묶음을 그 도구가 띄운 것까지 끝내고, 그 뒤로는 새로 띄우지 않는다(띄우던 중에 끼어든 것도 바로 끝낸다)
    #[test]
    fn quitting_the_app_ends_every_tool_group_it_started() {
        use std::os::unix::process::CommandExt;
        static TABLE: ChildTable = ChildTable::new();
        let dir = fresh("quit");
        let grandchild = dir.join("grandchild.pid");
        let alive = |pid: &str| Command::new("/bin/kill").args(["-0", pid]).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        // 도구가 또 다른 것을 띄워 두고 기다린다(에이전트가 띄운 명령처럼)
        let tool = fake_tool(&dir, "tool", &format!("sleep 30 &\necho $! > '{}'\nwait", grandchild.display()));
        let group = |cmd: &mut Command| {
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        };
        let mut cmd = Command::new(&tool);
        group(&mut cmd);
        let (mut child, tracked) = launch(&TABLE, &mut cmd).unwrap();
        assert!(TABLE.contains(child.id()) && !TABLE.closing());
        let begun = Instant::now();
        while !grandchild.is_file() || std::fs::read_to_string(&grandchild).unwrap_or_default().trim().is_empty() {
            assert!(begun.elapsed() < Duration::from_secs(5), "도구가 뜨지 않음");
            std::thread::sleep(Duration::from_millis(20));
        }
        let inner = std::fs::read_to_string(&grandchild).unwrap().trim().to_string();
        assert!(alive(&inner));
        assert_eq!(TABLE.stop_all(), 1);
        let ended = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(ended.elapsed() < Duration::from_secs(5), "도구가 끝나지 않음");
            std::thread::sleep(Duration::from_millis(20));
        }
        // 도구가 띄운 것도 함께 끝난다(앱이 닫힌 뒤에 남아 일하지 않는다)
        while alive(&inner) {
            assert!(ended.elapsed() < Duration::from_secs(5), "도구가 띄운 것이 남음");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(tracked);
        assert!(!TABLE.contains(child.id()) && TABLE.closing());
        // 그 뒤로는 띄우지 않는다
        let mut again = Command::new(&tool);
        group(&mut again);
        assert_eq!(launch(&TABLE, &mut again).err().as_deref(), Some(QUITTING));
        // 끝내기 시작한 때 막 띄워진 것도 표에 적지 않고 바로 끝낸다
        let mut raced = Command::new(&tool);
        group(&mut raced);
        let mut late = raced.spawn().unwrap();
        let late_tracked = Tracked::new(&TABLE, &late);
        let caught = Instant::now();
        while late.try_wait().unwrap().is_none() {
            assert!(caught.elapsed() < Duration::from_secs(5), "끼어든 도구가 끝나지 않음");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(late_tracked);
        assert_eq!(TABLE.stop_all(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 작업 맡기기 · 흘려 받기 · 한 번 돌리기 모두 띄운 도구를 앱의 표에 적고(앱을 끝낼 때 끝낸다), 그 도구가 끝나면 뺀다
    #[test]
    fn every_way_of_starting_a_tool_puts_it_on_the_quit_list_until_it_ends() {
        let dir = fresh("tracked");
        let tool = fake_tool(&dir, "tool", "echo \"pid:$$\"; sleep 1; echo done");
        let pid_of = |line: &str| line.strip_prefix("pid:").and_then(|p| p.trim().parse::<u32>().ok());
        // 작업 맡기기(설계 작업 에이전트)
        let plan = RunPlan { args: vec![], env: vec![], display: String::new() };
        let (rx, _handle) = start_work(tool.clone(), plan, dir.clone(), dirs_with(&dir), Duration::from_secs(20), parse_plain_events, None);
        let pid = loop {
            match rx.recv_blocking().expect("줄") {
                WorkEvent::Line(line) => {
                    if let Some(pid) = pid_of(&line) {
                        break pid;
                    }
                }
                WorkEvent::Done { .. } => panic!("번호를 알리기 전에 끝남"),
                _ => {}
            }
        };
        assert!(CHILDREN.contains(pid), "도는 동안 표에 있다");
        let (_, _, _, _, ok, _) = events(rx);
        assert!(ok && !CHILDREN.contains(pid), "끝나면 뺀다");
        // 흘려 받기(구현 에이전트 · 검증 명령)
        let mut seen = None;
        let out = run_streaming(&tool, &[], &[], &dir, &dirs_with(&dir), Duration::from_secs(20), &WorkHandle::default(), parse_plain_events, &mut |ev| {
            if let WorkEvent::Line(line) = ev
                && let Some(pid) = pid_of(&line)
            {
                seen = Some((pid, CHILDREN.contains(pid)));
            }
        });
        let (pid, listed) = seen.expect("번호 줄");
        assert!(out.ok && listed && !CHILDREN.contains(pid));
        // 한 번 돌리기(독립 리뷰 · 버전 묻기): 다른 줄기에서 돌리고 표를 본다
        let pidfile = dir.join("run.pid");
        let slow = fake_tool(&dir, "slow", &format!("echo $$ > '{}'\nsleep 1", pidfile.display()));
        let (dirs, cwd) = (dirs_with(&dir), dir.clone());
        let worker = std::thread::spawn(move || run(&slow, &[], &[], &cwd, &dirs, Duration::from_secs(20)));
        let begun = Instant::now();
        let pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pidfile).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
                break pid;
            }
            assert!(begun.elapsed() < Duration::from_secs(5), "도구가 뜨지 않음");
            std::thread::sleep(Duration::from_millis(10));
        };
        // 띄운 줄기가 표에 적기 전에 도구가 먼저 번호를 쓸 수 있어 잠깐 기다린다
        while !CHILDREN.contains(pid) && begun.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(CHILDREN.contains(pid));
        assert!(worker.join().unwrap().ok && !CHILDREN.contains(pid));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn code_work_streams_its_events_and_may_run_build_commands() {
        let plan = plan_code_work(agent("claude").unwrap(), &AgentSettings::default(), "구현", None).unwrap();
        // 도는 동안 한 일을 흘려 보이려고 사건 줄(stream-json)로 받는다
        assert!(plan.args.windows(2).any(|w| w == ["--output-format", "stream-json"]) && plan.args.contains(&"--verbose".to_string()), "{:?}", plan.args);
        assert!(plan.args.contains(&"Read,Edit,Write,Glob,Grep,Bash".to_string()) && plan.args.contains(&"acceptEdits".to_string()));
        // 다른 에이전트는 작업 명령을 그대로 쓴다(Codex 는 JSONL 사건)
        let codex = plan_code_work(agent("codex").unwrap(), &AgentSettings::default(), "구현", None).unwrap();
        assert!(codex.args.contains(&"--json".to_string()));
        // 엄격 제한(쉘 제외)으로 맡겨도 사건 줄로 받아 흘려 보인다
        let strict = plan_code_work_with_policy(agent("claude").unwrap(), &AgentSettings::default(), "구현", None, CodeToolPolicy::StrictEditOnly).unwrap();
        assert!(strict.args.windows(2).any(|w| w == ["--output-format", "stream-json"]), "{:?}", strict.args);
    }

    #[test]
    fn effort_and_strict_code_policy_are_wired_cleanly() {
        assert!(!presets_for_agent("claude").is_empty() && !presets_for_agent("codex").is_empty());
        let high = AgentSettings { model: "o3".into(), effort: ReasoningEffort::High, ..Default::default() };
        let codex_plan = plan_run(agent("codex").unwrap(), &high, "q", None).unwrap();
        assert!(codex_plan.args.windows(2).any(|w| w == ["-c", "model_reasoning_effort=\"high\""]), "{:?}", codex_plan.args);

        let claude_high = AgentSettings { model: "opus".into(), effort: ReasoningEffort::High, ..Default::default() };
        let claude_plan = plan_run(agent("claude").unwrap(), &claude_high, "q", None).unwrap();
        assert!(claude_plan.env.contains(&("CLAUDE_CODE_EFFORT_LEVEL".into(), "high".into())));

        let strict = plan_code_work_with_policy(agent("claude").unwrap(), &AgentSettings::default(), "구현", None, CodeToolPolicy::StrictEditOnly).unwrap();
        let blocked = &strict.args[strict.args.iter().position(|a| a == "--disallowedTools").unwrap() + 1];
        assert!(blocked.split(',').any(|t| t == "Bash"), "{blocked}");

        let normal = plan_code_work_with_policy(agent("claude").unwrap(), &AgentSettings::default(), "구현", None, CodeToolPolicy::WorkspaceWrite).unwrap();
        let allowed = &normal.args[normal.args.iter().position(|a| a == "--allowedTools").unwrap() + 1];
        assert!(allowed.split(',').any(|t| t == "Bash"), "{allowed}");
    }

    /// 엄격 제한(쉘 제외)은 Claude Code 에만 걸린다. 다른 에이전트는 두 정책의 명령이 같으므로, 확인 창 · 실행 기록에 '명령 실행은 막음'이라고 적지 않는다
    #[test]
    fn the_strict_code_policy_applies_only_where_the_command_changes() {
        let plan = |id: &str, policy: CodeToolPolicy| plan_code_work_with_policy(agent(id).unwrap(), &AgentSettings::default(), "구현", None, policy).unwrap().args;
        let claude = agent("claude").unwrap();
        assert_ne!(plan("claude", CodeToolPolicy::StrictEditOnly), plan("claude", CodeToolPolicy::WorkspaceWrite));
        assert_eq!(applied_code_policy(claude, CodeToolPolicy::StrictEditOnly), CodeToolPolicy::StrictEditOnly);
        assert_eq!(applied_code_policy(claude, CodeToolPolicy::WorkspaceWrite), CodeToolPolicy::WorkspaceWrite);
        for def in AGENTS.iter().filter(|d| d.id != "claude" && !d.work_args.is_empty()) {
            assert_eq!(plan(def.id, CodeToolPolicy::StrictEditOnly), plan(def.id, CodeToolPolicy::WorkspaceWrite), "{}", def.id);
            assert_eq!(applied_code_policy(def, CodeToolPolicy::StrictEditOnly), CodeToolPolicy::WorkspaceWrite, "{}", def.id);
        }
    }

    /// 이 컴퓨터에 설치된 에이전트를 실제로 찾아 버전을 물어본다(모델에는 아무것도 보내지 않는다):
    /// `cargo test -p feedev-desktop installed_agents -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn installed_agents_are_found() {
        let dirs = search_dirs();
        for def in AGENTS {
            let found = detect(def, &AgentSettings::default(), &dirs);
            println!("{:12} {:?} · {} {}", def.id, found.path, found.version, found.problem);
        }
    }
}
