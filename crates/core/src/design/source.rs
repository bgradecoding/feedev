//! 설계 원본(`design/`, `AGENTS.md`)과 고정 버전(`versions/<버전>/`)의 텍스트 소스 파일 목록·읽기·쓰기.
//! 서버 폴더 모드와 데스크톱 로컬 작업 공간 모드가 똑같은 경로·확장자·크기·JSON 문법 검사를 쓴다.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::version;

/// 편집기에서 한 번에 읽고 쓰는 소스 파일 크기 상한 (2MB)
pub const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;

/// 텍스트 소스로 다루는 확장자
const TEXT_EXTENSIONS: &[&str] = &[
    "json", "html", "htm", "css", "js", "mjs", "md", "svg", "txt", "yml", "yaml",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignSourceFileEntry {
    /// 논리 경로(`design/model.json`, `design/screens/ex-010.html`, `AGENTS.md` 등).
    /// 고정 버전(`v0.1`)도 작업본과 1:1로 맞물리도록 `design/...` 경로로 정규화한다.
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignSourceList {
    pub version: String,
    pub writable: bool,
    #[serde(default)]
    pub read_only_reason: String,
    pub has_work: bool,
    pub can_work: bool,
    pub files: Vec<DesignSourceFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesignSourceFile {
    pub version: String,
    pub path: String,
    pub content: String,
    pub writable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteDesignSourceFile {
    pub path: String,
    pub content: String,
}

/// 허용하는 텍스트 소스 확장자인지 확인한다.
pub fn is_text_source_path(path: &str) -> bool {
    if path == "AGENTS.md" {
        return true;
    }
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    TEXT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

/// 파일 경로에서 코드 편집기의 문법 강조 언어 이름을 고른다.
pub fn language_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "json" => "json",
        "html" | "htm" => "html",
        "css" => "css",
        "js" | "mjs" => "javascript",
        "md" => "markdown",
        "svg" => "xml",
        "yml" | "yaml" => "yaml",
        _ => "plaintext",
    }
}

/// 논리 경로(`AGENTS.md` 또는 `design/...`)가 안전한지 검증한다.
pub fn validate_logical_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > 240 {
        return Err("파일 경로 길이가 맞지 않습니다".into());
    }
    if path.contains(['\\', '\0']) || path.starts_with('/') || path.ends_with('/') {
        return Err("허용하지 않는 파일 경로 형식입니다".into());
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return Err("상위 폴더나 숨김 경로에는 접근할 수 없습니다".into());
        }
    }
    if path != "AGENTS.md" && !path.starts_with("design/") {
        return Err("설계 소스(design/ 또는 AGENTS.md)만 열거나 고칠 수 있습니다".into());
    }
    if path == "design/" || path == "design" {
        return Err("폴더가 아니라 파일 경로를 적으십시오".into());
    }
    if !is_text_source_path(path) {
        return Err(format!(
            "지원하지 않는 파일 확장자입니다({}). 텍스트 설계 파일(json·html·css·js·md·svg)만 다룹니다",
            path
        ));
    }
    Ok(())
}

/// `base` 아래의 상대 조각들을 따라가며 심볼릭 링크가 끼어 있지 않은지 확인한다.
fn ensure_no_symlink_chain(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let base_meta = fs::symlink_metadata(base).map_err(|_| "설계 폴더를 찾을 수 없습니다".to_string())?;
    if base_meta.file_type().is_symlink() || !base_meta.is_dir() {
        return Err("설계 폴더 경로가 올바르지 않습니다".into());
    }
    let mut cur = base.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err("심볼릭 링크 파일이나 폴더에는 접근할 수 없습니다".into());
        }
    }
    Ok(cur)
}

/// 버전(`work` 또는 고정 버전 번호)과 논리 경로를 실제 디스크 경로로 푼다.
pub fn resolve_file_path(root: &Path, ver: &str, logical_path: &str) -> Result<PathBuf, String> {
    validate_logical_path(logical_path)?;
    if ver == "work" || ver.is_empty() {
        return ensure_no_symlink_chain(root, logical_path);
    }
    if !version::valid_id(ver) {
        return Err("버전 번호 형식이 맞지 않습니다".into());
    }
    let Some(rel) = logical_path.strip_prefix("design/") else {
        return Err("고정 버전에는 AGENTS.md 가 포함되지 않습니다(작업본에서 확인하십시오)".into());
    };
    let ver_dir = ensure_no_symlink_chain(root, &format!("versions/{ver}"))?;
    if !ver_dir.join("manifest.json").is_file() {
        return Err(format!("없는 설계 버전입니다: {ver}"));
    }
    ensure_no_symlink_chain(&ver_dir, rel)
}

fn sort_rank(path: &str) -> (u8, &str) {
    if path == "design/model.json" {
        (0, path)
    } else if path == "design/feedev.json" {
        (1, path)
    } else if path.starts_with("design/screens/") {
        (2, path)
    } else if path.starts_with("design/docs/") {
        (3, path)
    } else if path.starts_with("design/assets/") && !path.starts_with("design/assets/figures/") {
        (4, path)
    } else if path.starts_with("design/assets/figures/") {
        (5, path)
    } else if path == "AGENTS.md" {
        (7, path)
    } else {
        (6, path)
    }
}

fn collect_text_tree(dir: &Path, logical_prefix: &str, depth: usize, out: &mut Vec<DesignSourceFileEntry>) {
    if depth > 16 {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else { return };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    for name in names {
        let full = dir.join(&name);
        let Ok(m) = fs::symlink_metadata(&full) else { continue };
        if m.file_type().is_symlink() {
            continue;
        }
        let logical = format!("{logical_prefix}/{name}");
        if m.is_dir() {
            collect_text_tree(&full, &logical, depth + 1, out);
        } else if m.is_file() && is_text_source_path(&logical) && m.len() <= MAX_SOURCE_BYTES as u64 {
            out.push(DesignSourceFileEntry { path: logical, size: m.len() });
        }
    }
}

/// 프로젝트 루트에서 지정 버전(`work` 또는 `v0.x`)의 편집·열람 가능한 텍스트 소스 목록을 모은다.
pub fn list_files(root: &Path, ver: &str) -> Result<Vec<DesignSourceFileEntry>, String> {
    let mut out = Vec::new();
    if ver == "work" || ver.is_empty() {
        let design_dir = root.join("design");
        if design_dir.exists() {
            collect_text_tree(&design_dir, "design", 0, &mut out);
        }
        let agents = root.join("AGENTS.md");
        if let Ok(m) = fs::symlink_metadata(&agents)
            && !m.file_type().is_symlink()
            && m.is_file()
            && m.len() <= MAX_SOURCE_BYTES as u64
        {
            out.push(DesignSourceFileEntry { path: "AGENTS.md".into(), size: m.len() });
        }
    } else {
        if !version::valid_id(ver) {
            return Err("버전 번호 형식이 맞지 않습니다".into());
        }
        let ver_dir = ensure_no_symlink_chain(root, &format!("versions/{ver}"))?;
        if !ver_dir.join("manifest.json").is_file() {
            return Err(format!("없는 설계 버전입니다: {ver}"));
        }
        collect_text_tree(&ver_dir, "design", 0, &mut out);
        // 버전 내부의 manifest.json 은 설계 원본 파일이 아니므로 뺀다
        out.retain(|f| f.path != "design/manifest.json");
    }
    out.sort_by(|a, b| sort_rank(&a.path).cmp(&sort_rank(&b.path)));
    Ok(out)
}

/// 텍스트 소스 파일 하나를 UTF-8 문자열로 읽는다.
pub fn read_file(root: &Path, ver: &str, logical_path: &str) -> Result<String, String> {
    let full = resolve_file_path(root, ver, logical_path)?;
    let meta = fs::symlink_metadata(&full).map_err(|_| format!("파일이 없습니다: {logical_path}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("일반 파일이 아닙니다: {logical_path}"));
    }
    if meta.len() > MAX_SOURCE_BYTES as u64 {
        return Err(format!("파일이 너무 큽니다(최대 2MB): {logical_path}"));
    }
    let bytes = fs::read(&full).map_err(|e| format!("파일을 읽지 못했습니다({logical_path}): {e}"))?;
    if bytes.contains(&0) {
        return Err(format!("바이너리 파일은 열 수 없습니다: {logical_path}"));
    }
    String::from_utf8(bytes).map_err(|_| format!("UTF-8 텍스트 파일이 아닙니다: {logical_path}"))
}

/// JSON 파일이면 저장 전에 문법을 검사해 깨진 JSON 이 작업본을 망가뜨리지 않게 막는다.
pub fn validate_content(logical_path: &str, content: &str) -> Result<(), String> {
    if content.len() > MAX_SOURCE_BYTES {
        return Err("저장할 내용이 너무 큽니다(최대 2MB)".into());
    }
    if content.as_bytes().contains(&0) {
        return Err("NUL 문자가 든 내용은 저장할 수 없습니다".into());
    }
    if Path::new(logical_path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        && let Err(err) = serde_json::from_str::<serde_json::Value>(content)
    {
        return Err(format!(
            "JSON 문법 오류({} · {}줄 {}칸): {}",
            logical_path,
            err.line(),
            err.column(),
            err
        ));
    }
    Ok(())
}

/// 작업본(`design/` 또는 `AGENTS.md`)에 텍스트 소스 파일을 원자적으로 저장한다.
pub fn write_work_file(root: &Path, logical_path: &str, content: &str) -> Result<(), String> {
    validate_logical_path(logical_path)?;
    validate_content(logical_path, content)?;
    if !root.join("design").is_dir() {
        return Err("작업본(design/) 폴더가 없습니다. 먼저 설계 초안이나 설계 원본을 만드십시오".into());
    }
    let full = resolve_file_path(root, "work", logical_path)?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("폴더를 만들지 못했습니다: {e}"))?;
    }
    // 같은 폴더의 임시 파일에 다 쓴 뒤 이름을 바꿔 반쯤 쓰인 파일을 읽지 않게 한다
    let tmp = full.with_file_name(format!(
        ".feedev-tmp-{}-{}",
        std::process::id(),
        full.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    if let Err(err) = fs::write(&tmp, content.as_bytes()) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("파일을 쓰지 못했습니다({logical_path}): {err}"));
    }
    if let Err(err) = fs::rename(&tmp, &full) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("파일을 반영하지 못했습니다({logical_path}): {err}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-source-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("design/screens")).unwrap();
        fs::create_dir_all(dir.join("design/assets")).unwrap();
        fs::create_dir_all(dir.join("design/docs")).unwrap();
        fs::write(dir.join("AGENTS.md"), "# 규칙\n").unwrap();
        fs::write(dir.join("design/model.json"), "{\n  \"screens\": []\n}\n").unwrap();
        fs::write(dir.join("design/feedev.json"), "{}\n").unwrap();
        fs::write(dir.join("design/screens/ex-010.html"), "<!doctype html><title>예시</title>\n").unwrap();
        fs::write(dir.join("design/assets/base.css"), "body { margin: 0; }\n").unwrap();
        fs::write(dir.join("design/docs/01-개요.md"), "# 1. 설계 개요\n").unwrap();
        dir
    }

    #[test]
    fn lists_reads_and_writes_work_and_fixed_version_sources() {
        let root = temp_root("rw");
        let list = list_files(&root, "work").unwrap();
        let paths: Vec<&str> = list.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "design/model.json",
                "design/feedev.json",
                "design/screens/ex-010.html",
                "design/docs/01-개요.md",
                "design/assets/base.css",
                "AGENTS.md",
            ]
        );

        write_work_file(&root, "design/screens/ex-010.html", "<!doctype html><h1>수정됨</h1>\n").unwrap();
        assert_eq!(read_file(&root, "work", "design/screens/ex-010.html").unwrap(), "<!doctype html><h1>수정됨</h1>\n");

        // JSON 문법 오류는 저장을 막고 원래 파일을 지킨다
        let bad = write_work_file(&root, "design/model.json", "{ broken ");
        assert!(bad.is_err() && bad.unwrap_err().contains("JSON 문법 오류"));
        assert!(read_file(&root, "work", "design/model.json").unwrap().contains("\"screens\""));

        // 고정 버전도 design/... 논리 경로로 읽히고 manifest.json 은 목록에서 빠진다
        fs::create_dir_all(root.join("versions/v0.1/screens")).unwrap();
        fs::write(root.join("versions/v0.1/manifest.json"), "{\"id\":\"v0.1\"}").unwrap();
        fs::write(root.join("versions/v0.1/model.json"), "{\"v\":1}").unwrap();
        fs::write(root.join("versions/v0.1/screens/ex-010.html"), "<p>v0.1</p>").unwrap();
        let v_list = list_files(&root, "v0.1").unwrap();
        let v_paths: Vec<&str> = v_list.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(v_paths, ["design/model.json", "design/screens/ex-010.html"]);
        assert_eq!(read_file(&root, "v0.1", "design/screens/ex-010.html").unwrap(), "<p>v0.1</p>");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn blocks_traversal_protected_dirs_and_binary_extensions() {
        for bad in [
            "",
            "../etc/passwd",
            "design/../versions/v0.1/model.json",
            "versions/v0.1/model.json",
            "data/inbox/S-1.json",
            ".feedev/base-manifest.json",
            "design/.hidden.html",
            "design/assets/logo.png",
            "/design/model.json",
            "design\\model.json",
        ] {
            assert!(validate_logical_path(bad).is_err(), "막아야 함: {bad}");
        }
        for good in ["AGENTS.md", "design/model.json", "design/screens/a.html", "design/assets/figures/flow.svg", "design/docs/01-overview.md"] {
            assert!(validate_logical_path(good).is_ok(), "허용해야 함: {good}");
        }
    }
}
