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
    AnalysisReportRecord, FileEntry, ProjectRepo, RepoBundle, Responses, SubmitWorkFile,
    design::{
        check::CheckPolicy,
        diff::{DiffEntry, semantic_diff},
        review_gate::{self, BundleFile, ReviewResult},
        version,
    },
    llm::Connection,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    agents,
    client::Api,
    llm_client,
    local_server::app_dir,
    local_settings::AgentSettings,
};

const BASE_MANIFEST_REL: &str = ".feedev/base-manifest.json";
/// 예전 방식의 체크포인트(한 벌만 두고 실행할 때마다 덮어썼다). 남아 있으면 읽기만 한다
const CHECKPOINT_REL: &str = ".feedev/checkpoint/design";
/// 실행할 때마다 시각별로 쌓는 체크포인트(`<시각>/design/`, `<시각>/protected/`, `<시각>/meta.json`)
const CHECKPOINTS_REL: &str = ".feedev/checkpoints";
/// 고정한 버전의 사본. 에이전트가 versions/ 를 고쳤을 때 되돌리는 데 쓴다(버전마다 한 번만 만든다)
const VERSION_BACKUP_REL: &str = ".feedev/version-backup";
const CONTEXT_REL: &str = ".feedev/context";
/// 체크포인트는 최근 것만 남긴다
pub const KEEP_CHECKPOINTS: usize = 5;
/// 지켜야 하는(에이전트가 고치면 안 되는) 자리. 실행 전후 지문을 견준다
const PROTECTED_TOP: [&str; 2] = ["AGENTS.md", "feedev.json"];
const PROTECTED_DIRS: [&str; 2] = ["versions", "data"];
/// data/ 가운데 실행하는 동안에도 서버·앱이 쓰는 자리: 세션 기록(회의 중 코멘트), 확정본(확정·공유 · 폐기), 처리 결과([처리 결과 저장]), 회의 세션 지정.
/// 에이전트가 고친 보호 파일로 보지 않고 되돌리지도 않는다(되돌리면 그 사이 확정한 세션의 확정본이 지워지거나 처리 결과가 실행 전 글로 돌아간다)
const SERVER_WRITTEN: [&str; 4] = ["data/sessions/", "data/inbox/", "data/responses/", "data/meeting-session.json"];

/// 서버·앱이 쓰는 자리인지(`SERVER_WRITTEN`)
fn server_written(path: &str) -> bool {
    SERVER_WRITTEN.iter().any(|place| if place.ends_with('/') { path.starts_with(place) } else { path == *place })
}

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
    /// 짧은 미리보기(바뀐 곳 앞뒤 한 줄씩, 몇 줄까지만). model.json 은 항목 단위 요약
    pub preview: String,
    /// [전체 보기]에 보일 차이(바뀐 곳 앞뒤 세 줄씩)
    pub full: String,
}

/// 체크포인트 하나의 기록
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckpointMeta {
    pub id: String,
    /// 남긴 시각(RFC 3339)
    pub at: String,
    /// 무엇을 하기 전에 남겼는지. 예: 'Claude Code · 피드백 반영 S-20261129-01'
    pub label: String,
    /// 지켜야 하는 파일(versions/, data/, AGENTS.md, feedev.json)의 실행 전 지문
    pub protected: BTreeMap<String, String>,
    /// 에이전트가 끝난 때의 design/ 지문. 그 뒤 사람이 고친 파일을 가려낸다
    pub after: BTreeMap<String, String>,
    /// 실행하는 동안 바뀐, 지켜야 하는 파일(실행 전후를 견준 것. 그 뒤 사람이 한 일은 넣지 않는다)
    pub touched: Vec<String>,
}

/// 지켜야 하는 파일에 생긴 변경
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedChange {
    pub kind: ChangeKind,
    pub path: String,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceDiff {
    pub has_checkpoint: bool,
    /// 견준 체크포인트
    pub checkpoint: Option<CheckpointMeta>,
    pub changes: Vec<FileChange>,
    /// model.json 의 항목 단위 변경(추가 · 변경 · 삭제)
    pub model_items: Vec<DiffEntry>,
    /// 에이전트가 고치면 안 되는 파일에 생긴 변경(versions/, data/, AGENTS.md, feedev.json)
    pub protected: Vec<ProtectedChange>,
    /// 에이전트가 끝난 뒤 사람이 고친 design/ 파일(되돌리면 함께 사라진다)
    pub edited_after: Vec<String>,
}

impl WorkspaceDiff {
    pub fn count(&self, kind: ChangeKind) -> usize {
        self.changes.iter().filter(|c| c.kind == kind).count()
    }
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
    let Some((markdown, json)) = confirmed_copy(api, slug, session_id)? else {
        if md_path.is_file() && json_path.is_file() {
            return Ok(());
        }
        return Err(format!("확정된 피드백 세션({session_id})을 서버에서 찾지 못했습니다"));
    };
    if let Some(markdown) = markdown {
        fs::write(&md_path, markdown).map_err(|e| format!("확정본 마크다운 저장 실패: {e}"))?;
    }
    fs::write(&json_path, json).map_err(|e| format!("확정본 JSON 저장 실패: {e}"))?;
    Ok(())
}

/// 서버의 확정본으로 만든 두 벌의 내용: (마크다운, JSON). 실행 준비(`sync_inbox_session`)가 쓰는 것과 보내기 전 검사(`confirmed_scan_files`)가 보는 것이 같게 한곳에서 만든다.
/// 서버 목록에 없으면 없다. 서버 목록에 '폐기'로 나오면 반영하지 않는다(작업 폴더에 남은 예전 확정본을 확정본으로 넘기지 않게).
/// 서버가 마크다운을 주지 않으면 그 칸은 없다(있는 파일을 그대로 둔다)
fn confirmed_copy(api: &Api, slug: &str, session_id: &str) -> Result<Option<(Option<String>, String)>, String> {
    let inbox = api.inbox(slug)?;
    let Some(item) = inbox.iter().find(|i| i.session_id == session_id && !i.withdrawn) else {
        if inbox.iter().any(|i| i.session_id == session_id && i.withdrawn) {
            return Err(format!("피드백 세션({session_id})은 폐기되어 반영하지 않습니다. [설계 검토]에서 확인하고 '할 일'에서 다른 세션을 고르십시오"));
        }
        return Ok(None);
    };
    let session = api.session(slug, session_id)?;
    Ok(Some(((!item.markdown.is_empty()).then(|| item.markdown.clone()), confirmed_json(&session))))
}

/// 확정본 JSON. 공유에서 제외된 코멘트(`include == false`)는 싣지 않고 수만 센다
fn confirmed_json(session: &feedev_core::review::Session) -> String {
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
    format!("{text}\n")
}

/// 피드백 반영을 맡기기 전에: 에이전트가 먼저 읽을 확정본(`data/inbox/<세션>.md` · `.json`)을 보내기 전 민감정보 검사에 넣으려고 읽는다.
/// 실행 준비가 쓸 내용과 같다(서버 목록에 없으면 이미 있는 파일을 읽는다). 확정본에는 고객이 쓴 코멘트 글과 작성자 이름이 그대로 들어 있다
pub fn confirmed_scan_files(api: &Api, slug: &str, session_id: &str, root: &Path) -> Result<Vec<BundleFile>, String> {
    if !version::valid_id(session_id) {
        return Err("세션 번호 형식이 맞지 않습니다".into());
    }
    let (md_rel, json_rel) = (format!("data/inbox/{session_id}.md"), format!("data/inbox/{session_id}.json"));
    let on_disk = |rel: &str| fs::read(root.join(rel)).ok();
    let (markdown, json) = match confirmed_copy(api, slug, session_id)? {
        Some((markdown, json)) => (markdown.map(String::into_bytes).or_else(|| on_disk(&md_rel)), Some(json.into_bytes())),
        None => match (on_disk(&md_rel), on_disk(&json_rel)) {
            (Some(md), Some(json)) => (Some(md), Some(json)),
            _ => return Err(format!("확정된 피드백 세션({session_id})을 서버에서 찾지 못했습니다")),
        },
    };
    Ok([(md_rel, markdown), (json_rel, json)].into_iter().filter_map(|(path, bytes)| bytes.map(|bytes| BundleFile { path, bytes })).collect())
}

/// 폴더 아래 파일을 모두 읽는다. `collect_files` 와 달리 점으로 시작하는 이름(.env.production · .github/ 등)도 읽는다:
/// 분석이 가리키는 AS-IS 원본의 사본은 그런 이름으로도 맥락 폴더에 놓여 에이전트에게 넘어간다. 연결(심볼릭 링크)은 따라가지 않는다
fn collect_all_files(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        let full = dir.join(&name);
        let Ok(meta) = fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = format!("{prefix}/{name}");
        if meta.is_dir() {
            collect_all_files(&full, &rel, out);
        } else if meta.is_file()
            && let Ok(bytes) = fs::read(&full)
        {
            out.insert(rel, bytes);
        }
    }
}

/// 작업 폴더에 둔(에이전트나 밖의 도구가 읽을) 확정본과 참고 자료를 보내기 전 검사용으로 읽는다: `.feedev/context/` 아래 파일 전부(점으로 시작하는 이름 포함)와 `data/inbox/<세션>.md` · `.json`.
/// [지시문 복사]가 준비를 마친 뒤 실제로 둔 그대로를 검사한다
pub fn staged_scan_files(root: &Path, session: Option<&str>) -> Vec<BundleFile> {
    let mut files = BTreeMap::new();
    collect_all_files(&root.join(CONTEXT_REL), CONTEXT_REL, &mut files);
    if let Some(sid) = session.filter(|s| version::valid_id(s)) {
        for rel in [format!("data/inbox/{sid}.md"), format!("data/inbox/{sid}.json")] {
            if let Ok(bytes) = fs::read(root.join(&rel)) {
                files.insert(rel, bytes);
            }
        }
    }
    files.into_iter().map(|(path, bytes)| BundleFile { path, bytes }).collect()
}

/// 에이전트에게 넘길 참고 자료로 고른 것
#[derive(Debug, Clone, Default)]
pub struct ContextSelection {
    pub files: Vec<FileEntry>,
    pub repos: Vec<ProjectRepo>,
    /// 최근 분석 결과 요약과, 분석한 AS-IS 폴더에서 복사할 원본 파일
    pub analysis: Option<AnalysisContext>,
}

impl ContextSelection {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.repos.is_empty() && self.analysis.is_none()
    }
}

/// 실행 전에 무엇을 넘기는지(지시문에 덧붙일 문단과 화면에 보일 목록). 실제로 쓰는 것과 같은 규칙으로 만든다
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextPlan {
    pub appendix: Option<String>,
    /// 화면에 보일 목록. 예: '자료실 파일 2개 (34 KB)'
    pub items: Vec<String>,
}

/// 지시문 끝에 붙이는 참고 자료 안내. 미리보기와 실제 실행이 같은 글을 쓰도록 한곳에서 만든다
fn context_appendix(count: usize, analysis: bool, asis_copies: usize, asis_folder: Option<&Path>) -> Option<String> {
    if count == 0 {
        return None;
    }
    let mut text = format!(
        "\n\n참고 자료({count}건)를 `.feedev/context/` 에 준비해 두었다. 작업 전에 `.feedev/context/INDEX.md` 와 해당 파일들을 먼저 읽고 반영하라. `.feedev/context/` 안의 파일은 수정하지 않는다."
    );
    if analysis {
        text.push_str("\n최근 분석 결과 요약은 `.feedev/context/analysis.md` 에 있다. 등급별 위험(P0·P1)·규칙 후보와 '이 분석이 보지 않은 것'을 먼저 읽고, 설계에 반영한 항목에는 근거가 된 기존 코드의 '파일:줄'을 internal 메모에 남긴다. 분석이 보지 않은 범위에 걸친 것은 추측해 채우지 말고 질문(ask)으로 남긴다.");
    }
    if asis_copies > 0 {
        let origin = asis_folder.map(|p| format!("(원본 폴더: {}, 원본은 고치지 않는다)", p.display())).unwrap_or_default();
        text.push_str(&format!("\n분석에 쓴 기존 코드(AS-IS)의 원본 사본 {asis_copies}개는 `.feedev/context/asis/` 에 있다{origin}. 화면·API·데이터 규칙을 옮길 때 이 사본을 읽어 확인한다."));
    }
    Some(text)
}

fn kb(bytes: u64) -> String {
    format!("{} KB", bytes.div_ceil(1024))
}

/// 실행 전에 넘길 것을 미리 센다(내려받지 않는다). [지시문 보기]가 이것을 보인다
pub fn context_plan(sel: &ContextSelection) -> ContextPlan {
    let mut items = Vec::new();
    let mut count = 0usize;
    if !sel.files.is_empty() {
        let bytes: i64 = sel.files.iter().map(|f| f.size.max(0)).sum();
        items.push(format!("자료실 파일 {}개 ({})", sel.files.len(), kb(bytes as u64)));
        count += sel.files.len();
    }
    for r in &sel.repos {
        items.push(format!("AS-IS 저장소 {} ({}) 전체 사본", r.path, r.branch));
        count += 1;
    }
    let mut copies = 0usize;
    let mut asis_folder = None;
    if let Some(a) = &sel.analysis {
        items.push(format!("최근 분석 결과 요약 .feedev/context/analysis.md ({})", kb(a.markdown.len() as u64)));
        count += 1;
        let found = a.existing_sources();
        copies = found.len();
        if copies > 0 {
            let bytes: u64 = found.iter().map(|(_, size)| *size).sum();
            items.push(format!("분석이 가리키는 AS-IS 원본 사본 {copies}개 ({}) → .feedev/context/asis/", kb(bytes)));
            count += 1;
            asis_folder = a.as_is_folder.clone();
        } else if let Some(folder) = &a.as_is_folder {
            items.push(format!("AS-IS 폴더 {} 에서 분석이 가리키는 원본 파일을 찾지 못해 사본은 넣지 않습니다", folder.display()));
        }
    }
    ContextPlan { appendix: context_appendix(count, sel.analysis.is_some(), copies, asis_folder.as_deref()), items }
}

/// 선택한 자료실 파일·AS-IS 저장소·최근 분석 결과를 `<작업 폴더>/.feedev/context/` 에 스테이징하고,
/// 에이전트 지시문에 덧붙일 안내 문단을 돌려준다. 고른 것이 없으면 예전 자료를 지우고 `None` 이다.
pub fn stage_context(api: &Api, slug: &str, root: &Path, sel: &ContextSelection) -> Result<Option<String>, String> {
    let ctx_dir = root.join(CONTEXT_REL);
    if ctx_dir.exists() {
        let _ = fs::remove_dir_all(&ctx_dir);
    }
    if sel.is_empty() {
        return Ok(None);
    }
    fs::create_dir_all(&ctx_dir).map_err(|e| format!("참고 자료 폴더 생성 실패: {e}"))?;
    let mut index_lines = vec!["# 작업 참고 자료 (.feedev/context)".to_string(), String::new(), "이 폴더의 자료는 참고용이며 버전(versions/)과 Git 커밋에 포함되지 않는다.".to_string(), String::new()];
    let mut count = 0usize;

    if !sel.files.is_empty() {
        index_lines.push("## 자료실 파일".into());
        let files_dir = ctx_dir.join("files");
        fs::create_dir_all(&files_dir).map_err(|e| e.to_string())?;
        for f in &sel.files {
            let bytes = api.download(slug, &f.id)?;
            let short_id: String = f.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
            let fname = format!("{}-{short_id}-{}", f.category, safe_name(&f.name));
            fs::write(files_dir.join(&fname), &bytes).map_err(|e| format!("자료 저장 실패({}): {e}", f.name))?;
            index_lines.push(format!("- `.feedev/context/files/{fname}` ({} · {} bytes)", f.category, bytes.len()));
            count += 1;
        }
        index_lines.push(String::new());
    }

    if !sel.repos.is_empty() {
        index_lines.push("## AS-IS 코드 저장소".into());
        let repos_dir = ctx_dir.join("repos");
        fs::create_dir_all(&repos_dir).map_err(|e| e.to_string())?;
        for r in &sel.repos {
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

    let mut copies = 0usize;
    let mut asis_folder = None;
    if let Some(a) = &sel.analysis {
        let (lines, n) = stage_analysis(&ctx_dir, a)?;
        index_lines.extend(lines);
        count += 1;
        copies = n;
        if copies > 0 {
            count += 1;
            asis_folder = a.as_is_folder.clone();
        }
    }

    fs::write(ctx_dir.join("INDEX.md"), index_lines.join("\n")).map_err(|e| format!("참고 자료 목차 저장 실패: {e}"))?;
    Ok(context_appendix(count, sel.analysis.is_some(), copies, asis_folder.as_deref()))
}

/// 분석 요약(`analysis.md`)과 분석이 가리키는 AS-IS 원본의 사본(`asis/`)을 맥락 폴더에 둔다. 목차 줄과 사본 수를 돌려준다
pub fn stage_analysis(ctx_dir: &Path, a: &AnalysisContext) -> Result<(Vec<String>, usize), String> {
    fs::create_dir_all(ctx_dir).map_err(|e| format!("참고 자료 폴더 생성 실패: {e}"))?;
    fs::write(ctx_dir.join("analysis.md"), &a.markdown).map_err(|e| format!("분석 요약 저장 실패: {e}"))?;
    let mut lines = vec!["## 최근 분석 결과".to_string(), "- `.feedev/context/analysis.md` (등급별 위험 · 규칙 후보 · API · 테이블 · 화면 · 이 분석이 보지 않은 것)".to_string()];
    let mut copies = 0usize;
    if let Some(folder) = &a.as_is_folder {
        let asis_dir = ctx_dir.join("asis");
        for (rel, _) in a.existing_sources() {
            let target = asis_dir.join(&rel);
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::copy(folder.join(&rel), &target).is_ok() {
                copies += 1;
            }
        }
        if copies > 0 {
            lines.push(format!("- `.feedev/context/asis/` (분석이 가리키는 AS-IS 원본 사본 {copies}개 · 원본 폴더 {})", folder.display()));
        }
    }
    lines.push(String::new());
    Ok((lines, copies))
}

// ---- 분석 결과를 에이전트 맥락으로 -------------------------------------------------

/// 에이전트에게 넘길 최근 분석 결과
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnalysisContext {
    /// `.feedev/context/analysis.md` 에 쓸 글
    pub markdown: String,
    /// 분석 결과가 가리키는 기존 코드 파일(분석한 폴더 기준 상대 경로)
    pub sources: Vec<String>,
    /// 분석에 쓴 이 컴퓨터의 AS-IS 폴더(원본은 고치지 않는다)
    pub as_is_folder: Option<PathBuf>,
    /// 화면에 보일 한 줄 요약. 예: '파일 18개 · API 9건 · 위험 3건(P0 1)'
    pub brief: String,
}

/// 원본 사본으로 넣는 파일의 상한(지시문 맥락이 너무 커지지 않게)
const MAX_SOURCE_FILES: usize = 150;
const MAX_SOURCE_BYTES: u64 = 512 * 1024;
const MAX_SOURCE_TOTAL: u64 = 8 * 1024 * 1024;

impl AnalysisContext {
    /// AS-IS 폴더에 실제로 있는 원본 파일과 크기(상한 안에서)
    pub fn existing_sources(&self) -> Vec<(String, u64)> {
        let Some(folder) = &self.as_is_folder else { return Vec::new() };
        // 폴더 안의 연결(심볼릭 링크)된 폴더를 따라 AS-IS 폴더 밖의 파일을 사본으로 넣지 않는다(에이전트에게 넘어간다)
        let Ok(root) = folder.canonicalize() else { return Vec::new() };
        let mut out = Vec::new();
        let mut total = 0u64;
        for rel in &self.sources {
            if out.len() >= MAX_SOURCE_FILES {
                break;
            }
            let path = folder.join(rel);
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES || total + meta.len() > MAX_SOURCE_TOTAL {
                continue;
            }
            if !path.canonicalize().is_ok_and(|real| real.starts_with(&root)) {
                continue;
            }
            total += meta.len();
            out.push((rel.clone(), meta.len()));
        }
        out
    }

    /// 맥락 폴더에 두어 에이전트에게 넘길 파일(분석 요약 · AS-IS 원본 사본)을 `.feedev/context/` 기준 경로로 읽는다.
    /// 외부 모델로 보내기 전 민감정보 검사(`review_gate::scan_outgoing`)에 함께 넘긴다
    pub fn scan_files(&self) -> Vec<BundleFile> {
        let mut files = vec![BundleFile { path: format!("{CONTEXT_REL}/analysis.md"), bytes: self.markdown.clone().into_bytes() }];
        if let Some(folder) = &self.as_is_folder {
            for (rel, _) in self.existing_sources() {
                if let Ok(bytes) = fs::read(folder.join(&rel)) {
                    files.push(BundleFile { path: format!("{CONTEXT_REL}/asis/{rel}"), bytes });
                }
            }
        }
        files
    }
}

fn jstr<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn jlist<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// 분석이 적은 위치(`src/A.java:42`, `src/A.java`)에서 파일 경로만 떼어 낸다. 폴더 밖을 가리키면 버린다
fn source_path(location: &str) -> Option<String> {
    let first = location.split([' ', ',', ';', '(', ')']).find(|p| !p.is_empty())?;
    let path = match first.rsplit_once(':') {
        Some((head, tail)) if !head.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => first,
    };
    let path = path.trim_start_matches("./");
    let ok = !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.contains('.') && path.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
    ok.then(|| path.to_string())
}

fn push_source(sources: &mut Vec<String>, location: &str) {
    if let Some(p) = source_path(location)
        && !sources.contains(&p)
    {
        sources.push(p);
    }
}

/// 분석이 가리키는 기존 코드 파일을 사본으로 넣을 차례대로 모은다: 위험(P0 먼저) → 규칙 후보 → API → 테이블 → 화면 → 예약 작업 · 접근 규칙 · 운영 의존성 · 버전 올릴 곳 · 부채 · 스택.
/// 분석 결과의 모양이 바뀌어도 아는 칸만 읽는다(모르는 칸은 건너뛴다)
fn analysis_sources(as_is: &Value) -> Vec<String> {
    let mut sources = Vec::new();
    let mut risks: Vec<&Value> = jlist(as_is, "rebuildRisks").iter().collect();
    risks.sort_by_key(|r| match jstr(r, "severity") {
        "P0" => 0,
        "P1" => 1,
        "P2" => 2,
        _ => 3,
    });
    for r in risks {
        push_source(&mut sources, jstr(r, "location"));
    }
    for key in ["ruleCandidates", "endpoints", "entities", "screens", "scheduledJobs", "accessRules", "opsDependencies", "upgradeItems", "debtItems", "stack"] {
        for item in jlist(as_is, key) {
            push_source(&mut sources, jstr(item, "file"));
        }
    }
    sources
}

/// 화면에 보일 한 줄 요약. 예: '파일 18개 · API 9건 · 엔티티 3건 · 위험 3건(P0 1) · 부분 분석'
fn analysis_brief(report: &AnalysisReportRecord) -> String {
    let a = &report.as_is;
    let mut eps = report.extracted.endpoints.clone();
    eps.extend(a.endpoints.iter().cloned());
    let apis = feedev_core::design::analyze::dedup_endpoints(&eps).len();
    let p0 = a.rebuild_risks.iter().filter(|r| r.severity == "P0").count();
    format!(
        "파일 {}개 · API {apis}건 · 엔티티 {}건 · 위험 {}건{}{}",
        a.files_scanned,
        a.entities.len(),
        a.rebuild_risks.len(),
        if p0 > 0 { format!("(P0 {p0})") } else { String::new() },
        if a.partial { " · 부분 분석" } else { "" }
    )
}

/// 최근 분석 기록으로 에이전트가 읽을 요약을 만든다. 글은 분석 화면의 내보내기와 같은 함수(`analysis_page::analysis_markdown`)로 만들어
/// 화면·내보내기·설계 작업·구현이 같은 글을 쓴다. 원천은 기록의 `source` 를 쓴다(이 컴퓨터에만 남은 원천이 있으면 부르는 쪽이 채워 넘긴다).
/// 분석이 가리키는 기존 코드 파일은 AS-IS 원본 사본으로 넣을 목록으로 따로 모은다
pub fn analysis_context(report: &AnalysisReportRecord, as_is_folder: Option<&Path>) -> AnalysisContext {
    let markdown = crate::analysis_page::analysis_markdown(report, report.source.as_ref(), as_is_folder);
    let as_is = serde_json::to_value(&report.as_is).unwrap_or(Value::Null);
    AnalysisContext { markdown, sources: analysis_sources(&as_is), as_is_folder: as_is_folder.map(Path::to_path_buf), brief: analysis_brief(report) }
}

// ---- 실행 준비 -------------------------------------------------------------------

/// 에이전트에게 넘기기 직전의 준비 결과
#[derive(Debug, Clone)]
pub struct PreparedRun {
    /// 덧붙임까지 붙인 최종 지시문
    pub prompt: String,
    pub checkpoint: CheckpointMeta,
}

/// 실행 준비를 한곳에서 한다: 확정본 동기화 → 참고 자료 스테이징 → 체크포인트 → 최종 지시문.
/// [실행]과 [지시문 복사](밖의 도구로 돌리기)가 모두 이 길을 거친다(밖에서 돌려도 Diff·되돌리기가 잡히게).
pub fn prepare_run(api: &Api, slug: &str, folder: &Path, session: Option<&str>, prompt: &str, label: &str, sel: &ContextSelection) -> Result<PreparedRun, String> {
    prepare_run_checked(api, slug, folder, session, prompt, label, sel, |_| Ok(()))
}

/// `prepare_run` 과 같되, 확정본과 참고 자료를 작업 폴더에 둔 뒤 체크포인트를 남기기 전에 `check` 로 둔 것을 본다(보내기 전 검사가 본 내용인지 등).
/// 거절하면 체크포인트를 남기지 않고 멈춘다(돌리지 않은 실행의 체크포인트가 오래된 체크포인트를 밀어내지 않게)
#[allow(clippy::too_many_arguments)]
pub fn prepare_run_checked(api: &Api, slug: &str, folder: &Path, session: Option<&str>, prompt: &str, label: &str, sel: &ContextSelection, check: impl FnOnce(&Path) -> Result<(), String>) -> Result<PreparedRun, String> {
    fs::create_dir_all(folder.join(".feedev")).map_err(|e| format!(".feedev 폴더를 만들지 못했습니다: {e}"))?;
    // 확정본을 먼저 맞춘 뒤에 체크포인트를 남긴다(앱이 쓴 확정본이 에이전트가 고친 것으로 잡히지 않게).
    // 참고 자료(.feedev/context)는 체크포인트가 지키는 자리가 아니라 먼저 두어도 체크포인트는 같다
    if let Some(sid) = session {
        sync_inbox_session(api, slug, sid, folder)?;
    }
    let appendix = stage_context(api, slug, folder, sel)?;
    check(folder)?;
    let checkpoint = save_checkpoint(folder, label)?;
    let mut full = prompt.to_string();
    if let Some(appendix) = appendix {
        full.push_str(&appendix);
    }
    Ok(PreparedRun { prompt: full, checkpoint })
}

// ---- 체크포인트 · Diff · 롤백 --------------------------------------------------

fn checkpoints_dir(root: &Path) -> PathBuf {
    root.join(CHECKPOINTS_REL)
}

fn checkpoint_design(root: &Path, id: &str) -> PathBuf {
    if id == "legacy" { root.join(CHECKPOINT_REL) } else { checkpoints_dir(root).join(id).join("design") }
}

fn hashes(files: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, String> {
    files.iter().map(|(k, v)| (k.clone(), sha256_hex(v))).collect()
}

/// 지켜야 하는 파일(versions/, data/, AGENTS.md, feedev.json)의 내용
fn protected_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for dir in PROTECTED_DIRS {
        collect_files(&root.join(dir), dir, &mut out);
    }
    for top in PROTECTED_TOP {
        if let Ok(bytes) = fs::read(root.join(top)) {
            out.insert(top.to_string(), bytes);
        }
    }
    out
}

fn design_hashes(root: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    collect_files(&root.join("design"), "design", &mut files);
    hashes(&files)
}

fn read_meta(root: &Path, id: &str) -> Option<CheckpointMeta> {
    fs::read_to_string(checkpoints_dir(root).join(id).join("meta.json")).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn write_meta(root: &Path, meta: &CheckpointMeta) -> Result<(), String> {
    let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    fs::write(checkpoints_dir(root).join(&meta.id).join("meta.json"), text).map_err(|e| format!("체크포인트 기록을 쓰지 못했습니다: {e}"))
}

/// 고정한 버전의 사본을 둔다(버전마다 한 번). 지금 버전이 만든 때와 같을 때만 사본을 만든다(이미 바뀐 것을 사본으로 남기지 않게)
fn backup_versions(root: &Path) {
    for m in version::manifests(root) {
        let live = root.join("versions").join(&m.id);
        let backup = root.join(VERSION_BACKUP_REL).join(&m.id);
        if backup.join("manifest.json").is_file() || !version::valid_id(&m.id) {
            continue;
        }
        if version::tree_hash(&live).ok().as_deref() == Some(m.tree_hash.as_str()) {
            let _ = copy_dir_clean(&live, &backup);
        }
    }
}

/// 에이전트 실행 직전에 체크포인트를 쌓는다: `design/` 사본, 지켜야 하는 파일의 지문과 사본. 최근 다섯 개만 남긴다
pub fn save_checkpoint(root: &Path, label: &str) -> Result<CheckpointMeta, String> {
    let now = Utc::now();
    let mut id = now.format("%Y%m%d-%H%M%S-%3f").to_string();
    let base = checkpoints_dir(root);
    let mut n = 1;
    while base.join(&id).exists() {
        n += 1;
        id = format!("{}-{n}", now.format("%Y%m%d-%H%M%S-%3f"));
    }
    let dir = base.join(&id);
    copy_dir_clean(&root.join("design"), &dir.join("design"))?;
    let protected = protected_files(root);
    for (rel, bytes) in &protected {
        // versions/ 는 버전 사본(한 번만)으로 지키고, 나머지(data/, AGENTS.md, feedev.json)는 체크포인트마다 사본을 둔다
        if rel.starts_with("versions/") {
            continue;
        }
        let target = dir.join("protected").join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&target, bytes).map_err(|e| format!("지킬 파일의 사본을 남기지 못했습니다({rel}): {e}"))?;
    }
    backup_versions(root);
    let meta = CheckpointMeta { id: id.clone(), at: now.to_rfc3339(), label: label.chars().take(200).collect(), protected: hashes(&protected), ..Default::default() };
    write_meta(root, &meta)?;
    // 오래된 것은 지운다
    let mut all = list_checkpoints(root);
    all.retain(|c| c.id != "legacy");
    for old in all.iter().skip(KEEP_CHECKPOINTS) {
        let _ = fs::remove_dir_all(base.join(&old.id));
    }
    Ok(meta)
}

/// 남아 있는 체크포인트(새것부터). 예전 방식의 체크포인트가 있으면 맨 뒤에 둔다
pub fn list_checkpoints(root: &Path) -> Vec<CheckpointMeta> {
    let mut out: Vec<CheckpointMeta> = Vec::new();
    if let Ok(entries) = fs::read_dir(checkpoints_dir(root)) {
        for entry in entries.flatten() {
            let Ok(id) = entry.file_name().into_string() else { continue };
            if entry.path().join("design").is_dir() {
                out.push(read_meta(root, &id).unwrap_or(CheckpointMeta { id: id.clone(), ..Default::default() }));
            }
        }
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    if root.join(CHECKPOINT_REL).is_dir() {
        out.push(CheckpointMeta { id: "legacy".into(), label: "이전 방식 체크포인트".into(), ..Default::default() });
    }
    out
}

fn find_checkpoint(root: &Path, id: Option<&str>) -> Option<CheckpointMeta> {
    let all = list_checkpoints(root);
    match id {
        Some(id) => all.into_iter().find(|c| c.id == id),
        None => all.into_iter().next(),
    }
}

/// 에이전트가 끝난 때를 남긴다: design/ 지문(그 뒤 사람이 고친 것을 되돌리기 전에 알리려고)과,
/// 실행하는 동안 바뀐 지켜야 하는 파일(versions/, data/, AGENTS.md, feedev.json). 바뀐 지켜야 하는 파일을 돌려준다
pub fn mark_after_run(root: &Path, id: &str) -> Vec<ProtectedChange> {
    let Some(mut meta) = read_meta(root, id) else { return Vec::new() };
    meta.after = design_hashes(root);
    let now = hashes(&protected_files(root));
    let keys: BTreeSet<&String> = now.keys().chain(meta.protected.keys()).collect();
    // 세션 기록 · 확정본 · 처리 결과 · 회의 세션 지정은 실행하는 동안에도 서버·앱이 쓴다(`SERVER_WRITTEN`). 에이전트가 고친 것으로 보지 않는다
    meta.touched = keys.into_iter().filter(|k| now.get(*k) != meta.protected.get(*k) && !server_written(k)).cloned().collect();
    let _ = write_meta(root, &meta);
    protected_changes(root, &meta)
}

/// 줄 단위 차이. 앞뒤의 같은 줄을 떼고 가운데를 가장 긴 공통 줄로 견준다(줄 번호끼리 견주지 않는다).
/// 바뀐 곳마다 앞뒤 `context` 줄을 붙이고, `max_lines` 줄을 넘으면 자른다(잘렸으면 true)
pub fn line_diff(old: &str, new: &str, context: usize, max_lines: usize) -> (String, bool) {
    #[derive(Clone, Copy, PartialEq)]
    enum Op {
        Same,
        Del,
        Add,
    }
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut ops: Vec<(Op, &str, usize)> = Vec::with_capacity(a.len() + b.len()); // (종류, 글, 새 파일 기준 줄 번호)
    for (i, line) in a[..pre].iter().enumerate() {
        ops.push((Op::Same, line, i + 1));
    }
    if am.len().saturating_mul(bm.len()) <= 4_000_000 {
        // 가장 긴 공통 부분 수열(뒤에서부터 채운 표)
        let (n, m) = (am.len(), bm.len());
        let mut table = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                table[i * (m + 1) + j] = if am[i] == bm[j] { table[(i + 1) * (m + 1) + j + 1] + 1 } else { table[(i + 1) * (m + 1) + j].max(table[i * (m + 1) + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                ops.push((Op::Same, am[i], pre + j + 1));
                i += 1;
                j += 1;
            } else if i < n && (j == m || table[(i + 1) * (m + 1) + j] >= table[i * (m + 1) + j + 1]) {
                // 바뀐 줄은 지운 줄을 먼저, 새 줄을 뒤에 보인다
                ops.push((Op::Del, am[i], pre + j + 1));
                i += 1;
            } else {
                ops.push((Op::Add, bm[j], pre + j + 1));
                j += 1;
            }
        }
    } else {
        // 너무 크면 가운데를 통째로 바뀐 것으로 본다
        ops.extend(am.iter().map(|l| (Op::Del, *l, pre + 1)));
        ops.extend(bm.iter().enumerate().map(|(j, l)| (Op::Add, *l, pre + j + 1)));
    }
    for (k, line) in b[b.len() - suf..].iter().enumerate() {
        ops.push((Op::Same, line, b.len() - suf + k + 1));
    }
    // 바뀐 줄 앞뒤 context 줄만 보인다
    let changed: Vec<usize> = ops.iter().enumerate().filter(|(_, o)| o.0 != Op::Same).map(|(i, _)| i).collect();
    let mut keep = vec![false; ops.len()];
    for &i in &changed {
        for k in i.saturating_sub(context)..=(i + context).min(ops.len().saturating_sub(1)) {
            keep[k] = true;
        }
    }
    let clip = |l: &str| l.chars().take(160).collect::<String>();
    let mut out: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut last_kept: Option<usize> = None;
    for (i, (op, line, no)) in ops.iter().enumerate() {
        if !keep[i] {
            continue;
        }
        if last_kept.is_none_or(|l| l + 1 != i) {
            out.push(format!("@@ {no}번째 줄 근처"));
        }
        last_kept = Some(i);
        out.push(match op {
            Op::Same => format!("  {}", clip(line)),
            Op::Del => format!("- {}", clip(line)),
            Op::Add => format!("+ {}", clip(line)),
        });
        if out.len() >= max_lines {
            truncated = changed.last().is_some_and(|&c| c > i);
            break;
        }
    }
    (out.join("\n"), truncated)
}

fn change_label(change: &str) -> &'static str {
    match change {
        "added" => "추가",
        "removed" => "삭제",
        _ => "변경",
    }
}

/// model.json 두 벌의 항목 단위 차이
fn model_items(old: &[u8], new: &[u8]) -> Vec<DiffEntry> {
    let (Ok(a), Ok(b)) = (serde_json::from_slice::<Value>(old), serde_json::from_slice::<Value>(new)) else { return Vec::new() };
    semantic_diff("체크포인트", Some(&a), "작업본", &b).entries
}

/// 현재 `design/` 과 가장 최근 체크포인트 사이의 변경 목록을 계산한다
#[cfg_attr(not(test), allow(dead_code))]
pub fn compute_diff(root: &Path) -> WorkspaceDiff {
    compute_diff_against(root, None)
}

/// 현재 `design/` 과 그 체크포인트(없으면 가장 최근 것) 사이의 변경. 지켜야 하는 파일의 변경과 실행 뒤 사람이 고친 파일도 함께 센다
pub fn compute_diff_against(root: &Path, id: Option<&str>) -> WorkspaceDiff {
    let Some(cp) = find_checkpoint(root, id) else {
        return WorkspaceDiff::default();
    };
    let mut before = BTreeMap::new();
    let mut after = BTreeMap::new();
    collect_files(&checkpoint_design(root, &cp.id), "design", &mut before);
    collect_files(&root.join("design"), "design", &mut after);
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut changes = Vec::new();
    let mut items = Vec::new();
    for path in keys {
        match (before.get(path), after.get(path)) {
            (None, Some(new)) => {
                let text = String::from_utf8_lossy(new);
                let (preview, _) = line_diff("", &text, 0, 3);
                let (full, _) = line_diff("", &text, 0, 400);
                changes.push(FileChange { kind: ChangeKind::Added, path: path.clone(), preview, full });
            }
            (Some(_), None) => {
                changes.push(FileChange { kind: ChangeKind::Deleted, path: path.clone(), preview: String::new(), full: String::new() });
            }
            (Some(old), Some(new)) if old != new => {
                let (ot, nt) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
                let (mut full, cut) = line_diff(&ot, &nt, 3, 400);
                if cut {
                    full.push_str("\n… (길어서 400줄까지만 보입니다)");
                }
                let preview = if path == "design/model.json" {
                    items = model_items(old, new);
                    let mut lines: Vec<String> = items.iter().take(6).map(|e| format!("· {} {} {} — {}", change_label(&e.change), e.id, e.label, e.summary)).collect();
                    if items.len() > 6 {
                        lines.push(format!("· 그 밖에 항목 {}개", items.len() - 6));
                    }
                    if lines.is_empty() { line_diff(&ot, &nt, 1, 8).0 } else { lines.join("\n") }
                } else {
                    line_diff(&ot, &nt, 1, 8).0
                };
                changes.push(FileChange { kind: ChangeKind::Modified, path: path.clone(), preview, full });
            }
            _ => {}
        }
    }
    let protected = protected_changes(root, &cp);
    let edited_after = if cp.after.is_empty() {
        Vec::new()
    } else {
        let now = design_hashes(root);
        let keys: BTreeSet<&String> = now.keys().chain(cp.after.keys()).collect();
        keys.into_iter().filter(|k| now.get(*k) != cp.after.get(*k)).cloned().collect()
    };
    WorkspaceDiff { has_checkpoint: true, checkpoint: Some(cp), changes, model_items: items, protected, edited_after }
}

/// 실행하는 동안 바뀐 지켜야 하는 파일 가운데 아직 실행 전과 다른 것(되돌렸으면 빠진다).
/// 서버·앱이 쓰는 자리는 예전 기록에 적혀 있어도 보이지 않는다(되돌리라고 권하지 않는다)
fn protected_changes(root: &Path, cp: &CheckpointMeta) -> Vec<ProtectedChange> {
    let mut out = Vec::new();
    for k in cp.touched.iter().filter(|k| !server_written(k)) {
        let now = fs::read(root.join(k)).ok().map(|b| sha256_hex(&b));
        let kind = match (cp.protected.get(k), now.as_ref()) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Deleted,
            (Some(a), Some(b)) if a != b => ChangeKind::Modified,
            _ => continue,
        };
        out.push(ProtectedChange { kind, path: k.clone() });
    }
    out
}

/// 지켜야 하는 파일 하나를 체크포인트 때로 되돌린다. 새로 생긴 파일이면 지운다.
/// 서버·앱이 쓰는 자리(확정본 · 처리 결과 · 세션 기록 · 회의 세션 지정)는 지우거나 덮지 않는다
pub fn restore_protected(root: &Path, id: &str, path: &str) -> Result<(), String> {
    if !safe_rel_path(path) || !(PROTECTED_TOP.contains(&path) || PROTECTED_DIRS.iter().any(|d| path.starts_with(&format!("{d}/")))) {
        return Err(format!("되돌릴 수 없는 경로입니다: {path}"));
    }
    if server_written(path) {
        return Err(format!("{path} 은(는) 서버·앱이 쓰는 자리(확정본 · 처리 결과 · 세션 기록 · 회의 세션)라 되돌리지 않습니다"));
    }
    let meta = read_meta(root, id).ok_or("체크포인트 기록을 찾지 못했습니다")?;
    let target = root.join(path);
    if !meta.protected.contains_key(path) {
        return fs::remove_file(&target).map_err(|e| format!("새로 생긴 파일을 지우지 못했습니다({path}): {e}"));
    }
    let source = match path.strip_prefix("versions/") {
        Some(rest) => root.join(VERSION_BACKUP_REL).join(rest),
        None => checkpoints_dir(root).join(id).join("protected").join(path),
    };
    let bytes = fs::read(&source).map_err(|_| format!("{path} 의 사본이 없어 되돌리지 못했습니다"))?;
    if sha256_hex(&bytes) != meta.protected[path] {
        return Err(format!("{path} 의 사본이 실행 전과 달라 되돌리지 않았습니다"));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&target, bytes).map_err(|e| format!("{path} 를 되돌리지 못했습니다: {e}"))
}

/// 그 체크포인트(없으면 가장 최근 것)로 `design/` 을 통째로 되돌린다
pub fn rollback_checkpoint(root: &Path, id: Option<&str>) -> Result<CheckpointMeta, String> {
    let cp = find_checkpoint(root, id).ok_or("되돌릴 체크포인트가 없습니다")?;
    let dir = checkpoint_design(root, &cp.id);
    if !dir.is_dir() {
        return Err("되돌릴 체크포인트가 없습니다".into());
    }
    copy_dir_clean(&dir, &root.join("design"))?;
    Ok(cp)
}

// ---- 서버 작업본으로 바꾸기 전에: 이 컴퓨터에서 바꾼 것 -------------------------------

/// 받아 둔 기준과 달라진 로컬 파일(design/, AGENTS.md, feedev.json, 처리 결과 data/responses/, 버전 기록 versions/<버전>/manifest.json).
/// 서버 작업본으로 바꾸면 서버 묶음의 것으로 덮이거나 사라지는 것이다
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalChanges {
    /// 기준 지문이 있는지(없으면 고른 폴더라 design/ · 처리 결과 · 버전 기록 전체를 바뀐 것으로 본다)
    pub has_base: bool,
    /// 바뀐 파일. 지운 파일은 '(지움)'을 붙인다
    pub changed: Vec<String>,
}

/// 버전 기록(`versions/<버전>/manifest.json`)인지. 서버 묶음은 버전마다 이 파일만 싣는다
fn version_manifest(path: &str) -> bool {
    path.strip_prefix("versions/").and_then(|rest| rest.strip_suffix("/manifest.json")).is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

/// 서버 작업본으로 바꿀 때 서버 묶음으로 덮이는 자리(앱이 서버의 확정본으로 맞추는 data/inbox 는 뺀다)
fn pulled_over(path: &str) -> bool {
    path.starts_with("design/") || PROTECTED_TOP.contains(&path) || path.starts_with("data/responses/") || version_manifest(path)
}

pub fn local_changes(root: &Path) -> LocalChanges {
    let mut current = BTreeMap::new();
    collect_files(&root.join("design"), "design", &mut current);
    for top in PROTECTED_TOP {
        if let Ok(bytes) = fs::read(root.join(top)) {
            current.insert(top.to_string(), bytes);
        }
    }
    // [로컬에 처리 결과 저장]·[로컬 버전 만들기]로 이 컴퓨터에 둔 것도 서버 묶음의 같은 이름 파일로 덮인다
    collect_files(&root.join("data/responses"), "data/responses", &mut current);
    for entry in fs::read_dir(root.join("versions")).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let rel = format!("versions/{name}/manifest.json");
        if version::valid_id(&name)
            && fs::symlink_metadata(root.join(&rel)).is_ok_and(|m| m.is_file())
            && let Ok(bytes) = fs::read(root.join(&rel))
        {
            current.insert(rel, bytes);
        }
    }
    match load_base_manifest(root) {
        Some(base) => {
            let mut changed: Vec<String> = current.iter().filter(|(p, bytes)| base.files.get(*p).map(String::as_str) != Some(sha256_hex(bytes).as_str())).map(|(p, _)| p.clone()).collect();
            for old in base.files.keys() {
                if pulled_over(old) && !current.contains_key(old) {
                    changed.push(format!("{old} (지움)"));
                }
            }
            LocalChanges { has_base: true, changed }
        }
        None => LocalChanges { has_base: false, changed: current.keys().filter(|p| !PROTECTED_TOP.contains(&p.as_str())).cloned().collect() },
    }
}

/// 바뀐 파일을 `.feedev/backup-<시각>/` 에 둔다. 지운 파일은 목록(`DELETED.txt`)으로 남긴다
pub fn backup_local_changes(root: &Path, changes: &LocalChanges) -> Result<PathBuf, String> {
    let dir = root.join(".feedev").join(format!("backup-{}", Utc::now().format("%Y%m%d-%H%M%S")));
    fs::create_dir_all(&dir).map_err(|e| format!("백업 폴더를 만들지 못했습니다: {e}"))?;
    let mut deleted = Vec::new();
    for path in &changes.changed {
        if let Some(gone) = path.strip_suffix(" (지움)") {
            deleted.push(gone.to_string());
            continue;
        }
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(root.join(path), &target).map_err(|e| format!("백업하지 못했습니다({path}): {e}"))?;
    }
    if !deleted.is_empty() {
        fs::write(dir.join("DELETED.txt"), deleted.join("\n") + "\n").map_err(|e| e.to_string())?;
    }
    Ok(dir)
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
pub(crate) mod tests {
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
        save_checkpoint(&dir, "시험").unwrap();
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
        rollback_checkpoint(&dir, None).unwrap();
        assert!(compute_diff(&dir).changes.is_empty());
        assert_eq!(fs::read_to_string(dir.join("design/screens/a.html")).unwrap(), "<html>old</html>");
        assert!(dir.join("design/screens/remove.html").is_file());
        assert!(!dir.join("design/screens/added.html").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_diff_follows_lines_not_line_numbers() {
        // 규칙 하나를 맨 앞에 끼우고 한 줄만 고쳐도, 실제로 바뀐 두 곳만 보인다(줄 번호로 견주면 뒤가 모두 바뀐 것처럼 보였다)
        let old: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let new = format!("inserted\n{}", old.replace("line 30\n", "line 30 changed\n"));
        let (text, cut) = line_diff(&old, &new, 1, 100);
        let changed: Vec<&str> = text.lines().filter(|l| l.starts_with("+ ") || l.starts_with("- ")).collect();
        assert_eq!(changed, ["+ inserted", "- line 30", "+ line 30 changed"], "{text}");
        assert!(!cut && text.contains("@@ 1번째 줄 근처") && text.contains("  line 29") && text.contains("  line 31"), "{text}");
        // 줄 수를 넘으면 잘렸다고 알린다
        let many_old: String = (1..=50).map(|i| format!("a{i}\n")).collect();
        let many_new: String = (1..=50).map(|i| format!("b{i}\n")).collect();
        let (short, cut) = line_diff(&many_old, &many_new, 0, 10);
        assert!(cut && short.lines().count() == 10);
        assert_eq!(line_diff("같음\n", "같음\n", 3, 10).0, "");
    }

    #[test]
    fn checkpoints_stack_up_and_rollback_says_what_goes_away() {
        let dir = fresh("stack");
        fs::create_dir_all(dir.join("design")).unwrap();
        fs::create_dir_all(dir.join("data/sessions")).unwrap();
        let model = |method: &str| serde_json::json!({ "interfaces": [{ "id": "IF-AN-02", "name": "상세 조회", "method": method }], "rules": [{ "id": "RL-SY-01", "name": "규칙" }] }).to_string();
        fs::write(dir.join("design/model.json"), model("GET")).unwrap();
        fs::write(dir.join("AGENTS.md"), "# 규칙\n").unwrap();
        fs::write(dir.join("data/sessions/S-1.json"), "{}").unwrap();
        fs::create_dir_all(dir.join("data/inbox")).unwrap();
        fs::write(dir.join("data/inbox/S-1.md"), "확정본").unwrap();
        fs::create_dir_all(dir.join("versions/v0.1")).unwrap();
        fs::write(dir.join("versions/v0.1/model.json"), "{}").unwrap();
        let hash = version::tree_hash(&dir.join("versions/v0.1")).unwrap();
        fs::write(dir.join("versions/v0.1/manifest.json"), serde_json::json!({ "id": "v0.1", "treeHash": hash }).to_string()).unwrap();

        // 체크포인트는 쌓이고 최근 다섯 개만 남는다
        let first = save_checkpoint(&dir, "첫 실행").unwrap();
        for i in 0..6 {
            save_checkpoint(&dir, &format!("실행 {i}")).unwrap();
        }
        let all = list_checkpoints(&dir);
        assert_eq!(all.len(), KEEP_CHECKPOINTS);
        assert!(!all.iter().any(|c| c.id == first.id) && all[0].label == "실행 5");
        let run = save_checkpoint(&dir, "Claude Code · 직접 지시").unwrap();

        // 에이전트가 model.json 의 IF-AN-02 를 PUT 으로 고치고, 버전·AGENTS.md 까지 건드렸다. 그 사이 서버는 세션 기록과 확정본을 썼다
        fs::write(dir.join("design/model.json"), model("PUT")).unwrap();
        fs::write(dir.join("versions/v0.1/model.json"), "{\"tampered\":true}").unwrap();
        fs::write(dir.join("data/sessions/S-1.json"), "{\"x\":1}").unwrap();
        fs::write(dir.join("data/inbox/S-1.md"), "서버가 다시 공유한 확정본").unwrap();
        fs::write(dir.join("AGENTS.md"), "# 고침\n").unwrap();
        fs::write(dir.join("data/inbox-note.txt"), "새 파일").unwrap();
        let touched = mark_after_run(&dir, &run.id);
        let paths: Vec<&str> = touched.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["AGENTS.md", "data/inbox-note.txt", "versions/v0.1/model.json"]);
        // 세션 기록 · 확정본은 실행 중에도 서버가 쓰므로(회의 중 코멘트 · 확정·공유) 에이전트가 고친 것으로 보지 않는다
        assert!(!paths.contains(&"data/sessions/S-1.json") && !paths.contains(&"data/inbox/S-1.md"), "{paths:?}");
        assert_eq!(version::verify(&dir).unwrap(), ["v0.1"]);

        // 차이: model.json 은 항목 단위로 보인다
        let diff = compute_diff(&dir);
        assert_eq!(diff.checkpoint.as_ref().map(|c| c.id.as_str()), Some(run.id.as_str()));
        assert!(diff.model_items.iter().any(|e| e.id == "IF-AN-02" && e.change == "modified"), "{:?}", diff.model_items);
        assert!(!diff.model_items.iter().any(|e| e.id == "RL-SY-01"), "고치지 않은 규칙은 보이지 않는다");
        assert!(diff.changes[0].preview.contains("변경 IF-AN-02") && diff.changes[0].full.contains("+ "));

        // 실행 뒤 사람이 고친 파일은 따로 센다
        fs::write(dir.join("design/extra.html"), "<p>사람이 더함</p>").unwrap();
        let diff = compute_diff(&dir);
        assert_eq!(diff.edited_after, ["design/extra.html"]);
        assert_eq!((diff.count(ChangeKind::Added), diff.count(ChangeKind::Modified)), (1, 1));

        // 지켜야 하는 파일은 하나씩 되돌린다(버전은 버전 사본에서, 새로 생긴 파일은 지운다)
        for p in ["versions/v0.1/model.json", "AGENTS.md", "data/inbox-note.txt"] {
            restore_protected(&dir, &run.id, p).unwrap();
        }
        assert!(version::verify(&dir).unwrap().is_empty());
        assert_eq!(fs::read_to_string(dir.join("AGENTS.md")).unwrap(), "# 규칙\n");
        assert_eq!(fs::read_to_string(dir.join("data/inbox/S-1.md")).unwrap(), "서버가 다시 공유한 확정본", "서버가 쓴 확정본은 건드리지 않는다");
        assert_eq!(fs::read_to_string(dir.join("data/sessions/S-1.json")).unwrap(), "{\"x\":1}", "서버가 쓴 세션 기록은 건드리지 않는다");
        assert!(!dir.join("data/inbox-note.txt").exists());
        assert!(compute_diff(&dir).protected.is_empty());
        assert!(restore_protected(&dir, &run.id, "../etc/passwd").is_err() && restore_protected(&dir, &run.id, "design/model.json").is_err());

        // 고른 체크포인트로 되돌린다
        let back = rollback_checkpoint(&dir, Some(&run.id)).unwrap();
        assert_eq!(back.id, run.id);
        assert!(fs::read_to_string(dir.join("design/model.json")).unwrap().contains("GET") && !dir.join("design/extra.html").exists());
        assert!(compute_diff(&dir).changes.is_empty());
        assert!(rollback_checkpoint(&dir, Some("없는-체크포인트")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replacing_the_workspace_from_the_server_counts_and_backs_up_local_edits() {
        let dir = fresh("pull");
        let bundle = RepoBundle {
            repo_id: "r1".into(),
            path: "acme/design".into(),
            role: "design".into(),
            branch: "main".into(),
            subdir: String::new(),
            head_commit: "abc123".into(),
            files: vec![
                feedev_core::RepoBundleFile { path: "AGENTS.md".into(), content_base64: STANDARD.encode("# rules\n") },
                feedev_core::RepoBundleFile { path: "design/model.json".into(), content_base64: STANDARD.encode("{}") },
                feedev_core::RepoBundleFile { path: "design/screens/a.html".into(), content_base64: STANDARD.encode("<p>a</p>") },
            ],
            skipped: 0,
        };
        materialize_from_bundle(&bundle, &dir).unwrap();
        assert_eq!(local_changes(&dir), LocalChanges { has_base: true, changed: vec![] });
        assert_eq!(load_base_manifest(&dir).unwrap().head_commit, "abc123", "PR 의 기준 커밋으로 보낸다");
        fs::write(dir.join("design/screens/a.html"), "<p>고침</p>").unwrap();
        fs::write(dir.join("design/screens/new.html"), "<p>새</p>").unwrap();
        fs::remove_file(dir.join("design/model.json")).unwrap();
        let changes = local_changes(&dir);
        assert_eq!(changes.changed, ["design/screens/a.html", "design/screens/new.html", "design/model.json (지움)"]);
        let backup = backup_local_changes(&dir, &changes).unwrap();
        assert!(backup.starts_with(dir.join(".feedev")) && backup.file_name().unwrap().to_string_lossy().starts_with("backup-"));
        assert_eq!(fs::read_to_string(backup.join("design/screens/a.html")).unwrap(), "<p>고침</p>");
        assert_eq!(fs::read_to_string(backup.join("DELETED.txt")).unwrap(), "design/model.json\n");
        // 기준 지문이 없는 폴더(직접 고른 클론)는 design/ 전체가 바뀌는 것으로 센다
        fs::remove_file(dir.join(".feedev/base-manifest.json")).unwrap();
        let unknown = local_changes(&dir);
        assert!(!unknown.has_base && unknown.changed.len() == 2);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이 컴퓨터에만 여는 가짜 서버: 로그인과 `routes`(요청 첫 줄의 앞부분, 답할 JSON)에 답한다. 없는 요청은 404
    pub(crate) fn routed_server(routes: Vec<(String, String)>) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes = std::sync::Arc::new(routes);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let routes = routes.clone();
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
                    let login = r#"{"token":"t","user":{"id":"u","email":"dev@int.example","name":"개발자","systemAdmin":false,"active":true}}"#.to_string();
                    let found = if first.starts_with("POST /api/auth/login") { Some(login) } else { routes.iter().find(|(prefix, _)| first.starts_with(prefix.as_str())).map(|(_, reply)| reply.clone()) };
                    let (status, reply) = match found {
                        Some(reply) => ("200 OK", reply),
                        None => ("404 Not Found", r#"{"error":"없는 요청"}"#.to_string()),
                    };
                    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
                });
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// 확정해 공유한 세션 하나를 돌려주는 가짜 서버(프로젝트 p). 공유한 코멘트(`comment`)와 공유에서 뺀 코멘트가 하나씩 있다
    pub(crate) fn confirmed_session_server(session_id: &str, comment: &str) -> String {
        let session = json!({ "id": session_id, "title": "1차 협의", "date": "2026-11-30", "owner": "김담당", "versionId": "v0.1", "status": "shared", "sharedAt": "2026-11-30T01:00:00Z",
            "comments": [
                { "id": "C-001", "target": { "type": "screen", "id": "UI-AN-010", "label": "주문 목록" }, "text": comment, "author": { "login": "customer@client.example", "name": "고객 담당" } },
                { "id": "C-002", "target": { "type": "screen", "id": "UI-AN-010" }, "include": false, "text": "공유하지 않은 메모 010-3456-7890" }
            ] });
        let inbox = json!([{ "sessionId": session_id, "title": "1차 협의", "date": "2026-11-30", "versionId": "v0.1", "sharedAt": "2026-11-30T01:00:00Z", "count": 1, "withdrawn": false, "hasResponse": false, "markdown": format!("# 1차 협의\n\n- C-001 주문 목록: {comment}\n") }]);
        routed_server(vec![("GET /api/projects/p/inbox ".into(), inbox.to_string()), (format!("GET /p/p/api/sessions/{session_id} "), session.to_string())])
    }

    /// 피드백 반영이 에이전트에게 넘기는 확정본(고객 코멘트 · 작성자)도 보내기 전 검사에 들어가고, 검사가 보는 내용은 실행 준비가 쓰는 것과 바이트까지 같다
    #[test]
    fn the_confirmed_copy_is_scanned_as_it_will_be_written() {
        let sid = "S-20261130-01";
        let server = confirmed_session_server(sid, "담당 김OO 010-2345-6789로 연락 주세요");
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let dir = fresh("confirmed");
        let files = confirmed_scan_files(&api, "p", sid, &dir).unwrap();
        let (md, js) = (format!("data/inbox/{sid}.md"), format!("data/inbox/{sid}.json"));
        assert_eq!(files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), [md.clone(), js.clone()]);
        let report = review_gate::scan_outgoing(&files);
        let blocked: BTreeSet<&str> = report.blocks.iter().map(|b| b.file.as_str()).collect();
        assert!(report.blocked && blocked.contains(md.as_str()) && blocked.contains(js.as_str()), "{:?}", report.blocks);
        // 공유에서 뺀 코멘트는 확정본에 싣지 않는다(검사에도 넣지 않는다)
        let json_text = String::from_utf8_lossy(&files[1].bytes).to_string();
        assert!(json_text.contains("고객 담당") && !json_text.contains("010-3456-7890") && json_text.contains("\"excluded\": 1"), "{json_text}");
        // 실행 준비가 쓰는 것과 같다
        sync_inbox_session(&api, "p", sid, &dir).unwrap();
        assert_eq!(fs::read(dir.join(&md)).unwrap(), files[0].bytes);
        assert_eq!(fs::read(dir.join(&js)).unwrap(), files[1].bytes);
        // 서버 목록에 없는 세션은 이미 둔 파일을 읽는다(실행 준비도 그 파일을 그대로 넘긴다). 둘 다 없으면 실행 준비처럼 막는다
        let gone = "S-20261130-09";
        assert!(confirmed_scan_files(&api, "p", gone, &dir).unwrap_err().contains("찾지 못했습니다"));
        fs::write(dir.join(format!("data/inbox/{gone}.md")), "# 예전 확정본 010-2345-6789").unwrap();
        fs::write(dir.join(format!("data/inbox/{gone}.json")), "{}").unwrap();
        assert!(review_gate::scan_outgoing(&confirmed_scan_files(&api, "p", gone, &dir).unwrap()).blocked);
        assert!(confirmed_scan_files(&api, "p", "../etc", &dir).is_err());
        // [지시문 복사] 뒤에는 작업 폴더에 둔 그대로를 읽는다(참고 자료 포함)
        fs::create_dir_all(dir.join(".feedev/context/files")).unwrap();
        fs::write(dir.join(".feedev/context/files/requirement-ab12cd34-고객샘플.pdf"), b"%PDF-1.7\n\x00\x01").unwrap();
        fs::write(dir.join(".feedev/context/INDEX.md"), "# 작업 참고 자료").unwrap();
        let staged: Vec<String> = staged_scan_files(&dir, Some(sid)).into_iter().map(|f| f.path).collect();
        assert_eq!(staged, [".feedev/context/INDEX.md".to_string(), ".feedev/context/files/requirement-ab12cd34-고객샘플.pdf".into(), js.clone(), md.clone()]);
        assert!(staged_scan_files(&dir, Some("../x")).iter().all(|f| f.path.starts_with(".feedev/context/")));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 폐기한 세션(서버 목록에 '폐기'로 나온다)은 반영하지 않는다: 작업 폴더에 예전 확정본이 남아 있어도 그것을 확정본으로 넘기거나 검사하지 않는다
    #[test]
    fn a_discarded_session_is_not_handed_over_from_its_old_copy() {
        let sid = "S-20261130-04";
        let inbox = json!([{ "sessionId": sid, "title": "", "date": "", "versionId": "v0.1", "sharedAt": "", "count": 0, "withdrawn": true, "hasResponse": false, "markdown": "폐기된 세션입니다. 사유: 범위 밖" }]);
        let server = routed_server(vec![("GET /api/projects/p/inbox ".into(), inbox.to_string())]);
        let (api, _) = crate::client::login(&server, "dev@int.example", "pw").unwrap();
        let dir = fresh("discarded");
        // 폐기 전에 맞춰 둔 확정본이 작업 폴더에 남아 있다
        fs::create_dir_all(dir.join("data/inbox")).unwrap();
        fs::write(dir.join(format!("data/inbox/{sid}.md")), "# 예전 확정본").unwrap();
        fs::write(dir.join(format!("data/inbox/{sid}.json")), "{}").unwrap();
        let scan = confirmed_scan_files(&api, "p", sid, &dir).unwrap_err();
        let sync = sync_inbox_session(&api, "p", sid, &dir).unwrap_err();
        for err in [&scan, &sync] {
            assert!(err.contains("폐기되어 반영하지 않습니다") && err.contains("'할 일'에서 다른 세션"), "{err}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 분석이 가리키는 AS-IS 원본에는 점으로 시작하는 파일(.env.production · .github/workflows/…)도 있고, 실행 준비는 그 사본도 맥락 폴더에 둔다.
    /// 작업 폴더에 둔 것을 읽는 검사([지시문 복사] 뒤의 알림 · 돌리기 직전 견주기)도 그 파일을 빠뜨리지 않는다([실행]의 검사가 읽는 사본과 같다)
    #[test]
    fn staged_copies_of_dot_files_are_read_for_the_check_too() {
        let dir = fresh("staged-dot");
        let legacy = dir.join("legacy");
        fs::create_dir_all(legacy.join(".github/workflows")).unwrap();
        fs::write(legacy.join(".env.production"), "AWS_ACCESS_KEY_ID=AKIAABCDEFGHIJKLMNOP\n").unwrap();
        fs::write(legacy.join(".github/workflows/deploy.yml"), "token: ghp_0123456789abcdefghijABCDEFGHIJ\n").unwrap();
        fs::write(legacy.join("app.js"), "console.log(1)\n").unwrap();
        let a = AnalysisContext { markdown: "# 분석".into(), sources: vec![".env.production".into(), ".github/workflows/deploy.yml".into(), "app.js".into()], as_is_folder: Some(legacy.clone()), brief: String::new() };
        let root = dir.join("ws");
        let (_, copies) = stage_analysis(&root.join(CONTEXT_REL), &a).unwrap();
        assert_eq!(copies, 3);
        let staged = staged_scan_files(&root, None);
        let paths: Vec<&str> = staged.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, [".feedev/context/analysis.md", ".feedev/context/asis/.env.production", ".feedev/context/asis/.github/workflows/deploy.yml", ".feedev/context/asis/app.js"]);
        // [실행]의 검사가 읽는 분석 사본과 같은 자리 · 같은 내용이다
        let scanned: Vec<BundleFile> = a.scan_files();
        assert_eq!(scanned.iter().map(|f| f.path.as_str()).collect::<BTreeSet<_>>(), paths.iter().copied().collect::<BTreeSet<_>>());
        let report = review_gate::scan_outgoing(&staged);
        assert!(report.blocks.iter().any(|b| b.file.ends_with("/.env.production")) && report.blocks.iter().any(|b| b.file.ends_with("/deploy.yml")), "{:?}", report.blocks);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 실행하는 동안 서버·앱이 쓴 확정본 · 처리 결과 · 회의 세션 지정은 에이전트가 고친 보호 파일로 잡지 않고, 되돌리기로 지우거나 덮지도 않는다
    #[test]
    fn files_the_server_writes_during_a_run_are_not_blamed_on_the_agent() {
        let dir = fresh("server-writes");
        fs::create_dir_all(dir.join("design")).unwrap();
        fs::write(dir.join("design/model.json"), "{}").unwrap();
        fs::create_dir_all(dir.join("data/responses")).unwrap();
        fs::write(dir.join("data/responses/S-00.json"), r#"{"plan":"실행 전"}"#).unwrap();
        let run = save_checkpoint(&dir, "Claude Code · 피드백 반영 S-01").unwrap();
        // 실행하는 동안 [설계 검토]에서 S-02 를 확정·공유하고 S-03 을 폐기했다. S-00 처리 결과를 고쳐 저장하고 회의 세션도 정했다(서버·앱이 쓴다)
        fs::create_dir_all(dir.join("data/inbox")).unwrap();
        fs::write(dir.join("data/inbox/S-02.json"), "{}").unwrap();
        fs::write(dir.join("data/inbox/S-02.md"), "# S-02 확정본").unwrap();
        fs::write(dir.join("data/inbox/S-03.withdrawn.json"), "{}").unwrap();
        fs::write(dir.join("data/responses/S-00.json"), r#"{"plan":"고객 요청으로 고침"}"#).unwrap();
        fs::write(dir.join("data/meeting-session.json"), r#"{"sessionId":"S-02"}"#).unwrap();
        // 그 밖의 data/ 자리는 그대로 잡는다
        fs::write(dir.join("data/notes.txt"), "에이전트가 둔 파일").unwrap();
        let touched = mark_after_run(&dir, &run.id);
        assert_eq!(touched.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["data/notes.txt"]);
        assert_eq!(compute_diff(&dir).protected.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(), ["data/notes.txt"]);
        // 되돌리기는 그 자리의 파일을 지우거나 실행 전 글로 덮지 않는다
        for p in ["data/inbox/S-02.json", "data/inbox/S-02.md", "data/responses/S-00.json", "data/meeting-session.json"] {
            assert!(restore_protected(&dir, &run.id, p).is_err(), "{p}");
        }
        assert!(dir.join("data/inbox/S-02.json").is_file() && dir.join("data/inbox/S-02.md").is_file());
        assert!(fs::read_to_string(dir.join("data/responses/S-00.json")).unwrap().contains("고객 요청으로 고침"));
        // 예전 기록(그 자리까지 적힌 체크포인트)도 그 자리를 '에이전트가 고침'으로 보이지 않는다
        let mut meta = read_meta(&dir, &run.id).unwrap();
        meta.touched.extend(["data/inbox/S-02.json".to_string(), "data/responses/S-00.json".to_string()]);
        write_meta(&dir, &meta).unwrap();
        assert_eq!(compute_diff(&dir).protected.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(), ["data/notes.txt"]);
        restore_protected(&dir, &run.id, "data/notes.txt").unwrap();
        assert!(!dir.join("data/notes.txt").exists() && compute_diff(&dir).protected.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// [서버 작업본으로 바꾸기]는 로컬에 저장한 처리 결과(data/responses)와 로컬 버전 기록(versions/<버전>/manifest.json)도 바뀐 파일로 세고 백업한다
    #[test]
    fn replacing_the_workspace_also_counts_saved_responses_and_local_versions() {
        let dir = fresh("pull-responses");
        let file = |path: &str, text: &str| feedev_core::RepoBundleFile { path: path.into(), content_base64: STANDARD.encode(text) };
        let bundle = RepoBundle {
            repo_id: "r1".into(),
            path: "acme/design".into(),
            role: "design".into(),
            branch: "main".into(),
            subdir: String::new(),
            head_commit: "abc123".into(),
            files: vec![
                file("AGENTS.md", "# rules\n"),
                file("design/model.json", "{}"),
                file("data/inbox/S-01.md", "# 확정본"),
                file("data/responses/S-01.json", r#"{"sessionId":"S-01","plan":"앞서 병합한 처리 결과"}"#),
                file("versions/v0.1/manifest.json", r#"{"id":"v0.1"}"#),
            ],
            skipped: 0,
        };
        materialize_from_bundle(&bundle, &dir).unwrap();
        assert!(local_changes(&dir).changed.is_empty());
        // 고객 요청으로 S-01 처리 결과를 고쳐 [로컬에 처리 결과 저장]을 누르고, 로컬 버전 v0.2 를 만들었다(아직 PR 전)
        let mut items = serde_json::Map::new();
        items.insert("C-001".into(), json!({ "status": "반영", "note": "고객 요청으로 고친 처리 결과" }));
        write_local_responses(&dir, "S-01", &Responses { plan: "1건 반영".into(), items, ..Default::default() }).unwrap();
        fs::create_dir_all(dir.join("versions/v0.2")).unwrap();
        fs::write(dir.join("versions/v0.2/manifest.json"), r#"{"id":"v0.2"}"#).unwrap();
        fs::write(dir.join("versions/v0.2/model.json"), "{}").unwrap();
        // 앱이 서버의 확정본으로 맞춘 data/inbox 는 이 컴퓨터에서 바꾼 것이 아니다
        fs::write(dir.join("data/inbox/S-01.md"), "# 서버에서 다시 맞춘 확정본").unwrap();
        let changes = local_changes(&dir);
        assert_eq!(changes.changed, ["data/responses/S-01.json", "versions/v0.2/manifest.json"]);
        let backup = backup_local_changes(&dir, &changes).unwrap();
        assert!(fs::read_to_string(backup.join("data/responses/S-01.json")).unwrap().contains("고객 요청으로 고친 처리 결과"));
        assert_eq!(fs::read_to_string(backup.join("versions/v0.2/manifest.json")).unwrap(), r#"{"id":"v0.2"}"#);
        // 지운 처리 결과·버전 기록도 센다(받으면 서버의 것이 다시 놓인다)
        fs::remove_file(dir.join("versions/v0.1/manifest.json")).unwrap();
        assert!(local_changes(&dir).changed.contains(&"versions/v0.1/manifest.json (지움)".to_string()));
        // 기준 지문이 없는 폴더도 처리 결과와 버전 기록을 센다
        fs::remove_file(dir.join(".feedev/base-manifest.json")).unwrap();
        let unknown = local_changes(&dir);
        assert!(!unknown.has_base && unknown.changed == ["data/responses/S-01.json", "design/model.json", "versions/v0.2/manifest.json"], "{:?}", unknown.changed);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 분석 기록 하나(Spring 주문 관리 레거시). 맥락 시험들이 함께 쓴다
    pub(crate) fn sample_report() -> AnalysisReportRecord {
        let as_is = serde_json::json!({
            "filesScanned": 18, "languages": { "Java": 11 }, "frameworks": ["Spring Boot"],
            "endpoints": [{ "method": "GET", "path": "/api/customers", "file": "src/main/java/order/CustomerController.java", "line": 42, "summary": "고객 목록" }],
            "entities": [{ "name": "Customer", "table": "customers", "file": "src/main/java/order/Customer.java", "columns": ["id", "name"] }],
            "screens": [], "envVars": ["DB_URL"], "authSignals": [], "testFiles": [], "debtNotes": [],
            "rebuildRisks": [
                { "severity": "P1", "category": "인증/보안", "location": "-", "detail": "인증 신호 없음", "recommendation": "확인" },
                { "severity": "P0", "category": "거대 클래스", "location": "src/main/java/order/OrderService.java:661", "detail": "661줄", "recommendation": "나눈다" }
            ],
            "ruleCandidates": [{ "kind": "물리 삭제", "file": "src/main/java/order/OrderRules.java", "line": 7, "text": "orders.deleteById(id)", "symbol": "cancel", "count": 1 }],
            "partial": true,
            "skipped": [{ "reason": "크기 상한(512KB)을 넘어 읽지 않은 파일", "count": 1, "examples": ["src/main/java/order/Big.java"], "affectsResult": true }]
        });
        AnalysisReportRecord {
            id: "a1".into(),
            summary: "Spring Boot 주문 관리".into(),
            as_is: serde_json::from_value(as_is).unwrap(),
            extracted: feedev_core::design::analyze::DocExtractResult { open_questions: vec!["메일 발송 주기".into()], ..Default::default() },
            user_name: "김개발".into(),
            created_at: "2026-11-29T10:00:00Z".into(),
            source: Some(feedev_core::AnalysisSource { folder: "legacy-order".into(), commit: Some("a5ac5b2".into()), branch: Some("main".into()), dirty: false }),
        }
    }

    #[test]
    fn the_latest_analysis_goes_to_the_agent_as_analysis_md() {
        let dir = fresh("analysis");
        let legacy = dir.join("legacy");
        fs::create_dir_all(legacy.join("src/main/java/order")).unwrap();
        fs::write(legacy.join("src/main/java/order/OrderService.java"), "class OrderService {}").unwrap();
        fs::write(legacy.join("src/main/java/order/CustomerController.java"), "@GetMapping(\"/api/customers\")").unwrap();
        fs::write(legacy.join("src/main/java/order/OrderRules.java"), "void cancel(Long id) { orders.deleteById(id); }").unwrap();
        let report = sample_report();
        let ctx = analysis_context(&report, Some(&legacy));
        // 글은 분석 화면의 내보내기와 같은 함수 하나로 만든다(원천은 기록의 source)
        assert_eq!(ctx.markdown, crate::analysis_page::analysis_markdown(&report, report.source.as_ref(), Some(&legacy)));
        assert!(ctx.markdown.contains(&legacy.display().to_string()), "이 컴퓨터의 기존 코드 위치를 알린다");
        assert_eq!(ctx.brief, "파일 18개 · API 1건 · 엔티티 1건 · 위험 2건(P0 1) · 부분 분석");
        // 사본으로 넣을 파일: 위험(P0 먼저) → 규칙 후보 → API → 테이블 차례, 폴더 밖·위치 없음은 버린다
        assert_eq!(
            ctx.sources,
            ["src/main/java/order/OrderService.java", "src/main/java/order/OrderRules.java", "src/main/java/order/CustomerController.java", "src/main/java/order/Customer.java"]
        );
        // 이 컴퓨터에 실제로 있는 것만 사본으로 넣는다
        let found: Vec<String> = ctx.existing_sources().into_iter().map(|(p, _)| p).collect();
        assert_eq!(found, ["src/main/java/order/OrderService.java", "src/main/java/order/OrderRules.java", "src/main/java/order/CustomerController.java"]);
        assert_eq!(source_path("src/a.java:12"), Some("src/a.java".into()));
        assert_eq!(source_path("../etc/passwd"), None);
        assert_eq!(source_path("-"), None);

        // 분석만 골라도 고른 것이 있는 것이다(맥락 폴더를 비우고 끝내지 않는다)
        let sel = ContextSelection { analysis: Some(ctx), ..Default::default() };
        assert!(!sel.is_empty() && ContextSelection::default().is_empty());
        // 미리보기와 실제 덧붙임은 같은 글이다
        let plan = context_plan(&sel);
        let appendix = plan.appendix.clone().unwrap();
        assert!(appendix.contains(".feedev/context/analysis.md") && appendix.contains("원본 사본 3개") && appendix.contains("이 분석이 보지 않은 것"), "{appendix}");
        assert!(plan.items.iter().any(|i| i.starts_with("최근 분석 결과 요약 .feedev/context/analysis.md")), "{:?}", plan.items);
        assert!(context_plan(&ContextSelection::default()).appendix.is_none());
        // 맥락 폴더에는 분석 요약과 원본 사본이 놓인다(원본 폴더는 그대로)
        let ctx_dir = dir.join("ws/.feedev/context");
        let (lines, copies) = stage_analysis(&ctx_dir, sel.analysis.as_ref().unwrap()).unwrap();
        assert_eq!(copies, 3);
        assert!(lines.iter().any(|l| l.contains("analysis.md")) && lines.iter().any(|l| l.contains("원본 사본 3개")));
        assert_eq!(fs::read_to_string(ctx_dir.join("analysis.md")).unwrap(), sel.analysis.as_ref().unwrap().markdown);
        assert_eq!(fs::read_to_string(ctx_dir.join("asis/src/main/java/order/OrderService.java")).unwrap(), "class OrderService {}");
        assert!(legacy.join("src/main/java/order/OrderService.java").is_file());
        // AS-IS 폴더 안의 연결(심볼릭 링크)된 폴더를 따라 폴더 밖 파일을 사본으로 넣지 않는다
        let outside = dir.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Secret.java"), "class Secret {}").unwrap();
        std::os::unix::fs::symlink(&outside, legacy.join("src/ext")).unwrap();
        let linked = AnalysisContext { sources: vec!["src/ext/Secret.java".into(), "src/main/java/order/OrderService.java".into()], as_is_folder: Some(legacy.clone()), ..Default::default() };
        let found: Vec<String> = linked.existing_sources().into_iter().map(|(p, _)| p).collect();
        assert_eq!(found, ["src/main/java/order/OrderService.java"]);
        assert!(AnalysisContext { as_is_folder: Some(dir.join("없는 폴더")), ..linked.clone() }.existing_sources().is_empty());
        // 보내기 전 민감정보 검사에 넘길 파일은 맥락 폴더에 실제로 두는 것과 같다(폴더 밖으로 이어진 파일은 빠진다)
        let scanned: Vec<String> = linked.scan_files().into_iter().map(|f| f.path).collect();
        assert_eq!(scanned, [".feedev/context/analysis.md", ".feedev/context/asis/src/main/java/order/OrderService.java"]);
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
