//! AS-IS 코드 정적 역공학 분석기 · RFP/요구사항/OpenAPI 추출기 · 검사 통과 설계 초안 합성기.
//!
//! 외부 네트워크나 유료 LLM 없이도 연결된 AS-IS 저장소와 자료실 문서(RFP, 요구사항, OpenAPI)를
//! 정적 분석해 구조화된 리포트와 `check::check` 를 통과하는 초기 `design/` 초안을 만들고,
//! 이후 AI 에이전트에게 고도화를 맡길 지시문까지 이어 준다.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::LazyLock,
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::figures;

fn re(pat: &str) -> Regex {
    Regex::new(pat).expect("정규식")
}

// ---- AS-IS 코드 분석 --------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredEndpoint {
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: usize,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredEntity {
    pub name: String,
    pub table: String,
    pub file: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredScreen {
    pub name: String,
    pub file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AsIsReport {
    pub files_scanned: usize,
    pub languages: BTreeMap<String, usize>,
    pub frameworks: Vec<String>,
    pub endpoints: Vec<DiscoveredEndpoint>,
    pub entities: Vec<DiscoveredEntity>,
    pub screens: Vec<DiscoveredScreen>,
    pub env_vars: Vec<String>,
    pub auth_signals: Vec<String>,
    pub test_files: Vec<String>,
    pub debt_notes: Vec<String>,
}

// 라우트 정규식 (Express/Fastify/Hono, Axum, FastAPI/Flask, Spring)
static RE_JS_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(?:app|router|api|r)\.(get|post|put|patch|delete)\s*\(\s*['"`]([^'"`]+)['"`]"#));
static RE_AXUM_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"\.route\(\s*"([^"]+)"\s*,\s*(get|post|put|patch|delete)\s*\("#));
static RE_PY_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)@(?:app|router|bp)\.(get|post|put|patch|delete)\s*\(\s*['"]([^'"]+)['"]"#));
static RE_SPRING_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"@(Get|Post|Put|Patch|Delete)Mapping\s*\(\s*(?:value\s*=\s*)?["']([^"']+)["']"#));
static RE_SQL_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)create\s+table\s+(?:if\s+not\s+exists\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*\(([^;]{1,2000})\)"#));
static RE_PRISMA_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r#"model\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{([^}]{1,2000})\}"#));
static RE_ENV_VAR: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:process\.env\.|std::env::var\(\s*"|os\.environ(?:\.get)?\(\s*['"]|env\s*=\s*")([A-Z][A-Z0-9_]{2,})"#));
static RE_TODO: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(TODO|FIXME|HACK|XXX)\b"#));

fn is_scannable_source_file(name: &str, rel: &str) -> bool {
    if matches!(name, "package.json" | "Cargo.toml" | "requirements.txt" | "pyproject.toml" | "go.mod" | "pom.xml" | "build.gradle" | "build.gradle.kts" | "Dockerfile") {
        return true;
    }
    if rel == "scripts/seed.sql" || rel.ends_with("/scripts/seed.sql") {
        return false;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "java" | "kt" | "go" | "sql" | "html" | "vue" | "svelte" | "prisma" | "rb" | "php" | "cs"
    )
}

fn walk_code(dir: &Path, rel: &str, depth: usize, out: &mut Vec<(String, std::path::PathBuf)>) {
    if depth > 16 || out.len() >= 1500 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    for name in names {
        if matches!(
            name.as_str(),
            ".git"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | ".next"
                | ".feedev"
                | "__pycache__"
                | ".venv"
                | "vendor"
                | "coverage"
                | "design"
                | "versions"
                | "specs"
                | "infra"
                | ".devcontainer"
                | "assets"
                | "public"
        ) {
            continue;
        }
        let full = dir.join(&name);
        let Ok(meta) = fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if meta.is_dir() {
            walk_code(&full, &path, depth + 1, out);
        } else if meta.is_file() && meta.len() <= 512 * 1024 && is_scannable_source_file(&name, &path) {
            out.push((path, full));
        }
    }
}

/// 폴더(AS-IS 또는 기존 코드 저장소)를 정적 분석해 언어·프레임워크·API·엔티티·화면·환경변수·부채 리포트를 만든다
pub fn analyze_codebase(root: &Path) -> AsIsReport {
    let mut files = Vec::new();
    walk_code(root, "", 0, &mut files);
    let mut rep = AsIsReport { files_scanned: files.len(), ..Default::default() };
    let mut frameworks = BTreeSet::new();
    let mut env_vars = BTreeSet::new();
    let mut auth_signals = BTreeSet::new();
    let mut seen_ep = BTreeSet::new();
    let mut seen_ent = BTreeSet::new();
    let mut todo_total = 0usize;
    let mut large_files = 0usize;

    for (rel, full) in &files {
        let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let lang = match ext.as_str() {
            "rs" => Some("Rust"),
            "ts" | "tsx" => Some("TypeScript"),
            "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
            "py" => Some("Python"),
            "java" | "kt" => Some("Java/Kotlin"),
            "go" => Some("Go"),
            "sql" => Some("SQL"),
            "html" | "vue" | "svelte" => Some("HTML/Template"),
            "prisma" => Some("Prisma"),
            _ => None,
        };
        if let Some(l) = lang {
            *rep.languages.entry(l.into()).or_insert(0) += 1;
        }
        let low = rel.to_ascii_lowercase();
        if low.contains("test") || low.contains("spec") {
            rep.test_files.push(rel.clone());
        }
        if matches!(ext.as_str(), "tsx" | "jsx" | "vue" | "svelte" | "html") && (low.contains("page") || low.contains("screen") || low.contains("view") || low.contains("route")) {
            let name = full.file_stem().and_then(|s| s.to_str()).unwrap_or(rel).to_string();
            rep.screens.push(DiscoveredScreen { name, file: rel.clone() });
        }

        let Ok(text) = fs::read_to_string(full) else { continue };
        let line_count = text.lines().count();
        if line_count > 600 && lang.is_some() {
            large_files += 1;
        }
        todo_total += RE_TODO.find_iter(&text).count();

        // 프레임워크 탐지
        if rel.ends_with("package.json") {
            for (needle, fw) in [("express", "Express"), ("fastify", "Fastify"), ("hono", "Hono"), ("next", "Next.js"), ("react", "React"), ("vue", "Vue"), ("@nestjs/core", "NestJS"), ("prisma", "Prisma")] {
                if text.contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        } else if rel.ends_with("Cargo.toml") {
            for (needle, fw) in [("axum", "Axum"), ("actix-web", "Actix"), ("sqlx", "SQLx"), ("gpui", "GPUI")] {
                if text.contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        } else if rel.ends_with("requirements.txt") || rel.ends_with("pyproject.toml") {
            for (needle, fw) in [("fastapi", "FastAPI"), ("django", "Django"), ("flask", "Flask"), ("sqlalchemy", "SQLAlchemy")] {
                if text.to_ascii_lowercase().contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        }

        // 인증 신호
        for (needle, sig) in [("jsonwebtoken", "JWT"), ("jwt", "JWT"), ("passport", "Passport"), ("oauth", "OAuth2"), ("argon2", "Argon2"), ("bcrypt", "bcrypt"), ("bearer", "Bearer Token")] {
            if text.to_ascii_lowercase().contains(needle) {
                auth_signals.insert(sig.to_string());
            }
        }
        for cap in RE_ENV_VAR.captures_iter(&text) {
            if let Some(m) = cap.get(1) {
                env_vars.insert(m.as_str().to_string());
            }
        }

        // 엔드포인트 추출
        for (idx, line) in text.lines().enumerate() {
            let line_no = idx + 1;
            let mut push_ep = |method: &str, path: &str| {
                let m = method.to_ascii_uppercase();
                let p = path.trim().to_string();
                if p.starts_with('/') && seen_ep.insert((m.clone(), p.clone())) {
                    rep.endpoints.push(DiscoveredEndpoint { method: m, path: p, file: rel.clone(), line: line_no, summary: String::new() });
                }
            };
            for cap in RE_JS_ROUTE.captures_iter(line) {
                push_ep(&cap[1], &cap[2]);
            }
            for cap in RE_AXUM_ROUTE.captures_iter(line) {
                push_ep(&cap[2], &cap[1]);
            }
            for cap in RE_PY_ROUTE.captures_iter(line) {
                push_ep(&cap[1], &cap[2]);
            }
            for cap in RE_SPRING_ROUTE.captures_iter(line) {
                push_ep(&cap[1], &cap[2]);
            }
        }

        // SQL 테이블 추출
        for cap in RE_SQL_TABLE.captures_iter(&text) {
            let table = cap[1].to_ascii_lowercase();
            if seen_ent.insert(table.clone()) {
                let cols: Vec<String> = cap[2]
                    .lines()
                    .filter_map(|l| {
                        let t = l.trim().trim_end_matches(',');
                        if t.is_empty() || t.starts_with("--") || t.to_ascii_uppercase().starts_with("PRIMARY ") || t.to_ascii_uppercase().starts_with("FOREIGN ") || t.to_ascii_uppercase().starts_with("UNIQUE ") || t.to_ascii_uppercase().starts_with("CONSTRAINT ") {
                            return None;
                        }
                        t.split_whitespace().next().map(str::to_string)
                    })
                    .collect();
                rep.entities.push(DiscoveredEntity { name: to_pascal(&table), table, file: rel.clone(), columns: cols });
            }
        }
        // Prisma 모델 추출
        for cap in RE_PRISMA_MODEL.captures_iter(&text) {
            let name = cap[1].to_string();
            let table = name.to_ascii_lowercase();
            if seen_ent.insert(table.clone()) {
                let cols: Vec<String> = cap[2]
                    .lines()
                    .filter_map(|l| {
                        let t = l.trim();
                        if t.is_empty() || t.starts_with("//") || t.starts_with("@@") {
                            return None;
                        }
                        t.split_whitespace().next().map(str::to_string)
                    })
                    .collect();
                rep.entities.push(DiscoveredEntity { name, table, file: rel.clone(), columns: cols });
            }
        }
    }

    rep.frameworks = frameworks.into_iter().collect();
    rep.env_vars = env_vars.into_iter().collect();
    rep.auth_signals = auth_signals.into_iter().collect();
    if todo_total > 0 {
        rep.debt_notes.push(format!("TODO/FIXME 주석 {todo_total}건 발견"));
    }
    if large_files > 0 {
        rep.debt_notes.push(format!("600줄 초과 대형 소스 파일 {large_files}개"));
    }
    if rep.test_files.is_empty() && rep.files_scanned > 0 {
        rep.debt_notes.push("자동화 테스트 파일이 감지되지 않음".into());
    }
    rep
}

fn to_pascal(snake: &str) -> String {
    snake
        .split(['_', '-'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut ch = p.chars();
            match ch.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + ch.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

// ---- RFP / 요구사항 / OpenAPI 문서 추출 ---------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedReq {
    pub id: String,
    pub text: String,
    pub source: String,
    #[serde(default)]
    pub actor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocExtractResult {
    pub requirements: Vec<ExtractedReq>,
    pub endpoints: Vec<DiscoveredEndpoint>,
    pub open_questions: Vec<String>,
    pub out_of_scope: Vec<String>,
}

static RE_REQ_LINE: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:[-*+]|\d+[.)])\s+(.{6,240})$"#));
static RE_YAML_PATH: LazyLock<Regex> = LazyLock::new(|| re(r#"^  ['"]?(/[^'"\s:]+)['"]?:\s*$"#));
static RE_YAML_METHOD: LazyLock<Regex> = LazyLock::new(|| re(r#"^    (get|post|put|patch|delete):\s*$"#));
static RE_YAML_SUMMARY: LazyLock<Regex> = LazyLock::new(|| re(r#"^      summary:\s*['"]?(.+?)['"]?\s*$"#));

fn normalize_ep_key(method: &str, path: &str) -> String {
    let clean = path.split('?').next().unwrap_or(path).trim().trim_end_matches('/');
    let norm: String = clean
        .split('/')
        .map(|seg| if seg.starts_with(':') || (seg.starts_with('{') && seg.ends_with('}')) { "{param}" } else { seg })
        .collect::<Vec<_>>()
        .join("/");
    format!("{} {}", method.to_ascii_uppercase(), if norm.is_empty() { "/".into() } else { norm })
}

/// OpenAPI 문서와 AS-IS 코드에서 중복 감지된 엔드포인트(`:slug` vs `{slug}`)를 정규화 기준으로 합친다(설명이 있는 항목 우선)
pub fn dedup_endpoints(endpoints: &[DiscoveredEndpoint]) -> Vec<DiscoveredEndpoint> {
    let mut out: Vec<DiscoveredEndpoint> = Vec::new();
    let mut idx_by_key: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for ep in endpoints {
        let key = normalize_ep_key(&ep.method, &ep.path);
        if let Some(&pos) = idx_by_key.get(&key) {
            if out[pos].summary.is_empty() && !ep.summary.is_empty() {
                out[pos].summary = ep.summary.clone();
            }
        } else {
            idx_by_key.insert(key, out.len());
            out.push(ep.clone());
        }
    }
    out
}

fn trim_label(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let slice: String = chars[..max_chars].iter().collect();
    if let Some(pos) = slice.rfind(' ')
        && pos >= slice.len() / 2
    {
        return format!("{}…", slice[..pos].trim_end());
    }
    format!("{}…", slice.trim_end())
}

/// 자료실 문서(Markdown/TXT 요구사항 또는 OpenAPI JSON/YAML)에서 요구사항·엔드포인트·미결 질문·범위 외 항목을 추출한다
pub fn extract_from_document(filename: &str, text: &str, start_seq: usize) -> DocExtractResult {
    let mut res = DocExtractResult::default();
    let mut seq = start_seq.max(1);

    // 1. OpenAPI JSON 시도
    if let Ok(v) = serde_json::from_str::<Value>(text)
        && let Some(paths) = v.get("paths").and_then(Value::as_object)
    {
        for (path, methods) in paths {
            if let Some(m_obj) = methods.as_object() {
                for (method, op) in m_obj {
                    let m = method.to_ascii_uppercase();
                    if !matches!(m.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
                        continue;
                    }
                    let summary = op.get("summary").and_then(Value::as_str).or_else(|| op.get("operationId").and_then(Value::as_str)).unwrap_or("").to_string();
                    res.endpoints.push(DiscoveredEndpoint { method: m, path: path.clone(), file: filename.into(), line: 0, summary });
                }
            }
        }
        return res;
    }

    // 2. OpenAPI YAML 간이 파서
    if text.contains("openapi:") && text.contains("\npaths:") {
        let mut cur_path = String::new();
        let mut cur_method = String::new();
        for (idx, line) in text.lines().enumerate() {
            if let Some(cap) = RE_YAML_PATH.captures(line) {
                cur_path = cap[1].to_string();
                cur_method.clear();
            } else if !cur_path.is_empty()
                && let Some(cap) = RE_YAML_METHOD.captures(line)
            {
                cur_method = cap[1].to_ascii_uppercase();
                res.endpoints.push(DiscoveredEndpoint { method: cur_method.clone(), path: cur_path.clone(), file: filename.into(), line: idx + 1, summary: String::new() });
            } else if !cur_method.is_empty()
                && let Some(cap) = RE_YAML_SUMMARY.captures(line)
                && let Some(last) = res.endpoints.last_mut()
            {
                last.summary = cap[1].trim().to_string();
            }
        }
        if !res.endpoints.is_empty() {
            return res;
        }
    }

    // 3. Markdown / TXT RFP·요구사항 추출
    let mut section = String::new();
    let mut in_out_of_scope = false;
    let mut in_questions = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            section = trimmed.trim_start_matches('#').trim().to_string();
            let low = section.to_ascii_lowercase();
            in_out_of_scope = section.contains("범위 외") || section.contains("제외") || low.contains("out of scope");
            in_questions = section.contains("결정") || section.contains("질문") || section.contains("미결") || low.contains("question") || low.contains("tbd");
            continue;
        }
        let Some(cap) = RE_REQ_LINE.captures(line) else { continue };
        let item = cap[1].trim().replace("**", "");
        if item.len() < 6 {
            continue;
        }
        if in_out_of_scope {
            res.out_of_scope.push(item);
        } else if in_questions || item.ends_with('?') || item.contains("미정") || item.contains("확인 필요") {
            res.open_questions.push(item);
        } else {
            let actor = if item.contains("관리자") {
                "관리자"
            } else if item.contains("비회원") || item.contains("방문자") {
                "비회원"
            } else if item.contains("작성자") {
                "작성자"
            } else {
                "사용자"
            };
            let source = if section.is_empty() { filename.to_string() } else { format!("{filename} · {section}") };
            res.requirements.push(ExtractedReq { id: format!("RQ-AN-{seq:02}"), text: item.chars().take(160).collect(), source, actor: actor.into() });
            seq += 1;
            if res.requirements.len() >= 40 {
                break;
            }
        }
    }
    res
}

// ---- 검사 통과 설계 초안 합성기 -------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesizedDraft {
    pub files: Vec<DraftFile>,
    pub summary: String,
    pub ai_prompt: String,
}

static RE_PUBLIC_AI: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)AI(?-u:\b)"));
static RE_PUBLIC_PR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)PR\s*#\d*"));
static RE_PUBLIC_ADR: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)ADR-[0-9]+"));
static RE_PUBLIC_AC: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)AC-[0-9]+"));
static RE_PROSE_REF: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(?:RQ|FN|RL|PR|IF|ACT|UI|ENT|TS)-[A-Z0-9]{2,6}-[0-9]{2,3}(?:-[0-9]{2})?(?-u:\b)"));

fn sanitize_public(text: &str) -> String {
    let mut s = text
        .replace("Claude", "도구")
        .replace("Codex", "도구")
        .replace("GPT", "모델")
        .replace("LLM", "모델")
        .replace("에이전트", "도구")
        .replace("WABS", "프로젝트")
        .replace("스파이크", "사전 검토")
        .replace("선투입", "선행 작업")
        .replace("→", " / ")
        .replace("->", " / ")
        .replace("=>", " / ")
        .replace('—', " - ")
        .replace('–', " - ")
        .replace('<', "(")
        .replace('>', ")");
    s = RE_PUBLIC_AI.replace_all(&s, "자동").into_owned();
    s = RE_PUBLIC_PR.replace_all(&s, "변경 요청").into_owned();
    s = RE_PUBLIC_ADR.replace_all(&s, "결정 기록").into_owned();
    s = RE_PUBLIC_AC.replace_all(&s, "검증 항목").into_owned();
    s.replace(['\r', '\n'], " ").trim().to_string()
}

fn sanitize_prose_cell(text: &str) -> String {
    let cleaned = sanitize_public(text).replace('|', "/").replace(['[', ']'], "");
    RE_PROSE_REF.replace_all(&cleaned, "관련 항목").into_owned()
}

fn html_esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// 추출된 요구사항·엔드포인트·엔티티로 `check::check` 를 100% 통과하는 초기 설계 한 벌을 합성한다
pub fn synthesize_draft_design(project_name: &str, reqs: &[ExtractedReq], endpoints: &[DiscoveredEndpoint], entities: &[DiscoveredEntity], open_questions: &[String]) -> SynthesizedDraft {
    let clean_project = sanitize_public(if project_name.trim().is_empty() { "신규 프로젝트" } else { project_name.trim() });

    // 1. 요구사항 (비기능/인프라/개요 문단은 가능하면 기능 요구사항 뒤로 미루고, 중복 엔드포인트 정리)
    let endpoints = dedup_endpoints(endpoints);
    let is_nfr_or_intro = |r: &ExtractedReq| {
        let src = r.source.to_ascii_lowercase();
        src.contains("개요") || src.contains("비기능") || src.contains("보안") || src.contains("인프라") || src.contains("성능") || src.contains("non-functional")
    };
    let func_reqs: Vec<ExtractedReq> = reqs.iter().filter(|r| !is_nfr_or_intro(r)).cloned().collect();
    let mut use_reqs: Vec<ExtractedReq> = if !func_reqs.is_empty() {
        func_reqs.into_iter().take(12).collect()
    } else {
        reqs.iter().take(12).cloned().collect()
    };
    if use_reqs.is_empty() {
        if !endpoints.is_empty() {
            for (i, ep) in endpoints.iter().take(8).enumerate() {
                let desc = if ep.summary.is_empty() { format!("{} {} 처리", ep.method, ep.path) } else { sanitize_public(&ep.summary) };
                use_reqs.push(ExtractedReq { id: format!("RQ-AN-{:02}", i + 1), text: desc, source: ep.file.clone(), actor: "사용자".into() });
            }
        } else {
            use_reqs.push(ExtractedReq { id: "RQ-AN-01".into(), text: "핵심 목록 조회 및 항목 등록".into(), source: "초기 요구사항".into(), actor: "사용자".into() });
        }
    }

    // 2. 기능 · 동작 조건 · 인터페이스 · 호출 흐름
    let mut req_json = Vec::new();
    let mut fn_json = Vec::new();
    let mut rule_json = Vec::new();
    let mut if_json = Vec::new();
    let mut act_json = Vec::new();
    let mut pr_steps = Vec::new();
    let mut screen_elements = Vec::new();
    let mut accept_json = Vec::new();

    for (idx, r) in use_reqs.iter().enumerate() {
        let n = idx + 1;
        let rq_id = format!("RQ-AN-{n:02}");
        let fn_id = format!("FN-AN-{n:02}");
        let rl_id = format!("RL-AN-{n:02}");
        let if_id = format!("IF-AN-{n:02}");
        let act_id = format!("ACT-AN-{n:02}");
        let st_id = format!("PR-AN-01-{n:02}");
        let el_id = format!("UI-AN-010-{n:02}");
        let ts_id = format!("TS-AN-{n:02}");

        let clean_text = sanitize_public(&r.text);
        let short_name = trim_label(&clean_text, 28);
        let actor = if r.actor.is_empty() { "사용자" } else { r.actor.as_str() };
        let ep = endpoints.get(idx);
        let method = ep.map(|e| e.method.as_str()).unwrap_or(if idx == 0 { "GET" } else { "POST" });
        let path = ep.map(|e| e.path.clone()).unwrap_or_else(|| format!("/api/items/{n}"));
        let is_public_ep = (method == "GET" && idx == 0) || path.ends_with("/login") || path.ends_with("/register") || (method == "POST" && path == "/api/users");

        req_json.push(json!({ "id": rq_id, "text": clean_text, "source": sanitize_public(&r.source) }));
        fn_json.push(json!({ "id": fn_id, "name": short_name, "actor": actor, "requirements": [rq_id] }));
        rule_json.push(json!({
            "id": rl_id,
            "name": format!("{short_name} 기준"),
            "text": format!("{short_name} 처리 시 권한과 필수 입력을 확인함"),
            "status": "기본안",
            "ask": format!("{short_name} 의 세부 한도·오류 기준 확인 필요")
        }));
        if_json.push(json!({
            "id": if_id,
            "name": short_name,
            "method": method,
            "path": path,
            "service": "app-api",
            "function": fn_id,
            "contract": {
                "auth": if is_public_ep { "public" } else { "bearer" },
                "roles": [actor],
                "request": if matches!(method, "POST" | "PUT" | "PATCH") { json!([{ "name": "payload", "type": "string", "required": true, "desc": "입력 값" }]) } else { json!([]) },
                "response": [{ "name": "id", "type": "string", "required": true, "desc": "결과 식별자" }],
                "errors": [{ "status": 400, "code": "INVALID_INPUT", "when": "필수 입력 누락 시" }]
            }
        }));
        act_json.push(json!({
            "id": act_id,
            "label": short_name,
            "trigger": format!("{short_name} 동작 실행 시"),
            "function": fn_id,
            "interface": if_id,
            "access": format!("인가된 {actor}"),
            "steps": [
                { "node": "browser", "text": format!("{short_name} 요청 전송") },
                { "node": "svc:app-api", "text": format!("대상 권한 검사 및 {short_name} 규칙 확인"), "rules": [rl_id], "internal": { "audit": format!("{if_id} 실행 감사 기록") } },
                { "node": "db", "text": format!("{short_name} 데이터 조회 또는 반영") }
            ],
            "result": format!("{short_name} 결과를 화면에 반영함")
        }));
        pr_steps.push(json!({ "id": st_id, "actor": actor, "text": short_name, "screen": "UI-AN-010", "functions": [fn_id] }));
        screen_elements.push(json!({
            "id": el_id,
            "label": short_name,
            "type": if idx == 0 { "목록" } else { "버튼" },
            "desc": format!("{short_name} 을 수행하며 입력이 비어 있거나 권한이 없으면 비활성화함"),
            "function": fn_id,
            "rules": [rl_id],
            "action": act_id
        }));
        accept_json.push(json!({
            "id": ts_id,
            "title": format!("{short_name} 정상 처리"),
            "requirement": rq_id,
            "function": fn_id,
            "interface": if_id,
            "rules": [rl_id],
            "kind": "happy",
            "given": format!("인가된 {actor}가 화면을 연 상태"),
            "when": format!("{short_name} 을 실행한다"),
            "then": "규칙 검증을 통과하고 결과가 반영된다"
        }));
    }

    // 3. 엔티티
    let mut ent_json = Vec::new();
    for (idx, e) in entities.iter().take(12).enumerate() {
        let cols: Vec<Value> = if e.columns.is_empty() {
            vec![json!({ "name": "id", "type": "uuid", "pk": true, "desc": "식별자" })]
        } else {
            e.columns
                .iter()
                .enumerate()
                .map(|(ci, c)| json!({ "name": c, "type": if ci == 0 || c == "id" { "uuid" } else { "string" }, "pk": ci == 0 || c == "id", "desc": c }))
                .collect()
        };
        ent_json.push(json!({
            "id": format!("ENT-AN-{:02}", idx + 1),
            "name": e.name,
            "table": e.table,
            "desc": format!("AS-IS {} 에서 추출한 데이터 모델", e.file),
            "columns": cols
        }));
    }
    if ent_json.is_empty() {
        ent_json.push(json!({
            "id": "ENT-AN-01",
            "name": "Item",
            "table": "items",
            "desc": "핵심 도메인 레코드",
            "columns": [
                { "name": "id", "type": "uuid", "pk": true, "desc": "고유 식별자" },
                { "name": "title", "type": "string", "desc": "제목" },
                { "name": "created_at", "type": "timestamptz", "desc": "생성 시각" }
            ]
        }));
    }

    let model = json!({
        "meta": { "project": clean_project },
        "apps": [{ "id": "web", "label": "사용자 화면", "widths": ["pc", "phone"] }],
        "services": [
            { "id": "app-api", "label": "애플리케이션 API", "desc": "화면이 부르는 핵심 업무 서비스" }
        ],
        "resources": [
            { "id": "browser", "label": "사용자 브라우저", "group": "사용자" },
            { "id": "db", "label": "주 데이터베이스", "group": "데이터" }
        ],
        "infra": {
            "cloud": "aws",
            "region": "ap-northeast-2",
            "services": [{ "id": "app-api", "name": "애플리케이션 API", "runtime": "node:24-alpine", "port": 8080, "public": true }],
            "datastores": [{ "id": "main-db", "name": "주 데이터베이스", "kind": "postgres", "encrypted": true, "privateOnly": true, "backupDays": 14 }]
        },
        "requirements": req_json,
        "functions": fn_json,
        "rules": rule_json,
        "processes": [{ "id": "PR-AN-01", "name": "핵심 업무 흐름", "steps": pr_steps }],
        "interfaces": if_json,
        "actions": act_json,
        "entities": ent_json,
        "acceptance": accept_json,
        "settings": [{ "key": "app.page_size", "value": "20", "type": "integer", "desc": "목록 기본 조회 건수" }],
        "screens": [{
            "id": "UI-AN-010",
            "app": "web",
            "title": format!("{clean_project} 기본 화면"),
            "file": "screens/an-010.html",
            "desc": "추출된 핵심 요구사항을 점검하고 동작을 시연하는 초기 화면",
            "onLoad": "ACT-AN-01",
            "states": [
                { "id": "normal", "label": "기본" },
                { "id": "empty", "label": "비어 있음" },
                { "id": "loading", "label": "불러오는 중" },
                { "id": "error", "label": "오류" },
                { "id": "denied", "label": "권한 없음" }
            ],
            "elements": screen_elements
        }],
        "planned": []
    });

    // HTML 화면 생성 (모든 data-rid 와 Demo.emit 포함, XSS 안전 이스케이프, 터치 영역 >= 44px)
    let mut item_buttons = String::new();
    let mut action_switch_cases = String::new();
    for (idx, r) in use_reqs.iter().enumerate() {
        let n = idx + 1;
        let short = trim_label(&sanitize_public(&r.text), 28);
        let short_html = html_esc(&short);
        let act = format!("ACT-AN-{n:02}");
        let rid = format!("UI-AN-010-{n:02}");
        if idx == 0 {
            item_buttons.push_str(&format!("        <div class=\"card\" data-rid=\"{rid}\"><h2>{short_html}</h2><p>예시 항목이 표시됩니다.</p></div>\n"));
        } else {
            item_buttons.push_str(&format!(
                "        <button type=\"button\" class=\"btn\" data-rid=\"{rid}\" data-act=\"{act}\" data-notice=\"{short_html} 시연 실행\">{short_html}</button>\n"
            ));
            action_switch_cases.push_str(&format!("        case '{act}': Demo.emit('{act}'); break;\n"));
        }
    }
    let title_html = html_esc(&clean_project);
    let screen_html = format!(
        r#"<!doctype html>
<html lang="ko">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>{title_html}</title>
  <link rel="stylesheet" href="../assets/base.css" />
</head>
<body data-screen="UI-AN-010">
  <main class="wrap">
    <header class="head"><h1>{title_html}</h1></header>
    <section class="state" data-state="normal">
      <div class="stack">
{item_buttons}      </div>
    </section>
    <section class="state" data-state="empty" hidden><p>표시할 항목이 없습니다.</p></section>
    <section class="state" data-state="loading" hidden><p>불러오는 중입니다.</p></section>
    <section class="state" data-state="error" hidden>
      <p>데이터를 불러오지 못했습니다.</p>
      <button type="button" class="btn" data-state-link="auto">다시 시도</button>
    </section>
    <section class="state" data-state="denied" hidden><p>이 화면에 접근할 권한이 없습니다.</p></section>
  </main>
  <script src="../assets/proto.js"></script>
  <script src="../assets/mock.js"></script>
  <script>
    Demo.autoState(() => 'normal');
    Demo.emit('ACT-AN-01');
    document.addEventListener('click', (e) => {{
      const btn = e.target.closest('button[data-act]');
      if (!btn) return;
      switch (btn.dataset.act) {{
{action_switch_cases}        default: break;
      }}
      if (btn.dataset.notice) Demo.notice(btn.dataset.notice);
    }});
  </script>
</body>
</html>
"#
    );

    let base_css = "*,*::before,*::after{box-sizing:border-box}body{margin:0;font:15px/1.6 -apple-system,BlinkMacSystemFont,'Apple SD Gothic Neo',sans-serif;color:#1b2430;background:#f7f8fa}.wrap{max-width:960px;margin:0 auto;padding:20px}.head h1{margin:0 0 16px;font-size:20px}.stack{display:flex;flex-direction:column;gap:12px}.card{background:#fff;border:1px solid #dde2e8;border-radius:8px;padding:16px}.btn{min-height:44px;min-width:44px;padding:10px 16px;border:1px solid #0b5cad;border-radius:8px;background:#0b5cad;color:#fff;font:inherit;cursor:pointer;text-align:left}.demo-toast{position:fixed;left:50%;bottom:20px;transform:translateX(-50%);background:#1b2430;color:#fff;padding:10px 16px;border-radius:8px;font-size:13px;box-shadow:0 4px 12px rgba(0,0,0,.2);z-index:999}[hidden]{display:none!important}\n";
    let proto_js = r#"(() => {
  const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
  const fromHash = () => {
    try { return decodeURIComponent(location.hash.slice(1)).replace(/^state=/, ''); } catch { return ''; }
  };
  const hasState = (name) => name && $$('section.state[data-state]').some((s) => s.dataset.state === name);
  function showState(name) {
    const sections = $$('section.state[data-state]');
    if (!sections.length) return;
    if (!hasState(name)) name = sections[0].dataset.state;
    for (const s of sections) {
      const on = s.dataset.state === name;
      s.hidden = !on;
      s.classList.toggle('is-active', on);
    }
    const hash = name === sections[0].dataset.state ? '' : '#' + encodeURIComponent(name);
    try { history.replaceState(null, '', location.pathname + location.search + hash); } catch {}
  }
  let toastTimer = null;
  window.protoExplicitState = fromHash() !== '';
  window.Demo = {
    _auto: null,
    show(id) { showState(id); },
    currentState() { return this._auto ? this._auto() : document.querySelector('section.state[data-state]')?.dataset.state; },
    autoState(fn) {
      this._auto = fn;
      const h = fromHash();
      if (hasState(h)) showState(h);
      else showState(fn() || 'normal');
    },
    emit(id) {
      if (window.parent && window.parent !== window) {
        try {
          window.parent.postMessage({ source: 'feedev-demo', type: 'action', id, screen: document.body?.dataset.screen ?? null }, location.origin);
        } catch {}
      }
    },
    notice(msg) {
      let el = document.querySelector('.demo-toast');
      if (!el) {
        el = document.createElement('div');
        el.className = 'demo-toast';
        el.setAttribute('role', 'status');
        document.body.appendChild(el);
      }
      el.textContent = String(msg || '');
      el.hidden = false;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => { el.hidden = true; }, 2600);
    }
  };
  document.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-state-link]');
    if (!btn) return;
    e.preventDefault();
    const target = btn.getAttribute('data-state-link');
    if (target === 'auto') window.Demo.show(window.Demo.currentState() || 'normal');
    else if (target) window.Demo.show(target);
  });
  showState(fromHash());
  window.addEventListener('hashchange', () => showState(fromHash()));
})();
"#;
    let mock_js = "window.MOCK_USER = { name: '김예시', phone: '010-0000-0001', email: 'example@demo.example' };\n";
    let feedev_json = "{\n  \"leakMode\": \"custom\",\n  \"leaks\": [\"PR ?#\", \"(?-u:\\\\b)ADR-[0-9]\", \"스파이크\", \"선투입\", \"(?-u:\\\\b)AI(?-u:\\\\b)\", \"Claude\", \"GPT\", \"Codex\", \"LLM\", \"에이전트\"],\n  \"extraExportLeaks\": []\n}\n";

    // 01 설계 개요 문서 (결정 사항 표 + 계약 요건 대응 표 포함)
    let mut decisions = String::from("| 번호 | 결정 사항 | 기본안 |\n|---|---|---|\n");
    if open_questions.is_empty() {
        decisions.push_str("| 1 | 핵심 기능 세부 한도 및 예외 처리 기준 | 기본안 적용 후 검토 확정 |\n");
    } else {
        for (i, q) in open_questions.iter().take(10).enumerate() {
            let safe_q = sanitize_prose_cell(q);
            let label = if safe_q.is_empty() { "세부 정책 확인 필요".to_string() } else { safe_q };
            decisions.push_str(&format!("| {} | {} | 검토 필요 |\n", i + 1, label));
        }
    }
    let doc_project = sanitize_prose_cell(&clean_project);
    let doc_01 = format!(
        "# 설계 개요\n\n## 1. 목적과 범위\n\n- {doc_project} 의 초기 설계 원본.\n- 핵심 흐름은 프로세스 PR-AN-01 과 화면 UI-AN-010 으로 정리함.\n\n![화면 구성도](figures/screens.svg)\n\n## 4.2 결정 사항\n\n{decisions}\n## 9. 계약 요건과의 대응\n\n| 계약 요건 | 이 문서의 위치 |\n|---|---|\n| 초기 기능 범위 | 1 |\n| 결정 사항 목록 | 4.2 |\n"
    );

    let screens_svg = figures::draw_screens_map(&model);
    let flow_svg = figures::draw_process_flow(&model["processes"][0]);

    let files = vec![
        DraftFile { path: "design/model.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&model).unwrap_or_default()) },
        DraftFile { path: "design/feedev.json".into(), content: feedev_json.into() },
        DraftFile { path: "design/screens/an-010.html".into(), content: screen_html },
        DraftFile { path: "design/assets/base.css".into(), content: base_css.into() },
        DraftFile { path: "design/assets/proto.js".into(), content: proto_js.into() },
        DraftFile { path: "design/assets/mock.js".into(), content: mock_js.into() },
        DraftFile { path: "design/assets/figures/screens.svg".into(), content: screens_svg },
        DraftFile { path: "design/assets/figures/flow-pr-an-01.svg".into(), content: flow_svg },
        DraftFile { path: "design/docs/01-설계-개요.md".into(), content: doc_01 },
    ];
    let summary = format!("초안 설계 생성 완료: 요구사항 {}건 · 인터페이스 {}건 · 엔티티 {}건 · 시나리오 {}건 · 화면 1개", use_reqs.len(), use_reqs.len(), ent_json.len(), use_reqs.len());
    let ai_prompt = format!(
        "이 폴더의 design/ 에 {clean_project} 의 초기 설계 초안이 생성되었다.\n\
         .feedev/context/ 의 원문 RFP·OpenAPI·AS-IS 코드를 참고해 다음을 고도화하라:\n\
         1. 단일 초기 화면(UI-AN-010)을 업무 단위 화면들로 분할하고 각각 normal/empty/loading/error/denied 상태를 구현한다.\n\
         2. interfaces[*].contract 의 request/response/errors 와 entities 컬럼·인덱스·상태 전이를 상세화한다.\n\
         3. acceptance(TS-*)에 정상/예외/권한 차단 시나리오를 추가하고, 설계 문서(06/07/09/10)를 보강한다."
    );
    SynthesizedDraft { files, summary, ai_prompt }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::check;

    #[test]
    fn synthesized_html_escapes_xss_and_preserves_english_words() {
        assert_eq!(sanitize_public("EMAIL MAIN DETAIL WAIT AI LLM"), "EMAIL MAIN DETAIL WAIT 자동 모델");
        let reqs = vec![ExtractedReq { id: "RQ-AN-01".into(), text: "User's <img src=x onerror=alert(1)> profile".into(), source: "rfp".into(), actor: "사용자".into() }];
        let draft = synthesize_draft_design("Conduit <script>alert(1)</script>", &reqs, &[], &[], &["RQ-ZZ-99 -> 미정?".into()]);
        let html = &draft.files.iter().find(|f| f.path == "design/screens/an-010.html").unwrap().content;
        assert!(!html.contains("<script>alert(1)"), "{html}");
        assert!(!html.contains("<img "), "{html}");
        assert!(!html.contains("onclick="), "{html}");
        let proto = &draft.files.iter().find(|f| f.path == "design/assets/proto.js").unwrap().content;
        assert!(proto.contains("source: 'feedev-demo'") && proto.contains("hashchange"), "{proto}");
        let dir = std::env::temp_dir().join(format!("feedev-an-xss-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for f in &draft.files {
            let p = dir.join(&f.path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, &f.content).unwrap();
        }
        let rep = super::super::check::check(&dir.join("design"), super::super::check::Options { work: true });
        assert!(rep.passed(), "{:#?}", rep.errors);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyzes_codebase_extracts_docs_and_synthesizes_check_passing_draft() {
        let dir = std::env::temp_dir().join(format!("feedev-analyze-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("asis/src/pages")).unwrap();
        fs::write(dir.join("asis/package.json"), r#"{"dependencies":{"express":"^4","react":"^18","jsonwebtoken":"^9"}}"#).unwrap();
        fs::write(dir.join("asis/src/routes.js"), "app.get('/api/articles', list);\napp.post('/api/articles', create);\nconst s = process.env.JWT_SECRET; // TODO rotate\n").unwrap();
        fs::write(dir.join("asis/src/schema.sql"), "CREATE TABLE articles (id uuid PRIMARY KEY, slug text NOT NULL, title text NOT NULL);\n").unwrap();
        fs::write(dir.join("asis/src/pages/ArticlePage.tsx"), "export default function ArticlePage() { return null; }").unwrap();

        let asis = analyze_codebase(&dir.join("asis"));
        assert!(asis.frameworks.contains(&"Express".to_string()) && asis.frameworks.contains(&"React".to_string()));
        assert_eq!(asis.endpoints.len(), 2);
        assert_eq!(asis.entities.len(), 1);
        assert_eq!(asis.entities[0].table, "articles");
        assert!(asis.env_vars.contains(&"JWT_SECRET".to_string()));
        assert!(asis.auth_signals.contains(&"JWT".to_string()));

        let rfp = "# 요구사항\n- 사용자는 게시글 목록을 조회한다\n- 로그인한 사용자는 게시글을 작성한다\n\n## 미결 질문\n- 게시글 최대 글자 수는 5000자로 할지?\n";
        let ext = extract_from_document("rfp.md", rfp, 1);
        assert_eq!(ext.requirements.len(), 2);
        assert_eq!(ext.open_questions.len(), 1);

        let draft = synthesize_draft_design("콘듀잇", &ext.requirements, &asis.endpoints, &asis.entities, &ext.open_questions);
        let proj = dir.join("proj");
        for f in &draft.files {
            let full = proj.join(&f.path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, &f.content).unwrap();
        }
        let report = check::check(&proj.join("design"), check::Options { work: true });
        assert!(report.passed(), "합성된 초안은 검사를 통과해야 함: {:?}", report.errors);
        let _ = fs::remove_dir_all(&dir);
    }
}
