//! 로컬 설계 작업 공간: Git 저장소 프로젝트·원격 서버 작업, 참고 자료 스테이징, 체크포인트·Diff·롤백,
//! PR 제출 묶음 수집, 교차 모델 독립 리뷰 실행.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use feedev_core::{
    FileEntry, ProjectRepo, RepoBundle, Responses, SubmitWorkFile,
    design::{
        check::CheckPolicy,
        review_gate::{self, BundleFile, ReviewResult},
        version,
    },
    llm::Connection,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    agents,
    client::Api,
    llm_client,
    local_server::app_dir,
    local_settings::AgentSettings,
};

const BASE_MANIFEST_REL: &str = ".feedev/base-manifest.json";
const CHECKPOINT_REL: &str = ".feedev/checkpoint/design";
const CONTEXT_REL: &str = ".feedev/context";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BaseManifest {
    pub repo_id: String,
    pub repo_path: String,
    pub branch: String,
    pub head_commit: String,
    /// 설계 루트 기준 상대 경로 → SHA-256 16진 문자열
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

impl ChangeKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Added => "추가",
            Self::Modified => "수정",
            Self::Deleted => "삭제",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub kind: ChangeKind,
    pub path: String,
    pub preview: String,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceDiff {
    pub has_checkpoint: bool,
    pub changes: Vec<FileChange>,
}

/// 이 컴퓨터에 둘 기본 설계 작업 공간 경로
pub fn default_workspace_dir(slug: &str) -> PathBuf {
    let clean: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    app_dir().join("workspaces").join(if clean.is_empty() { "project" } else { &clean })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 240
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|p| !p.is_empty() && p != "." && p != ".." && !p.starts_with('.'))
}

fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') || c as u32 > 0x7f { c } else { '_' })
        .collect();
    let trimmed = clean.trim().trim_start_matches('.');
    if trimmed.is_empty() { "file".into() } else { trimmed.chars().take(120).collect() }
}

fn collect_files(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        if name.starts_with('.') {
            continue;
        }
        let full = dir.join(&name);
        let Ok(meta) = fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if meta.is_dir() {
            collect_files(&full, &rel, out);
        } else if meta.is_file()
            && let Ok(bytes) = fs::read(&full)
        {
            out.insert(rel, bytes);
        }
    }
}

fn copy_dir_clean(from: &Path, to: &Path) -> Result<(), String> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| format!("이전 폴더를 정리하지 못했습니다: {e}"))?;
    }
    if !from.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(to).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    let mut files = BTreeMap::new();
    collect_files(from, "", &mut files);
    for (rel, bytes) in files {
        let target = to.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&target, bytes).map_err(|e| format!("파일을 복사하지 못했습니다({rel}): {e}"))?;
    }
    Ok(())
}

// ---- Git 저장소 묶음 내려받기 · 로컬 작업 공간 초기화 ---------------------------

/// 서버에서 받은 설계 저장소 묶음을 로컬 작업 공간에 풀고 기준 지문(`.feedev/base-manifest.json`)을 남긴다
pub fn materialize_from_bundle(bundle: &RepoBundle, dest: &Path) -> Result<(PathBuf, usize), String> {
    if bundle.role == "design" && bundle.skipped > 0 {
        return Err(format!("설계 저장소 묶음에서 {}개 파일이 생략되어 작업 공간을 만들지 않았습니다. 불필요한 대용량 파일을 정리한 뒤 다시 시도하십시오", bundle.skipped));
    }
    fs::create_dir_all(dest).map_err(|e| format!("작업 폴더를 만들지 못했습니다: {e}"))?;
    let has_design = bundle.files.iter().any(|f| f.path.starts_with("design/"));
    if has_design && dest.join("design").exists() {
        fs::remove_dir_all(dest.join("design")).map_err(|e| format!("기존 design/ 정리 실패: {e}"))?;
    }
    let mut manifest = BaseManifest {
        repo_id: bundle.repo_id.clone(),
        repo_path: bundle.path.clone(),
        branch: bundle.branch.clone(),
        head_commit: bundle.head_commit.clone(),
        files: BTreeMap::new(),
    };
    let mut written = 0usize;
    for f in &bundle.files {
        if !safe_rel_path(&f.path) {
            return Err(format!("허용하지 않는 묶음 경로입니다: {}", f.path));
        }
        let bytes = STANDARD.decode(f.content_base64.trim()).map_err(|_| format!("묶음 파일 디코딩 실패: {}", f.path))?;
        let target = dest.join(&f.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("하위 폴더 생성 실패: {e}"))?;
        }
        fs::write(&target, &bytes).map_err(|e| format!("파일 쓰기 실패({}): {e}", f.path))?;
        manifest.files.insert(f.path.clone(), sha256_hex(&bytes));
        written += 1;
    }
    for dir in ["versions", "data/inbox", "data/responses", ".feedev"] {
        let _ = fs::create_dir_all(dest.join(dir));
    }
    let manifest_path = dest.join(BASE_MANIFEST_REL);
    fs::write(&manifest_path, serde_json::to_string_pretty(&manifest).unwrap_or_default()).map_err(|e| format!("기준 지문 저장 실패: {e}"))?;
    Ok((dest.to_path_buf(), written))
}

pub fn load_base_manifest(root: &Path) -> Option<BaseManifest> {
    fs::read_to_string(root.join(BASE_MANIFEST_REL)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

// ---- 확정된 피드백 동기화 · 참고 자료(자료실 + AS-IS) 스테이징 -------------------

/// 서버에 확정된 피드백 세션을 로컬 작업 폴더의 `data/inbox/<세션>.md` · `.json` 으로 맞춰 둔다.
/// Git 저장소에 아직 병합되지 않은 확정본도 에이전트가 바로 읽을 수 있게 하며,
/// 공유에서 제외된 코멘트(`include == false`)는 절대 로컬 확정본 JSON 에 쓰지 않는다.
pub fn sync_inbox_session(api: &Api, slug: &str, session_id: &str, root: &Path) -> Result<(), String> {
    if !version::valid_id(session_id) {
        return Err("세션 번호 형식이 맞지 않습니다".into());
    }
    let inbox_dir = root.join("data/inbox");
    fs::create_dir_all(&inbox_dir).map_err(|e| format!("data/inbox 폴더 생성 실패: {e}"))?;
    let md_path = inbox_dir.join(format!("{session_id}.md"));
    let json_path = inbox_dir.join(format!("{session_id}.json"));
    let inbox = api.inbox(slug)?;
    let Some(item) = inbox.iter().find(|i| i.session_id == session_id && !i.withdrawn) else {
        if md_path.is_file() && json_path.is_file() {
            return Ok(());
        }
        return Err(format!("확정된 피드백 세션({session_id})을 서버에서 찾지 못했습니다"));
    };
    if !item.markdown.is_empty() {
        fs::write(&md_path, &item.markdown).map_err(|e| format!("확정본 마크다운 저장 실패: {e}"))?;
    }
    let session = api.session(slug, session_id)?;
    let included: Vec<_> = session.comments.iter().filter(|c| c.include).collect();
    let excluded = session.comments.len().saturating_sub(included.len());
    let confirmed_json = serde_json::json!({
        "session": {
            "id": session.id,
            "versionId": session.version_id,
            "title": session.title,
            "date": session.date,
            "owner": session.owner,
            "status": session.status,
            "sharedAt": session.shared_at,
        },
        "excluded": excluded,
        "comments": included,
    });
    let text = serde_json::to_string_pretty(&confirmed_json).unwrap_or_default();
    fs::write(&json_path, format!("{text}\n")).map_err(|e| format!("확정본 JSON 저장 실패: {e}"))?;
    Ok(())
}

/// 선택한 자료실 파일과 AS-IS 저장소를 `<작업 폴더>/.feedev/context/` 에 스테이징하고,
/// 에이전트 지시문에 덧붙일 안내 문단을 돌려준다.
pub fn stage_context(api: &Api, slug: &str, root: &Path, files: &[FileEntry], asis_repos: &[ProjectRepo]) -> Result<Option<String>, String> {
    let ctx_dir = root.join(CONTEXT_REL);
    if ctx_dir.exists() {
        let _ = fs::remove_dir_all(&ctx_dir);
    }
    if files.is_empty() && asis_repos.is_empty() {
        return Ok(None);
    }
    fs::create_dir_all(&ctx_dir).map_err(|e| format!("참고 자료 폴더 생성 실패: {e}"))?;
    let mut index_lines = vec!["# 작업 참고 자료 (.feedev/context)".to_string(), String::new(), "이 폴더의 자료는 참고용이며 버전(versions/)과 Git 커밋에 포함되지 않는다.".to_string(), String::new()];
    let mut count = 0usize;

    if !files.is_empty() {
        index_lines.push("## 자료실 파일".into());
        let files_dir = ctx_dir.join("files");
        fs::create_dir_all(&files_dir).map_err(|e| e.to_string())?;
        for f in files {
            let bytes = api.download(slug, &f.id)?;
            let short_id: String = f.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
            let fname = format!("{}-{short_id}-{}", f.category, safe_name(&f.name));
            fs::write(files_dir.join(&fname), &bytes).map_err(|e| format!("자료 저장 실패({}): {e}", f.name))?;
            index_lines.push(format!("- `.feedev/context/files/{fname}` ({} · {} bytes)", f.category, bytes.len()));
            count += 1;
        }
        index_lines.push(String::new());
    }

    if !asis_repos.is_empty() {
        index_lines.push("## AS-IS 코드 저장소".into());
        let repos_dir = ctx_dir.join("repos");
        fs::create_dir_all(&repos_dir).map_err(|e| e.to_string())?;
        for r in asis_repos {
            let bundle = api.repo_bundle(slug, &r.id)?;
            let dir_name = safe_name(&r.path.replace('/', "_"));
            let repo_dest = repos_dir.join(&dir_name);
            fs::create_dir_all(&repo_dest).map_err(|e| e.to_string())?;
            let mut written = 0usize;
            for bf in &bundle.files {
                if !safe_rel_path(&bf.path) {
                    continue;
                }
                if let Ok(bytes) = STANDARD.decode(bf.content_base64.trim()) {
                    let target = repo_dest.join(&bf.path);
                    if let Some(parent) = target.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if fs::write(&target, bytes).is_ok() {
                        written += 1;
                    }
                }
            }
            index_lines.push(format!("- `.feedev/context/repos/{dir_name}/` ({} @ {} · 파일 {written}개)", r.path, r.branch));
            count += 1;
        }
        index_lines.push(String::new());
    }

    fs::write(ctx_dir.join("INDEX.md"), index_lines.join("\n")).map_err(|e| format!("참고 자료 목차 저장 실패: {e}"))?;
    Ok(Some(format!(
        "\n\n참고 자료({count}건)를 `.feedev/context/` 에 준비해 두었다. 작업 전에 `.feedev/context/INDEX.md` 와 해당 파일들을 먼저 읽고 반영하라. `.feedev/context/` 안의 파일은 수정하지 않는다."
    )))
}

// ---- 체크포인트 · Diff · 롤백 --------------------------------------------------

/// 에이전트 실행 직전 `design/` 스냅샷을 `.feedev/checkpoint/design/` 에 저장한다
pub fn save_checkpoint(root: &Path) -> Result<(), String> {
    copy_dir_clean(&root.join("design"), &root.join(CHECKPOINT_REL))
}

fn diff_preview(old: &[u8], new: &[u8]) -> String {
    let old_text = String::from_utf8_lossy(old);
    let new_text = String::from_utf8_lossy(new);
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let mut out = Vec::new();
    let max_len = old_lines.len().max(new_lines.len());
    for i in 0..max_len {
        let a = old_lines.get(i).copied();
        let b = new_lines.get(i).copied();
        if a != b {
            if let Some(line) = a {
                out.push(format!("- {}", line.chars().take(100).collect::<String>()));
            }
            if let Some(line) = b {
                out.push(format!("+ {}", line.chars().take(100).collect::<String>()));
            }
            if out.len() >= 6 {
                break;
            }
        }
    }
    out.join("\n")
}

/// 현재 `design/` 과 직전 체크포인트 사이의 변경 목록을 계산한다
pub fn compute_diff(root: &Path) -> WorkspaceDiff {
    let cp_dir = root.join(CHECKPOINT_REL);
    if !cp_dir.is_dir() {
        return WorkspaceDiff { has_checkpoint: false, changes: Vec::new() };
    }
    let mut before = BTreeMap::new();
    let mut after = BTreeMap::new();
    collect_files(&cp_dir, "design", &mut before);
    collect_files(&root.join("design"), "design", &mut after);
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut changes = Vec::new();
    for path in keys {
        match (before.get(path), after.get(path)) {
            (None, Some(new)) => {
                let preview = String::from_utf8_lossy(new).lines().take(3).map(|l| format!("+ {}", l.chars().take(100).collect::<String>())).collect::<Vec<_>>().join("\n");
                changes.push(FileChange { kind: ChangeKind::Added, path: path.clone(), preview });
            }
            (Some(_), None) => {
                changes.push(FileChange { kind: ChangeKind::Deleted, path: path.clone(), preview: String::new() });
            }
            (Some(old), Some(new)) if old != new => {
                changes.push(FileChange { kind: ChangeKind::Modified, path: path.clone(), preview: diff_preview(old, new) });
            }
            _ => {}
        }
    }
    WorkspaceDiff { has_checkpoint: true, changes }
}

/// 직전 체크포인트로 `design/` 을 통째로 되돌린다
pub fn rollback_checkpoint(root: &Path) -> Result<(), String> {
    let cp_dir = root.join(CHECKPOINT_REL);
    if !cp_dir.is_dir() {
        return Err("되돌릴 체크포인트가 없습니다".into());
    }
    copy_dir_clean(&cp_dir, &root.join("design"))
}

// ---- 로컬 처리 결과 저장 · PR 제출 묶음 수집 -----------------------------------

/// 로컬 작업 공간의 `data/responses/<세션>.json` 에 처리 결과를 쓴다(구분·내용·내부 표기 검사 포함)
pub fn write_local_responses(root: &Path, session_id: &str, body: &Responses) -> Result<(), String> {
    if !version::valid_id(session_id) {
        return Err("세션 번호 형식이 맞지 않습니다".into());
    }
    if body.items.is_empty() {
        return Err("처리 결과 항목이 하나 이상 있어야 합니다".into());
    }
    let policy = CheckPolicy::load(&root.join("design"));
    if let Some(hit) = policy.leak_in(&body.plan) {
        return Err(format!("작업 요약에 내부 표기 '{hit}' 가 들어 있습니다. 고객에게 보이는 글이라 뺄 수 있어야 합니다"));
    }
    for (cid, item) in &body.items {
        let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("").trim();
        if !matches!(status, "반영" | "보류" | "범위 검토") {
            return Err(format!("{cid} 의 처리 구분은 '반영', '보류', '범위 검토' 중 하나여야 합니다"));
        }
        let note = item.get("note").and_then(|v| v.as_str()).unwrap_or("").trim();
        if note.is_empty() {
            return Err(format!("{cid} 의 처리 결과 설명이 비어 있습니다"));
        }
        if let Some(hit) = policy.leak_in(note) {
            return Err(format!("{cid} 의 처리 결과에 내부 표기 '{hit}' 가 들어 있습니다"));
        }
    }
    let mut out = body.clone();
    out.session_id = session_id.to_string();
    out.responded_at = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let dir = root.join("data/responses");
    fs::create_dir_all(&dir).map_err(|e| format!("data/responses 폴더 생성 실패: {e}"))?;
    let text = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
    fs::write(dir.join(format!("{session_id}.json")), format!("{text}\n")).map_err(|e| format!("처리 결과 저장 실패: {e}"))
}

/// 로컬 작업 공간에서 변경된 `design/` 파일과(선택) 새 버전 `versions/<v>/`, `data/responses/<세션>.json` 을
/// 서버의 `POST /design/submit-pr` 형식으로 모은다.
pub fn collect_submission_files(root: &Path, version_id: &str, session_id: &str) -> Result<Vec<SubmitWorkFile>, String> {
    let base = load_base_manifest(root);
    let mut current_design = BTreeMap::new();
    collect_files(&root.join("design"), "design", &mut current_design);
    for top in ["AGENTS.md", "feedev.json"] {
        let p = root.join(top);
        if p.is_file()
            && let Ok(bytes) = fs::read(&p)
        {
            current_design.insert(top.to_string(), bytes);
        }
    }

    let mut out = Vec::new();
    match base {
        Some(manifest) => {
            for (path, bytes) in &current_design {
                let hash = sha256_hex(bytes);
                if manifest.files.get(path).map(String::as_str) != Some(hash.as_str()) {
                    out.push(SubmitWorkFile { path: path.clone(), content_base64: Some(STANDARD.encode(bytes)) });
                }
            }
            for old_path in manifest.files.keys() {
                if old_path.starts_with("design/") && !current_design.contains_key(old_path) {
                    out.push(SubmitWorkFile { path: old_path.clone(), content_base64: None });
                }
            }
        }
        None => {
            // 기준 지문이 없으면(사용자가 기존 Git 클론 폴더를 고른 경우) 현재 design/ 전체를 올린다
            for (path, bytes) in &current_design {
                out.push(SubmitWorkFile { path: path.clone(), content_base64: Some(STANDARD.encode(bytes)) });
            }
        }
    }

    let version_id = version_id.trim();
    if !version_id.is_empty() {
        let v_dir = root.join("versions").join(version_id);
        if !v_dir.join("manifest.json").is_file() {
            return Err(format!("로컬 작업 공간에 {version_id} 버전이 없습니다. 먼저 버전을 만드십시오"));
        }
        let mut v_files = BTreeMap::new();
        collect_files(&v_dir, &format!("versions/{version_id}"), &mut v_files);
        for (path, bytes) in v_files {
            out.push(SubmitWorkFile { path, content_base64: Some(STANDARD.encode(bytes)) });
        }
    }

    let session_id = session_id.trim();
    if !session_id.is_empty() {
        let r_path = root.join("data/responses").join(format!("{session_id}.json"));
        if r_path.is_file() {
            let bytes = fs::read(&r_path).map_err(|e| format!("처리 결과 파일을 읽지 못했습니다: {e}"))?;
            out.push(SubmitWorkFile { path: format!("data/responses/{session_id}.json"), content_base64: Some(STANDARD.encode(bytes)) });
        }
    }

    if out.is_empty() {
        return Err("기준 저장소와 달라진 설계 변경 파일이 없습니다".into());
    }
    Ok(out)
}

// ---- 교차 모델 독립 리뷰 실행 ---------------------------------------------------

#[derive(Debug, Clone)]
pub enum ReviewTarget {
    /// 저장된 LLM API 연결로 직접 리뷰 요청
    Llm { conn: Connection, key: String },
    /// 읽기 전용 격리 폴더에서 CLI 에이전트(Claude Code, Codex) 실행
    Cli {
        agent_id: &'static str,
        program: PathBuf,
        settings: AgentSettings,
        conn: Option<(Connection, String)>,
    },
}

impl ReviewTarget {
    pub fn is_external(&self) -> bool {
        match self {
            Self::Llm { conn, .. } => !conn.is_local(),
            Self::Cli { conn: Some((c, _)), .. } => !c.is_local(),
            Self::Cli { conn: None, .. } => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReviewExecution {
    pub reviewer_kind: String,
    pub reviewer_label: String,
    pub model: String,
    pub external: bool,
    pub result: ReviewResult,
    pub markdown: String,
}

/// 전송 판정과 승인 검증을 거친 설계 묶음으로 교차 모델 독립 리뷰를 실행한다
pub fn run_independent_review(target: ReviewTarget, files: &[BundleFile], digest: &str, approval: &str) -> Result<ReviewExecution, String> {
    let external = target.is_external();
    let approval = approval.trim();
    if external && approval.is_empty() {
        return Err("외부 모델로 설계 묶음을 보내려면 승인자·승인 내용을 적어야 합니다".into());
    }
    let check_scan = review_gate::scan_outgoing(files);
    if check_scan.blocked {
        return Err(format!("전송 판정에서 차단된 항목({}건)이 있어 리뷰를 실행하지 않았습니다", check_scan.blocks.len()));
    }
    if check_scan.digest != digest {
        return Err("전송 판정 이후 설계 묶음이 바뀌었습니다. 다시 [전송 판정 실행]을 누르십시오".into());
    }
    match target {
        ReviewTarget::Llm { conn, key } => {
            let max_chars = if conn.context_window > 0 { ((conn.context_window as usize).saturating_mul(2)).clamp(32_000, 320_000) } else { 180_000 };
            let user_prompt = review_gate::inline_review_user_prompt(files, max_chars);
            let reply = llm_client::chat(&conn, &key, Some(review_gate::review_system_prompt()), &user_prompt, 4096)?;
            let parsed = review_gate::parse_review_result(&reply.text)?;
            let model = if reply.model.is_empty() { conn.model.clone() } else { reply.model };
            let markdown = review_gate::render_review_markdown(&conn.label, &model, digest, approval, &parsed);
            Ok(ReviewExecution {
                reviewer_kind: "llm".into(),
                reviewer_label: conn.label,
                model,
                external,
                result: parsed,
                markdown,
            })
        }
        ReviewTarget::Cli { agent_id, program, settings, conn } => {
            let def = agents::agent(agent_id).ok_or_else(|| format!("알 수 없는 에이전트입니다: {agent_id}"))?;
            let llm_ref = conn.as_ref().map(|(c, k)| (c, k.as_str()));
            let prompt = review_gate::cli_review_prompt(digest);
            let plan = agents::plan_review(def, &settings, &prompt, llm_ref)?;

            // 저장소 밖의 격리된 임시 폴더에 설계 묶음만 풀어 놓는다(`data/`, `versions/`, `.git/` 차단)
            let mut nonce = [0u8; 8];
            getrandom::fill(&mut nonce).map_err(|_| "임시 폴더 이름을 만들지 못했습니다".to_string())?;
            let stage_dir = std::env::temp_dir().join("feedev-review-stage").join(nonce.iter().map(|b| format!("{b:02x}")).collect::<String>());
            review_gate::stage_isolated_bundle(files, &stage_dir)?;
            let run_out = agents::run(&program, &plan.args, &plan.env, &stage_dir, &agents::search_dirs(), Duration::from_secs(600));
            let _ = fs::remove_dir_all(&stage_dir);

            if !run_out.ok {
                let why = agents::last_error(&run_out.output).unwrap_or_else(|| run_out.output.lines().last().unwrap_or("오류").to_string());
                return Err(format!("{} 독립 리뷰가 실패했습니다: {why}", def.label));
            }
            let parsed = review_gate::parse_review_result(&run_out.output)?;
            let model = if !settings.model.trim().is_empty() {
                settings.model.clone()
            } else if let Some((c, _)) = &conn {
                c.model.clone()
            } else {
                def.label.to_string()
            };
            let markdown = review_gate::render_review_markdown(def.label, &model, digest, approval, &parsed);
            Ok(ReviewExecution {
                reviewer_kind: "agent".into(),
                reviewer_label: def.label.into(),
                model,
                external,
                result: parsed,
                markdown,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-ws-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn materialize_checkpoint_diff_rollback_and_submission_collection() {
        let dir = fresh("flow");
        let bundle = RepoBundle {
            repo_id: "r1".into(),
            path: "acme/design".into(),
            role: "design".into(),
            branch: "main".into(),
            subdir: String::new(),
            head_commit: "abc123".into(),
            files: vec![
                feedev_core::RepoBundleFile { path: "AGENTS.md".into(), content_base64: STANDARD.encode("# rules\n") },
                feedev_core::RepoBundleFile { path: "design/model.json".into(), content_base64: STANDARD.encode(r#"{"meta":{"project":"예시"}}"#) },
                feedev_core::RepoBundleFile { path: "design/screens/a.html".into(), content_base64: STANDARD.encode("<html>old</html>") },
                feedev_core::RepoBundleFile { path: "design/screens/remove.html".into(), content_base64: STANDARD.encode("<html>bye</html>") },
            ],
            skipped: 0,
        };
        let (_, n) = materialize_from_bundle(&bundle, &dir).unwrap();
        assert_eq!(n, 4);
        assert!(load_base_manifest(&dir).is_some());

        // 체크포인트 저장 후 수정·추가·삭제
        save_checkpoint(&dir).unwrap();
        fs::write(dir.join("design/screens/a.html"), "<html>new</html>").unwrap();
        fs::write(dir.join("design/screens/added.html"), "<html>hi</html>").unwrap();
        fs::remove_file(dir.join("design/screens/remove.html")).unwrap();

        let diff = compute_diff(&dir);
        assert!(diff.has_checkpoint);
        assert_eq!(diff.changes.len(), 3, "{:?}", diff.changes);
        assert!(diff.changes.iter().any(|c| c.path == "design/screens/a.html" && c.kind == ChangeKind::Modified));
        assert!(diff.changes.iter().any(|c| c.path == "design/screens/added.html" && c.kind == ChangeKind::Added));
        assert!(diff.changes.iter().any(|c| c.path == "design/screens/remove.html" && c.kind == ChangeKind::Deleted));

        // PR 제출 묶음: 수정·추가·삭제 + 새 버전 + 처리 결과
        fs::create_dir_all(dir.join("versions/v0.2")).unwrap();
        fs::write(dir.join("versions/v0.2/manifest.json"), r#"{"id":"v0.2"}"#).unwrap();
        let mut items = serde_json::Map::new();
        items.insert("C-001".into(), json!({ "status": "반영", "note": "화면 문구 보완" }));
        write_local_responses(&dir, "S-20261123-01", &Responses { plan: "1건 반영".into(), result_version: "v0.2".into(), items, ..Default::default() }).unwrap();

        let submit = collect_submission_files(&dir, "v0.2", "S-20261123-01").unwrap();
        assert!(submit.iter().any(|f| f.path == "design/screens/a.html" && f.content_base64.is_some()));
        assert!(submit.iter().any(|f| f.path == "design/screens/added.html" && f.content_base64.is_some()));
        assert!(submit.iter().any(|f| f.path == "design/screens/remove.html" && f.content_base64.is_none()));
        assert!(submit.iter().any(|f| f.path == "versions/v0.2/manifest.json" && f.content_base64.is_some()));
        assert!(submit.iter().any(|f| f.path == "data/responses/S-20261123-01.json" && f.content_base64.is_some()));
        assert!(!submit.iter().any(|f| f.path == "design/model.json"), "바뀌지 않은 파일은 제외");

        // 체크포인트로 롤백하면 변경 0건
        rollback_checkpoint(&dir).unwrap();
        assert!(compute_diff(&dir).changes.is_empty());
        assert_eq!(fs::read_to_string(dir.join("design/screens/a.html")).unwrap(), "<html>old</html>");
        assert!(dir.join("design/screens/remove.html").is_file());
        assert!(!dir.join("design/screens/added.html").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_responses_enforces_project_leak_policy() {
        let dir = fresh("resp");
        fs::create_dir_all(dir.join("design")).unwrap();
        fs::write(dir.join("design/feedev.json"), r#"{"leakMode":"custom","leaks":["INTERNAL_ONLY"]}"#).unwrap();
        let mut items = serde_json::Map::new();
        items.insert("C-001".into(), json!({ "status": "반영", "note": "INTERNAL_ONLY 근거로 수정" }));
        let err = write_local_responses(&dir, "S-1", &Responses { plan: "요약".into(), items, ..Default::default() }).unwrap_err();
        assert!(err.contains("INTERNAL_ONLY"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_independent_review_runs_in_isolated_bundle_and_requires_approval() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh("rev");
        fs::create_dir_all(dir.join("design")).unwrap();
        fs::create_dir_all(dir.join("data/sessions")).unwrap();
        fs::write(dir.join("design/model.json"), r#"{"meta":{"project":"시험"}}"#).unwrap();
        fs::write(dir.join("data/sessions/secret.json"), "MUST_NOT_SEE").unwrap();
        let files = review_gate::collect_bundle(&dir).unwrap();
        let digest = review_gate::bundle_digest(&files);

        // 가짜 codex 리뷰어: 격리 폴더에 data/ 가 없는지 확인한 뒤 구조화된 JSON을 출력
        let bin = dir.join("fake-codex");
        fs::write(
            &bin,
            "#!/bin/sh\nif [ -e data ]; then echo 'LEAKED DATA' >&2; exit 2; fi\necho '{\"summary\":\"이상 없음\",\"findings\":[{\"id\":\"F-01\",\"severity\":\"P2\",\"location\":\"UI-EX-010\",\"condition\":\"오류 시\",\"impact\":\"안내 부족\",\"suggestion\":\"재시도 문구 추가\",\"confidence\":\"높음\",\"requirementRefs\":[]}],\"unverified\":[],\"stillValid\":[\"구조 타당\"]}'\n",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let target = ReviewTarget::Cli { agent_id: "codex", program: bin.clone(), settings: AgentSettings::default(), conn: None };
        // 외부 전송인데 승인 문구가 비어 있으면 차단
        assert!(run_independent_review(target.clone(), &files, &digest, "").is_err());
        // 승인 문구가 있으면 격리 폴더에서 실행되고 결과를 돌려준다
        let exec = run_independent_review(target, &files, &digest, "김담당: 승인").unwrap();
        assert_eq!(exec.reviewer_kind, "agent");
        assert_eq!(exec.result.count("P2"), 1);
        assert!(exec.markdown.contains("김담당: 승인") && exec.markdown.contains("F-01"));
        let _ = fs::remove_dir_all(&dir);
    }
}
