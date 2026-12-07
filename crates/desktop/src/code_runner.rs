//! 코드 저장소(`code`)용 다단계 AI 구현·검증 오케스트레이터.
//!
//! 흐름:
//!   1. 작업 가지 준비(`feedev/task-<TASK-KEY>`) 및 `.feedev/task-context.json` 컨텍스트 슬라이스 기록
//!   2. 코드 에이전트 실행(`agents::plan_code_work`)
//!   3. 자동 검증 명령 실행(`npm test` / `cargo test` / `pytest` 등)
//!   4. 실패 시 테스트 오류 출력을 컨텍스트로 최대 `max_retries` 회 자동 재시도
//!   5. 결과(통과 여부, 실행 로그, 변경 파일, 브랜치)를 반환해 DB(`test_runs`, `impl_tasks`)에 기록

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use feedev_core::{ImplTaskRecord, llm::Connection};

use crate::{
    agents,
    local_settings::{AgentSettings, CodeToolPolicy},
};

#[derive(Debug, Clone)]
pub struct VerifyOutcome {
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub summary: String,
    pub output_tail: String,
}

#[derive(Debug, Clone)]
pub struct PipelineOutcome {
    pub branch: String,
    pub attempts: usize,
    pub verify: Option<VerifyOutcome>,
    pub agent_log: String,
    pub passed: bool,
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
        return VerifyOutcome {
            passed: false,
            exit_code: None,
            duration_ms: 0,
            summary: "실행할 검증 명령이 비어 있습니다".into(),
            output_tail: String::new(),
        };
    }
    let started = Instant::now();
    let dirs = agents::search_dirs();
    let shell = Path::new("/bin/sh");
    let args = vec!["-c".to_string(), cmd_str.to_string()];
    let out = agents::run(shell, &args, &[], code_root, &dirs, timeout);
    let duration_ms = started.elapsed().as_millis() as i64;
    let lines: Vec<&str> = out.output.lines().collect();
    let tail = lines[lines.len().saturating_sub(60)..].join("\n");
    let summary = if out.ok {
        format!("검증 통과 ({:.1}초): {cmd_str}", duration_ms as f64 / 1000.0)
    } else if out.timed_out {
        format!("시간 초과 ({:.0}초): {cmd_str}", duration_ms as f64 / 1000.0)
    } else {
        format!("검증 실패 (종료 코드 {}): {cmd_str}", out.code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()))
    };
    VerifyOutcome {
        passed: out.ok,
        exit_code: out.code,
        duration_ms,
        summary,
        output_tail: tail,
    }
}

fn git_toplevel(code_root: &Path) -> Option<PathBuf> {
    let out = Command::new("git").args(["rev-parse", "--show-toplevel"]).current_dir(code_root).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn ensure_feedev_excluded_from_git(git_root: &Path) {
    let exclude = git_root.join(".git/info/exclude");
    if let Ok(cur) = fs::read_to_string(&exclude) {
        if !cur.lines().any(|l| l.trim() == ".feedev/" || l.trim() == ".feedev") {
            let _ = fs::write(&exclude, format!("{}\n.feedev/\n", cur.trim_end()));
        }
    }
}

/// 코드 저장소가 Git 저장소이면 작업용 가지(`feedev/task-<KEY>`)를 준비한다(기준 가지 보호).
/// 이미 같은 이름의 작업 가지가 있으면 기존 로컬 커밋을 보존한 채 그 가지로 전환(`git checkout`)하고,
/// 새 가지일 때만 현재 HEAD 기준으로 가지를 생성해 선행 DAG 태스크의 커밋을 잃지 않는다.
pub fn ensure_task_branch(code_root: &Path, task_key: &str) -> String {
    let clean: String = task_key.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    let branch = format!("feedev/task-{}", clean.to_ascii_lowercase());
    let Some(git_root) = git_toplevel(code_root) else {
        return String::new();
    };
    ensure_feedev_excluded_from_git(&git_root);
    let exists = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])
        .current_dir(&git_root)
        .status()
        .is_ok_and(|s| s.success());
    let ok = if exists {
        Command::new("git").args(["checkout", &branch]).current_dir(&git_root).status().is_ok_and(|s| s.success())
    } else {
        Command::new("git").args(["checkout", "-b", &branch]).current_dir(&git_root).status().is_ok_and(|s| s.success())
    };
    if ok { branch } else { String::new() }
}

/// 태스크 1건에 대해 `가지 준비 → 컨텍스트 스테이징 → AI 코딩 → 검증 실행 → 실패 시 자동 재시도` 파이프라인을 돌린다
pub fn run_task_pipeline(
    code_root: &Path,
    task: &ImplTaskRecord,
    agent_id: &'static str,
    program: &Path,
    agent_settings: &AgentSettings,
    llm: Option<(&Connection, &str)>,
    verify_cmd: &str,
    max_retries: usize,
) -> Result<PipelineOutcome, String> {
    run_task_pipeline_with_policy(
        code_root,
        task,
        agent_id,
        program,
        agent_settings,
        llm,
        verify_cmd,
        max_retries,
        CodeToolPolicy::WorkspaceWrite,
        Duration::from_secs(20 * 60),
    )
}

pub fn run_task_pipeline_with_policy(
    code_root: &Path,
    task: &ImplTaskRecord,
    agent_id: &'static str,
    program: &Path,
    agent_settings: &AgentSettings,
    llm: Option<(&Connection, &str)>,
    verify_cmd: &str,
    max_retries: usize,
    policy: CodeToolPolicy,
    agent_timeout: Duration,
) -> Result<PipelineOutcome, String> {
    if !code_root.is_dir() {
        return Err("로컬 코드 저장소 폴더가 없습니다".into());
    }
    let def = agents::agent(agent_id).ok_or_else(|| format!("알 수 없는 에이전트입니다: {agent_id}"))?;
    let branch = ensure_task_branch(code_root, &task.task_key);

    // 컨텍스트 슬라이스 기록
    let ctx_dir = code_root.join(".feedev");
    let _ = fs::create_dir_all(&ctx_dir);
    let _ = fs::write(
        ctx_dir.join("task-context.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "taskKey": task.task_key,
            "layer": task.layer,
            "title": task.title,
            "description": task.description,
            "refs": task.refs,
            "dependsOn": task.depends_on,
            "contextSlice": task.context_slice,
        }))
        .unwrap_or_default(),
    );

    let dirs = agents::search_dirs();
    let mut logs = Vec::new();
    let mut last_verify: Option<VerifyOutcome> = None;
    let mut retry_err: Option<String> = None;
    let total_tries = max_retries.min(3) + 1;

    for attempt in 1..=total_tries {
        let prompt = task_coding_prompt(task, retry_err.as_deref());
        let plan = agents::plan_code_work_with_policy(def, agent_settings, &prompt, llm, policy)?;
        logs.push(format!("=== 시도 {attempt}/{total_tries} ({}) ===", def.label));
        let run_out = agents::run(program, &plan.args, &plan.env, code_root, &dirs, agent_timeout);
        let out_tail: String = run_out.output.chars().rev().take(3000).collect::<String>().chars().rev().collect();
        logs.push(out_tail.clone());

        if !run_out.ok {
            let err_hint = agents::last_error(&run_out.output).unwrap_or_else(|| "에이전트 실행이 비정상 종료되었습니다".into());
            logs.push(format!("--- 에이전트 실패: {err_hint} ---"));
            retry_err = Some(format!("이전 AI 실행 오류: {err_hint}"));
            continue;
        }
        if verify_cmd.trim().is_empty() {
            return Ok(PipelineOutcome {
                branch,
                attempts: attempt,
                verify: None,
                agent_log: logs.join("\n"),
                passed: true,
            });
        }
        let v = run_verify_command(code_root, verify_cmd, Duration::from_secs(300));
        logs.push(format!("--- 검증: {} ---\n{}", v.summary, v.output_tail));
        let passed = v.passed;
        retry_err = Some(v.output_tail.clone());
        last_verify = Some(v);
        if passed {
            return Ok(PipelineOutcome {
                branch,
                attempts: attempt,
                verify: last_verify,
                agent_log: logs.join("\n"),
                passed: true,
            });
        }
    }

    Ok(PipelineOutcome {
        branch,
        attempts: total_tries,
        verify: last_verify,
        agent_log: logs.join("\n"),
        passed: false,
    })
}

/// 폴더에 `SpecFile` 묶음을 안전하게 내보낸다
pub fn write_spec_files(dest: &Path, files: &[feedev_core::design::spec::SpecFile]) -> Result<usize, String> {
    let mut count = 0usize;
    for f in files {
        let safe = !f.path.is_empty() && !f.path.starts_with('/') && !f.path.contains('\\') && f.path.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
        if !safe {
            return Err(format!("허용하지 않는 파일 경로입니다: {}", f.path));
        }
        let target: PathBuf = dest.join(&f.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("폴더 생성 실패: {e}"))?;
        }
        fs::write(&target, &f.content).map_err(|e| format!("파일 쓰기 실패({}): {e}", f.path))?;
        count += 1;
    }
    Ok(count)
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
}
