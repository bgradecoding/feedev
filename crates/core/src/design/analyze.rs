//! AS-IS 코드 정적 역공학 분석기 · RFP/요구사항/OpenAPI 추출기 · 리빌드 설계 SSOT 초안 합성기.
//!
//! 외부 네트워크나 유료 LLM 없이도 기존 코드 저장소(로컬 폴더 또는 Git AS-IS 저장소)와
//! 자료실 문서(RFP, 요구사항, OpenAPI)를 정적 역공학 분석해:
//!   1. 언어·프레임워크·도메인·엔드포인트·엔티티·화면·외부 연계·백그라운드 작업·리빌드 위험 리포트를 산출하고,
//!   2. 다중 화면 시연본(HTML/CSS/JS) · 시스템 단계 · 다계층 아키텍처 호출 흐름 · SVG 구성도 4종 ·
//!      설계 문서 11종(01~10 글/혼합 문서 + 11 자동 추적표)을 포함하며 `check::check` 를 100% 통과하는
//!      초기 리빌드 설계 SSOT(`design/`) 한 벌을 합성한다.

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
    #[serde(default)]
    pub route: String,
    #[serde(default)]
    pub app_group: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredDomain {
    pub name: String,
    pub label: String,
    pub endpoints: usize,
    pub entities: usize,
    pub screens: usize,
    /// `현행 유지` · `현대화 개선` · `재설계 필요`
    pub strategy: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RebuildRisk {
    /// `P0` · `P1` · `P2`
    pub severity: String,
    pub category: String,
    pub location: String,
    pub detail: String,
    pub recommendation: String,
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
    #[serde(default)]
    pub integrations: Vec<String>,
    #[serde(default)]
    pub background_jobs: Vec<String>,
    #[serde(default)]
    pub domains: Vec<DiscoveredDomain>,
    #[serde(default)]
    pub rebuild_risks: Vec<RebuildRisk>,
}

// 라우트 정규식 (Express/Fastify/Hono/Koa, NestJS, Next.js App Router, Axum, FastAPI/Flask/Django, Spring, Go)
static RE_JS_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(?:app|router|api|r|server|fastify)\.(get|post|put|patch|delete)\s*\(\s*['"`]([^'"`]+)['"`]"#));
static RE_AXUM_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"\.route\(\s*"([^"]+)"\s*,\s*(get|post|put|patch|delete)\s*\("#));
static RE_PY_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)@(?:app|router|bp)\.(get|post|put|patch|delete)\s*\(\s*['"]([^'"]*)['"]"#));
static RE_PY_ROUTER_PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r#"APIRouter\s*\([^)]*\bprefix\s*=\s*['"]([^'"]+)['"]"#));
static RE_DJANGO_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"\b(?:path|re_path|url)\s*\(\s*r?['"]([^'"]*)['"]\s*,"#));
static RE_DJANGO_NAMED_GROUP: LazyLock<Regex> = LazyLock::new(|| re(r#"\(\?P<([A-Za-z_][A-Za-z0-9_]*)>[^)]+\)"#));
static RE_DJANGO_ROUTER_REG: LazyLock<Regex> = LazyLock::new(|| re(r#"\.register\s*\(\s*r?['"]([^'"]+)['"]"#));
static RE_SPRING_METHOD_MAP: LazyLock<Regex> = LazyLock::new(|| re(r#"@(Get|Post|Put|Patch|Delete)Mapping(?:\s*\(\s*(?:(?:path|value)\s*=\s*)?["']([^"']*)["'][^)]*\)|\s*\(\s*\)|\b)"#));
static RE_SPRING_REQ_MAP: LazyLock<Regex> = LazyLock::new(|| re(r#"@RequestMapping\s*\(([^)]*)\)"#));
static RE_SPRING_PATH_ATTR: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:(?:path|value)\s*=\s*)?["']([^"']+)["']"#));
static RE_SPRING_METHOD_ATTR: LazyLock<Regex> = LazyLock::new(|| re(r#"method\s*=\s*(?:RequestMethod\.)?(GET|POST|PUT|PATCH|DELETE)\b"#));
static RE_NEST_CTRL: LazyLock<Regex> = LazyLock::new(|| re(r#"@Controller\(\s*['"]([^'"]*)['"]\s*\)"#));
static RE_NEST_METHOD: LazyLock<Regex> = LazyLock::new(|| re(r#"@(Get|Post|Put|Patch|Delete)\(\s*(?:['"]([^'"]*)['"])?\s*\)"#));
static RE_NEXT_METHOD: LazyLock<Regex> = LazyLock::new(|| re(r#"export\s+(?:(?:async\s+)?function|const)\s+(GET|POST|PUT|PATCH|DELETE)\b"#));
static RE_NEXT_REEXPORT: LazyLock<Regex> = LazyLock::new(|| re(r#"export\s*\{([^}]+)\}"#));
static RE_GO_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"\b(?:r|e|g|router|api|app|v1|v2|group)\.(GET|POST|PUT|PATCH|DELETE)\s*\(\s*"([^"]*)""#));
static RE_GO_HTTP: LazyLock<Regex> = LazyLock::new(|| re(r#"\bHandleFunc\(\s*"([^"]+)""#));
static RE_GO_PKG: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^\s*package\s+([a-zA-Z_][a-zA-Z0-9_]*)"#));
static RE_GO_FUNC: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*func\s+([A-Za-z_][A-Za-z0-9_]*)\s*\("#));
static RE_REACT_ROUTE: LazyLock<Regex> = LazyLock::new(|| re(r#"<Route[^>]*\bpath\s*=\s*['"]([^'"]+)['"]"#));

// 데이터 모델 정규식 (SQL, Prisma, Drizzle, TypeORM, Mongoose, SQLAlchemy, SQLModel, Django, GORM)
static RE_SQL_TABLE: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?i)create\s+table\s+(?:if\s+not\s+exists\s+)?(?:["`\[]?[a-zA-Z_][a-zA-Z0-9_]*["`\]]?\.)?["`\[]?([a-zA-Z_][a-zA-Z0-9_]*)["`\]]?\s*\(([^;]{1,2000})\)"#)
});
static RE_PRISMA_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r#"model\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{([^}]{1,2000})\}"#));
static RE_DRIZZLE_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:pgTable|mysqlTable|sqliteTable)\s*\(\s*['"]([a-zA-Z_][a-zA-Z0-9_]*)['"]\s*,\s*\{([^}]{1,2000})\}"#));
static RE_TYPEORM_ENTITY: LazyLock<Regex> = LazyLock::new(|| re(r#"@Entity\(\s*(?:['"]([a-zA-Z_][a-zA-Z0-9_]*)['"])?\s*\)\s*(?:export\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)"#));
static RE_MONGOOSE_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r#"mongoose\.model\(\s*['"]([A-Za-z_][A-Za-z0-9_]*)['"]"#));
static RE_SQLALCHEMY_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"__tablename__\s*=\s*['"]([a-zA-Z_][a-zA-Z0-9_]*)['"]"#));
static RE_PY_CLASS: LazyLock<Regex> = LazyLock::new(|| re(r#"^class\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*:"#));
static RE_PY_TYPED_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s+([a-z_][a-z0-9_]*)\s*:\s*([^=\n]+)"#));
static RE_DJANGO_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s+([a-z_][a-z0-9_]*)\s*=\s*models\.[A-Za-z0-9_]*Field\s*\("#));
static RE_GO_STRUCT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)type\s+([A-Za-z_][A-Za-z0-9_]*)\s+struct\s*\{([^}]{1,2500})\}"#));

static RE_ENV_VAR: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:process\.env\.|std::env::var\(\s*"|os\.environ(?:\.get)?\(\s*['"]|os\.Getenv\(\s*"|env\s*=\s*")([A-Z][A-Z0-9_]{2,})"#));
static RE_TODO: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(TODO|FIXME|HACK|XXX)\b"#));
static RE_HARDCODED_SECRET: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)(?:-----BEGIN [A-Z ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|(?:secret|api_?key|password)\s*[:=]\s*['"][A-Za-z0-9_\-/+=]{16,}['"])"#));

fn is_scannable_source_file(name: &str, rel: &str) -> bool {
    if matches!(
        name,
        "package.json" | "Cargo.toml" | "requirements.txt" | "pyproject.toml" | "go.mod" | "pom.xml" | "build.gradle" | "build.gradle.kts" | "Dockerfile" | "docker-compose.yml" | "docker-compose.yaml"
    ) {
        return true;
    }
    if rel == "scripts/seed.sql" || rel.ends_with("/scripts/seed.sql") {
        return false;
    }
    let low = name.to_ascii_lowercase();
    if matches!(low.as_str(), "openapi.yaml" | "openapi.yml" | "openapi.json" | "swagger.yaml" | "swagger.yml" | "swagger.json") {
        return true;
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
                | ".nuxt"
                | ".feedev"
                | "__pycache__"
                | ".venv"
                | "venv"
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

fn infer_app_group(text: &str) -> &'static str {
    let low = text.to_ascii_lowercase();
    if low.contains("admin") || low.contains("backoffice") || low.contains("manage") || low.contains("staff") || low.contains("관리자") || low.contains("운영") {
        "admin"
    } else {
        "user"
    }
}

fn next_app_route_from_path(rel: &str, suffix: &str) -> Option<String> {
    let norm = rel.replace('\\', "/");
    let body = norm
        .strip_prefix("src/app/")
        .or_else(|| norm.strip_prefix("app/"))
        .or_else(|| norm.split_once("/src/app/").map(|(_, r)| r))
        .or_else(|| norm.split_once("/app/").map(|(_, r)| r))?;
    let trimmed = body.strip_suffix(suffix)?;
    let segs: Vec<String> = trimmed
        .split('/')
        .filter(|s| !s.is_empty() && !(s.starts_with('(') && s.ends_with(')')))
        .map(|s| {
            if let Some(inner) = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                format!("{{{}}}", inner.trim_start_matches('.'))
            } else {
                s.to_string()
            }
        })
        .collect();
    Some(if segs.is_empty() { "/".into() } else { format!("/{}", segs.join("/")) })
}

fn is_valid_sql_table_ident(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    if low.len() < 2 || !low.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
        low.as_str(),
        "else"
            | "if"
            | "then"
            | "end"
            | "select"
            | "from"
            | "where"
            | "table"
            | "exists"
            | "null"
            | "true"
            | "false"
            | "return"
            | "default"
            | "format"
            | "string"
            | "self"
            | "this"
            | "let"
            | "var"
            | "const"
            | "fn"
            | "def"
            | "class"
            | "struct"
            | "enum"
            | "type"
            | "match"
            | "for"
            | "while"
            | "loop"
            | "break"
            | "continue"
            | "unnamed"
            | "name"
            | "value"
            | "values"
            | "create"
            | "insert"
            | "update"
            | "delete"
            | "drop"
            | "alter"
            | "index"
            | "temp"
            | "temporary"
    )
}

fn camel_to_snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let prev_lower = i > 0 && chars[i - 1].is_ascii_lowercase();
            let next_lower = i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase();
            if i > 0 && (prev_lower || (chars[i - 1].is_ascii_uppercase() && next_lower)) {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out.trim_matches('_').to_string()
}

fn normalize_route_path(prefix: &str, sub: &str) -> String {
    let p = prefix.trim().trim_matches('/');
    let s = sub.trim().trim_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (true, true) => "/".into(),
        (false, true) => format!("/{p}"),
        (true, false) => format!("/{s}"),
        (false, false) => {
            if s == p || s.starts_with(&format!("{p}/")) {
                format!("/{s}")
            } else {
                format!("/{p}/{s}")
            }
        }
    }
}

fn clean_django_url_pattern(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_string();
    if let Some(rest) = s.strip_prefix('^') {
        s = rest.to_string();
    }
    for suf in ["/?$", "/$", "$"] {
        if let Some(rest) = s.strip_suffix(suf) {
            s = rest.to_string();
        }
    }
    let replaced = RE_DJANGO_NAMED_GROUP.replace_all(&s, "{$1}").to_string();
    let cleaned = replaced.replace('\\', "").trim().trim_matches('/').to_string();
    if cleaned.is_empty() { None } else { Some(format!("/{cleaned}")) }
}

fn infer_go_func_prefix(func_name: &str, pkg_name: &str) -> String {
    if let Some(stem) = func_name.strip_suffix("Register") {
        let trimmed = stem
            .trim_end_matches("Anonymous")
            .trim_end_matches("Retrieve")
            .trim_end_matches("Auth")
            .trim_end_matches("Public")
            .trim_end_matches("Admin");
        let low = trimmed.to_ascii_lowercase();
        if !low.is_empty() && !matches!(low.as_str(), "route" | "routes" | "router" | "api" | "http" | "server" | "app") {
            return if low == "profile" { "/profiles".into() } else { format!("/{low}") };
        }
    }
    let pkg = pkg_name.to_ascii_lowercase();
    if !pkg.is_empty()
        && !matches!(
            pkg.as_str(),
            "main" | "api" | "server" | "router" | "routers" | "routes" | "handlers" | "handler" | "http" | "rest" | "common" | "app" | "pkg" | "cmd" | "internal"
        )
    {
        format!("/{pkg}")
    } else {
        String::new()
    }
}

fn strip_rust_test_module(text: &str) -> &str {
    text.find("\n#[cfg(test)]").map(|i| &text[..i]).unwrap_or(text)
}

fn domain_key_of_path(path: &str) -> String {
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        let low = seg.to_ascii_lowercase();
        if seg.starts_with(':')
            || seg.starts_with('{')
            || seg.starts_with('[')
            || low.starts_with('_')
            || low.len() <= 1
            || matches!(
                low.as_str(),
                "api" | "v1" | "v2" | "v3" | "rest" | "public" | "internal" | "static" | "assets" | "health" | "healthz" | "ready" | "metrics" | "ping" | "utils" | "common" | "shared"
            )
        {
            continue;
        }
        let clean: String = low.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        if clean.len() >= 2 && !clean.starts_with('_') {
            return clean;
        }
    }
    "core".into()
}

fn domain_label_kr(key: &str) -> String {
    match key {
        "auth" | "login" | "session" | "sessions" | "oauth" | "token" => "인증·로그인".into(),
        "user" | "users" | "member" | "members" | "account" | "accounts" | "profile" | "profiles" => "회원·계정".into(),
        "admin" | "admins" | "manage" | "backoffice" | "audit" | "roles" => "관리·운영".into(),
        "order" | "orders" | "cart" | "checkout" => "주문·장바구니".into(),
        "payment" | "payments" | "billing" | "invoice" | "invoices" => "결제·정산".into(),
        "article" | "articles" | "post" | "posts" | "board" | "notice" | "notices" | "comment" | "comments" => "게시·콘텐츠".into(),
        "product" | "products" | "item" | "items" | "catalog" => "상품·카탈로그".into(),
        "booking" | "bookings" | "appointment" | "appointments" | "reservation" | "reservations" => "예약·일정".into(),
        "file" | "files" | "upload" | "uploads" | "media" => "파일·첨부".into(),
        "notification" | "notifications" | "mail" | "email" | "alert" | "alerts" => "알림·메시지".into(),
        "tag" | "tags" | "category" | "categories" | "search" => "분류·검색".into(),
        "setting" | "settings" | "config" => "환경·설정".into(),
        "core" => "핵심 업무".into(),
        other => to_pascal(other),
    }
}

/// 여러 AS-IS 분석 리포트를 하나로 병합한다(로컬 폴더 + Git 저장소 병합 분석용)
pub fn merge_as_is_reports(parts: Vec<AsIsReport>) -> AsIsReport {
    let mut merged = AsIsReport::default();
    let mut fw_set = BTreeSet::new();
    let mut env_set = BTreeSet::new();
    let mut auth_set = BTreeSet::new();
    let mut int_set = BTreeSet::new();
    let mut job_set = BTreeSet::new();
    let mut debt_set = BTreeSet::new();
    let mut seen_ent = BTreeSet::new();
    let mut seen_scr = BTreeSet::new();
    let mut seen_risk = BTreeSet::new();
    let mut all_eps = Vec::new();
    for part in parts {
        merged.files_scanned += part.files_scanned;
        for (k, v) in part.languages {
            *merged.languages.entry(k).or_insert(0) += v;
        }
        fw_set.extend(part.frameworks);
        env_set.extend(part.env_vars);
        auth_set.extend(part.auth_signals);
        int_set.extend(part.integrations);
        job_set.extend(part.background_jobs);
        all_eps.extend(part.endpoints);
        for e in part.entities {
            if seen_ent.insert(e.table.to_ascii_lowercase()) {
                merged.entities.push(e);
            }
        }
        for sc in part.screens {
            if seen_scr.insert((sc.file.clone(), sc.route.clone())) {
                merged.screens.push(sc);
            }
        }
        merged.test_files.extend(part.test_files);
        for d in part.debt_notes {
            if debt_set.insert(d.clone()) {
                merged.debt_notes.push(d);
            }
        }
        for r in part.rebuild_risks {
            if seen_risk.insert((r.severity.clone(), r.category.clone(), r.location.clone())) {
                merged.rebuild_risks.push(r);
            }
        }
    }
    merged.endpoints = dedup_endpoints(&all_eps);
    merged.frameworks = fw_set.into_iter().collect();
    merged.env_vars = env_set.into_iter().collect();
    merged.auth_signals = auth_set.into_iter().collect();
    merged.integrations = int_set.into_iter().collect();
    merged.background_jobs = job_set.into_iter().collect();
    merged.domains = compute_domains(&merged.endpoints, &merged.entities, &merged.screens);
    merged
}

fn canonical_domain_key(map: &BTreeMap<String, (usize, usize, usize)>, raw: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() || matches!(clean.as_str(), "home" | "index" | "root" | "app" | "main" | "default") {
        return "core".into();
    }
    let stem = clean.strip_suffix('s').filter(|s| s.len() >= 3).unwrap_or(&clean);
    if let Some(existing) = map.keys().find(|k| {
        let ks = k.strip_suffix('s').filter(|s| s.len() >= 3).unwrap_or(k.as_str());
        ks == stem
    }) {
        return existing.clone();
    }
    clean
}

fn compute_domains(endpoints: &[DiscoveredEndpoint], entities: &[DiscoveredEntity], screens: &[DiscoveredScreen]) -> Vec<DiscoveredDomain> {
    let mut map: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for ep in endpoints {
        let key = canonical_domain_key(&map, &domain_key_of_path(&ep.path));
        map.entry(key).or_default().0 += 1;
    }
    for ent in entities {
        let raw = ent.table.to_ascii_lowercase();
        let target = canonical_domain_key(&map, &raw);
        map.entry(target).or_default().1 += 1;
    }
    for sc in screens {
        let raw = if !sc.route.is_empty() && sc.route != "/" {
            domain_key_of_path(&sc.route)
        } else {
            let low = sc.name.to_ascii_lowercase().replace("page", "").replace("screen", "").replace("view", "");
            if low.is_empty() { "core".into() } else { low }
        };
        let key = canonical_domain_key(&map, &raw);
        map.entry(key).or_default().2 += 1;
    }
    let mut out: Vec<DiscoveredDomain> = map
        .into_iter()
        .map(|(name, (ep, ent, scr))| {
            let strategy = if name.contains("auth") || name.contains("admin") || ep >= 5 {
                "현대화 개선"
            } else if ep > 0 && ent > 0 {
                "현행 유지"
            } else {
                "재설계 필요"
            };
            DiscoveredDomain { name: name.clone(), label: domain_label_kr(&name), endpoints: ep, entities: ent, screens: scr, strategy: strategy.into() }
        })
        .collect();
    out.sort_by(|a, b| (b.endpoints + b.entities + b.screens).cmp(&(a.endpoints + a.entities + a.screens)).then_with(|| a.name.cmp(&b.name)));
    out
}

/// 폴더(AS-IS 또는 기존 코드 저장소)를 정적 역공학 분석해
/// 언어·프레임워크·도메인·API·엔티티·화면·외부 연계·환경변수·부채·리빌드 위험 리포트를 만든다
pub fn analyze_codebase(root: &Path) -> AsIsReport {
    let mut files = Vec::new();
    walk_code(root, "", 0, &mut files);
    let mut rep = AsIsReport { files_scanned: files.len(), ..Default::default() };
    let mut frameworks = BTreeSet::new();
    let mut env_vars = BTreeSet::new();
    let mut auth_signals = BTreeSet::new();
    let mut integrations = BTreeSet::new();
    let mut background_jobs = BTreeSet::new();
    let mut seen_ep = BTreeSet::new();
    let mut seen_ent = BTreeSet::new();
    let mut seen_scr = BTreeSet::new();
    let mut todo_total = 0usize;
    let mut large_files: Vec<(String, usize)> = Vec::new();

    for (rel, full) in &files {
        let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let fname = full.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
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
            "rb" => Some("Ruby"),
            "php" => Some("PHP"),
            "cs" => Some("C#"),
            _ => None,
        };
        if let Some(l) = lang {
            *rep.languages.entry(l.into()).or_insert(0) += 1;
        }
        let low = rel.to_ascii_lowercase();
        let is_test_file = low.contains("__tests__")
            || low.starts_with("tests/")
            || low.contains("/tests/")
            || low.starts_with("test/")
            || low.contains("/test/")
            || low.contains(".test.")
            || low.contains(".spec.")
            || low.contains("_test.")
            || low.ends_with("_tests.rs")
            || fname.starts_with("test_")
            || fname.ends_with("test.java")
            || fname.ends_with("tests.py");
        if is_test_file {
            rep.test_files.push(rel.clone());
        }

        // Next.js App Router / Pages Router 화면 탐지
        if matches!(fname.as_str(), "page.tsx" | "page.jsx" | "page.ts" | "page.js")
            && let Some(route) = next_app_route_from_path(rel, &format!("/{fname}"))
        {
            let name = if route == "/" { "HomePage".into() } else { to_pascal(route.trim_start_matches('/').replace('/', "_").as_str()) };
            if seen_scr.insert((rel.clone(), route.clone())) {
                rep.screens.push(DiscoveredScreen { name, file: rel.clone(), app_group: infer_app_group(&format!("{rel} {route}")).into(), route });
            }
        } else if matches!(ext.as_str(), "tsx" | "jsx" | "vue" | "svelte" | "html")
            && !is_test_file
            && !low.contains("/api/")
            && (low.contains("page") || low.contains("screen") || low.contains("view") || low.contains("route") || low.starts_with("pages/"))
            && !fname.starts_with('_')
        {
            let name = full.file_stem().and_then(|s| s.to_str()).unwrap_or(rel).to_string();
            let route = format!("/{}", name.to_ascii_lowercase().replace("page", "").replace("screen", "").replace("view", ""));
            if seen_scr.insert((rel.clone(), route.clone())) {
                rep.screens.push(DiscoveredScreen { name, file: rel.clone(), app_group: infer_app_group(rel).into(), route });
            }
        }

        let Ok(text) = fs::read_to_string(full) else { continue };
        let line_count = text.lines().count();
        if line_count > 600 && lang.is_some() && !is_test_file {
            large_files.push((rel.clone(), line_count));
        }
        todo_total += RE_TODO.find_iter(&text).count();

        // 내장 OpenAPI / Swagger 스펙 파일 자동 추출
        if matches!(fname.as_str(), "openapi.yaml" | "openapi.yml" | "openapi.json" | "swagger.yaml" | "swagger.yml" | "swagger.json") {
            let doc_res = extract_from_document(rel, &text, 1);
            for ep in doc_res.endpoints {
                if seen_ep.insert((ep.method.clone(), ep.path.clone())) {
                    rep.endpoints.push(ep);
                }
            }
            continue;
        }

        // 하드코딩된 시크릿 위험 점검 (테스트·예시 파일 제외)
        if !is_test_file && !low.contains("example") && !low.contains("mock") && RE_HARDCODED_SECRET.is_match(&text) {
            rep.rebuild_risks.push(RebuildRisk {
                severity: "P0".into(),
                category: "인증/보안".into(),
                location: rel.clone(),
                detail: "소스 코드 안에 비밀키 또는 하드코딩 자격 증명 패턴이 감지되었습니다".into(),
                recommendation: "리빌드 시 환경 변수 및 시크릿 매니저(Vault/AWS Secrets Manager)로 분리하십시오".into(),
            });
        }

        // 프레임워크 및 외부 연계 탐지
        let low_text = text.to_ascii_lowercase();
        if rel.ends_with("package.json") {
            for (needle, fw) in [
                ("express", "Express"),
                ("fastify", "Fastify"),
                ("hono", "Hono"),
                ("koa", "Koa"),
                ("next", "Next.js"),
                ("react", "React"),
                ("vue", "Vue"),
                ("nuxt", "Nuxt"),
                ("svelte", "Svelte"),
                ("@nestjs/core", "NestJS"),
                ("prisma", "Prisma"),
                ("typeorm", "TypeORM"),
                ("drizzle-orm", "Drizzle"),
                ("mongoose", "Mongoose"),
            ] {
                if low_text.contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        } else if rel.ends_with("Cargo.toml") {
            for (needle, fw) in [("axum", "Axum"), ("actix-web", "Actix"), ("sqlx", "SQLx"), ("diesel", "Diesel"), ("gpui", "GPUI")] {
                if low_text.contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        } else if rel.ends_with("requirements.txt") || rel.ends_with("pyproject.toml") {
            for (needle, fw) in [
                ("fastapi", "FastAPI"),
                ("sqlmodel", "SQLModel"),
                ("pydantic", "Pydantic"),
                ("django", "Django"),
                ("djangorestframework", "DRF"),
                ("flask", "Flask"),
                ("sqlalchemy", "SQLAlchemy"),
                ("celery", "Celery"),
            ] {
                if low_text.contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        } else if rel.ends_with("go.mod") {
            for (needle, fw) in [("gin-gonic", "Gin"), ("labstack/echo", "Echo"), ("gofiber/fiber", "Fiber"), ("gorm.io", "GORM")] {
                if low_text.contains(needle) {
                    frameworks.insert(fw.to_string());
                }
            }
        } else if rel.ends_with("pom.xml") || rel.ends_with("build.gradle") || rel.ends_with("build.gradle.kts") {
            if low_text.contains("spring-boot") || low_text.contains("springframework") {
                frameworks.insert("Spring Boot".into());
            }
            if low_text.contains("mybatis") {
                frameworks.insert("MyBatis".into());
            }
            if low_text.contains("spring-boot-starter-data-jpa") || low_text.contains("hibernate") {
                frameworks.insert("JPA/Hibernate".into());
            }
        }

        // 외부 연계·데이터저장소 신호
        for (needle, label) in [
            ("postgres", "PostgreSQL"),
            ("pgpool", "PostgreSQL"),
            ("mysql", "MySQL"),
            ("mongodb", "MongoDB"),
            ("mongoose", "MongoDB"),
            ("redis", "Redis"),
            ("ioredis", "Redis"),
            ("aws-sdk/client-s3", "S3/파일 저장소"),
            ("@aws-sdk/client-s3", "S3/파일 저장소"),
            ("aws_sdk_s3", "S3/파일 저장소"),
            ("s3_bucket", "S3/파일 저장소"),
            ("nodemailer", "이메일/SMTP/SES"),
            ("sendgrid", "이메일/SMTP/SES"),
            ("ses", "이메일/SMTP/SES"),
            ("stripe", "결제/PG"),
            ("toss", "결제/PG"),
            ("iamport", "결제/PG"),
            ("bullmq", "메시지 큐/SQS/Kafka"),
            ("kafka", "메시지 큐/SQS/Kafka"),
            ("sqs", "메시지 큐/SQS/Kafka"),
            ("rabbitmq", "메시지 큐/SQS/Kafka"),
            ("socket.io", "실시간/WebSocket"),
            ("websocket", "실시간/WebSocket"),
        ] {
            if low_text.contains(needle) {
                integrations.insert(label.to_string());
            }
        }

        // 백그라운드 작업·스케줄러·웹훅 신호
        for (needle, job) in [
            ("node-cron", "주기 작업/Cron"),
            ("@scheduled", "주기 작업/Cron"),
            ("cron.schedule", "주기 작업/Cron"),
            ("celery", "비동기 큐 워커"),
            ("bullmq", "비동기 큐 워커"),
            ("webhook", "웹훅 수신"),
        ] {
            if low_text.contains(needle) {
                background_jobs.insert(job.to_string());
            }
        }

        // 인증 신호
        for (needle, sig) in [
            ("jsonwebtoken", "JWT"),
            ("jwt", "JWT"),
            ("passport", "Passport"),
            ("oauth", "OAuth2"),
            ("cognito", "Cognito"),
            ("next-auth", "NextAuth"),
            ("argon2", "Argon2"),
            ("bcrypt", "bcrypt"),
            ("bearer", "Bearer Token"),
            ("totp", "2FA/MFA"),
        ] {
            if low_text.contains(needle) {
                auth_signals.insert(sig.to_string());
            }
        }
        for cap in RE_ENV_VAR.captures_iter(&text) {
            if let Some(m) = cap.get(1) {
                env_vars.insert(m.as_str().to_string());
            }
        }

        // React Router <Route path="..."> 화면 탐지
        if matches!(ext.as_str(), "tsx" | "jsx" | "ts" | "js") && !is_test_file {
            for cap in RE_REACT_ROUTE.captures_iter(&text) {
                let route = cap[1].trim().to_string();
                if route.starts_with('/') && route != "*" && seen_scr.insert((rel.clone(), route.clone())) {
                    let name = if route == "/" { "Home".into() } else { to_pascal(route.trim_start_matches('/').replace(['/', ':'], "_").as_str()) };
                    rep.screens.push(DiscoveredScreen { name, file: rel.clone(), app_group: infer_app_group(&route).into(), route });
                }
            }
        }

        if is_test_file {
            continue;
        }
        let scan_text = if ext == "rs" { strip_rust_test_module(&text) } else { text.as_str() };

        // Next.js App Router API (app/api/.../route.ts) — 함수·상수·재수출(export { GET, POST }) 모두 지원
        if matches!(fname.as_str(), "route.ts" | "route.js")
            && let Some(route_path) = next_app_route_from_path(rel, &format!("/{fname}"))
        {
            for (idx, line) in scan_text.lines().enumerate() {
                for cap in RE_NEXT_METHOD.captures_iter(line) {
                    let m = cap[1].to_ascii_uppercase();
                    if seen_ep.insert((m.clone(), route_path.clone())) {
                        rep.endpoints.push(DiscoveredEndpoint { method: m, path: route_path.clone(), file: rel.clone(), line: idx + 1, summary: String::new() });
                    }
                }
                for cap in RE_NEXT_REEXPORT.captures_iter(line) {
                    for part in cap[1].split(',') {
                        let exported = part.split(" as ").last().unwrap_or(part).trim();
                        if matches!(exported, "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
                            let m = exported.to_string();
                            if seen_ep.insert((m.clone(), route_path.clone())) {
                                rep.endpoints.push(DiscoveredEndpoint { method: m, path: route_path.clone(), file: rel.clone(), line: idx + 1, summary: String::new() });
                            }
                        }
                    }
                }
            }
        }

        // 프레임워크별 파일 컨텍스트 (NestJS @Controller, FastAPI APIRouter prefix, Spring 클래스 @RequestMapping, Go package)
        let nest_prefix = RE_NEST_CTRL
            .captures(scan_text)
            .map(|c| {
                let p = c[1].trim().trim_matches('/');
                if p.is_empty() { String::new() } else { format!("/{p}") }
            })
            .unwrap_or_default();
        let py_router_prefix = if ext == "py" {
            RE_PY_ROUTER_PREFIX.captures(scan_text).map(|c| c[1].trim().to_string()).unwrap_or_default()
        } else {
            String::new()
        };
        let go_pkg = if ext == "go" {
            RE_GO_PKG.captures(scan_text).map(|c| c[1].to_string()).unwrap_or_default()
        } else {
            String::new()
        };
        let mut spring_class_prefix = String::new();
        let mut in_spring_class = false;
        let mut current_go_func = String::new();
        let mut in_py_docstring = false;

        // 엔드포인트 추출
        for (idx, line) in scan_text.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = line.trim();
            if ext == "py" {
                let triple_dbl = trimmed.matches("\"\"\"").count();
                let triple_sgl = trimmed.matches("'''").count();
                if triple_dbl % 2 == 1 || triple_sgl % 2 == 1 {
                    in_py_docstring = !in_py_docstring;
                    continue;
                }
                if in_py_docstring || trimmed.starts_with('#') {
                    continue;
                }
            }
            let mut push_ep = |method: &str, path: &str| {
                let m = method.to_ascii_uppercase();
                let p = normalize_route_path("", path);
                if p.starts_with('/') && seen_ep.insert((m.clone(), p.clone())) {
                    rep.endpoints.push(DiscoveredEndpoint { method: m, path: p, file: rel.clone(), line: line_no, summary: String::new() });
                }
            };
            if matches!(ext.as_str(), "js" | "ts" | "jsx" | "tsx" | "mjs" | "cjs") {
                for cap in RE_JS_ROUTE.captures_iter(line) {
                    push_ep(&cap[1], &cap[2]);
                }
                if !nest_prefix.is_empty() {
                    for cap in RE_NEST_METHOD.captures_iter(line) {
                        let sub = cap.get(2).map(|m| m.as_str()).unwrap_or("");
                        let full_p = normalize_route_path(&nest_prefix, sub);
                        push_ep(&cap[1], &full_p);
                    }
                }
            }
            if ext == "rs" {
                for cap in RE_AXUM_ROUTE.captures_iter(line) {
                    push_ep(&cap[2], &cap[1]);
                }
            }
            if ext == "py" {
                for cap in RE_PY_ROUTE.captures_iter(line) {
                    let full_p = normalize_route_path(&py_router_prefix, &cap[2]);
                    push_ep(&cap[1], &full_p);
                }
                if low.contains("url") {
                    for cap in RE_DJANGO_ROUTER_REG.captures_iter(line) {
                        let base = normalize_route_path("", &cap[1]);
                        for (m, suffix) in [("GET", ""), ("POST", ""), ("GET", "/{id}"), ("PUT", "/{id}"), ("DELETE", "/{id}")] {
                            push_ep(m, &format!("{base}{suffix}"));
                        }
                    }
                    if !trimmed.contains("include(") && !trimmed.contains("admin.site.urls") {
                        for cap in RE_DJANGO_ROUTE.captures_iter(line) {
                            if let Some(clean_p) = clean_django_url_pattern(&cap[1]) {
                                let low_line = trimmed.to_ascii_lowercase();
                                let m = if low_line.contains("login") || low_line.contains("register") || low_line.contains("registration") || low_line.contains("create") || clean_p.ends_with("/favorite") || clean_p.ends_with("/follow") {
                                    "POST"
                                } else if low_line.contains("delete") || low_line.contains("destroy") {
                                    "DELETE"
                                } else if low_line.contains("update") {
                                    "PUT"
                                } else {
                                    "GET"
                                };
                                push_ep(m, &clean_p);
                            }
                        }
                    }
                }
            }
            if matches!(ext.as_str(), "java" | "kt") {
                if !in_spring_class {
                    if let Some(cap) = RE_SPRING_REQ_MAP.captures(line)
                        && !RE_SPRING_METHOD_ATTR.is_match(&cap[1])
                        && let Some(pc) = RE_SPRING_PATH_ATTR.captures(&cap[1])
                    {
                        spring_class_prefix = normalize_route_path("", &pc[1]);
                    }
                    if trimmed.contains("class ") || trimmed.contains("interface ") {
                        in_spring_class = true;
                    }
                } else {
                    for cap in RE_SPRING_METHOD_MAP.captures_iter(line) {
                        let sub = cap.get(2).map(|m| m.as_str()).unwrap_or("");
                        let full_p = normalize_route_path(&spring_class_prefix, sub);
                        if !spring_class_prefix.is_empty() || !sub.is_empty() {
                            push_ep(&cap[1], &full_p);
                        }
                    }
                    if let Some(cap) = RE_SPRING_REQ_MAP.captures(line) {
                        let args = &cap[1];
                        let method = RE_SPRING_METHOD_ATTR.captures(args).map(|m| m[1].to_string()).unwrap_or_else(|| "GET".into());
                        let sub = RE_SPRING_PATH_ATTR.captures(args).map(|p| p[1].to_string()).unwrap_or_default();
                        if !spring_class_prefix.is_empty() || !sub.is_empty() {
                            let full_p = normalize_route_path(&spring_class_prefix, &sub);
                            push_ep(&method, &full_p);
                        }
                    }
                }
            }
            if ext == "go" {
                if let Some(cap) = RE_GO_FUNC.captures(line) {
                    current_go_func = cap[1].to_string();
                }
                let go_prefix = infer_go_func_prefix(&current_go_func, &go_pkg);
                for cap in RE_GO_ROUTE.captures_iter(line) {
                    let full_p = normalize_route_path(&go_prefix, &cap[2]);
                    push_ep(&cap[1], &full_p);
                }
                for cap in RE_GO_HTTP.captures_iter(line) {
                    push_ep("GET", &cap[1]);
                }
            }
        }

        // SQL 테이블 추출 (.sql 파일 우선; Rust 코드 생성 템플릿 오탐 방지를 위해 .rs 제외 + 키워드 검증)
        if ext == "sql" || matches!(ext.as_str(), "ts" | "js" | "py" | "go" | "java" | "kt") {
            for cap in RE_SQL_TABLE.captures_iter(scan_text) {
                let table = cap[1].to_ascii_lowercase();
                if !is_valid_sql_table_ident(&table) {
                    continue;
                }
                if seen_ent.insert(table.clone()) {
                    let cols: Vec<String> = cap[2]
                        .lines()
                        .filter_map(|l| {
                            let t = l.trim().trim_end_matches(',');
                            let up = t.to_ascii_uppercase();
                            if t.is_empty()
                                || t.starts_with("--")
                                || up.starts_with("PRIMARY ")
                                || up.starts_with("FOREIGN ")
                                || up.starts_with("UNIQUE ")
                                || up.starts_with("CONSTRAINT ")
                                || up.starts_with("CHECK ")
                            {
                                return None;
                            }
                            let col = t.split_whitespace().next()?.trim_matches(['"', '`', '[', ']']);
                            if col.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !col.is_empty() {
                                Some(col.to_ascii_lowercase())
                            } else {
                                None
                            }
                        })
                        .collect();
                    rep.entities.push(DiscoveredEntity { name: to_pascal(&table), table, file: rel.clone(), columns: cols });
                }
            }
        }
        // Prisma 모델 추출
        if ext == "prisma" {
            for cap in RE_PRISMA_MODEL.captures_iter(scan_text) {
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
        // Drizzle 테이블 추출
        if matches!(ext.as_str(), "ts" | "js" | "mts" | "mjs") {
            for cap in RE_DRIZZLE_TABLE.captures_iter(scan_text) {
                let table = cap[1].to_ascii_lowercase();
                if seen_ent.insert(table.clone()) {
                    let cols: Vec<String> = cap[2]
                        .lines()
                        .filter_map(|l| l.trim().split(':').next().map(str::trim).filter(|c| !c.is_empty() && !c.starts_with("//") && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')).map(str::to_string))
                        .collect();
                    rep.entities.push(DiscoveredEntity { name: to_pascal(&table), table, file: rel.clone(), columns: cols });
                }
            }
            for cap in RE_TYPEORM_ENTITY.captures_iter(scan_text) {
                let name = cap[2].to_string();
                let table = cap.get(1).map(|m| m.as_str().to_ascii_lowercase()).unwrap_or_else(|| name.to_ascii_lowercase());
                if seen_ent.insert(table.clone()) {
                    rep.entities.push(DiscoveredEntity { name, table, file: rel.clone(), columns: vec!["id".into(), "created_at".into()] });
                }
            }
            for cap in RE_MONGOOSE_MODEL.captures_iter(scan_text) {
                let name = cap[1].to_string();
                let table = name.to_ascii_lowercase();
                if seen_ent.insert(table.clone()) {
                    rep.entities.push(DiscoveredEntity { name, table, file: rel.clone(), columns: vec!["id".into(), "created_at".into()] });
                }
            }
        }
        // Python 모델 추출: SQLAlchemy (__tablename__), SQLModel (table=True), Django (models.py)
        if ext == "py" && !low.contains("migrations/") {
            for cap in RE_SQLALCHEMY_TABLE.captures_iter(scan_text) {
                let table = cap[1].to_ascii_lowercase();
                if seen_ent.insert(table.clone()) {
                    rep.entities.push(DiscoveredEntity { name: to_pascal(&table), table, file: rel.clone(), columns: vec!["id".into(), "created_at".into()] });
                }
            }
            // 클래스 블록 파싱 (SQLModel + Django Model)
            let lines: Vec<&str> = scan_text.lines().collect();
            let mut py_classes: Vec<(String, String, Vec<&str>)> = Vec::new();
            let mut cur_class: Option<(String, String, Vec<&str>)> = None;
            for line in &lines {
                if let Some(cap) = RE_PY_CLASS.captures(line) {
                    if let Some(prev) = cur_class.take() {
                        py_classes.push(prev);
                    }
                    cur_class = Some((cap[1].to_string(), cap[2].to_string(), Vec::new()));
                } else if let Some((_, _, body)) = cur_class.as_mut() {
                    if !line.trim().is_empty() && !line.starts_with(' ') && !line.starts_with('\t') {
                        let finished = cur_class.take().unwrap();
                        py_classes.push(finished);
                    } else {
                        body.push(line);
                    }
                }
            }
            if let Some(prev) = cur_class {
                py_classes.push(prev);
            }
            // SQLModel Base 클래스 필드 인덱스 (예: UserBase -> [email, is_active, ...])
            let mut base_fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (cname, _, body) in &py_classes {
                let mut fields = Vec::new();
                for bl in body {
                    if bl.contains("Relationship(") {
                        continue;
                    }
                    if let Some(fc) = RE_PY_TYPED_FIELD.captures(bl) {
                        let f = fc[1].to_string();
                        if !fields.contains(&f) {
                            fields.push(f);
                        }
                    }
                }
                base_fields.insert(cname.clone(), fields);
            }
            let is_django_model_file = fname == "models.py" || low.contains("/models/") || scan_text.contains("from django.db import models");
            for (cname, bases, body) in &py_classes {
                let body_joined = body.join("\n");
                if bases.contains("table=True") || bases.contains("table = True") {
                    let table = camel_to_snake(cname);
                    if is_valid_sql_table_ident(&table) && seen_ent.insert(table.clone()) {
                        let mut cols = Vec::new();
                        for b in bases.split(',').map(|s| s.trim()) {
                            if let Some(bf) = base_fields.get(b) {
                                for f in bf {
                                    if !cols.contains(f) {
                                        cols.push(f.clone());
                                    }
                                }
                            }
                        }
                        if let Some(own) = base_fields.get(cname) {
                            for f in own {
                                if !cols.contains(f) {
                                    cols.push(f.clone());
                                }
                            }
                        }
                        if cols.is_empty() {
                            cols = vec!["id".into(), "created_at".into()];
                        }
                        rep.entities.push(DiscoveredEntity { name: cname.clone(), table, file: rel.clone(), columns: cols });
                    }
                } else if is_django_model_file
                    && !body_joined.contains("abstract = True")
                    && !body_joined.contains("abstract=True")
                    && body_joined.contains("models.")
                {
                    let mut cols: Vec<String> = Vec::new();
                    for bl in body {
                        if let Some(fc) = RE_DJANGO_FIELD.captures(bl) {
                            let f = fc[1].to_string();
                            if !cols.contains(&f) {
                                cols.push(f);
                            }
                        }
                    }
                    if !cols.is_empty() {
                        if !cols.iter().any(|c| c == "id") {
                            cols.insert(0, "id".into());
                        }
                        let table = camel_to_snake(cname);
                        if is_valid_sql_table_ident(&table) && seen_ent.insert(table.clone()) {
                            rep.entities.push(DiscoveredEntity { name: cname.clone(), table, file: rel.clone(), columns: cols });
                        }
                    }
                }
            }
        }
        // Go GORM struct 모델 추출
        if ext == "go" && (scan_text.contains("gorm.Model") || scan_text.contains("`gorm:")) {
            for cap in RE_GO_STRUCT.captures_iter(scan_text) {
                let raw_name = &cap[1];
                let body = &cap[2];
                if !body.contains("gorm.Model") && !body.contains("`gorm:") {
                    continue;
                }
                let clean_name = raw_name.strip_suffix("Model").filter(|s| !s.is_empty()).unwrap_or(raw_name);
                let table = camel_to_snake(clean_name);
                if !is_valid_sql_table_ident(&table) || !seen_ent.insert(table.clone()) {
                    continue;
                }
                let mut cols: Vec<String> = Vec::new();
                if body.contains("gorm.Model") {
                    cols.extend(["id".into(), "created_at".into(), "updated_at".into()]);
                }
                for fline in body.lines() {
                    let ft = fline.trim();
                    if ft.is_empty() || ft.starts_with("//") || ft == "gorm.Model" {
                        continue;
                    }
                    let mut parts = ft.split_whitespace();
                    let Some(fname_go) = parts.next() else { continue };
                    let Some(ftype_go) = parts.next() else { continue };
                    if !fname_go.chars().next().is_some_and(|c| c.is_ascii_uppercase()) || ftype_go.starts_with("[]") {
                        continue;
                    }
                    let col = camel_to_snake(fname_go);
                    if !col.is_empty() && !cols.contains(&col) {
                        cols.push(col);
                    }
                }
                if cols.is_empty() {
                    cols = vec!["id".into(), "created_at".into()];
                }
                rep.entities.push(DiscoveredEntity { name: clean_name.to_string(), table, file: rel.clone(), columns: cols });
            }
        }
    }

    rep.frameworks = frameworks.into_iter().collect();
    rep.env_vars = env_vars.into_iter().collect();
    rep.auth_signals = auth_signals.into_iter().collect();
    rep.integrations = integrations.into_iter().collect();
    rep.background_jobs = background_jobs.into_iter().collect();
    rep.domains = compute_domains(&rep.endpoints, &rep.entities, &rep.screens);

    if todo_total > 0 {
        rep.debt_notes.push(format!("TODO/FIXME 주석 {todo_total}건 발견"));
        if todo_total >= 5 {
            rep.rebuild_risks.push(RebuildRisk {
                severity: "P2".into(),
                category: "기술 부채".into(),
                location: "전체 소스".into(),
                detail: format!("미해결 TODO/FIXME/HACK 주석이 {todo_total}건 누적되어 있습니다"),
                recommendation: "리빌드 설계 시 해당 주석의 예외 정책을 동작 조건(RL)으로 명문화하십시오".into(),
            });
        }
    }
    if !large_files.is_empty() {
        rep.debt_notes.push(format!("600줄 초과 대형 소스 파일 {}개", large_files.len()));
        for (path, lines) in large_files.iter().take(5) {
            rep.rebuild_risks.push(RebuildRisk {
                severity: "P1".into(),
                category: "코드 복잡도".into(),
                location: path.clone(),
                detail: format!("{lines}줄 규모의 대형 파일로 책임 분리가 미흡합니다"),
                recommendation: "도메인 서비스·컨트롤러·저장소 계층으로 분리 설계하십시오".into(),
            });
        }
    }
    if rep.test_files.is_empty() && rep.files_scanned > 0 {
        rep.debt_notes.push("자동화 테스트 파일이 감지되지 않음".into());
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P1".into(),
            category: "테스트 부재".into(),
            location: "저장소 전체".into(),
            detail: "기존 코드에 자동화 회귀 테스트가 없어 리빌드 동등성 검증 위험이 높습니다".into(),
            recommendation: "설계 시나리오(TS) 기반 API 계약 테스트와 AS-IS 동등성 회귀 스위트를 먼저 구축하십시오".into(),
        });
    }
    let has_write_ep = rep.endpoints.iter().any(|e| matches!(e.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"));
    if has_write_ep && rep.auth_signals.is_empty() {
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P1".into(),
            category: "인증/보안".into(),
            location: "API 라우트".into(),
            detail: "데이터 변경 API가 존재하나 표준 인증 토큰/세션 신호가 감지되지 않았습니다".into(),
            recommendation: "보안·권한 설계서(09)에 역할별 인가 기준과 토큰 검증 절차를 명시하십시오".into(),
        });
    }
    if rep.env_vars.len() >= 4 {
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P2".into(),
            category: "설정/환경 이관".into(),
            location: "환경 변수".into(),
            detail: format!("환경 변수 {}종이 코드에 흩어져 있습니다", rep.env_vars.len()),
            recommendation: "데이터 설계서 설정값 목록과 .env.example 로 표준화하십시오".into(),
        });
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

fn is_utility_endpoint(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    let last = low.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    matches!(last, "health" | "healthz" | "ready" | "readyz" | "livez" | "ping" | "metrics" | "status")
}

fn describe_endpoint_kr(method: &str, path: &str) -> String {
    let segs: Vec<&str> = path
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !matches!(*s, "api" | "v1" | "v2" | "v3" | "internal") && !s.starts_with(':') && !s.starts_with('{'))
        .collect();
    let domain_key = segs.first().copied().unwrap_or("core").to_ascii_lowercase();
    let domain = if domain_key == "health" || domain_key == "healthz" || domain_key == "ping" {
        "서비스 상태".to_string()
    } else if domain_key == "admin" && segs.len() > 1 {
        format!("관리자 {}", domain_label_kr(&segs[1].to_ascii_lowercase()))
    } else {
        domain_label_kr(&domain_key)
    };
    let tail_action = segs.last().copied().unwrap_or("").to_ascii_lowercase();
    let has_param = path.contains(':') || path.contains('{');
    let verb = match (method.to_ascii_uppercase().as_str(), tail_action.as_str(), has_param) {
        (_, "cancel", _) => "취소 처리",
        (_, "approve", _) => "승인 처리",
        (_, "reject", _) => "반려 처리",
        (_, "login", _) => "로그인 처리",
        (_, "logout", _) => "로그아웃 처리",
        (_, "export", _) => "내보내기",
        ("GET", "health" | "healthz" | "ping" | "status", _) => "점검 조회",
        ("GET", _, true) => "상세 조회",
        ("GET", _, false) => "목록 조회",
        ("POST", _, _) => "신규 등록",
        ("PUT" | "PATCH", _, _) => "정보 수정",
        ("DELETE", _, _) => "삭제 처리",
        _ => "업무 처리",
    };
    format!("{domain} {verb}")
}

/// OpenAPI 문서와 AS-IS 코드에서 중복 감지된 엔드포인트(`:slug` vs `{slug}`)를 정규화 기준으로 합친다(설명이 있는 항목과 핵심 업무 경로 우선)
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
    // 상태 점검(/health, /ping 등) 경로는 핵심 업무 API 뒤로 정렬한다
    out.sort_by_key(|ep| is_utility_endpoint(&ep.path));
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

// ---- 검사 통과 리빌드 설계 SSOT 초안 합성기 ------------------------------------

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

struct BuiltItem {
    rq_id: String,
    fn_id: String,
    rl_id: String,
    if_id: String,
    act_id: String,
    ts_id: String,
    clean_text: String,
    short_name: String,
    actor: String,
    method: String,
    path: String,
    source_file: String,
    service_id: String,
    is_admin: bool,
    is_write: bool,
    is_public: bool,
}

struct ScreenPlan {
    id: String,
    file: String,
    app: String,
    title: String,
    desc: String,
    as_is_source: String,
    items: Vec<usize>, // indices into BuiltItem
}

/// 기존 시그니처 호환 래퍼 (`synthesize_rebuild_design` 으로 위임)
pub fn synthesize_draft_design(project_name: &str, reqs: &[ExtractedReq], endpoints: &[DiscoveredEndpoint], entities: &[DiscoveredEntity], open_questions: &[String]) -> SynthesizedDraft {
    let as_is = AsIsReport {
        endpoints: endpoints.to_vec(),
        entities: entities.to_vec(),
        ..Default::default()
    };
    let extracted = DocExtractResult {
        requirements: reqs.to_vec(),
        endpoints: Vec::new(),
        open_questions: open_questions.to_vec(),
        out_of_scope: Vec::new(),
    };
    synthesize_rebuild_design(project_name, &as_is, &extracted)
}

/// AS-IS 역공학 리포트와 자료실 추출 결과로 다중 화면 · 시스템 단계 · 다계층 호출 흐름 ·
/// SVG 4종 · 설계 문서 11종(01~10 + 11 자동 추적표)을 갖춘 검사 100% 통과 리빌드 설계 SSOT 를 합성한다.
pub fn synthesize_rebuild_design(project_name: &str, as_is: &AsIsReport, extracted: &DocExtractResult) -> SynthesizedDraft {
    let clean_project = sanitize_public(if project_name.trim().is_empty() { "리빌드 프로젝트" } else { project_name.trim() });
    let doc_project = sanitize_prose_cell(&clean_project);

    // 1. 엔드포인트 병합(중복 제거) 및 요구사항 목록 정리
    let mut combined_eps = extracted.endpoints.clone();
    combined_eps.extend(as_is.endpoints.clone());
    let endpoints = dedup_endpoints(&combined_eps);

    let is_nfr_or_intro = |r: &ExtractedReq| {
        let src = r.source.to_ascii_lowercase();
        src.contains("개요") || src.contains("비기능") || src.contains("보안") || src.contains("인프라") || src.contains("성능") || src.contains("non-functional")
    };
    let func_reqs: Vec<ExtractedReq> = extracted.requirements.iter().filter(|r| !is_nfr_or_intro(r)).cloned().collect();
    let mut use_reqs: Vec<ExtractedReq> = if !func_reqs.is_empty() {
        func_reqs.into_iter().take(12).collect()
    } else {
        extracted.requirements.iter().take(12).cloned().collect()
    };
    if use_reqs.is_empty() {
        if !endpoints.is_empty() {
            for (i, ep) in endpoints.iter().take(10).enumerate() {
                let desc = if ep.summary.is_empty() {
                    describe_endpoint_kr(&ep.method, &ep.path)
                } else {
                    sanitize_public(&ep.summary)
                };
                let actor = if infer_app_group(&ep.path) == "admin" { "관리자" } else { "사용자" };
                let src = if ep.file.is_empty() { "AS-IS 코드 분석".into() } else { format!("AS-IS {}", ep.file) };
                use_reqs.push(ExtractedReq { id: format!("RQ-AN-{:02}", i + 1), text: desc, source: src, actor: actor.into() });
            }
        } else {
            use_reqs.push(ExtractedReq { id: "RQ-AN-01".into(), text: "핵심 목록 조회 및 기존 기능 동등성 확인".into(), source: "리빌드 초기 요구사항".into(), actor: "사용자".into() });
        }
    }

    // 2. 핵심 항목 빌드 (관리자 여부, 쓰기 여부, AS-IS 출처 매핑)
    let mut items = Vec::new();
    let mut has_admin = as_is.screens.iter().any(|s| s.app_group == "admin");
    for (idx, r) in use_reqs.iter().enumerate() {
        let n = idx + 1;
        let clean_text = sanitize_public(&r.text);
        let short_name = trim_label(&clean_text, 28);
        let actor = if r.actor.is_empty() { "사용자".to_string() } else { r.actor.clone() };
        let ep = endpoints.get(idx);
        let method = ep.map(|e| e.method.clone()).unwrap_or_else(|| if idx == 0 { "GET".into() } else { "POST".into() });
        let path = ep.map(|e| e.path.clone()).unwrap_or_else(|| format!("/api/items/{n}"));
        let source_file = ep.map(|e| e.file.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| r.source.clone());
        let is_admin = actor == "관리자" || infer_app_group(&path) == "admin";
        if is_admin {
            has_admin = true;
        }
        let is_write = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
        let is_public = (method == "GET" && idx == 0) || path.ends_with("/login") || path.ends_with("/register") || (method == "POST" && path == "/api/users");
        let service_id = if is_admin { "admin-api" } else { "core-api" }.to_string();
        items.push(BuiltItem {
            rq_id: format!("RQ-AN-{n:02}"),
            fn_id: format!("FN-AN-{n:02}"),
            rl_id: format!("RL-AN-{n:02}"),
            if_id: format!("IF-AN-{n:02}"),
            act_id: format!("ACT-AN-{n:02}"),
            ts_id: format!("TS-AN-{n:02}"),
            clean_text,
            short_name,
            actor,
            method,
            path,
            source_file,
            service_id,
            is_admin,
            is_write,
            is_public,
        });
    }

    // 3. 다중 화면 분할 계획 (목록·현황 / 등록·상세 / 관리자 화면)
    let mut screen_plans: Vec<ScreenPlan> = Vec::new();
    let admin_indices: Vec<usize> = items.iter().enumerate().filter(|(_, it)| it.is_admin).map(|(i, _)| i).collect();
    let user_indices: Vec<usize> = items.iter().enumerate().filter(|(_, it)| !it.is_admin).map(|(i, _)| i).collect();

    let user_asis_file = as_is.screens.iter().find(|s| s.app_group != "admin").map(|s| s.file.clone()).unwrap_or_default();
    let admin_asis_file = as_is.screens.iter().find(|s| s.app_group == "admin").map(|s| s.file.clone()).unwrap_or_default();

    if user_indices.len() >= 2 {
        let mut read_idx: Vec<usize> = user_indices.iter().copied().filter(|&i| !items[i].is_write).collect();
        let mut write_idx: Vec<usize> = user_indices.iter().copied().filter(|&i| items[i].is_write).collect();
        if read_idx.is_empty() {
            read_idx.push(write_idx.remove(0));
        }
        if write_idx.is_empty() {
            let split = read_idx.len().div_ceil(2);
            write_idx = read_idx.split_off(split);
        }
        screen_plans.push(ScreenPlan {
            id: "UI-AN-010".into(),
            file: "screens/an-010.html".into(),
            app: "web".into(),
            title: format!("{clean_project} 현황 목록"),
            desc: "기존 시스템의 핵심 데이터를 조회하고 검색·필터링하며 다음 작업 화면으로 이동하는 주 화면".into(),
            as_is_source: user_asis_file.clone(),
            items: read_idx,
        });
        screen_plans.push(ScreenPlan {
            id: "UI-AN-020".into(),
            file: "screens/an-020.html".into(),
            app: "web".into(),
            title: format!("{clean_project} 상세 및 처리"),
            desc: "선택한 항목의 상세 내용을 확인하고 신규 등록·수정·상태 변경을 수행하는 업무 처리 화면".into(),
            as_is_source: as_is.screens.iter().filter(|s| s.app_group != "admin").nth(1).map(|s| s.file.clone()).unwrap_or(user_asis_file),
            items: write_idx,
        });
    } else if !user_indices.is_empty() {
        screen_plans.push(ScreenPlan {
            id: "UI-AN-010".into(),
            file: "screens/an-010.html".into(),
            app: "web".into(),
            title: format!("{clean_project} 기본 화면"),
            desc: "기존 시스템의 핵심 기능을 리빌드 기준으로 점검하고 동작을 시연하는 주 화면".into(),
            as_is_source: user_asis_file,
            items: user_indices,
        });
    }

    if !admin_indices.is_empty() {
        screen_plans.push(ScreenPlan {
            id: "UI-AD-010".into(),
            file: "screens/ad-010.html".into(),
            app: "admin".into(),
            title: "관리자 운영 화면".into(),
            desc: "관리자가 운영 데이터·권한·정책을 점검하고 기존 운영 기능을 처리하는 관리 화면".into(),
            as_is_source: admin_asis_file,
            items: admin_indices,
        });
    } else if screen_plans.is_empty() {
        // 모든 항목이 비어있을 수는 없지만 안전 장치
        screen_plans.push(ScreenPlan {
            id: "UI-AN-010".into(),
            file: "screens/an-010.html".into(),
            app: "web".into(),
            title: format!("{clean_project} 기본 화면"),
            desc: "핵심 요구사항을 점검하고 동작을 시연하는 초기 화면".into(),
            as_is_source: String::new(),
            items: (0..items.len()).collect(),
        });
    }

    // 4. 다계층 아키텍처 구성 요소 (apps, services, resources)
    let mut apps_json = vec![json!({ "id": "web", "label": "사용자", "widths": ["phone", "pc"] })];
    let has_admin_screen = screen_plans.iter().any(|sp| sp.app == "admin");
    if has_admin || has_admin_screen {
        apps_json.push(json!({ "id": "admin", "label": "관리자", "widths": ["pc"] }));
    }

    let mut services_json = vec![json!({
        "id": "core-api",
        "label": "핵심 업무 서비스",
        "desc": "기존 시스템의 핵심 업무 API 와 도메인 규칙을 처리하는 주 백엔드 서비스"
    })];
    if has_admin_screen {
        services_json.push(json!({
            "id": "admin-api",
            "label": "관리·운영 서비스",
            "desc": "관리자 전용 정책·계정·이력 조회를 분리 처리하는 운영 서비스"
        }));
    }
    services_json.push(json!({
        "id": "audit-worker",
        "label": "감사·이관 워커",
        "desc": "주요 변경의 감사 기록 저장, 비동기 알림 발송 및 기존 데이터 정합성 점검을 담당하는 백그라운드 서비스"
    }));

    let auth_sub = if as_is.auth_signals.is_empty() {
        "세션 · 권한 확인".into()
    } else {
        sanitize_public(&as_is.auth_signals.join(" · "))
    };
    let db_sub = if as_is.integrations.iter().any(|x| x == "MySQL") {
        "관계형 데이터베이스(이관 대상)"
    } else if as_is.integrations.iter().any(|x| x == "MongoDB") {
        "PostgreSQL (기존 문서 DB 이관)"
    } else {
        "PostgreSQL"
    };
    let mut resources_json = vec![
        json!({ "id": "browser", "label": "사용자 브라우저", "sub": "반응형 웹", "group": "사용자" }),
        json!({ "id": "edge", "label": "웹 진입 · CDN", "sub": "정적 화면 제공", "group": "진입" }),
        json!({ "id": "gateway", "label": "API 게이트웨이", "sub": "경로 지정 · 요청 제한", "group": "진입" }),
        json!({ "id": "auth", "label": "인증 · 인가", "sub": auth_sub, "group": "진입" }),
        json!({ "id": "db", "label": "주 데이터베이스", "sub": db_sub, "group": "데이터" }),
        json!({ "id": "audit", "label": "감사 · 이력 저장소", "sub": "변경 추적 · 정합성", "group": "데이터" }),
    ];
    let has_redis = as_is.integrations.iter().any(|x| x == "Redis");
    let has_s3 = as_is.integrations.iter().any(|x| x.contains("S3"));
    let has_mail = as_is.integrations.iter().any(|x| x.contains("이메일"));
    if has_redis {
        resources_json.push(json!({ "id": "cache", "label": "캐시 · 세션", "sub": "Redis", "group": "데이터" }));
    }
    if has_s3 {
        resources_json.push(json!({ "id": "storage", "label": "파일 저장소", "sub": "오브젝트 스토리지", "group": "연계" }));
    }
    resources_json.push(json!({
        "id": "notify",
        "label": if has_mail { "메일 · 알림 발송" } else { "알림 · 연계 큐" },
        "sub": if has_mail { "비동기 메일 · 이벤트" } else { "비동기 이벤트 전달" },
        "group": "연계"
    }));

    // 5-0. 엔티티 우선 구성 (AS-IS 테이블 → TO-BE 엔티티, API 입출력 계약과 연결)
    let infer_col_type = |ci: usize, col: &str| -> &'static str {
        let low = col.to_ascii_lowercase();
        // id 는 어느 자리든, *_id 는 첫 컬럼일 때만 uuid 로 본다
        if low == "id" || (ci == 0 && low.ends_with("_id")) {
            "uuid"
        } else if low == "email" {
            "email"
        } else if low.ends_with("_at") || low.ends_with("at") && (low.starts_with("created") || low.starts_with("updated") || low.starts_with("published") || low.starts_with("deleted")) {
            "timestamptz"
        } else if low == "order" || low.ends_with("_count") || low.ends_with("count") || low == "amount" || low == "totalamount" || low == "total_amount" || low == "price" || low == "stock" {
            "integer"
        } else if low.starts_with("is_") || low.starts_with("has_") || low == "favorited" || low == "following" || low == "pinned" || low == "active" {
            "boolean"
        } else {
            "string"
        }
    };
    let mut ent_json = Vec::new();
    for (idx, e) in as_is.entities.iter().take(12).enumerate() {
        let cols: Vec<Value> = if e.columns.is_empty() {
            vec![json!({ "name": "id", "type": "uuid", "pk": true, "desc": "식별자" })]
        } else {
            e.columns
                .iter()
                .enumerate()
                .map(|(ci, c)| json!({ "name": c, "type": infer_col_type(ci, c), "pk": ci == 0 || c == "id", "desc": sanitize_public(c) }))
                .collect()
        };
        ent_json.push(json!({
            "id": format!("ENT-AN-{:02}", idx + 1),
            "name": e.name,
            "table": e.table,
            "desc": format!("기존 코드 {} 에서 추출한 데이터 모델", sanitize_public(&e.file)),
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

    let match_entities_for_path = |path: &str| -> Vec<&Value> {
        let segs: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty() && *s != "api" && *s != "v1" && *s != "v2" && !s.starts_with(':') && !s.starts_with('{'))
            .map(|s| s.to_ascii_lowercase().trim_end_matches('s').to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut matched: Vec<&Value> = ent_json
            .iter()
            .filter(|ent| {
                let tbl = ent.get("table").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                let nm = ent.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                let stem = tbl.trim_end_matches('s');
                segs.iter().any(|sg| sg == stem || sg == &tbl || sg == &nm)
            })
            .collect();
        if matched.is_empty()
            && let Some(first) = ent_json.first()
        {
            matched.push(first);
        }
        matched
    };

    // 5. 요구사항 · 기능 · 규칙 · 인터페이스 · 호출 흐름 · 시나리오 구축
    let mut req_json = Vec::new();
    let mut fn_json = Vec::new();
    let mut rule_json = Vec::new();
    let mut if_json = Vec::new();
    let mut act_json = Vec::new();
    let mut accept_json = Vec::new();

    for it in &items {
        let as_is_note = format!("AS-IS 출처: {} ({} {})", sanitize_public(&it.source_file), it.method, it.path);
        req_json.push(json!({
            "id": it.rq_id,
            "text": it.clean_text,
            "source": sanitize_public(&it.source_file),
            "internal": { "note": as_is_note }
        }));
        fn_json.push(json!({
            "id": it.fn_id,
            "name": it.short_name,
            "actor": it.actor,
            "requirements": [it.rq_id]
        }));
        rule_json.push(json!({
            "id": it.rl_id,
            "name": format!("{} 처리 기준", it.short_name),
            "text": format!("{} 수행 시 권한 확인, 필수 입력 검증 및 기존 시스템 호환 응답 형식을 유지함", it.short_name),
            "status": "기본안",
            "ask": format!("{} 의 기존 예외 기준을 그대로 유지할지 개선할지 확인 필요", it.short_name)
        }));

        let linked_ents = match_entities_for_path(&it.path);
        let linked_ent_ids: Vec<String> = linked_ents.iter().filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string)).collect();
        let primary_cols: Vec<&Value> = linked_ents
            .last()
            .and_then(|e| e.get("columns"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|c| {
                        let low = c.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                        !low.contains("password") && !low.contains("secret") && !low.ends_with("_hash") && low != "salt"
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut contract_params = Vec::new();
        for seg in it.path.split('/') {
            let param_name = seg
                .strip_prefix(':')
                .map(|s| s.chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect::<String>())
                .or_else(|| seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')).map(str::to_string));
            if let Some(pname) = param_name.filter(|p| !p.is_empty()) {
                contract_params.push(json!({
                    "name": pname,
                    "in": "path",
                    "type": "string",
                    "required": true,
                    "desc": format!("대상 {} 식별자", sanitize_public(&pname))
                }));
            }
        }
        let is_collection_get = it.method == "GET" && contract_params.is_empty() && !it.path.ends_with("/user") && !it.path.ends_with("/me") && !it.path.ends_with("/health");
        if is_collection_get {
            contract_params.push(json!({ "name": "limit", "in": "query", "type": "integer", "required": false, "desc": "조회 건수(기본 20)" }));
            contract_params.push(json!({ "name": "offset", "in": "query", "type": "integer", "required": false, "desc": "시작 오프셋(기본 0)" }));
        }

        let action_less_body = it.method == "POST"
            && (it.path.ends_with("/favorite") || it.path.ends_with("/follow") || it.path.ends_with("/logout"));
        let req_fields: Vec<Value> = if !it.is_write || it.method == "DELETE" || action_less_body {
            Vec::new()
        } else if it.path.ends_with("/login") {
            vec![
                json!({ "name": "email", "type": "email", "required": true, "desc": "로그인 이메일" }),
                json!({ "name": "password", "type": "string", "required": true, "desc": "비밀번호" }),
            ]
        } else {
            let writable: Vec<Value> = primary_cols
                .iter()
                .filter(|c| {
                    let nm = c.get("name").and_then(Value::as_str).unwrap_or("");
                    let low = nm.to_ascii_lowercase();
                    !c.get("pk").and_then(Value::as_bool).unwrap_or(false)
                        && low != "id"
                        && low != "created_at"
                        && low != "createdat"
                        && low != "updated_at"
                        && low != "updatedat"
                })
                .take(5)
                .map(|c| {
                    json!({
                        "name": c.get("name").and_then(Value::as_str).unwrap_or("value"),
                        "type": c.get("type").and_then(Value::as_str).unwrap_or("string"),
                        "required": it.method == "POST",
                        "desc": format!("{} 입력 항목", sanitize_public(c.get("name").and_then(Value::as_str).unwrap_or("입력")))
                    })
                })
                .collect();
            if writable.is_empty() {
                vec![json!({ "name": "payload", "type": "string", "required": true, "desc": "요청 입력 값" })]
            } else {
                writable
            }
        };

        let res_fields: Vec<Value> = if it.method == "DELETE" && !it.path.ends_with("/favorite") && !it.path.ends_with("/follow") {
            vec![json!({ "name": "deleted", "type": "boolean", "required": true, "desc": "삭제 완료 여부" })]
        } else if is_collection_get {
            let mut list_res = vec![
                json!({ "name": "items", "type": "array", "required": true, "desc": format!("{} 결과 목록", it.short_name) }),
                json!({ "name": "totalCount", "type": "integer", "required": true, "desc": "전체 건수" }),
            ];
            for c in primary_cols.iter().take(4) {
                let nm = c.get("name").and_then(Value::as_str).unwrap_or("");
                if !nm.is_empty() {
                    list_res.push(json!({
                        "name": format!("item.{}", nm),
                        "type": c.get("type").and_then(Value::as_str).unwrap_or("string"),
                        "required": c.get("pk").and_then(Value::as_bool).unwrap_or(false),
                        "desc": format!("목록 원소 {} 필드", sanitize_public(nm))
                    }));
                }
            }
            list_res
        } else if !primary_cols.is_empty() {
            primary_cols
                .iter()
                .take(6)
                .map(|c| {
                    let nm = c.get("name").and_then(Value::as_str).unwrap_or("id");
                    json!({
                        "name": nm,
                        "type": c.get("type").and_then(Value::as_str).unwrap_or("string"),
                        "required": true,
                        "desc": format!("응답 {} 항목", sanitize_public(nm))
                    })
                })
                .collect()
        } else {
            vec![json!({ "name": "id", "type": "string", "required": true, "desc": "결과 식별자" })]
        };

        if_json.push(json!({
            "id": it.if_id,
            "name": it.short_name,
            "method": it.method,
            "path": it.path,
            "service": it.service_id,
            "function": it.fn_id,
            "entities": linked_ent_ids,
            "asIs": {
                "method": it.method,
                "path": it.path,
                "file": sanitize_public(&it.source_file),
                "disposition": "현행 유지"
            },
            "contract": {
                "auth": if it.is_public { "public" } else { "bearer" },
                "roles": [it.actor],
                "params": contract_params,
                "request": req_fields,
                "response": res_fields,
                "errors": [
                    { "status": 400, "code": "INVALID_INPUT", "when": "필수 입력 누락 또는 형식 오류 시" },
                    { "status": 403, "code": "FORBIDDEN", "when": "호출 권한이 없을 때" }
                ]
            }
        }));
        let svc_node = format!("svc:{}", it.service_id);
        let mut steps = vec![
            json!({ "node": "browser", "text": format!("{} 요청 전송 ({} {})", it.short_name, it.method, it.path) }),
            json!({ "node": "gateway", "with": ["auth"], "text": if it.is_public { "요청 경로 확인 및 속도 제한 검사" } else { "로그인 토큰 검증 및 대상 권한 확인" } }),
            json!({
                "node": svc_node,
                "text": format!("{} 업무 규칙 검증 및 처리 수행", it.short_name),
                "rules": [it.rl_id],
                "internal": {
                    "data": [it.short_name],
                    "audit": format!("{} 처리 감사 기록 적재", it.if_id),
                    "note": format!("AS-IS 원본 파일: {}", sanitize_public(&it.source_file))
                }
            }),
            json!({ "node": "db", "text": if it.is_write { format!("{} 데이터 저장 및 트랜잭션 확정", it.short_name) } else { format!("{} 데이터 조회", it.short_name) } }),
        ];
        if it.is_write {
            steps.push(json!({
                "node": "svc:audit-worker",
                "with": ["audit"],
                "after": true,
                "text": "변경 이력 감사 기록 및 후속 알림 비동기 처리"
            }));
        }
        steps.push(json!({ "node": "browser", "text": format!("{} 결과를 화면에 갱신", it.short_name) }));
        act_json.push(json!({
            "id": it.act_id,
            "label": it.short_name,
            "trigger": if it.is_write { format!("{} 버튼 실행 시", it.short_name) } else { format!("화면 진입 또는 {} 새로고침 시", it.short_name) },
            "function": it.fn_id,
            "interface": it.if_id,
            "access": if it.is_public { "누구나 호출 가능(공개 경로)".into() } else { format!("인증된 {}", it.actor) },
            "steps": steps,
            "result": format!("{} 결과를 화면에 표시하고 상태를 갱신함", it.short_name)
        }));
        accept_json.push(json!({
            "id": it.ts_id,
            "title": format!("{} 정상 및 기존 호환 처리", it.short_name),
            "requirement": it.rq_id,
            "function": it.fn_id,
            "interface": it.if_id,
            "rules": [it.rl_id],
            "kind": "happy",
            "given": format!("인가된 {}가 화면을 연 상태", it.actor),
            "when": format!("{} 동작을 실행한다", it.short_name),
            "then": "규칙 검증을 통과하고 기존 시스템과 동일한 의미의 결과가 반영된다"
        }));
    }

    // 5-1. 시스템 단계용 공통 리빌드 요구사항 · 기능 · 규칙 · 시스템 동작(HTTP 인터페이스 없음 → phase2_3_smoke 의 interfaces 개수 불변!)
    req_json.push(json!({
        "id": "RQ-SY-01",
        "text": "주요 업무 변경 이력을 감사 저장소에 남기고 기존 시스템과의 데이터 정합성을 주기적으로 검증함",
        "source": "리빌드 공통 품질 및 이관 기준"
    }));
    fn_json.push(json!({
        "id": "FN-SY-01",
        "name": "감사 이력 기록 및 정합성 점검",
        "actor": "시스템",
        "requirements": ["RQ-SY-01"]
    }));
    rule_json.push(json!({
        "id": "RL-SY-01",
        "name": "감사 기록 무결성 및 재시도 기준",
        "text": "모든 변경 이력은 수정·삭제 불가 상태로 적재하며 비동기 전달 실패 시 지수 백오프로 재시도함",
        "status": "설계 기준"
    }));
    act_json.push(json!({
        "id": "ACT-SY-01",
        "label": "감사 이력 저장 및 정합성 비동기 점검",
        "trigger": "업무 변경 직후 또는 주기 점검 시각 도래 시",
        "system": true,
        "function": "FN-SY-01",
        "access": "시스템 내부 워커(외부 직접 호출 불가)",
        "steps": [
            { "node": "svc:audit-worker", "text": "변경 이벤트 수신 및 기존 데이터 대조 규칙 확인", "rules": ["RL-SY-01"], "internal": { "data": ["변경 대상 식별자", "처리 시각"], "audit": "무결성 해시 체인 기록" } },
            { "node": "audit", "text": "감사 이력 영구 저장" },
            { "node": "notify", "after": true, "text": "이상 감지 또는 완료 알림 전달" }
        ],
        "result": "감사 기록 저장 및 리빌드 정합성 상태 갱신 완료"
    }));

    // 6. 화면 정의 및 프로세스 단계 (화면 단계 + 시스템 단계)
    let mut screens_json = Vec::new();
    let mut screen_html_files: Vec<DraftFile> = Vec::new();
    let mut pr_user_steps = Vec::new();
    let mut pr_admin_steps = Vec::new();

    for (s_idx, sp) in screen_plans.iter().enumerate() {
        let on_load_item = &items[sp.items[0]];
        let mut elements_json = Vec::new();
        let mut fns_in_screen = Vec::new();

        for (e_idx, &item_i) in sp.items.iter().enumerate() {
            let it = &items[item_i];
            let el_id = format!("{}-{:02}", sp.id, e_idx + 1);
            let el_type = if e_idx == 0 && !it.is_write {
                "목록"
            } else if it.is_write {
                "버튼"
            } else {
                "카드"
            };
            elements_json.push(json!({
                "id": el_id,
                "label": it.short_name,
                "type": el_type,
                "desc": format!("{} 기능을 수행하며 필수 조건 미충족 또는 권한 없음 시 안내와 함께 비활성화함", it.short_name),
                "function": it.fn_id,
                "rules": [it.rl_id],
                "action": it.act_id,
                "internal": { "note": format!("AS-IS 대응: {} {} ({})", it.method, it.path, sanitize_public(&it.source_file)) }
            }));
            fns_in_screen.push(it.fn_id.clone());
        }

        screens_json.push(json!({
            "id": sp.id,
            "app": sp.app,
            "title": sp.title,
            "file": sp.file,
            "desc": sp.desc,
            "asIsSource": sanitize_public(&sp.as_is_source),
            "onLoad": on_load_item.act_id,
            "states": [
                { "id": "normal", "label": "기본" },
                { "id": "empty", "label": "비어 있음" },
                { "id": "loading", "label": "불러오는 중" },
                { "id": "error", "label": "오류" },
                { "id": "denied", "label": "권한 없음" }
            ],
            "elements": elements_json
        }));

        // 프로세스 단계 추가
        let step_actor = if sp.app == "admin" { "관리자" } else { items[sp.items[0]].actor.as_str() };
        if sp.app == "admin" {
            let step_no = pr_admin_steps.len() + 1;
            pr_admin_steps.push(json!({
                "id": format!("PR-AD-01-{step_no:02}"),
                "actor": step_actor,
                "text": format!("{} 에서 운영 항목 검토 및 처리", sp.title),
                "screen": sp.id,
                "functions": fns_in_screen
            }));
        } else {
            let step_no = pr_user_steps.len() + 1;
            pr_user_steps.push(json!({
                "id": format!("PR-AN-01-{step_no:02}"),
                "actor": step_actor,
                "text": format!("{} 에서 핵심 업무 수행", sp.title),
                "screen": sp.id,
                "functions": fns_in_screen
            }));
        }

        // 실제 상호작용 가능한 HTML 화면 시연본 생성
        let html = build_interactive_screen_html(&clean_project, sp, s_idx, &screen_plans, &items);
        screen_html_files.push(DraftFile { path: format!("design/{}", sp.file), content: html });
    }

    // 시스템 단계 추가 (화면 없는 백그라운드·감사·예외 처리 단계 → v0.25 시스템 단계 보기 활성화!)
    let sys_step_no = pr_user_steps.len() + 1;
    pr_user_steps.push(json!({
        "id": format!("PR-AN-01-{sys_step_no:02}"),
        "actor": "시스템",
        "text": "처리 결과 감사 기록 적재 및 후속 알림 발송",
        "functions": ["FN-SY-01"],
        "actions": ["ACT-SY-01"]
    }));
    pr_user_steps.push(json!({
        "id": format!("PR-AN-01-{:02}", sys_step_no + 1),
        "actor": "시스템",
        "branch": "예외",
        "text": "비동기 전달 실패 시 재시도 및 정합성 점검 경보",
        "functions": ["FN-SY-01"],
        "actions": ["ACT-SY-01"]
    }));

    let mut processes_json = vec![json!({
        "id": "PR-AN-01",
        "name": "핵심 업무 리빌드 흐름",
        "steps": pr_user_steps
    })];
    if !pr_admin_steps.is_empty() {
        let ad_sys_no = pr_admin_steps.len() + 1;
        pr_admin_steps.push(json!({
            "id": format!("PR-AD-01-{ad_sys_no:02}"),
            "actor": "시스템",
            "text": "관리자 변경 이력 감사 저장소 기록",
            "functions": ["FN-SY-01"],
            "actions": ["ACT-SY-01"]
        }));
        processes_json.push(json!({
            "id": "PR-AD-01",
            "name": "관리자 운영 및 정책 관리",
            "steps": pr_admin_steps
        }));
    }

    // 7. 예정 · 보류 화면 (`planned`) — 리빌드 범위 협의 항목을 화면 목록에 표시
    let planned_app = if has_admin || has_admin_screen { "admin" } else { "web" };
    let mut planned_json = Vec::new();
    if let Some(first_oos) = extracted.out_of_scope.first() {
        let oos_title = trim_label(&sanitize_public(first_oos), 24);
        planned_json.push(json!({
            "id": "UI-AN-090",
            "app": planned_app,
            "title": if oos_title.is_empty() { "범위 외 검토 화면".into() } else { oos_title },
            "desc": format!("{} 항목의 1차 리빌드 포함 여부를 협의하기 위해 보류로 분류한 화면", sanitize_public(first_oos)),
            "status": "보류",
            "ask": "1차 리빌드 일정에 포함할지 차기 단계로 이관할지 확인 필요"
        }));
    } else {
        planned_json.push(json!({
            "id": "UI-AN-090",
            "app": planned_app,
            "title": "기존 데이터 이관 점검",
            "desc": "기존 시스템에서 신규 스키마로 이관된 건수와 누락 여부를 대조하는 전환 점검 화면",
            "status": "보류",
            "ask": "이관 점검을 관리자 화면으로 제공할지 배치 리포트로 대체할지 확인 필요"
        }));
    }

    // 8. 엔티티는 5-0 단계에서 구성 완료됨

    // 9. 설정값 (발견된 환경 변수 포함)
    let mut settings_json = vec![json!({ "key": "app.page_size", "value": "20", "type": "integer", "desc": "목록 기본 조회 건수" })];
    for env_k in as_is.env_vars.iter().take(6) {
        let low = env_k.to_ascii_lowercase();
        if low.contains("secret") || low.contains("key") || low.contains("password") || low.contains("token") {
            continue;
        }
        settings_json.push(json!({
            "key": format!("env.{}", low),
            "value": "default",
            "type": "string",
            "desc": format!("기존 시스템 환경 변수 {} 이관 설정", env_k)
        }));
    }

    // 10. 인프라 명세
    let mut infra_services = vec![json!({ "id": "core-api", "name": "핵심 업무 서비스", "runtime": "node:24-alpine", "port": 8080, "public": true })];
    if has_admin_screen {
        infra_services.push(json!({ "id": "admin-api", "name": "관리·운영 서비스", "runtime": "node:24-alpine", "port": 8081, "public": false }));
    }
    let mut infra_datastores = vec![json!({ "id": "main-db", "name": "주 데이터베이스", "kind": "postgres", "encrypted": true, "privateOnly": true, "backupDays": 14 })];
    if has_redis {
        infra_datastores.push(json!({ "id": "cache-redis", "name": "캐시 저장소", "kind": "redis", "encrypted": true, "privateOnly": true, "backupDays": 7 }));
    }

    let scope_desc = format!(
        "기존 코드 리빌드 설계 (화면 {}개 · 프로세스 {}개 · API {}건 · 엔티티 {}건)",
        screens_json.len(),
        processes_json.len(),
        if_json.len(),
        ent_json.len()
    );
    let model = json!({
        "meta": {
            "project": clean_project,
            "scope": scope_desc,
            "notice": "기존 코드 역공학 분석 기반 리빌드 설계 초안임. 화면의 이름과 값은 모두 예시임.",
            "mode": "rebuild"
        },
        "apps": apps_json,
        "services": services_json,
        "resources": resources_json,
        "infra": {
            "cloud": "aws",
            "region": "ap-northeast-2",
            "services": infra_services,
            "datastores": infra_datastores
        },
        "requirements": req_json,
        "functions": fn_json,
        "rules": rule_json,
        "processes": processes_json,
        "interfaces": if_json,
        "actions": act_json,
        "entities": ent_json,
        "acceptance": accept_json,
        "settings": settings_json,
        "screens": screens_json,
        "planned": planned_json
    });

    // 11. SVG 구성도 4종 생성 (`screens.svg`, `flow-*.svg`, `system.svg`, `data.svg`)
    let mut files = vec![
        DraftFile { path: "design/model.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&model).unwrap_or_default()) },
        DraftFile { path: "design/feedev.json".into(), content: "{\n  \"leakMode\": \"custom\",\n  \"leaks\": [\"PR ?#\", \"(?-u:\\\\b)ADR-[0-9]\", \"스파이크\", \"선투입\", \"(?-u:\\\\b)AI(?-u:\\\\b)\", \"Claude\", \"GPT\", \"Codex\", \"LLM\", \"에이전트\"],\n  \"extraExportLeaks\": []\n}\n".into() },
    ];
    files.extend(screen_html_files);
    files.push(DraftFile { path: "design/assets/base.css".into(), content: rebuild_base_css() });
    files.push(DraftFile { path: "design/assets/proto.js".into(), content: rebuild_proto_js() });
    files.push(DraftFile { path: "design/assets/mock.js".into(), content: build_mock_js(&clean_project, &items) });

    for (svg_name, svg_body) in figures::render_model_figures(&model) {
        files.push(DraftFile { path: format!("design/assets/figures/{svg_name}"), content: svg_body });
    }
    files.push(DraftFile { path: "design/assets/figures/system.svg".into(), content: figures::draw_system_overview(&model) });
    files.push(DraftFile { path: "design/assets/figures/data.svg".into(), content: figures::draw_data_map(&model) });

    // 12. 전체 설계 문서 10종 (`01`~`10` + 자동 생성 `11 요구사항 추적표` = 총 11종!)
    files.extend(build_all_rebuild_docs(&doc_project, &model, as_is, extracted, &items, &screen_plans));

    let summary = format!(
        "초안 설계 생성 완료: 요구사항 {}건 · 인터페이스 {}건 · 엔티티 {}건 · 시나리오 {}건 · 화면 {}개(보류 {}개) · 문서 11종",
        req_json.len(),
        if_json.len(),
        ent_json.len(),
        accept_json.len(),
        screens_json.len(),
        planned_json.len()
    );
    let ai_prompt = format!(
        "이 폴더의 design/ 에 {clean_project} 의 기존 코드 리빌드 설계 초안(화면 {}개 · 문서 11종 · SVG 4종)이 생성되었다.\n\
         .feedev/context/ 의 기존 코드(AS-IS)와 요구사항 문서를 참고해 다음을 고도화하라:\n\
         1. 기존 코드의 모든 업무 화면과 상태(normal/empty/loading/error/denied)를 실제 업무 흐름에 맞게 세분화한다.\n\
         2. interfaces[*].contract 와 entities 컬럼·인덱스·AS-IS 이관 매핑을 실제 스키마에 맞춰 상세화한다.\n\
         3. acceptance(TS-*)에 기존 기능 동등성·예외·권한 차단 시나리오를 보강하고, 06~10 문서의 리빌드 전환 절차를 구체화한다.",
        screens_json.len()
    );
    SynthesizedDraft { files, summary, ai_prompt }
}

fn build_interactive_screen_html(project: &str, sp: &ScreenPlan, _idx: usize, all_screens: &[ScreenPlan], items: &[BuiltItem]) -> String {
    let title_html = html_esc(&sp.title);
    let proj_html = html_esc(project);
    let on_load_act = &items[sp.items[0]].act_id;

    // 상단 화면 이동 네비게이션 (여러 화면 사이를 시연 모드에서 실제 클릭 이동 가능!)
    let mut nav_links = String::new();
    for other in all_screens {
        let href = other.file.strip_prefix("screens/").unwrap_or(&other.file);
        let active = if other.id == sp.id { " class=\"nav-link is-active\"" } else { " class=\"nav-link\"" };
        let short_t = trim_label(&other.title.replace(project, "").trim(), 14);
        let label = if short_t.is_empty() { other.id.clone() } else { short_t };
        nav_links.push_str(&format!("        <a href=\"{}\"{active}>{}</a>\n", html_esc(href), html_esc(&label)));
    }

    let mut body_items = String::new();
    let mut action_cases = String::new();
    for (e_idx, &item_i) in sp.items.iter().enumerate() {
        let it = &items[item_i];
        let rid = format!("{}-{:02}", sp.id, e_idx + 1);
        let short_html = html_esc(&it.short_name);
        let desc_html = html_esc(&it.clean_text);
        let method_html = html_esc(&it.method);
        let path_html = html_esc(&it.path);
        action_cases.push_str(&format!("        case '{}': Demo.emit('{}'); break;\n", it.act_id, it.act_id));

        if e_idx == 0 && !it.is_write {
            body_items.push_str(&format!(
                "        <div class=\"card\" data-rid=\"{rid}\">\n\
                 \x20         <div class=\"card-head\"><h2>{short_html}</h2><span class=\"badge\">{method_html} {path_html}</span></div>\n\
                 \x20         <p class=\"muted\">{desc_html}</p>\n\
                 \x20         <div class=\"filter-row\"><input type=\"search\" class=\"search\" id=\"q\" placeholder=\"예시 항목 검색\" /><button type=\"button\" class=\"btn secondary\" data-act=\"{act}\" data-notice=\"{short_html} 다시 조회\">새로고침</button></div>\n\
                 \x20         <ul class=\"item-list\" id=\"demo-list\"></ul>\n\
                 \x20       </div>\n",
                act = it.act_id
            ));
        } else if it.is_write {
            body_items.push_str(&format!(
                "        <div class=\"card action-card\">\n\
                 \x20         <div class=\"card-head\"><strong>{short_html}</strong><span class=\"badge\">{method_html} {path_html}</span></div>\n\
                 \x20         <p class=\"muted\">{desc_html}</p>\n\
                 \x20         <div class=\"form-row\"><input type=\"text\" class=\"input\" data-input-for=\"{rid}\" placeholder=\"예시 입력 값\" /><button type=\"button\" class=\"btn\" data-rid=\"{rid}\" data-act=\"{act}\" data-add-item=\"{short_html}\" data-notice=\"{short_html} 처리 완료\">{short_html}</button></div>\n\
                 \x20       </div>\n",
                act = it.act_id
            ));
        } else {
            body_items.push_str(&format!(
                "        <button type=\"button\" class=\"btn secondary\" data-rid=\"{rid}\" data-act=\"{act}\" data-notice=\"{short_html} 조회 완료\">{short_html} ({method_html} {path_html})</button>\n",
                act = it.act_id
            ));
        }
    }

    format!(
        r#"<!doctype html>
<html lang="ko">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>{title_html}</title>
  <link rel="stylesheet" href="../assets/base.css" />
</head>
<body data-screen="{screen_id}">
  <header class="topbar">
    <div class="topbar-inner">
      <div class="brand"><strong>{proj_html}</strong><span>{title_html}</span></div>
      <button type="button" class="font-btn" id="btn-large-font" title="큰 글씨로 보기">가</button>
    </div>
    <nav class="nav" aria-label="화면 이동">
{nav_links}    </nav>
  </header>
  <main class="wrap">
    <section class="state" data-state="normal">
      <div class="stack">
{body_items}      </div>
    </section>
    <section class="state" data-state="empty" hidden>
      <div class="card empty-box"><h2>표시할 항목이 없습니다</h2><p class="muted">조건에 맞는 데이터가 없거나 아직 등록된 항목이 없습니다.</p></div>
    </section>
    <section class="state" data-state="loading" hidden>
      <div class="card empty-box"><p>데이터를 불러오는 중입니다.</p></div>
    </section>
    <section class="state" data-state="error" hidden>
      <div class="card empty-box">
        <h2>데이터를 불러오지 못했습니다</h2>
        <p class="muted">일시적인 연결 오류가 발생했습니다. 다시 시도해 주십시오.</p>
        <button type="button" class="btn" data-state-link="auto">다시 시도</button>
      </div>
    </section>
    <section class="state" data-state="denied" hidden>
      <div class="card empty-box"><h2>접근 권한이 없습니다</h2><p class="muted">이 화면을 조회하거나 처리할 수 있는 권한이 없습니다.</p></div>
    </section>
  </main>
  <script src="../assets/proto.js"></script>
  <script src="../assets/mock.js"></script>
  <script>
    Demo.autoState(() => 'normal');
    Demo.emit('{on_load_act}');
    const renderDemoList = () => {{
      const ul = document.getElementById('demo-list');
      if (!ul || !window.DEMO_STORE) return;
      const q = (document.getElementById('q')?.value || '').trim().toLowerCase();
      const rows = window.DEMO_STORE.list().filter((x) => !q || x.title.toLowerCase().includes(q) || x.status.toLowerCase().includes(q));
      ul.replaceChildren();
      for (const row of rows) {{
        const li = document.createElement('li');
        const strong = document.createElement('strong');
        strong.textContent = row.title;
        const span = document.createElement('span');
        span.className = 'badge';
        span.textContent = row.status;
        li.append(strong, span);
        ul.append(li);
      }}
    }};
    renderDemoList();
    document.getElementById('q')?.addEventListener('input', renderDemoList);
    document.getElementById('btn-large-font')?.addEventListener('click', () => {{
      document.documentElement.classList.toggle('large-font');
    }});
    document.addEventListener('click', (e) => {{
      const btn = e.target.closest('button[data-act]');
      if (!btn) return;
      switch (btn.dataset.act) {{
{action_cases}        default: break;
      }}
      if (btn.dataset.addItem && window.DEMO_STORE) {{
        const rid = btn.dataset.rid || '';
        const input = rid ? document.querySelector('[data-input-for="' + rid + '"]') : null;
        const val = input && input.value.trim() ? input.value.trim() : btn.dataset.addItem + ' 예시';
        window.DEMO_STORE.add(val);
        if (input) input.value = '';
        renderDemoList();
      }}
      if (btn.dataset.notice) Demo.notice(btn.dataset.notice);
    }});
  </script>
</body>
</html>
"#,
        screen_id = sp.id,
        on_load_act = on_load_act
    )
}

fn rebuild_base_css() -> String {
    r#"*,*::before,*::after{box-sizing:border-box}
html.large-font{font-size:118%}
body{margin:0;font:14px/1.55 -apple-system,BlinkMacSystemFont,'Apple SD Gothic Neo','Malgun Gothic',sans-serif;color:#1b2430;background:#f4f6f9}
.topbar{background:#fff;border-bottom:1px solid #dde2e8;position:sticky;top:0;z-index:10}
.topbar-inner{max-width:960px;margin:0 auto;padding:12px 16px 8px;display:flex;align-items:center;justify-content:space-between;gap:12px}
.brand{display:flex;align-items:baseline;gap:8px;min-width:0}
.brand strong{font-size:15px;color:#0f172a}
.brand span{font-size:13px;color:#526071;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.font-btn{min-width:44px;min-height:44px;border:1px solid #cbd5e1;border-radius:8px;background:#fff;font-weight:700;cursor:pointer;color:#1e293b}
.nav{max-width:960px;margin:0 auto;padding:0 16px 8px;display:flex;gap:8px;overflow-x:auto}
.nav-link{display:inline-flex;align-items:center;min-height:44px;padding:6px 14px;border-radius:999px;text-decoration:none;font-size:13px;color:#475569;background:#f1f5f9;white-space:nowrap}
.nav-link.is-active{background:#0b5cad;color:#fff;font-weight:600}
.wrap{max-width:960px;margin:0 auto;padding:16px}
.stack{display:flex;flex-direction:column;gap:12px}
.card{background:#fff;border:1px solid #dde2e8;border-radius:10px;padding:16px}
.card-head{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin-bottom:6px}
.card h2{margin:0;font-size:16px}
.muted{margin:4px 0 10px;font-size:13px;color:#526071}
.badge{display:inline-block;padding:2px 8px;border-radius:999px;background:#eef2f6;color:#334155;font-size:11px;font-weight:600;white-space:nowrap;flex-shrink:0}
.filter-row,.form-row{display:flex;gap:8px;align-items:center;flex-wrap:wrap}
.search,.input{flex:1;min-width:160px;min-height:44px;padding:8px 12px;border:1px solid #cbd5e1;border-radius:8px;font:inherit;background:#fff}
.btn{min-height:44px;min-width:44px;padding:10px 16px;border:1px solid #0b5cad;border-radius:8px;background:#0b5cad;color:#fff;font:inherit;font-weight:600;cursor:pointer;text-align:center}
.btn.secondary{background:#fff;color:#0b5cad}
.item-list{list-style:none;margin:12px 0 0;padding:0;display:flex;flex-direction:column;gap:8px}
.item-list li{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:10px 12px;border:1px solid #e2e8f0;border-radius:8px;background:#f8fafc}
.empty-box{text-align:center;padding:28px 16px}
.demo-toast{position:fixed;left:50%;bottom:20px;transform:translateX(-50%);background:#1b2430;color:#fff;padding:10px 16px;border-radius:8px;font-size:13px;box-shadow:0 4px 12px rgba(0,0,0,.2);z-index:999}
[hidden]{display:none!important}
"#
    .into()
}

fn rebuild_proto_js() -> String {
    r#"(() => {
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
"#
    .into()
}

fn build_mock_js(project: &str, items: &[BuiltItem]) -> String {
    let seed_items: Vec<Value> = items
        .iter()
        .take(5)
        .enumerate()
        .map(|(i, it)| json!({ "id": format!("EX-{:02}", i + 1), "title": format!("{} 예시 {}", it.short_name, i + 1), "status": "정상" }))
        .collect();
    let seed_json = serde_json::to_string(&seed_items).unwrap_or_else(|_| "[]".into());
    format!(
        "window.MOCK_USER = {{ name: '김예시', phone: '010-0000-0001', email: 'example@demo.example', project: {} }};\n\
         (() => {{\n\
           const KEY = 'feedev-demo-items';\n\
           const SEED = {seed_json};\n\
           const read = () => {{ try {{ const s = sessionStorage.getItem(KEY); return s ? JSON.parse(s) : SEED.slice(); }} catch {{ return SEED.slice(); }} }};\n\
           const write = (v) => {{ try {{ sessionStorage.setItem(KEY, JSON.stringify(v)); }} catch {{}} }};\n\
           window.DEMO_STORE = {{\n\
             list() {{ return read(); }},\n\
             add(title) {{ const list = read(); list.unshift({{ id: 'EX-' + (list.length + 1), title, status: '방금 추가' }}); write(list); return list; }}\n\
           }};\n\
         }})();\n",
        serde_json::to_string(project).unwrap_or_else(|_| "\"예시\"".into())
    )
}

fn build_all_rebuild_docs(
    doc_project: &str,
    model: &Value,
    as_is: &AsIsReport,
    extracted: &DocExtractResult,
    items: &[BuiltItem],
    screen_plans: &[ScreenPlan],
) -> Vec<DraftFile> {
    // 01 설계 개요
    let mut decisions = String::from("| 번호 | 결정 사항 | 기본안 |\n|---|---|---|\n");
    if extracted.open_questions.is_empty() {
        decisions.push_str("| 1 | 기존 기능의 세부 한도와 오류 응답 호환 기준 | 기존 동작을 기본안으로 유지하고 검토 확정 |\n");
        decisions.push_str("| 2 | 기존 데이터베이스 전환 방식(일괄 전환 또는 병행 운영) | 무중단 검증 후 단계 전환을 기본안으로 적용 |\n");
    } else {
        for (i, q) in extracted.open_questions.iter().take(12).enumerate() {
            let safe_q = sanitize_prose_cell(q);
            let label = if safe_q.is_empty() { "세부 정책 확인 필요".to_string() } else { safe_q };
            decisions.push_str(&format!("| {} | {} | 검토 필요 |\n", i + 1, label));
        }
    }
    let fw_text = if as_is.frameworks.is_empty() { "분석된 프레임워크 없음".into() } else { sanitize_prose_cell(&as_is.frameworks.join(", ")) };
    let oos_lines = if extracted.out_of_scope.is_empty() {
        "- 기존 외부 기관과의 미합의 신규 연동 및 1차 범위 외 부가 기능\n".to_string()
    } else {
        extracted.out_of_scope.iter().take(8).map(|s| format!("- {}\n", sanitize_prose_cell(s))).collect()
    };
    let mut debt_internal = String::new();
    for d in &as_is.debt_notes {
        debt_internal.push_str(&format!("- 부채: {}\n", sanitize_public(d)));
    }
    for r in &as_is.rebuild_risks {
        debt_internal.push_str(&format!("- 위험({}) {}: {} (권고: {})\n", r.category, r.location, sanitize_public(&r.detail), sanitize_public(&r.recommendation)));
    }
    if debt_internal.is_empty() {
        debt_internal.push_str("- 기존 코드 정적 분석 특이 부채 없음. 상세 리뷰 시 도메인 경계 재확인 필요.\n");
    }
    let doc_01 = format!(
        "# 설계 개요\n\n\
         | 항목 | 내용 |\n|---|---|\n\
         | 사업명 | {doc_project} 기존 시스템 리빌드 |\n\
         | 문서 번호 | 01 |\n\
         | 문서 상태 | 초안(협의용) |\n\n\
         ## 1. 문서의 목적과 구성\n\n\
         ### 1.1 목적\n\n\
         - 기존 시스템을 분석하여 기능 동등성을 보장하고 구조적 한계를 개선하는 리빌드 설계 기준을 정리함\n\
         - 01 설계 개요부터 10 시험 계획서와 11 요구사항 추적표까지 일관된 기준으로 검토함\n\n\
         ### 1.2 설계 문서 목록\n\n\
         | 번호 | 문서 | 주요 내용 |\n|---|---|---|\n\
         | 01 | 설계 개요 | 리빌드 범위, 기존 시스템 현황, 결정 사항 |\n\
         | 02 | 요구사항 정의서 | 기존 기능과 신규 요구사항 목록 |\n\
         | 03 | 기능 정의서 | 기능 목록과 동작 조건 |\n\
         | 04 | 프로세스 정의서 | 업무 흐름과 시스템 단계 |\n\
         | 05 | 화면 정의서 | 화면 구성과 항목별 동작 |\n\
         | 06 | 아키텍처 정의서 | 기존 구조 분석과 목표 서비스 구성 |\n\
         | 07 | 데이터 설계서 | 논리 데이터 모델과 기존 테이블 이관 |\n\
         | 08 | 인터페이스 정의서 | API 목록과 기존 호환 규칙 |\n\
         | 09 | 보안·권한 설계서 | 인증 체계, 역할 권한, 감사 기록 |\n\
         | 10 | 시험 계획서 | 동등성 회귀 시험과 전환 리허설 |\n\n\
         ## 2. 용어\n\n\
         | 용어 | 뜻 |\n|---|---|\n\
         | 기존 시스템 | 리빌드 이전의 현행 운영 코드와 데이터베이스 |\n\
         | 목표 시스템 | 본 설계를 바탕으로 새로 구축하는 리빌드 시스템 |\n\
         | 동등성 검증 | 기존 핵심 업무와 API가 목표 시스템에서 빠짐없이 동작하는지 확인하는 절차 |\n\
         | 기본안 | 확정이 필요한 항목에 대해 우선 제안한 기준값 |\n\n\
         ## 3. 리빌드 범위 요약\n\n\
         ### 3.1 기존 코드 분석 현황\n\n\
         - 분석한 기존 소스 파일 {}개, 주요 기술 스택: {fw_text}\n\
         - 식별된 기존 API {}건, 데이터 테이블 {}건, 화면 {}개\n\n\
         ### 3.2 범위 외\n\n\
         {oos_lines}\n\
         ## 4. 결정이 필요한 사항\n\n\
         :::internal\n\
         {debt_internal}:::\n\n\
         ### 4.2 결정 사항\n\n\
         {decisions}\n\
         ## 5. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 리빌드 범위 및 문서 구성 | 1.2, 3.1 |\n\
         | 결정이 필요한 사항 관리 | 4.2 |\n",
        as_is.files_scanned,
        as_is.endpoints.len(),
        as_is.entities.len(),
        as_is.screens.len()
    );

    // 02 요구사항 정의서 (hybrid)
    let doc_02 = format!(
        "# 요구사항 정의서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 기존 코드 역공학 결과와 요구사항 자료에서 도출한 기능 요구사항 목록임\n\
         - 각 요구사항은 기능 정의서의 기능과 연결되며 시험 계획서의 검증 대상으로 추적됨\n\n\
         ## 2. 요구사항 목록\n\n\
         @표 requirements\n\n\
         ## 3. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 기능 요구사항 및 출처 추적 | 2 |\n"
    );

    // 03 기능 정의서 (hybrid)
    let doc_03 = format!(
        "# 기능 정의서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 리빌드 대상 기능과 각 기능이 따르는 업무 동작 조건을 정의함\n\
         - 구분이 기본안인 동작 조건은 기존 코드 동작과의 차이를 검토한 뒤 확정함\n\n\
         ## 2. 기능 목록\n\n\
         @표 functions\n\n\
         ## 3. 동작 조건\n\n\
         @표 rules\n\n\
         ## 4. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 기능 범위 및 업무 규칙 정의 | 2, 3 |\n"
    );

    // 04 프로세스 정의서 (hybrid)
    let procs = model.get("processes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mut proc_index = String::from("| 번호 | 프로세스 | 위치 |\n|---|---|---|\n");
    let mut proc_sections = String::new();
    for (idx, p) in procs.iter().enumerate() {
        let pid = p.get("id").and_then(Value::as_str).unwrap_or("PR-AN-01");
        let pname = sanitize_prose_cell(p.get("name").and_then(Value::as_str).unwrap_or("핵심 흐름"));
        let sec_no = idx + 2;
        proc_index.push_str(&format!("| {pid} | {pname} | {sec_no} |\n"));
        proc_sections.push_str(&format!(
            "## {sec_no}. {pname}\n\n\
             - 사용자 화면 단계와 화면이 없는 시스템 자동 처리 단계를 순서대로 정리함\n\n\
             ![{pname} 흐름](figures/flow-{}.svg)\n\n\
             @표 {pid}\n\n",
            pid.to_ascii_lowercase()
        ));
    }
    let last_sec_04 = procs.len() + 2;
    let doc_04 = format!(
        "# 프로세스 정의서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 업무 흐름을 사용자 단계와 시스템 단계로 나누어 정의함\n\
         - 실선 화살표는 정상 흐름, 점선 화살표는 선택 또는 예외 분기를 나타냄\n\n\
         {proc_index}\n\
         {proc_sections}\
         ## {last_sec_04}. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 업무 및 시스템 처리 흐름 | 1, 2 |\n"
    );

    // 05 화면 정의서 (hybrid)
    let mut app_rows = String::from("| 구분 | 기준 폭 | 화면 수 |\n|---|---|---|\n");
    for app in model.get("apps").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let aid = app.get("id").and_then(Value::as_str).unwrap_or("web");
        let alabel = sanitize_prose_cell(app.get("label").and_then(Value::as_str).unwrap_or("사용자"));
        let widths = app
            .get("widths")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|w| if w == "phone" { "휴대폰" } else { "PC" }).collect::<Vec<_>>().join(", "))
            .unwrap_or_else(|| "PC".into());
        let cnt = screen_plans.iter().filter(|sp| sp.app == aid).count();
        app_rows.push_str(&format!("| {alabel} 화면 | {widths} | {cnt}개 |\n"));
    }
    let doc_05 = format!(
        "# 화면 정의서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 리빌드 대상 화면 구성과 항목별 동작을 정의함\n\
         - 모든 화면은 기본, 비어 있음, 불러오는 중, 오류, 권한 없음의 5가지 상태를 일관되게 제공함\n\n\
         ![화면 구성도](figures/screens.svg)\n\n\
         {app_rows}\n\
         ## 2. 화면별 구성 항목\n\n\
         @표 *\n\n\
         ## 3. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 화면 구성 및 상태 정의 | 1, 2 |\n"
    );

    // 06 아키텍처 정의서
    let mut svc_rows = String::from("| 서비스 | 역할 |\n|---|---|\n");
    for sv in model.get("services").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let sid = sanitize_prose_cell(sv.get("id").and_then(Value::as_str).unwrap_or(""));
        let slabel = sanitize_prose_cell(sv.get("desc").and_then(Value::as_str).unwrap_or("업무 처리"));
        svc_rows.push_str(&format!("| {sid} | {slabel} |\n"));
    }
    let int_text = if as_is.integrations.is_empty() { "관계형 데이터베이스 중심 단일 구성".into() } else { sanitize_prose_cell(&as_is.integrations.join(", ")) };
    let job_text = if as_is.background_jobs.is_empty() { "감사 이력 및 정합성 점검 워커 신설".into() } else { sanitize_prose_cell(&as_is.background_jobs.join(", ")) };
    let mut domain_rows = String::from("| 도메인 | API | 테이블 | 화면 | 리빌드 전략 |\n|---|---|---|---|---|\n");
    if as_is.domains.is_empty() {
        domain_rows.push_str(&format!("| 핵심 업무 | {} | {} | {} | 현행 유지 |\n", items.len(), as_is.entities.len().max(1), screen_plans.len()));
    } else {
        for d in as_is.domains.iter().take(10) {
            domain_rows.push_str(&format!("| {} | {} | {} | {} | {} |\n", sanitize_prose_cell(&d.label), d.endpoints, d.entities, d.screens, d.strategy));
        }
    }
    let doc_06 = format!(
        "# 아키텍처 정의서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 기존 구조를 계층화하고 서비스 경계와 배포 구조를 정의함\n\
         - 외부 연계와 비동기 처리를 핵심 업무 경로에서 분리하여 장애 전파를 차단함\n\n\
         ## 2. 시스템 구성\n\n\
         ### 2.1 시스템 구성도\n\n\
         ![시스템 구성도](figures/system.svg)\n\n\
         ### 2.2 백엔드 서비스\n\n\
         {svc_rows}\n\
         ## 3. 기존 시스템 분석과 리빌드 전환\n\n\
         - 기존 기술 스택: {fw_text}\n\
         - 감지된 외부 연계 및 저장소: {int_text}\n\
         - 백그라운드 처리 구성: {job_text}\n\n\
         ### 3.1 도메인별 리빌드 전략\n\n\
         {domain_rows}\n\
         :::internal\n\
         기존 대형 파일 분리 및 단계적 트래픽 전환(Strangler Fig) 적용 여부를 아키텍처 검토에서 확정함.\n\
         :::\n\n\
         ## 4. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 목표 시스템 및 서비스 구성 | 2.1, 2.2 |\n\
         | 기존 구조 전환 전략 | 3.1 |\n"
    );

    // 07 데이터 설계서
    let mut ent_rows = String::from("| 번호 | 엔티티 | 테이블 | 주요 컬럼 | 비고 |\n|---|---|---|---|---|\n");
    for ent in model.get("entities").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let eid = sanitize_prose_cell(ent.get("id").and_then(Value::as_str).unwrap_or(""));
        let ename = sanitize_prose_cell(ent.get("name").and_then(Value::as_str).unwrap_or(""));
        let table = sanitize_prose_cell(ent.get("table").and_then(Value::as_str).unwrap_or(""));
        let cols: Vec<String> = ent
            .get("columns")
            .and_then(Value::as_array)
            .map(|a| a.iter().take(5).filter_map(|c| c.get("name").and_then(Value::as_str)).map(sanitize_prose_cell).collect())
            .unwrap_or_default();
        let desc = sanitize_prose_cell(ent.get("desc").and_then(Value::as_str).unwrap_or(""));
        ent_rows.push_str(&format!("| {eid} | {ename} | {table} | {} | {desc} |\n", cols.join(", ")));
    }
    let mut env_rows = String::from("| 설정 키 | 기본값 | 설명 |\n|---|---|---|\n");
    for st in model.get("settings").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        env_rows.push_str(&format!(
            "| {} | {} | {} |\n",
            sanitize_prose_cell(st.get("key").and_then(Value::as_str).unwrap_or("")),
            sanitize_prose_cell(st.get("value").and_then(Value::as_str).unwrap_or("")),
            sanitize_prose_cell(st.get("desc").and_then(Value::as_str).unwrap_or(""))
        ));
    }
    let doc_07 = format!(
        "# 데이터 설계서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 논리 데이터 모델, 기존 테이블 이관 매핑, 설정값 관리 기준을 정의함\n\
         - 업무 규칙은 API 계층에 두고 데이터베이스는 무결성 제약과 이력 보존에 집중함\n\n\
         ## 2. 논리 데이터 구조\n\n\
         ### 2.1 데이터 구성도\n\n\
         ![데이터 구성도](figures/data.svg)\n\n\
         ### 2.2 엔티티 및 기존 테이블 매핑\n\n\
         {ent_rows}\n\
         ## 3. 설정값 및 환경 이관\n\n\
         {env_rows}\n\
         ## 4. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 논리 데이터 모델 및 테이블 이관 | 2.1, 2.2 |\n\
         | 설정값 분리 관리 | 3 |\n"
    );

    // 08 인터페이스 정의서 (hybrid)
    let doc_08 = format!(
        "# 인터페이스 정의서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 화면과 백엔드 서비스 간 인터페이스 목록과 호출 권한, 오류 응답 규칙을 정의함\n\
         - 기존 클라이언트가 호출하던 경로는 호환 기간 동안 동일한 응답 의미를 유지함\n\n\
         ### 1.1 공통 오류 응답\n\n\
         | 상태 코드 | 뜻 | 화면 처리 |\n|---|---|---|\n\
         | 400 | 입력 형식 오류 | 해당 입력 항목에 사유 안내 |\n\
         | 401 | 인증 만료 | 로그인 화면으로 이동 |\n\
         | 403 | 권한 없음 | 권한 없음 상태 표시 |\n\
         | 500 | 서버 오류 | 오류 상태와 다시 시도 안내 |\n\n\
         ## 2. 인터페이스 목록\n\n\
         @표 interfaces\n\n\
         ## 3. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | API 규격 및 오류 응답 기준 | 1.1, 2 |\n"
    );

    // 09 보안·권한 설계서
    let auth_summary = if as_is.auth_signals.is_empty() {
        "기존 코드에서 명시적 인증 미들웨어가 감지되지 않아 표준 토큰 인증(Bearer)과 역할 기반 인가를 신설함".into()
    } else {
        format!("기존 코드에서 감지된 인증 방식({})을 기준으로 토큰 검증과 역할 권한 통제를 표준화함", sanitize_prose_cell(&as_is.auth_signals.join(", ")))
    };
    let doc_09 = format!(
        "# 보안·권한 설계서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 인증, 역할별 권한, 민감정보 보호 및 감사 기록 원칙을 정의함\n\
         - 모든 보호 경로는 기본 거부 원칙을 따르며 서버 API 계층에서 역할과 대상 소유권을 함께 검증함\n\n\
         ## 2. 인증 체계와 접근 통제\n\n\
         - {auth_summary}\n\
         - 비밀키와 데이터베이스 접속 정보는 소스 코드에 두지 않고 운영체제 키 보관소 또는 환경 시크릿으로 주입함\n\n\
         ### 2.1 역할별 권한 기준\n\n\
         | 역할 | 허용 범위 | 통제 기준 |\n|---|---|---|\n\
         | 사용자 | 본인 업무 조회 및 등록·수정 | 로그인 토큰 및 소유권 검증 |\n\
         | 관리자 | 운영 설정, 전체 현황 및 이력 조회 | 관리자 역할 검증 및 감사 기록 필수 |\n\
         | 시스템 | 백그라운드 감사·알림·정합성 점검 | 내부 네트워크 전용 실행 |\n\n\
         ## 3. 감사 기록과 개인정보 보호\n\n\
         - 주요 생성·수정·삭제 요청은 수행 주체, 시각, 대상 식별자를 감사 저장소에 남김\n\
         - 화면 시연본과 로그에는 실제 개인정보를 기록하지 않음\n\n\
         ## 4. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 인증 및 역할 기반 접근 통제 | 2.1 |\n\
         | 감사 기록 및 민감정보 보호 | 3 |\n"
    );

    // 10 시험 계획서
    let mut ts_rows = String::from("| 시나리오 | 대상 기능 | 사전 조건 | 기대 결과 |\n|---|---|---|---|\n");
    for sc in model.get("acceptance").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        ts_rows.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            sanitize_prose_cell(sc.get("title").and_then(Value::as_str).unwrap_or("")),
            sanitize_prose_cell(sc.get("function").and_then(Value::as_str).unwrap_or("")),
            sanitize_prose_cell(sc.get("given").and_then(Value::as_str).unwrap_or("")),
            sanitize_prose_cell(sc.get("then").and_then(Value::as_str).unwrap_or(""))
        ));
    }
    let doc_10 = format!(
        "# 시험 계획서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 리빌드 결과물이 기존 시스템의 핵심 기능을 빠짐없이 재현하고 품질 기준을 충족하는지 검증하는 계획을 정의함\n\n\
         ### 1.1 시험 종류\n\n\
         | 구분 | 목적 | 합격 기준 |\n|---|---|---|\n\
         | 동등성 회귀 시험 | 기존 API 및 데이터 모델과 결과 일치 확인 | 기존 핵심 경로 100% 통과 |\n\
         | 통합 시험 | 프로세스 단위 화면·API·DB 연계 검증 | 정상 및 예외 흐름 오류 0건 |\n\
         | 권한 시험 | 비인가·타인 자원 접근 차단 확인 | 401 및 403 응답 일치 |\n\
         | 호환성 시험 | 휴대폰 및 PC 브라우저 화면 검증 | 레이아웃 넘침 및 콘솔 오류 0건 |\n\
         | 이관 리허설 | 기존 데이터 이관 및 복구 절차 검증 | 건수 및 무결성 100% 일치 |\n\n\
         ## 2. 인수 시험 시나리오\n\n\
         {ts_rows}\n\
         ## 3. 계약 요건과의 대응\n\n\
         | 계약 요건 | 이 문서의 위치 |\n|---|---|\n\
         | 동등성 및 기능 시험 기준 | 1.1, 2 |\n"
    );

    vec![
        DraftFile { path: "design/docs/01-설계-개요.md".into(), content: doc_01 },
        DraftFile { path: "design/docs/02-요구사항-정의서.md".into(), content: doc_02 },
        DraftFile { path: "design/docs/03-기능-정의서.md".into(), content: doc_03 },
        DraftFile { path: "design/docs/04-프로세스-정의서.md".into(), content: doc_04 },
        DraftFile { path: "design/docs/05-화면-정의서.md".into(), content: doc_05 },
        DraftFile { path: "design/docs/06-아키텍처-정의서.md".into(), content: doc_06 },
        DraftFile { path: "design/docs/07-데이터-설계서.md".into(), content: doc_07 },
        DraftFile { path: "design/docs/08-인터페이스-정의서.md".into(), content: doc_08 },
        DraftFile { path: "design/docs/09-보안-권한-설계서.md".into(), content: doc_09 },
        DraftFile { path: "design/docs/10-시험-계획서.md".into(), content: doc_10 },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::{check, docs, prose};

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
        let rep = check::check(&dir.join("design"), check::Options { work: true });
        assert!(rep.passed(), "{:#?}", rep.errors);
        assert_eq!(rep.counts.prose, 10);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyzes_codebase_extracts_docs_and_synthesizes_full_11_doc_rebuild_ssot() {
        let dir = std::env::temp_dir().join(format!("feedev-analyze-rebuild-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("asis/src/app/api/orders")).unwrap();
        fs::create_dir_all(dir.join("asis/src/app/admin/users")).unwrap();
        fs::create_dir_all(dir.join("asis/src/pages")).unwrap();
        fs::write(
            dir.join("asis/package.json"),
            r#"{"dependencies":{"express":"^4","react":"^18","next":"^15","jsonwebtoken":"^9","ioredis":"^5","nodemailer":"^6","bullmq":"^5"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("asis/src/routes.js"),
            "app.get('/api/articles', list);\napp.post('/api/articles', create);\napp.get('/api/admin/users', listUsers);\nconst s = process.env.JWT_SECRET; // TODO rotate\n",
        )
        .unwrap();
        fs::write(
            dir.join("asis/src/app/api/orders/route.ts"),
            "export async function GET() { return null; }\nexport async function POST() { return null; }\n",
        )
        .unwrap();
        fs::write(dir.join("asis/src/app/admin/users/page.tsx"), "export default function AdminUsers() { return null; }").unwrap();
        fs::write(dir.join("asis/src/pages/ArticlePage.tsx"), "export default function ArticlePage() { return null; }").unwrap();
        fs::write(
            dir.join("asis/src/schema.sql"),
            "CREATE TABLE articles (id uuid PRIMARY KEY, slug text NOT NULL, title text NOT NULL);\nCREATE TABLE orders (id uuid PRIMARY KEY, amount int NOT NULL);\n",
        )
        .unwrap();

        let asis = analyze_codebase(&dir.join("asis"));
        assert!(asis.frameworks.contains(&"Express".to_string()) && asis.frameworks.contains(&"React".to_string()) && asis.frameworks.contains(&"Next.js".to_string()));
        assert!(asis.integrations.contains(&"Redis".to_string()) && asis.integrations.contains(&"이메일/SMTP/SES".to_string()));
        assert!(asis.background_jobs.contains(&"비동기 큐 워커".to_string()));
        assert!(asis.endpoints.len() >= 5, "{:?}", asis.endpoints);
        assert_eq!(asis.entities.len(), 2);
        assert!(asis.screens.iter().any(|s| s.app_group == "admin"), "{:?}", asis.screens);
        assert!(!asis.domains.is_empty() && !asis.rebuild_risks.is_empty());

        let rfp = "# 요구사항\n- 사용자는 게시글 목록을 조회한다\n- 로그인한 사용자는 게시글을 작성한다\n- 관리자는 전체 사용자 계정을 관리한다\n\n## 미결 질문\n- 게시글 최대 글자 수는 5000자로 할지?\n\n## 범위 외\n- 소셜 로그인 연동\n";
        let ext = extract_from_document("rfp.md", rfp, 1);
        let draft = synthesize_rebuild_design("콘듀잇 리빌드", &asis, &ext);
        let proj = dir.join("proj");
        for f in &draft.files {
            let full = proj.join(&f.path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, &f.content).unwrap();
        }
        let report = check::check(&proj.join("design"), check::Options { work: true });
        assert!(report.passed(), "합성된 리빌드 초안은 검사를 통과해야 함: {:#?}", report.errors);
        assert_eq!(report.counts.prose, 10, "01~10 문서 10종이 모두 생성되어야 함");
        assert!(report.counts.screens >= 2, "다중 화면이 생성되어야 함: {}", report.counts.screens);
        assert!(report.counts.planned >= 1, "보류/예정 화면이 포함되어야 함");
        assert!(proj.join("design/assets/figures/system.svg").is_file());
        assert!(proj.join("design/assets/figures/data.svg").is_file());
        assert!(proj.join("design/assets/figures/screens.svg").is_file());

        // 11종 문서 구성(01~10 + 11 요구사항 추적표) 검증
        let model: Value = serde_json::from_str(&fs::read_to_string(proj.join("design/model.json")).unwrap()).unwrap();
        let mut prose_docs = Vec::new();
        for entry in fs::read_dir(proj.join("design/docs")).unwrap().flatten() {
            let name = entry.file_name().into_string().unwrap();
            if let Some(no) = prose::prose_no(&name) {
                prose_docs.push(prose::parse_prose(&fs::read_to_string(entry.path()).unwrap(), no));
            }
        }
        let composed = docs::compose_docs(docs::build_docs(&model), &prose_docs);
        assert_eq!(composed.len(), 10);
        let trace_doc = docs::build_trace(&model, &prose_docs);
        assert_eq!(trace_doc.no, "11");
        assert!(!trace_doc.sections[0].rows.is_empty() && !trace_doc.sections[1].rows.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyzes_spring_django_fastapi_sqlmodel_gin_gorm_and_nextjs_reexports() {
        let dir = std::env::temp_dir().join(format!("feedev-multistack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("spring/src/main/java/api")).unwrap();
        fs::create_dir_all(dir.join("django/apps/articles")).unwrap();
        fs::create_dir_all(dir.join("fastapi/app/routes")).unwrap();
        fs::create_dir_all(dir.join("gin/articles")).unwrap();
        fs::create_dir_all(dir.join("next/app/api/auth/[...nextauth]")).unwrap();

        // Spring Boot: class-level @RequestMapping + bare @GetMapping/@PostMapping + method @RequestMapping
        fs::write(
            dir.join("spring/src/main/java/api/CommentsApi.java"),
            r#"@RestController
@RequestMapping(path = "/articles/{slug}/comments")
public class CommentsApi {
  @GetMapping
  public void list() {}
  @PostMapping
  public void create() {}
  @RequestMapping(path = "{id}", method = RequestMethod.DELETE)
  public void remove() {}
}
"#,
        )
        .unwrap();
        let sp = analyze_codebase(&dir.join("spring"));
        assert!(sp.endpoints.iter().any(|e| e.method == "GET" && e.path == "/articles/{slug}/comments"), "{:?}", sp.endpoints);
        assert!(sp.endpoints.iter().any(|e| e.method == "POST" && e.path == "/articles/{slug}/comments"), "{:?}", sp.endpoints);
        assert!(sp.endpoints.iter().any(|e| e.method == "DELETE" && e.path == "/articles/{slug}/comments/{id}"), "{:?}", sp.endpoints);

        // Django + DRF: router.register + url(r'^...') + models.py
        fs::write(
            dir.join("django/apps/articles/urls.py"),
            r#""""
Example: url(r'^$', views.home)
"""
router.register(r'articles', ArticleViewSet)
urlpatterns = [
    url(r'^', include(router.urls)),
    url(r'^articles/(?P<slug>[-\w]+)/favorite/?$', FavoriteView.as_view()),
]
"#,
        )
        .unwrap();
        fs::write(
            dir.join("django/apps/articles/models.py"),
            r#"from django.db import models
class Base(models.Model):
    created_at = models.DateTimeField(auto_now_add=True)
    class Meta:
        abstract = True

class Article(Base):
    slug = models.SlugField(unique=True)
    title = models.CharField(max_length=255)
"#,
        )
        .unwrap();
        let dj = analyze_codebase(&dir.join("django"));
        assert!(dj.endpoints.iter().any(|e| e.method == "GET" && e.path == "/articles"), "{:?}", dj.endpoints);
        assert!(dj.endpoints.iter().any(|e| e.method == "POST" && e.path == "/articles/{slug}/favorite"), "{:?}", dj.endpoints);
        assert_eq!(dj.entities.len(), 1, "{:?}", dj.entities);
        assert_eq!(dj.entities[0].table, "article");
        assert!(dj.entities[0].columns.contains(&"slug".to_string()));

        // FastAPI APIRouter(prefix=...) + SQLModel(table=True) with Base class inheritance
        fs::write(
            dir.join("fastapi/app/routes/items.py"),
            r#"from fastapi import APIRouter
router = APIRouter(prefix="/items", tags=["items"])
@router.get("/")
def list_items(): pass
@router.post("/")
def create_item(): pass
@router.get("/{id}")
def get_item(): pass
"#,
        )
        .unwrap();
        fs::write(
            dir.join("fastapi/app/models.py"),
            r#"class ItemBase(SQLModel):
    title: str
    description: str | None = None

class Item(ItemBase, table=True):
    id: uuid.UUID
    owner_id: uuid.UUID
"#,
        )
        .unwrap();
        let fa = analyze_codebase(&dir.join("fastapi"));
        assert!(fa.endpoints.iter().any(|e| e.method == "GET" && e.path == "/items"), "{:?}", fa.endpoints);
        assert!(fa.endpoints.iter().any(|e| e.method == "GET" && e.path == "/items/{id}"), "{:?}", fa.endpoints);
        assert_eq!(fa.entities.len(), 1, "{:?}", fa.entities);
        assert!(fa.entities[0].columns.contains(&"title".to_string()) && fa.entities[0].columns.contains(&"owner_id".to_string()));

        // Go Gin func prefix + empty path + GORM struct
        fs::write(
            dir.join("gin/articles/routers.go"),
            r#"package articles
func ArticlesRegister(router *gin.RouterGroup) {
    router.GET("/feed", ArticleFeed)
    router.POST("", ArticleCreate)
    router.DELETE("/:slug", ArticleDelete)
}
func TagsAnonymousRegister(router *gin.RouterGroup) {
    router.GET("", TagList)
}
"#,
        )
        .unwrap();
        fs::write(
            dir.join("gin/articles/models.go"),
            r#"package articles
type ArticleModel struct {
    gorm.Model
    Slug string `gorm:"uniqueIndex"`
    AuthorID uint
    Tags []TagModel
}
"#,
        )
        .unwrap();
        let go = analyze_codebase(&dir.join("gin"));
        assert!(go.endpoints.iter().any(|e| e.method == "POST" && e.path == "/articles"), "{:?}", go.endpoints);
        assert!(go.endpoints.iter().any(|e| e.method == "GET" && e.path == "/tags"), "{:?}", go.endpoints);
        assert_eq!(go.entities.len(), 1, "{:?}", go.entities);
        assert_eq!(go.entities[0].table, "article");
        assert!(go.entities[0].columns.contains(&"slug".to_string()) && go.entities[0].columns.contains(&"author_id".to_string()));

        // Next.js App Router re-export + quoted PostgreSQL table DDL
        fs::write(dir.join("next/app/api/auth/[...nextauth]/route.ts"), "export { GET, POST } from 'app/auth';\n").unwrap();
        fs::write(dir.join("next/schema.sql"), "CREATE TABLE IF NOT EXISTS \"user\" (id uuid PRIMARY KEY, email text NOT NULL);\nCREATE TABLE public.\"order\" (id uuid PRIMARY KEY);\n").unwrap();
        let nx = analyze_codebase(&dir.join("next"));
        assert!(nx.endpoints.iter().any(|e| e.method == "GET" && e.path == "/api/auth/{nextauth}"), "{:?}", nx.endpoints);
        assert!(nx.endpoints.iter().any(|e| e.method == "POST" && e.path == "/api/auth/{nextauth}"), "{:?}", nx.endpoints);
        assert!(nx.entities.iter().any(|e| e.table == "user") && nx.entities.iter().any(|e| e.table == "order"), "{:?}", nx.entities);

        let _ = fs::remove_dir_all(&dir);
    }
}
