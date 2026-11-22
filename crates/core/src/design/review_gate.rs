//! 교차 모델 독립 리뷰와 외부 전송 판정 관문(`AGENTS.md` 5절 · `tools/review.mjs` 일반화).
//!
//! 지키는 원칙:
//!   1. 리뷰 대상은 설계 묶음(`AGENTS.md`, `design/model.json`, `design/docs/`, `design/screens/`, `design/assets/`)뿐이다.
//!      세션 기록(`data/`), 고정 버전(`versions/`), `.feedev/`, `.git/` 은 절대 묶음에 넣지 않는다.
//!   2. 외부 모델로 보내기 전에 묶음 전체를 스캔해 실제 개인정보(주민번호·실제 전화번호 패턴)나 비밀키가 있으면 전송을 막는다(P0 차단).
//!   3. 묶음의 SHA-256 지문과 파일 목록을 계산해 작업자의 명시적 승인을 받은 뒤에만 보낸다.
//!   4. 출력은 구조화된 JSON(`P0`~`P3` 결함, `unverified`, `still_valid`)으로 받아 수정 재위임까지 이어 간다.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("정규식")
}

/// 전송을 무조건 막는 실제 비밀값·개인정보 패턴
static SECRET_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("개인키 블록", re(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
        ("Anthropic API 키", re(r"sk-ant-[A-Za-z0-9_-]{16,}")),
        ("OpenAI API 키", re(r"sk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{24,}")),
        ("GitHub 토큰", re(r"(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}")),
        ("GitLab 토큰", re(r"glpat-[A-Za-z0-9_-]{16,}")),
        ("AWS 액세스 키", re(r"(?-u:\b)AKIA[0-9A-Z]{16}(?-u:\b)")),
        ("주민등록번호 패턴", re(r"(?-u:\b)[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])-[1-8][0-9]{6}(?-u:\b)")),
    ]
});

/// 실제 휴대폰 번호로 보이는 패턴(예시 번호 `010-0000-XXXX`, `010-1234-5678` 은 제외)
static PHONE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)01[016789]-[0-9]{3,4}-[0-9]{4}(?-u:\b)"));

fn is_example_phone(num: &str) -> bool {
    num.starts_with("010-0000-") || num == "010-1234-5678" || num == "010-1111-1111" || num == "010-9999-9999"
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BundleFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileDigest {
    pub path: String,
    pub size: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SendCheckFinding {
    pub file: String,
    pub line: usize,
    pub reason: String,
}

/// 전송 전 판정 결과
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SendCheckReport {
    pub blocked: bool,
    pub blocks: Vec<SendCheckFinding>,
    pub warnings: Vec<String>,
    pub files: Vec<FileDigest>,
    pub total_bytes: usize,
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFinding {
    #[serde(default)]
    pub id: String,
    /// `P0` · `P1` · `P2` · `P3`
    pub severity: String,
    pub location: String,
    #[serde(default)]
    pub condition: String,
    #[serde(default)]
    pub impact: String,
    #[serde(default)]
    pub suggestion: String,
    #[serde(default)]
    pub confidence: String,
    #[serde(default)]
    pub requirement_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReviewResult {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    #[serde(default)]
    pub unverified: Vec<String>,
    #[serde(default)]
    pub still_valid: Vec<String>,
}

impl ReviewResult {
    pub fn count(&self, severity: &str) -> usize {
        self.findings.iter().filter(|f| f.severity.eq_ignore_ascii_case(severity)).count()
    }
}

fn safe_bundle_rel(rel: &str) -> Result<&str, String> {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return Err(format!("허용하지 않는 리뷰 묶음 경로입니다: {rel}"));
    }
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("허용하지 않는 리뷰 묶음 경로입니다: {rel}"));
        }
    }
    Ok(rel)
}

fn ensure_contained_non_symlink(canon_root: &Path, full: &Path, rel: &str) -> Result<bool, String> {
    let meta = match fs::symlink_metadata(full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("경로를 확인하지 못했습니다({rel}): {e}")),
    };
    if meta.file_type().is_symlink() {
        return Err(format!("링크 경로는 리뷰 묶음에 넣을 수 없습니다: {rel}"));
    }
    let canon = full.canonicalize().map_err(|e| format!("경로를 확인하지 못했습니다({rel}): {e}"))?;
    if !canon.starts_with(canon_root) {
        return Err(format!("프로젝트 폴더 바깥 경로는 리뷰 묶음에 넣을 수 없습니다: {rel}"));
    }
    Ok(true)
}

fn push_bundle_file(canon_root: &Path, out: &mut Vec<BundleFile>, rel: &str, full: &Path) -> Result<(), String> {
    safe_bundle_rel(rel)?;
    if !ensure_contained_non_symlink(canon_root, full, rel)? {
        return Ok(());
    }
    if !full.is_file() {
        return Ok(());
    }
    let bytes = fs::read(full).map_err(|e| format!("파일을 읽지 못했습니다({rel}): {e}"))?;
    out.push(BundleFile { path: rel.to_string(), bytes });
    Ok(())
}

fn push_bundle_dir(canon_root: &Path, out: &mut Vec<BundleFile>, rel_dir: &str, full_dir: &Path, exts: &[&str], depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    safe_bundle_rel(rel_dir)?;
    if !ensure_contained_non_symlink(canon_root, full_dir, rel_dir)? {
        return Ok(());
    }
    if !full_dir.is_dir() {
        return Ok(());
    }
    let mut names: Vec<String> = fs::read_dir(full_dir).map_err(|e| e.to_string())?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        if name.starts_with('.') {
            continue;
        }
        let full = full_dir.join(&name);
        let rel = format!("{rel_dir}/{name}");
        let Ok(meta) = fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            return Err(format!("링크 경로는 리뷰 묶음에 넣을 수 없습니다: {rel}"));
        }
        if meta.is_dir() {
            // assets/figures 는 별도 확장자 규칙(.svg)으로 수집한다
            if rel == "design/assets/figures" {
                continue;
            }
            push_bundle_dir(canon_root, out, &rel, &full, exts, depth + 1)?;
            continue;
        }
        if !exts.is_empty() && !exts.iter().any(|ext| name.ends_with(ext)) {
            continue;
        }
        push_bundle_file(canon_root, out, &rel, &full)?;
    }
    Ok(())
}

/// 프로젝트 폴더에서 독립 리뷰에 필요한 설계 파일만 모은다(`data/`, `versions/`, `.feedev/`, `.git/` 제외)
pub fn collect_bundle(root: &Path) -> Result<Vec<BundleFile>, String> {
    let canon_root = root.canonicalize().map_err(|e| format!("프로젝트 폴더를 열지 못했습니다: {e}"))?;
    // design/ 자체가 링크인지 먼저 확인한다
    ensure_contained_non_symlink(&canon_root, &root.join("design"), "design")?;
    let mut out = Vec::new();
    push_bundle_file(&canon_root, &mut out, "AGENTS.md", &root.join("AGENTS.md"))?;
    push_bundle_file(&canon_root, &mut out, "design/model.json", &root.join("design/model.json"))?;
    push_bundle_file(&canon_root, &mut out, "design/feedev.json", &root.join("design/feedev.json"))?;
    push_bundle_dir(&canon_root, &mut out, "design/docs", &root.join("design/docs"), &[".md"], 0)?;
    push_bundle_dir(&canon_root, &mut out, "design/screens", &root.join("design/screens"), &[".html"], 0)?;
    push_bundle_dir(&canon_root, &mut out, "design/assets", &root.join("design/assets"), &[".js", ".css"], 0)?;
    push_bundle_dir(&canon_root, &mut out, "design/assets/figures", &root.join("design/assets/figures"), &[".svg"], 0)?;

    if !out.iter().any(|f| f.path == "design/model.json") {
        return Err("리뷰할 설계 원본(design/model.json)이 없습니다".into());
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

pub fn bundle_digest(files: &[BundleFile]) -> String {
    let mut hash = Sha256::new();
    for f in files {
        hash.update(f.path.as_bytes());
        hash.update([0]);
        hash.update(&f.bytes);
        hash.update([0]);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 묶음을 보내기 전에 실제 개인정보·비밀값·크기를 판정한다
pub fn scan_outgoing(files: &[BundleFile]) -> SendCheckReport {
    let mut blocks = Vec::new();
    let mut warnings = Vec::new();
    let mut digests = Vec::new();
    let mut total_bytes = 0usize;

    for f in files {
        total_bytes += f.bytes.len();
        let sha: String = Sha256::digest(&f.bytes).iter().map(|b| format!("{b:02x}")).collect();
        digests.push(FileDigest { path: f.path.clone(), size: f.bytes.len(), sha256: sha });
        let text = String::from_utf8_lossy(&f.bytes);
        for (idx, line) in text.lines().enumerate() {
            for (label, pat) in SECRET_PATTERNS.iter() {
                if pat.is_match(line) {
                    blocks.push(SendCheckFinding { file: f.path.clone(), line: idx + 1, reason: format!("{label} 감지") });
                }
            }
            for m in PHONE_RE.find_iter(line) {
                if !is_example_phone(m.as_str()) {
                    blocks.push(SendCheckFinding { file: f.path.clone(), line: idx + 1, reason: format!("예시 형식이 아닌 전화번호 감지({})", m.as_str()) });
                }
            }
        }
    }
    if total_bytes > 400_000 {
        warnings.push(format!("묶음 크기가 큽니다({} KB). 직접 LLM API 호출 시 모델 입력 한도를 확인하십시오", total_bytes / 1024));
    }
    if files.iter().any(|f| f.path == "design/model.json" && String::from_utf8_lossy(&f.bytes).contains("\"internal\"")) {
        warnings.push("원본의 internal 메모가 리뷰 묶음에 함께 포함됩니다(외부 전송 시 승인 필요)".into());
    }
    SendCheckReport { blocked: !blocks.is_empty(), blocks, warnings, files: digests, total_bytes, digest: bundle_digest(files) }
}

/// 저장소 밖 임시 폴더에 묶음 사본을 풀고 바이트 해시가 원본 묶음과 같은지 확인한다(CLI 리뷰어 격리용)
pub fn stage_isolated_bundle(files: &[BundleFile], stage_dir: &Path) -> Result<PathBuf, String> {
    if stage_dir.exists() {
        let _ = fs::remove_dir_all(stage_dir);
    }
    fs::create_dir_all(stage_dir).map_err(|e| format!("임시 리뷰 폴더를 만들지 못했습니다: {e}"))?;
    let canon_stage = stage_dir.canonicalize().map_err(|e| format!("임시 리뷰 폴더를 확인하지 못했습니다: {e}"))?;
    for f in files {
        let rel = safe_bundle_rel(&f.path)?;
        let target = canon_stage.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&target, &f.bytes).map_err(|e| format!("묶음 사본을 쓰지 못했습니다({}): {e}", f.path))?;
    }
    // 사본의 해시가 보낼 묶음과 바이트까지 같은지 다시 확인
    let mut check_files = Vec::new();
    for f in files {
        let bytes = fs::read(canon_stage.join(&f.path)).map_err(|e| e.to_string())?;
        check_files.push(BundleFile { path: f.path.clone(), bytes });
    }
    if bundle_digest(&check_files) != bundle_digest(files) {
        let _ = fs::remove_dir_all(stage_dir);
        return Err("묶음 사본이 원본과 달라 리뷰를 중단했습니다".into());
    }
    Ok(stage_dir.to_path_buf())
}

/// AGENTS.md 5절 기준의 독립 리뷰 시스템 지시문
pub fn review_system_prompt() -> &'static str {
    "너는 FEEDEV 설계 원본의 독립 리뷰어다. 작성한 쪽의 설명과 자기 평가는 근거로 쓰지 말고 제공된 설계 파일 내용만 근거로 삼아 반박·검토하라.\n\
     자동 검사(번호 일치, 빈 칸, 끊긴 연결)가 이미 잡는 것은 되풀이하지 말고 아래 7가지를 집중 검토하라:\n\
     1. 설명과 실제: 화면 항목 desc 와 화면 HTML/스크립트 동작(비활성 조건, 이동)의 일치\n\
     2. 빠진 맥락: 화면에는 있는데 원본에 없는 조건(글자 수, 개수, 시한, 권한, 비활성 이유)\n\
     3. 구분: 계약에 없는 값을 '계약'으로, 묻지 않은 결정을 '설계 기준'으로 적지 않았는지\n\
     4. 호출 흐름: 서비스·저장 위치·메일·감사 기록(internal.audit)·권한 검사 누락 여부\n\
     5. 상태: 빈·불러오는 중·오류·권한 없음 누락 및 실패 후 다음 행동 안내\n\
     6. 범위와 안전: 계약 범위 밖 기능, 규제 적합 단정, 실제 개인정보·내부 표기 노출\n\
     7. 일관성·글 문서: 용어 불일치, 막힌 화면 흐름, 원본과 어긋나는 글 문서\n\n\
     반드시 아래 JSON 형식 하나만 출력하라(다른 설명 금지):\n\
     {\"summary\":\"한 줄 요약\",\"findings\":[{\"id\":\"F-01\",\"severity\":\"P0|P1|P2|P3\",\"location\":\"파일 또는 항목 번호\",\"condition\":\"발생 조건\",\"impact\":\"영향\",\"suggestion\":\"고칠 방법\",\"confidence\":\"높음|보통\",\"requirementRefs\":[\"RQ-...\"]}],\"unverified\":[\"확인하지 못한 것\"],\"stillValid\":[\"검토 뒤에도 타당한 핵심 설계\"]}\n\
     개수를 채우지 말고 근거가 있는 결함만 적으라. 모두 한국어로 답하라."
}

/// CLI 에이전트(격리된 스테이지 폴더에서 읽기 전용 실행)에게 줄 지시문
pub fn cli_review_prompt(digest: &str) -> String {
    format!(
        "{}\n\n현재 작업 폴더에는 리뷰할 설계 묶음(지문 sha256 {})만 들어 있다. 이 폴더 밖의 파일은 읽지 말고 어떤 파일도 고치지 마라.\n먼저 AGENTS.md 와 design/model.json 을 읽고 design/screens/ 와 design/docs/ 를 대조해 위 JSON 형식만 출력하라.",
        review_system_prompt(),
        &digest[..digest.len().min(16)]
    )
}

/// 직접 LLM API 호출용 사용자 메시지(묶음 내용을 안전한 길이 한도 내에서 직렬화)
pub fn inline_review_user_prompt(files: &[BundleFile], max_chars: usize) -> String {
    let mut out = String::from("아래 설계 묶음을 검토해 지정된 JSON 형식만 출력하라.\n");
    for f in files {
        // SVG 그림은 용량이 크므로 글자와 원본/화면/문서를 우선 넣는다
        if f.path.ends_with(".svg") {
            continue;
        }
        let section = format!("\n===== FILE: {} =====\n{}\n", f.path, String::from_utf8_lossy(&f.bytes));
        if out.len() + section.len() > max_chars {
            out.push_str(&format!("\n(입력 길이 한도로 {} 이후 파일 생략 — unverified 에 기록하라)\n", f.path));
            break;
        }
        out.push_str(&section);
    }
    out
}

/// 모델 응답에서 JSON 결과(`ReviewResult`)를 추출한다. 코드 울타리(```json ... ```)나 앞뒤 잡글을 걷어 낸다
pub fn parse_review_result(raw: &str) -> Result<ReviewResult, String> {
    let trimmed = raw.trim();
    let candidate = if let Some(start) = trimmed.find("```json") {
        let rest = &trimmed[start + 7..];
        rest.find("```").map(|end| rest[..end].trim()).unwrap_or(rest.trim())
    } else if let Some(start) = trimmed.find('{') {
        let end = trimmed.rfind('}').ok_or("리뷰 응답에서 JSON 닫는 괄호를 찾지 못했습니다")?;
        &trimmed[start..=end]
    } else {
        return Err("리뷰 응답이 JSON 형식이 아닙니다".into());
    };
    let mut parsed: ReviewResult = serde_json::from_str(candidate).map_err(|e| format!("리뷰 JSON 형식이 맞지 않습니다: {e}"))?;
    for (idx, f) in parsed.findings.iter_mut().enumerate() {
        if f.id.trim().is_empty() {
            f.id = format!("F-{:02}", idx + 1);
        }
        f.severity = f.severity.trim().to_ascii_uppercase();
        if !matches!(f.severity.as_str(), "P0" | "P1" | "P2" | "P3") {
            f.severity = "P2".into();
        }
    }
    Ok(parsed)
}

/// 독립 리뷰 결과를 읽기 쉬운 Markdown 리포트로 정리한다
pub fn render_review_markdown(reviewer: &str, model: &str, digest: &str, approval: &str, result: &ReviewResult) -> String {
    let mut lines = vec![
        "# 독립 설계 리뷰 결과".to_string(),
        String::new(),
        format!("- 리뷰어: {reviewer} ({model})"),
        format!("- 묶음 지문: sha256 {}", &digest[..digest.len().min(16)]),
        format!("- 승인: {}", if approval.is_empty() { "(로컬 실행)" } else { approval }),
        format!("- 요약: {} (P0 {} · P1 {} · P2 {} · P3 {})", result.summary, result.count("P0"), result.count("P1"), result.count("P2"), result.count("P3")),
        String::new(),
        "## 지적 사항".into(),
        String::new(),
    ];
    if result.findings.is_empty() {
        lines.push("- 발견된 결함 없음".into());
    } else {
        for f in &result.findings {
            lines.push(format!("### [{}] {} · {}", f.severity, f.id, f.location));
            if !f.condition.is_empty() {
                lines.push(format!("- 발생 조건: {}", f.condition));
            }
            if !f.impact.is_empty() {
                lines.push(format!("- 영향: {}", f.impact));
            }
            if !f.suggestion.is_empty() {
                lines.push(format!("- 고칠 방법: {}", f.suggestion));
            }
            if !f.requirement_refs.is_empty() {
                lines.push(format!("- 관련 번호: {}", f.requirement_refs.join(", ")));
            }
            lines.push(String::new());
        }
    }
    if !result.unverified.is_empty() {
        lines.push("## 미확인".into());
        for u in &result.unverified {
            lines.push(format!("- {u}"));
        }
        lines.push(String::new());
    }
    if !result.still_valid.is_empty() {
        lines.push("## 타당한 설계".into());
        for s in &result.still_valid {
            lines.push(format!("- {s}"));
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

/// 리뷰 지적 사항을 작성 에이전트에게 수정 맡길 지시문으로 바꾼다
pub fn fix_from_review_prompt(result: &ReviewResult) -> String {
    let mut items = Vec::new();
    for f in &result.findings {
        items.push(format!("- [{}] {} ({}): {} / 제안: {}", f.severity, f.id, f.location, f.impact, f.suggestion));
    }
    format!(
        "독립 리뷰에서 아래 {}건의 지적 사항이 나왔다. 근거를 확인해 타당한 결함은 design/ 의 원본과 화면·문서에 함께 반영하고, 과도하거나 계약 범위에 어긋나는 지적은 왜 고치지 않았는지 마지막 보고에 밝혀라.\n\n{}",
        items.len(),
        items.join("\n")
    )
}

/// JSON 스키마(`codex --output-schema` 용)
pub fn review_json_schema() -> Value {
    json!({
        "type": "object",
        "required": ["summary", "findings", "unverified", "stillValid"],
        "additionalProperties": false,
        "properties": {
            "summary": { "type": "string" },
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["id", "severity", "location", "condition", "impact", "suggestion", "confidence", "requirementRefs"],
                    "additionalProperties": false,
                    "properties": {
                        "id": { "type": "string" },
                        "severity": { "type": "string", "enum": ["P0", "P1", "P2", "P3"] },
                        "location": { "type": "string" },
                        "condition": { "type": "string" },
                        "impact": { "type": "string" },
                        "suggestion": { "type": "string" },
                        "confidence": { "type": "string" },
                        "requirementRefs": { "type": "array", "items": { "type": "string" } }
                    }
                }
            },
            "unverified": { "type": "array", "items": { "type": "string" } },
            "stillValid": { "type": "array", "items": { "type": "string" } }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_only_design_files_and_blocks_secrets_and_real_phones() {
        let root = std::env::temp_dir().join(format!("feedev-review-gate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("design/screens")).unwrap();
        fs::create_dir_all(root.join("data/sessions")).unwrap();
        fs::create_dir_all(root.join("versions/v0.1")).unwrap();
        fs::write(root.join("AGENTS.md"), "# 규칙").unwrap();
        fs::write(root.join("design/model.json"), r#"{"meta":{"project":"시험"}}"#).unwrap();
        fs::write(root.join("design/screens/a.html"), "<p>010-0000-1234</p>").unwrap();
        fs::write(root.join("data/sessions/S-1.json"), r#"{"secret":"sk-ant-12345678901234567890"}"#).unwrap();
        fs::write(root.join("versions/v0.1/model.json"), "{}").unwrap();

        let bundle = collect_bundle(&root).unwrap();
        let names: Vec<&str> = bundle.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["AGENTS.md", "design/model.json", "design/screens/a.html"]);
        let report = scan_outgoing(&bundle);
        assert!(!report.blocked, "예시 전화번호는 통과해야 한다: {:?}", report.blocks);

        // 실제 번호나 비밀키가 설계에 들어가면 P0 차단
        fs::write(root.join("design/screens/a.html"), "<p>010-3829-4910 / ghp_123456789012345678901234</p>").unwrap();
        let bad = scan_outgoing(&collect_bundle(&root).unwrap());
        assert!(bad.blocked && bad.blocks.len() == 2, "{:?}", bad.blocks);

        // 격리 스테이징
        let stage = root.join("stage");
        stage_isolated_bundle(&bundle, &stage).unwrap();
        assert!(stage.join("design/model.json").is_file() && !stage.join("data").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parses_fenced_and_raw_review_json() {
        let raw = "검토 결과입니다:\n```json\n{\"summary\":\"1건 발견\",\"findings\":[{\"severity\":\"p1\",\"location\":\"UI-EX-010\",\"condition\":\"오류\",\"impact\":\"막힘\",\"suggestion\":\"auto 링크 사용\",\"confidence\":\"높음\",\"requirementRefs\":[\"RQ-EX-01\"]}],\"unverified\":[],\"stillValid\":[\"권한 분리\"]}\n```";
        let res = parse_review_result(raw).unwrap();
        assert_eq!(res.count("P1"), 1);
        assert_eq!(res.findings[0].id, "F-01");
        let md = render_review_markdown("OpenAI", "gpt-5", "abcdef0123456789", "홍길동: 승인", &res);
        assert!(md.contains("[P1] F-01") && md.contains("홍길동: 승인"));
    }
}
