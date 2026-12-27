//! 설계 원본(model.json)과 화면 시연본이 서로 맞는지, 글로 쓴 설계 문서(docs/)가 형식과 표기 규칙을 지키는지 검사한다.
//! 기존 도구의 `tools/check.mjs`를 옮긴 것이고, 같은 폴더에 대해 같은 오류를 낸다(`tests/node_parity.rs`가 맞춰 본다).
//! 다른 것은 두 가지다.
//!   - 그림을 그림 도구로 다시 그려 비교하지 않는다(그림 정의는 프로젝트마다 다르다). 그림 안의 글자에 내부 표기가 없는지는 본다.
//!   - 기존 도구가 멈추던 모양(목록이 통째로 빠진 원본)과 검토 화면이 열지 못하는 값(없는 화면 폭, 상태가 없는 화면)을 오류로 알린다.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    sync::LazyLock,
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    docs::{self, list, s, strs},
    prose::{self, Block},
};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("정규식")
}

/// 기본 내부 표기 항목 목록(기존 도구와 같은 결과. 프로젝트별 `feedev.json` 으로 덮어쓰거나 더하고 뺄 수 있다).
/// 기존 코드 리빌드 초안은 이 목록을 바꾸지 않고, 초안이 만드는 프로젝트 목록(`design/feedev.json`)에 '역공학'·'정적 분석'과
/// 소스 경로 식(`analyze::REBUILD_LEAK_WORDS`·`analyze::SOURCE_PATH_LEAK`)을 넣는다. 그 목록은 설계 검사, 버전 제목·메모,
/// 처리 결과, 근거 이름 검사에 함께 쓰인다(여기 목록을 바꾸면 기존 도구와 결과가 달라진다)
pub const DEFAULT_LEAK_TERMS: &[&str] = &[
    r"PR ?#",
    r"(?-u:\b)D-[0-9]+(?-u:\b)",
    r"SPEC-[A-Z]",
    r"ADR-[0-9]",
    r"(?-u:\b)G[0-5](?-u:\b)",
    r"(?-u:\b)PRD(?-u:\b)",
    r"(?-u:\b)NFR-",
    r"(?-u:\b)FR-[A-Z]",
    r"RFP-",
    r"대표님",
    r"SCR-[PDA]-",
    r"(?-u:\b)TB-[0-9]",
    r"(?-u:\b)P[0-3](?-u:\b)",
    r"(?-u:\b)Q-[0-9]",
    r"(?-u:\b)AC-[0-9]",
    r"REQ-",
    r"(?-u:\b)BR-[0-9]",
    r"EST-",
    r"사전 작업",
    r"선투입",
    r"스파이크",
    r"(?-u:\b)AI(?-u:\b)",
    r"Claude",
    r"GPT",
    r"Codex",
    r"LLM",
    r"에이전트",
    r"WABS",
    r"위니버스",
];

pub const DEFAULT_EXPORT_LEAK_TERMS: &[&str] = &[r"구현됨", r"이미 구현", r"작업 브랜치"];

/// 도구가 설명 대신 지어 넣던 문구(작업 방식을 적은 말). 내부 표기 목록과 따로 두어 기존 도구(Node)와 같은 결과를 지킨다.
/// 백엔드 API 모드가 예전에 '실호출 응답에서 감지된 항목', '백엔드 모드에서 추가한 데이터 모델'을 원본에 썼다
pub const TOOL_PHRASES: &[&str] = &[r"응답에서 감지된 항목", r"백엔드 모드에서 추가한"];

/// 회의에서 보이는 글에 남으면 안 되는 표기(기본)
static LEAK: LazyLock<Regex> = LazyLock::new(|| re(&DEFAULT_LEAK_TERMS.join("|")));
static TOOL_PHRASE: LazyLock<Regex> = LazyLock::new(|| re(&TOOL_PHRASES.join("|")));
/// 내보내는 문서에서 더 보는 표기(진행 상황을 적은 말)
static LEAK_EXPORT: LazyLock<Regex> = LazyLock::new(|| re(&DEFAULT_EXPORT_LEAK_TERMS.join("|")));

/// 프로젝트별 검사 설정(`design/feedev.json` 또는 `<프로젝트>/feedev.json`).
/// 파일이 없으면 기본 규칙을 그대로 쓴다(기존 버전과의 일치를 지키기 위함).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckConfig {
    /// `default`: 기본 목록 + `extraLeaks` - `ignoreLeaks`. `custom`: `leaks` 목록만 쓴다
    pub leak_mode: String,
    /// `leakMode: "custom"` 일 때 쓰는 내부 표기(정규식 또는 낱말)
    pub leaks: Vec<String>,
    /// 기본 목록에 더할 프로젝트 고유 내부 표기(정규식 또는 낱말)
    pub extra_leaks: Vec<String>,
    /// 기본 목록에서 뺄 표기(정확히 같은 항목이나 낱말)
    pub ignore_leaks: Vec<String>,
    /// 내보내기에서 추가로 막을 진행 표기
    pub extra_export_leaks: Vec<String>,
}

/// 적용할 내부 표기 검사 규칙
#[derive(Debug, Clone)]
pub struct CheckPolicy {
    leak: Option<Regex>,
    export_leak: Option<Regex>,
    pub config_errors: Vec<String>,
}

impl Default for CheckPolicy {
    fn default() -> Self {
        Self { leak: Some(LEAK.clone()), export_leak: Some(LEAK_EXPORT.clone()), config_errors: Vec::new() }
    }
}

fn compile_alternation(patterns: &[String], label: &str, errors: &mut Vec<String>) -> Option<Regex> {
    let mut valid = Vec::new();
    for p in patterns {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if let Err(err) = Regex::new(p) {
            errors.push(format!("feedev.json: {label} 패턴 '{p}' 오류({err})"));
        } else {
            valid.push(format!("(?:{p})"));
        }
    }
    if valid.is_empty() {
        return None;
    }
    match Regex::new(&valid.join("|")) {
        Ok(r) => Some(r),
        Err(err) => {
            errors.push(format!("feedev.json: {label} 정규식 결합 오류({err})"));
            None
        }
    }
}

impl CheckPolicy {
    pub fn from_config(cfg: &CheckConfig) -> Self {
        let mut errors = Vec::new();
        let mode = if cfg.leak_mode.is_empty() { "default" } else { cfg.leak_mode.as_str() };
        let leak_patterns: Vec<String> = match mode {
            "custom" => cfg.leaks.clone(),
            "default" => {
                let ignore: HashSet<&str> = cfg.ignore_leaks.iter().map(|s| s.trim()).collect();
                let mut list: Vec<String> = DEFAULT_LEAK_TERMS
                    .iter()
                    .filter(|term| {
                        let plain = term.replace("(?-u:\\b)", "");
                        !ignore.contains(**term) && !ignore.contains(plain.as_str())
                    })
                    .map(|s| s.to_string())
                    .collect();
                list.extend(cfg.extra_leaks.iter().cloned());
                list
            }
            other => {
                errors.push(format!("feedev.json: leakMode 는 'default' 또는 'custom' 이어야 함(지금 '{other}')"));
                DEFAULT_LEAK_TERMS.iter().map(|s| s.to_string()).collect()
            }
        };
        let mut export_patterns: Vec<String> = DEFAULT_EXPORT_LEAK_TERMS.iter().map(|s| s.to_string()).collect();
        export_patterns.extend(cfg.extra_export_leaks.iter().cloned());
        let leak = if mode == "default" && cfg.extra_leaks.is_empty() && cfg.ignore_leaks.is_empty() && errors.is_empty() {
            Some(LEAK.clone())
        } else {
            compile_alternation(&leak_patterns, "leaks", &mut errors)
        };
        let export_leak = if cfg.extra_export_leaks.is_empty() {
            Some(LEAK_EXPORT.clone())
        } else {
            compile_alternation(&export_patterns, "extraExportLeaks", &mut errors)
        };
        Self { leak, export_leak, config_errors: errors }
    }

    /// 설계 폴더(`design/` 또는 `versions/vX.Y/`)에서 `feedev.json` 을 읽어 규칙을 만든다.
    /// 없으면 상위 폴더(및 `versions/<v>` 의 프로젝트 루트)의 `feedev.json` 도 찾고, 없으면 기본 규칙을 쓴다.
    pub fn load(base: &Path) -> Self {
        let grandparent = base
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("versions"))
            .and_then(|p| p.parent())
            .map(|p| p.join("feedev.json"));
        let candidate = [Some(base.join("feedev.json")), base.parent().map(|p| p.join("feedev.json")), grandparent]
            .into_iter()
            .flatten()
            .find(|p| p.is_file());
        let Some(file) = candidate else { return Self::default() };
        match fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<CheckConfig>(&t).map_err(|e| e.to_string())) {
            Ok(cfg) => Self::from_config(&cfg),
            Err(err) => Self { config_errors: vec![format!("feedev.json: 읽지 못함({err})")], ..Self::default() },
        }
    }

    pub fn leak_in<'a>(&self, line: &'a str) -> Option<&'a str> {
        self.leak.as_ref()?.find(line).map(|m| m.as_str())
    }

    /// 회의에 보이는 글 한 줄에서 검사가 '내부 표기'로 잡는 첫 글자(내부 표기 목록, 도구가 지어 넣던 설명).
    /// 서버가 원본에 글을 넣기 전에 검사에 걸릴지 미리 본다
    pub fn visible_text_hit<'a>(&self, line: &'a str) -> Option<&'a str> {
        self.leak_in(line).or_else(|| TOOL_PHRASE.find(line).map(|m| m.as_str()))
    }

    pub fn export_leak_in<'a>(&self, line: &'a str) -> Option<&'a str> {
        match (self.leak.as_ref().and_then(|r| r.find(line)), self.export_leak.as_ref().and_then(|r| r.find(line))) {
            (Some(a), Some(b)) => Some(if b.start() < a.start() { b.as_str() } else { a.as_str() }),
            (a, b) => a.or(b).map(|m| m.as_str()),
        }
    }
}
/// 외부 문서에 쓰지 않는 표기: 화살표, 줄표, HTML 꼬리표
static STYLE: LazyLock<Regex> = LazyLock::new(|| re(r"→|->|=>|—|–|<[a-zA-Z!/]"));
static RID: LazyLock<Regex> = LazyLock::new(|| re(r#"data-rid="([^"]+)""#));
static STATE: LazyLock<Regex> = LazyLock::new(|| re(r#"class="state" data-state="([^"]+)""#));
static EMIT: LazyLock<Regex> = LazyLock::new(|| re(r"Demo\.emit\('([^']+)'\)"));
static ERROR_STATE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)<section class="state" data-state="(error|failed)"[^>]*>.*?</section>"#));
static STATE_LINK: LazyLock<Regex> = LazyLock::new(|| re(r#"data-state-link="([a-z-]+)""#));

const RULE_STATUSES: [&str; 3] = ["계약", "기본안", "설계 기준"];
const PLAN_STATUSES: [&str; 2] = ["예정", "보류"];
const WIDTHS: [&str; 2] = ["phone", "pc"];
const MIN_DESC: usize = 10;
/// 설계 원본에서 뽑는 문서의 번호. 이 번호의 글은 뽑은 표와 합쳐진다(`@표` 자리)
const FROM_MODEL: [&str; 5] = ["02", "03", "04", "05", "08"];
const LISTS: [&str; 10] = ["apps", "requirements", "functions", "rules", "processes", "interfaces", "services", "resources", "actions", "screens"];

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// 작업본(`design/`)을 검사한다. 요구사항 추적표가 빈칸 없이 뽑히는지까지 본다(이전 버전에는 대응 표가 없는 문서가 있다)
    pub work: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub screens: usize,
    pub planned: usize,
    pub elements: usize,
    pub functions: usize,
    pub rules: usize,
    pub interfaces: usize,
    pub actions: usize,
    pub prose: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Report {
    pub errors: Vec<String>,
    pub counts: Counts,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.errors.is_empty()
    }
    /// 기존 도구가 마지막에 찍던 한 줄
    pub fn summary(&self) -> String {
        if !self.passed() {
            return format!("검사 실패 {}건", self.errors.len());
        }
        let c = &self.counts;
        let planned = if c.planned > 0 { format!(" (목록에만 있는 화면 {})", c.planned) } else { String::new() };
        let prose = if c.prose > 0 { format!(" · 글 문서 {}", c.prose) } else { String::new() };
        format!("검사 통과: 화면 {}{planned} · 화면 항목 {} · 기능 {} · 동작 조건 {} · 인터페이스 {} · 동작 {}{prose}", c.screens, c.elements, c.functions, c.rules, c.interfaces, c.actions)
    }
}

/// `internal` 키를 어느 깊이에서든 뺀다. 회의용 보기와 내보내기가 같은 것을 쓴다
pub fn strip_internal(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(strip_internal).collect()),
        Value::Object(map) => Value::Object(map.iter().filter(|(k, _)| k.as_str() != "internal").map(|(k, v)| (k.clone(), strip_internal(v))).collect()),
        other => other.clone(),
    }
}

/// 기존 코드 파일로 보는 확장자(서버 코드, 화면 틀, 설정·DDL)
const LEGACY_CODE_EXTS: &[&str] = &[
    "java", "kt", "kts", "scala", "groovy", "py", "rb", "php", "cs", "vb", "go", "rs", "js", "jsx", "mjs", "cjs", "ts", "tsx", "vue", "svelte", "jsp", "jspx", "html", "htm", "xhtml", "ftl",
    "vm", "hbs", "ejs", "erb", "twig", "cshtml", "aspx", "ascx", "xml", "sql", "properties", "yml", "yaml", "gradle",
];

/// 기존 코드의 파일 경로로 보이는 낱말인지(`src/main/java/com/acme/OrderController.java`, `routes/orders.js:12`, `(templates\list.html)`).
/// 폴더 구분(`/`·`\`)이 있고 코드·화면 틀·설정 파일 확장자로 끝나는 한 낱말이다.
/// 설계 폴더의 시연 화면·자산(`screens/…`, `assets/…`)과 웹 주소는 경로로 보지 않는다
pub fn is_code_path(word: &str) -> bool {
    code_file_word(word, false)
}

/// `is_code_path` 와 같고, `bare` 이면 폴더 없는 파일 이름(`app.js`, `schema.sql`)도 코드 파일로 본다.
/// 폴더 없는 이름은 `Node.js` 같은 제품 이름과 헷갈리므로 칸 전체가 그 낱말 하나일 때만 쓴다
fn code_file_word(word: &str, bare: bool) -> bool {
    let w = word.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | '`' | '\'' | '"'));
    let w = match w.rsplit_once(':') {
        Some((head, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => w,
    };
    let foldered = w.contains('/') || w.contains('\\');
    if !(foldered || bare) || w.contains("://") || w.starts_with("screens/") || w.starts_with("assets/") {
        return false;
    }
    let name = w.rsplit(['/', '\\']).next().unwrap_or("");
    name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && LEGACY_CODE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// 회의용 보기와 내보내기로 내보낼 원본에서 기존 코드의 소스 경로를 뺀다(`strip_internal` 뒤에 쓴다).
/// 지금 초안은 경로를 내부 메모(`internal`)에만 두지만, 이미 만든 버전(versions/, 고치지 않음)에는 예전 초안이 보이는 칸에 적은
/// 경로가 남아 있다. 그래서 보일 때 거른다:
/// - 화면(·보류 화면)의 `asIsSource`, 인터페이스 `asIs` 의 `file`·`source`(글 한 줄로 적은 `asIs` 는 경로만 떼어 낼 수 없어 통째로 뺀다)
/// - 요구사항 출처(`source`)가 코드 파일 경로면 '기존 시스템'으로 바꾼다(문서의 '출처' 칸에 나온다)
/// - 데이터 모델 설명(`desc`)에 든 코드 파일 경로는 뺀다(`기존 코드 src/main/resources/schema.sql 에서 추출한 데이터 모델` → `기존 코드에서 추출한 데이터 모델`)
///
/// 기존 API 의 방식·경로와 처리 방침(`disposition`)은 남긴다. 설계 검사는 이것을 쓰지 않는다(보이는 칸의 경로는 검사가 알려야 고친다)
pub fn strip_legacy_paths(mut model: Value) -> Value {
    fn objects<'a>(model: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut serde_json::Map<String, Value>> {
        model.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut)
    }
    for key in ["screens", "planned"] {
        for screen in objects(&mut model, key) {
            screen.remove("asIsSource");
        }
    }
    for itf in objects(&mut model, "interfaces") {
        match itf.get_mut("asIs") {
            Some(Value::Object(as_is)) => {
                as_is.remove("file");
                as_is.remove("source");
            }
            Some(Value::String(_)) => {
                itf.remove("asIs");
            }
            _ => {}
        }
    }
    // 예전 초안은 기존 API 가 있던 코드 파일을 출처 칸에 그대로 적었다(폴더 없는 `app.js` 도 있다)
    let code_source = |source: &str| {
        let words: Vec<&str> = source.split_whitespace().collect();
        match words.as_slice() {
            [one] => code_file_word(one, true),
            many => many.iter().any(|w| is_code_path(w)),
        }
    };
    for req in objects(&mut model, "requirements") {
        if req.get("source").and_then(Value::as_str).is_some_and(code_source) {
            req.insert("source".into(), Value::String("기존 시스템".into()));
        }
    }
    for ent in objects(&mut model, "entities") {
        let Some(desc) = ent.get("desc").and_then(Value::as_str) else { continue };
        // 예전 초안의 글 꼴: `기존 코드 <파일> 에서 추출한 데이터 모델`
        let old_form = desc.strip_prefix("기존 코드 ").and_then(|rest| rest.strip_suffix(" 에서 추출한 데이터 모델")).is_some_and(|file| !file.contains(char::is_whitespace));
        let kept = if old_form {
            "기존 코드에서 추출한 데이터 모델".to_string()
        } else if desc.split_whitespace().any(is_code_path) {
            desc.split_whitespace().filter(|w| !is_code_path(w)).collect::<Vec<_>>().join(" ")
        } else {
            continue;
        };
        ent.insert("desc".into(), Value::String(kept));
    }
    model
}

/// 기존 도구가 `JSON.stringify(값, null, 1)` 로 만들던 글. 행 번호가 같아야 오류가 같은 자리를 가리킨다
fn stringify_one_space(value: &Value) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
    value.serialize(&mut ser).expect("JSON 쓰기");
    String::from_utf8(out).expect("JSON 은 UTF-8")
}

/// 글에서 처음 나오는 내부 표기
pub fn leak_in(line: &str) -> Option<&str> {
    LEAK.find(line).map(|m| m.as_str())
}
/// 내보내는 글에서 처음 나오는 내부 표기(진행 상황을 적은 말까지)
pub fn export_leak_in(line: &str) -> Option<&str> {
    match (LEAK.find(line), LEAK_EXPORT.find(line)) {
        (Some(a), Some(b)) => Some(if b.start() < a.start() { b.as_str() } else { a.as_str() }),
        (a, b) => a.or(b).map(|m| m.as_str()),
    }
}

struct Checker {
    errors: Vec<String>,
    policy: CheckPolicy,
}

impl Checker {
    fn fail(&mut self, message: impl Into<String>) {
        self.errors.push(message.into());
    }
    /// 가리킨 번호가 그 목록에 있어야 한다. 가리키지 않았으면(없거나 null) 넘어간다
    fn need(&mut self, set: &HashSet<&str>, id: Option<&Value>, place: &str) {
        match id {
            None | Some(Value::Null) => {}
            Some(Value::String(id)) if set.contains(id.as_str()) => {}
            Some(Value::String(id)) => self.fail(format!("{place}: 없는 번호 {id}")),
            Some(other) => self.fail(format!("{place}: 없는 번호 {other}")),
        }
    }
    /// 설명이 빠진 항목은 통과시키지 않는다. 화면을 만들 때 맥락을 함께 쓰게 하기 위해서다
    fn filled(&mut self, item: &Value, fields: &[&str], place: &str) {
        for field in fields {
            if item.get(*field).and_then(Value::as_str).is_none_or(|v| v.trim().is_empty()) {
                self.fail(format!("{place}: '{field}' 가 비어 있음"));
            }
        }
    }
    /// 설명이 이름을 되풀이하거나 너무 짧으면 맥락이 아니다
    fn meaningful(&mut self, item: &Value, desc: &str, name: &str, place: &str) {
        let (Some(desc), Some(name)) = (item.get(desc).and_then(Value::as_str), item.get(name).and_then(Value::as_str)) else { return };
        let d = desc.trim();
        if d == name.trim() {
            self.fail(format!("{place}: 설명이 이름과 같음"));
        } else if d.encode_utf16().count() < MIN_DESC {
            self.fail(format!("{place}: 설명이 너무 짧음({MIN_DESC}자 이상)"));
        }
    }
    fn scan(&mut self, name: &str, text: &str) {
        for (i, line) in text.split('\n').enumerate() {
            if let Some(hit) = self.policy.leak_in(line) {
                self.fail(format!("{name}:{}: 내부 표기 '{hit}'", i + 1));
            } else if let Some(hit) = TOOL_PHRASE.find(line) {
                self.fail(format!("{name}:{}: 내부 표기(도구가 지어 넣은 설명) '{}'", i + 1, hit.as_str()));
            }
        }
    }
}

fn steps_of(process: &Value) -> &[Value] {
    list(process, "steps")
}

fn ids(items: &[Value]) -> HashSet<&str> {
    items.iter().map(|x| s(x, "id")).collect()
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).map(|entries| entries.flatten().filter(|e| e.path().is_file()).filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
    names.sort();
    names
}

fn read_lossy(path: &Path) -> String {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
}

/// 설계 폴더(`design/` 또는 `versions/<버전>/`)를 검사한다
pub fn check(base: &Path, options: Options) -> Report {
    let policy = CheckPolicy::load(base);
    check_with_policy(base, options, policy)
}

/// 정해 둔 내부 표기 규칙으로 설계 폴더를 검사한다
pub fn check_with_policy(base: &Path, options: Options, policy: CheckPolicy) -> Report {
    let errors = policy.config_errors.clone();
    let mut c = Checker { errors, policy };
    let model: Value = match fs::read_to_string(base.join("model.json")).map_err(|e| e.to_string()).and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string())) {
        Ok(model) => model,
        Err(err) => {
            c.fail(format!("model.json: 읽지 못함({err})"));
            return Report { errors: c.errors, counts: Counts::default() };
        }
    };
    for key in LISTS {
        if !model.get(key).is_some_and(Value::is_array) {
            c.fail(format!("model.json: '{key}' 목록이 없음"));
        }
    }

    let requirements = list(&model, "requirements");
    let functions = list(&model, "functions");
    let rules = list(&model, "rules");
    let interfaces = list(&model, "interfaces");
    let actions = list(&model, "actions");
    let screens = list(&model, "screens");
    let planned = list(&model, "planned");
    let processes = list(&model, "processes");
    let elements: Vec<&Value> = screens.iter().flat_map(|sc| list(sc, "elements")).collect();

    let requirement_ids = ids(requirements);
    let function_ids = ids(functions);
    let rule_ids = ids(rules);
    let interface_ids = ids(interfaces);
    let action_ids = ids(actions);
    let screen_ids = ids(screens);
    // 확장 구현 계약의 엔티티. 원본에 목록이 없으면 비어 있어, 엔티티를 가리키는 인터페이스는 모두 오류가 된다
    let entity_ids = ids(list(&model, "entities"));
    let app_ids = ids(list(&model, "apps"));
    let service_nodes: Vec<String> = list(&model, "services").iter().map(|sv| format!("svc:{}", s(sv, "id"))).collect();
    let nodes: HashSet<&str> = list(&model, "resources").iter().map(|r| s(r, "id")).chain(service_nodes.iter().map(String::as_str)).collect();

    // 번호 중복
    let all_screens: Vec<&Value> = screens.iter().chain(planned).collect();
    let groups: [(&str, Vec<&Value>); 7] = [
        ("requirements", requirements.iter().collect()),
        ("functions", functions.iter().collect()),
        ("rules", rules.iter().collect()),
        ("interfaces", interfaces.iter().collect()),
        ("actions", actions.iter().collect()),
        ("screens", all_screens),
        ("elements", elements.clone()),
    ];
    for (name, items) in &groups {
        let mut seen = HashSet::new();
        for item in items {
            if !seen.insert(s(item, "id")) {
                c.fail(format!("{name}: 번호 중복 {}", s(item, "id")));
            }
        }
    }

    // 원본 안의 참조
    for f in functions {
        for r in list(f, "requirements") {
            c.need(&requirement_ids, Some(r), s(f, "id"));
        }
    }
    for i in interfaces {
        c.need(&function_ids, i.get("function"), s(i, "id"));
        let service = format!("svc:{}", i.get("service").and_then(Value::as_str).unwrap_or("undefined"));
        if !nodes.contains(service.as_str()) {
            c.fail(format!("{}: 없는 번호 {service}", s(i, "id")));
        }
        // 인터페이스가 다루는 엔티티는 원본 entities 에 있어야 한다. 없는 번호는 백엔드 모드에서 말없이 빠지고 경로로 짐작한 엔티티가 대신 쓰인다
        for e in list(i, "entities") {
            c.need(&entity_ids, Some(e), s(i, "id"));
        }
    }
    // 화면이 없는 단계(시스템이 하는 처리)는 그 처리가 들어 있는 호출 흐름(actions)이나, 그 기능을 보이는 화면 항목이 있어야 한다.
    // 검토 화면이 그 단계를 눌렀을 때 무엇을 하는지 보여 줄 수 있게 하기 위함이다.
    let element_functions: HashSet<&str> = elements.iter().map(|e| s(e, "function")).filter(|f| !f.is_empty()).collect();
    for p in processes {
        for st in steps_of(p) {
            let id = s(st, "id");
            c.need(&screen_ids, st.get("screen"), id);
            for f in list(st, "functions") {
                c.need(&function_ids, Some(f), id);
            }
            for a in list(st, "actions") {
                c.need(&action_ids, Some(a), id);
            }
            let has_screen = !s(st, "screen").is_empty();
            if has_screen && st.get("actions").is_some_and(|a| !a.is_null()) {
                c.fail(format!("{id}: 화면이 있는 단계에는 actions를 적지 않음(화면의 동작으로 보임)"));
            }
            if !has_screen && list(st, "actions").is_empty() && !strs(st, "functions").iter().any(|f| element_functions.contains(f)) {
                c.fail(format!("{id}: 화면이 없는 단계에 호출 흐름(actions)도, 그 기능을 보이는 화면 항목도 없음"));
            }
        }
    }
    for a in actions {
        let id = s(a, "id");
        c.need(&function_ids, a.get("function"), id);
        c.need(&interface_ids, a.get("interface"), id);
        for (i, st) in list(a, "steps").iter().enumerate() {
            let place = format!("{id} {}단계", i + 1);
            c.need(&nodes, st.get("node"), &place);
            for w in list(st, "with") {
                c.need(&nodes, Some(w), &place);
            }
            for r in list(st, "rules") {
                c.need(&rule_ids, Some(r), &place);
            }
        }
    }
    // 화면 항목의 data: 그 항목에 보이는 데이터를 가져오는 동작(번호 하나 또는 목록). 백엔드 API 모드가 그 동작의 인터페이스에 데이터 영역으로 잇는다.
    // 적지 않으면 기능·결과 글로 짐작하므로 넣지 않아도 된다. 빈 목록은 '어느 인터페이스의 데이터도 보이지 않음'이다.
    // 그 화면이 부르지 않는 인터페이스의 것은 백엔드 API 모드가 이을 곳이 없어 말없이 빠지므로 여기서 알린다
    let interface_of: HashMap<&str, &str> = actions.iter().map(|a| (s(a, "id"), s(a, "interface"))).collect();
    for sc in screens {
        let called: HashSet<&str> = list(sc, "elements").iter().map(|e| s(e, "action")).chain([s(sc, "onLoad")]).filter_map(|aid| interface_of.get(aid).copied()).collect();
        for e in list(sc, "elements") {
            let Some(data) = e.get("data") else { continue };
            let eid = s(e, "id");
            let named = |v: &Value| v.as_str().is_some_and(|id| !id.trim().is_empty());
            let ids: Vec<&str> = match data {
                Value::String(id) if named(data) => vec![id.as_str()],
                Value::Array(items) if items.iter().all(named) => items.iter().filter_map(Value::as_str).collect(),
                _ => {
                    c.fail(format!("{eid}: data 는 동작 번호(글자)나 동작 번호 목록이어야 함"));
                    continue;
                }
            };
            for aid in ids {
                match interface_of.get(aid).copied() {
                    None => c.fail(format!("{eid}: data 에 없는 동작 {aid}")),
                    Some("") => c.fail(format!("{eid}: data 에 인터페이스가 없는 동작 {aid}")),
                    Some(iid) if !called.contains(iid) => {
                        c.fail(format!("{eid}: data 에 이 화면이 부르지 않는 인터페이스의 동작 {aid}(화면 진입 동작이나 화면 항목의 동작이 부르는 인터페이스의 것만 적으십시오. 앞 화면에서 받아 온 값이면 [] 로 두십시오)"))
                    }
                    Some(_) => {}
                }
            }
        }
    }

    // 빈 설명
    for r in requirements {
        c.filled(r, &["text", "source"], s(r, "id"));
    }
    for f in functions {
        c.filled(f, &["name", "actor"], s(f, "id"));
        if list(f, "requirements").is_empty() {
            c.fail(format!("{}: 연결된 요구사항이 없는 기능", s(f, "id")));
        }
    }
    for r in rules {
        c.filled(r, &["name", "text"], s(r, "id"));
        if !RULE_STATUSES.contains(&s(r, "status")) {
            c.fail(format!("{}: 구분은 {} 중 하나여야 함", s(r, "id"), RULE_STATUSES.join(", ")));
        }
        if s(r, "status") == "기본안" {
            c.filled(r, &["ask"], s(r, "id"));
        }
    }
    for i in interfaces {
        c.filled(i, &["name", "method", "path", "service", "function"], s(i, "id"));
    }
    for p in processes {
        for st in steps_of(p) {
            c.filled(st, &["actor", "text"], s(st, "id"));
        }
    }
    let is_system = |a: &Value| a.get("system").is_some_and(|v| v.as_bool().unwrap_or(!v.is_null()));
    for a in actions {
        let id = s(a, "id");
        // access: 누가 무엇에 대해 부를 수 있는지. 조회뿐 아니라 바꾸는 동작마다 대상에 대한 권한을 적게 한다.
        c.filled(a, &["label", "trigger", "result", "access"], id);
        if !is_system(a) && s(a, "interface").is_empty() {
            c.fail(format!("{id}: 인터페이스가 없는 동작(주기 실행이면 system: true)"));
        }
        if list(a, "steps").is_empty() {
            c.fail(format!("{id}: 호출 단계가 없음"));
        }
        for (i, st) in list(a, "steps").iter().enumerate() {
            c.filled(st, &["text"], &format!("{id} {}단계", i + 1));
        }
    }
    for sc in screens {
        let id = s(sc, "id");
        c.filled(sc, &["title", "desc"], id);
        for key in ["states", "elements"] {
            if !sc.get(key).is_some_and(Value::is_array) {
                c.fail(format!("{id}: '{key}' 목록이 없음"));
            }
        }
        for st in list(sc, "states") {
            c.filled(st, &["label"], &format!("{id} 상태 {}", s(st, "id")));
        }
        for e in list(sc, "elements") {
            c.filled(e, &["label", "type", "desc"], s(e, "id"));
        }
    }
    for sc in screens {
        c.need(&app_ids, sc.get("app"), s(sc, "id"));
        c.meaningful(sc, "desc", "title", s(sc, "id"));
        for e in list(sc, "elements") {
            c.meaningful(e, "desc", "label", s(e, "id"));
        }
    }

    // 아직 만들지 않은 화면(화면 목록에만 있는 것). 무엇을 하는 화면인지는 적혀 있어야 한다.
    for sc in planned {
        let id = s(sc, "id");
        c.need(&app_ids, sc.get("app"), id);
        c.filled(sc, &["title", "desc"], id);
        c.meaningful(sc, "desc", "title", id);
        if !PLAN_STATUSES.contains(&s(sc, "status")) {
            c.fail(format!("{id}: 예정 화면의 구분은 {} 중 하나여야 함", PLAN_STATUSES.join(", ")));
        }
        if s(sc, "status") == "보류" {
            c.filled(sc, &["ask"], id);
        }
    }

    // 어디에도 연결되지 않은 항목은 통과시키지 않는다. 연결이 없으면 그 설명이 어느 화면·동작의 맥락인지 알 수 없다.
    let used_requirements: HashSet<&str> = functions.iter().flat_map(|f| strs(f, "requirements")).collect();
    for r in requirements {
        if !used_requirements.contains(s(r, "id")) {
            c.fail(format!("{}: 연결된 기능이 없는 요구사항", s(r, "id")));
        }
    }
    let used_functions: HashSet<&str> = elements
        .iter()
        .map(|e| s(e, "function"))
        .chain(interfaces.iter().map(|i| s(i, "function")))
        .chain(actions.iter().map(|a| s(a, "function")))
        .chain(processes.iter().flat_map(|p| steps_of(p).iter().flat_map(|st| strs(st, "functions"))))
        .collect();
    for f in functions {
        if !used_functions.contains(s(f, "id")) {
            c.fail(format!("{}: 화면 항목·인터페이스·프로세스 어디에도 연결되지 않은 기능", s(f, "id")));
        }
    }
    let used_rules: HashSet<&str> = elements.iter().flat_map(|e| strs(e, "rules")).chain(actions.iter().flat_map(|a| list(a, "steps").iter().flat_map(|st| strs(st, "rules")))).collect();
    for r in rules {
        if !used_rules.contains(s(r, "id")) {
            c.fail(format!("{}: 화면 항목·호출 단계 어디에도 연결되지 않은 동작 조건", s(r, "id")));
        }
    }
    let used_interfaces: HashSet<&str> = actions.iter().map(|a| s(a, "interface")).collect();
    for i in interfaces {
        if !used_interfaces.contains(s(i, "id")) {
            c.fail(format!("{}: 쓰는 동작이 없는 인터페이스", s(i, "id")));
        }
    }
    // 사용자가 화면에서 일으키지 않는 동작(주기 실행 등)은 system: true 로 적는다.
    let used_actions: HashSet<&str> = screens.iter().map(|sc| s(sc, "onLoad")).chain(elements.iter().map(|e| s(e, "action"))).collect();
    for a in actions {
        if !is_system(a) && !used_actions.contains(s(a, "id")) {
            c.fail(format!("{}: 부르는 화면이 없는 동작(주기 실행이면 system: true)", s(a, "id")));
        }
    }

    // 화면 파일과의 대조
    for sc in screens {
        let id = s(sc, "id");
        let file = base.join(s(sc, "file"));
        if s(sc, "file").is_empty() || !file.is_file() {
            c.fail(format!("{id}: 화면 파일 없음 {}", s(sc, "file")));
            continue;
        }
        let html = read_lossy(&file);
        if !html.contains(&format!("data-screen=\"{id}\"")) {
            c.fail(format!("{id}: 화면 파일의 data-screen 이 다름"));
        }
        let in_file: HashSet<&str> = RID.captures_iter(&html).map(|m| m.get(1).unwrap().as_str()).collect();
        let in_model: HashSet<&str> = list(sc, "elements").iter().map(|e| s(e, "id")).collect();
        for rid in in_model.difference(&in_file) {
            c.fail(format!("{id}: 화면에 표식이 없는 항목 {rid}"));
        }
        for rid in in_file.difference(&in_model) {
            c.fail(format!("{id}: 원본에 없는 화면 표식 {rid}"));
        }
        let states_in_file: HashSet<&str> = STATE.captures_iter(&html).map(|m| m.get(1).unwrap().as_str()).collect();
        let states_in_model: HashSet<&str> = list(sc, "states").iter().map(|st| s(st, "id")).collect();
        for st in list(sc, "states") {
            if !states_in_file.contains(s(st, "id")) {
                c.fail(format!("{id}: 화면에 없는 상태 {}", s(st, "id")));
            }
        }
        for st in states_in_file.difference(&states_in_model) {
            c.fail(format!("{id}: 원본에 없는 상태 {st}"));
        }
        let emitted: HashSet<&str> = EMIT.captures_iter(&html).map(|m| m.get(1).unwrap().as_str()).collect();
        for action in &emitted {
            if !action_ids.contains(action) {
                c.fail(format!("{id}: 원본에 없는 동작 {action}"));
            }
        }
        let on_load = s(sc, "onLoad");
        if !on_load.is_empty() && !emitted.contains(on_load) {
            c.fail(format!("{id}: 화면 진입 동작 {on_load} 을 알리지 않음"));
        }
        for e in list(sc, "elements") {
            let eid = s(e, "id");
            c.need(&function_ids, e.get("function"), eid);
            for r in list(e, "rules") {
                c.need(&rule_ids, Some(r), eid);
            }
            let action = s(e, "action");
            if !action.is_empty() {
                if !action_ids.contains(action) {
                    c.fail(format!("{eid}: 없는 동작 {action}"));
                } else if !emitted.contains(action) {
                    c.fail(format!("{eid}: 화면이 동작 {action} 을 알리지 않음"));
                }
            }
        }
    }

    // 확장 구현 계약(entities, acceptance)이 선언된 경우에만 참조 무결성을 함께 확인한다(기존 모델과 100% 호환)
    let entities = list(&model, "entities");
    let acceptance = list(&model, "acceptance");
    if !entities.is_empty() || !acceptance.is_empty() {
        let req_ids: HashSet<&str> = requirements.iter().map(|r| s(r, "id")).collect();
        if !entities.is_empty() {
            let mut ent_ids = HashSet::new();
            for ent in entities {
                let eid = s(ent, "id");
                if eid.is_empty() || !ent_ids.insert(eid) {
                    c.fail(format!("entities: 번호가 비어 있거나 겹침 {eid}"));
                }
                if s(ent, "table").is_empty() && s(ent, "name").is_empty() {
                    c.fail(format!("{eid}: 테이블 이름(table) 또는 엔티티 이름(name)이 비어 있음"));
                }
                if list(ent, "columns").is_empty() {
                    c.fail(format!("{eid}: 컬럼(columns)이 하나도 없음"));
                }
                for rq in list(ent, "requirements") {
                    c.need(&req_ids, Some(rq), eid);
                }
            }
        }
        if !acceptance.is_empty() {
            let mut ts_ids = HashSet::new();
            for sc in acceptance {
                let sid = s(sc, "id");
                if sid.is_empty() || !ts_ids.insert(sid) {
                    c.fail(format!("acceptance: 번호가 비어 있거나 겹침 {sid}"));
                }
                if !s(sc, "requirement").is_empty() {
                    c.need(&req_ids, sc.get("requirement"), sid);
                }
                if !s(sc, "function").is_empty() {
                    c.need(&function_ids, sc.get("function"), sid);
                }
                if !s(sc, "interface").is_empty() {
                    c.need(&interface_ids, sc.get("interface"), sid);
                }
                for rl in list(sc, "rules") {
                    c.need(&rule_ids, Some(rl), sid);
                }
            }
        }
    }

    // 회의에서 보이는 글에 내부 표기가 섞였는지 검사한다(내부 보기 전용 항목은 제외).
    c.scan("model.json", &stringify_one_space(&strip_internal(&model)));
    let screen_files = file_names(&base.join("screens"));
    for f in &screen_files {
        c.scan(&format!("screens/{f}"), &read_lossy(&base.join("screens").join(f)));
    }
    // 데이터에 따라 상태를 고르는 화면(Demo.autoState)은 오류 상태에서 돌아갈 때도 같은 판단을 다시 해야 한다.
    // 고정된 상태로 보내면 확정한 기록이나 끝난 결제가 작성 화면으로 되돌아간다.
    for f in &screen_files {
        let html = read_lossy(&base.join("screens").join(f));
        if !html.contains("Demo.autoState(") {
            continue;
        }
        for m in ERROR_STATE.captures_iter(&html) {
            for link in STATE_LINK.captures_iter(&m[0]) {
                if &link[1] != "auto" {
                    c.fail(format!("screens/{f}: {} 상태에서 돌아가는 링크는 data-state-link=\"auto\"여야 함(지금 \"{}\")", &m[1], &link[1]));
                }
            }
        }
    }
    let mock = base.join("assets").join("mock.js");
    if mock.is_file() {
        c.scan("assets/mock.js", &read_lossy(&mock));
    }

    // 문서 보기와 내보내기가 쓰는 문서 5종이 원본에서 빠짐없이 뽑히는지 본다(행 수가 원본의 항목 수와 같아야 한다).
    let model_docs = docs::build_docs(&model);
    {
        let doc = |id: &str| model_docs.iter().find(|d| d.id == id).expect("문서");
        let expect = [
            ("요구사항 정의서", docs::row_count(doc("requirements"), None), requirements.len()),
            ("기능 정의서의 기능", docs::row_count(doc("functions"), Some("functions")), functions.len()),
            ("기능 정의서의 동작 조건", docs::row_count(doc("functions"), Some("rules")), rules.len()),
            ("프로세스 정의서", docs::row_count(doc("processes"), None), processes.iter().map(|p| steps_of(p).len()).sum()),
            ("화면 정의서", docs::row_count(doc("screens"), None), elements.len() + planned.len()),
            ("인터페이스 정의서", docs::row_count(doc("interfaces"), None), interfaces.len()),
        ];
        for (name, got, want) in expect {
            if got != want {
                c.fail(format!("문서 보기: {name}의 행 수 {got}이 원본의 항목 수 {want}과 다름"));
            }
        }
    }

    // 설계 문서에 넣는 그림(assets/figures/*.svg): 글자에 내부 표기가 없는지 본다.
    let figures = base.join("assets").join("figures");
    for f in file_names(&figures) {
        c.scan(&format!("assets/figures/{f}"), &read_lossy(&figures.join(&f)));
    }

    // 글로 쓰는 설계 문서(docs/*.md): 형식, 그림 파일, 내부 표기, 외부 문서에 쓰지 않는 표기를 본다.
    let mut prose_docs: Vec<prose::Doc> = Vec::new();
    {
        // 글 문서가 가리키는 번호(동작 조건, 기능, 화면 등)는 원본에 있어야 한다. 없는 번호를 가리키면 읽는 사람이 찾아갈 곳이 없다.
        let known: HashSet<&str> = requirement_ids
            .iter()
            .chain(&function_ids)
            .chain(&rule_ids)
            .chain(&interface_ids)
            .copied()
            .chain(processes.iter().flat_map(|p| std::iter::once(s(p, "id")).chain(steps_of(p).iter().map(|st| s(st, "id")))))
            .chain(screens.iter().flat_map(|sc| std::iter::once(s(sc, "id")).chain(list(sc, "elements").iter().map(|e| s(e, "id")))))
            .chain(planned.iter().map(|sc| s(sc, "id")))
            .collect();
        let folder = base.join("docs");
        let mut names: Vec<String> = fs::read_dir(&folder).map(|entries| entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
        names.sort();
        let mut seen = HashSet::new();
        let mut decisions: Option<HashSet<String>> = None;
        for file in names {
            let Some(no) = prose::prose_no(&file) else {
                c.fail(format!("docs/{file}: 파일 이름은 '두 자리 번호-이름.md' 형식이어야 함"));
                continue;
            };
            if !seen.insert(no.to_string()) {
                c.fail(format!("docs/{file}: 문서 번호 중복 {no}"));
            }
            let text = read_lossy(&folder.join(&file));
            let doc = prose::parse_prose(&text, no);
            for p in &doc.problems {
                c.fail(format!("docs/{file}: {p}"));
            }
            // '@표' 자리는 원본에서 뽑는 문서의 글에만 쓴다.
            let has_slot = doc.sections.iter().any(|sec| sec.blocks.iter().any(|b| matches!(b, Block::Slot { .. })));
            if !FROM_MODEL.contains(&no) && has_slot {
                c.fail(format!("docs/{file}: '@표'는 원본에서 뽑는 문서({})의 글에만 쓸 수 있음", FROM_MODEL.join(", ")));
            }
            if !doc.sections.iter().any(|sec| sec.number != "0") {
                c.fail(format!("docs/{file}: 번호가 붙은 절이 없음"));
            }
            for sec in &doc.sections {
                for b in &sec.blocks {
                    if let Block::Figure { src, .. } = b
                        && !base.join("assets").join(src).is_file() {
                            c.fail(format!("docs/{file}: 그림 파일 없음 assets/{src}"));
                        }
                }
            }
            // 내부 메모를 뺀 글이 회의와 제출본에 나간다. 행 번호는 원래 파일 기준이다.
            let external = prose::strip_internal_blocks(&text, true);
            c.scan(&format!("docs/{file}"), &external);
            if no == "01" {
                decisions = Some(prose::decision_numbers(&doc));
            }
            for (i, line) in external.split('\n').enumerate() {
                if let Some(m) = STYLE.find(line) {
                    c.fail(format!("docs/{file}:{}: 외부 문서에 쓰지 않는 표기 '{}'", i + 1, m.as_str()));
                }
                for r in prose::REF.find_iter(line) {
                    if !known.contains(r.as_str()) {
                        c.fail(format!("docs/{file}:{}: 원본에 없는 번호 {}", i + 1, r.as_str()));
                    }
                }
                if let Some(decisions) = &decisions {
                    for d in prose::DECISION.captures_iter(line) {
                        for num in d[1].split(',').map(|n| n.strip_prefix(' ').unwrap_or(n)) {
                            if !decisions.contains(num) {
                                c.fail(format!("docs/{file}:{}: 설계 개요의 결정 사항 표에 없는 번호 {num}", i + 1));
                            }
                        }
                    }
                }
            }
            prose_docs.push(doc);
        }
    }

    // 원본에서 뽑는 문서에 붙인 글: 뽑은 표가 빠짐없이 한 번씩 놓였는지 본다.
    for doc in docs::compose_docs(model_docs, &prose_docs) {
        if !doc.hybrid {
            continue;
        }
        let own: &[String] = prose_docs.iter().find(|d| d.no == doc.no).map(|d| d.problems.as_slice()).unwrap_or(&[]);
        for p in doc.problems.iter().filter(|p| !own.contains(p)) {
            c.fail(format!("docs/{}: {p}", doc.no));
        }
    }

    // 요구사항 추적표(문서 보기의 11번)가 빈칸 없이 뽑히는지 본다. 이전 버전에는 대응 표가 없는 문서가 있으므로 작업본에서만 본다.
    if !prose_docs.is_empty() && options.work {
        // 글 문서는 끝에 '계약 요건과의 대응' 표를 둔다. 추적표의 기술·품질 요건이 이 표에서 나온다.
        for doc in &prose_docs {
            let rows = docs::contract_rows(doc);
            if rows.is_empty() {
                c.fail(format!("docs/{}: '계약 요건과의 대응' 절과 표가 없음(요구사항 추적표가 이 표를 모음)", doc.no));
            }
            for row in rows {
                if row.cells.len() != 2 || row.cells[0].is_empty() || row.cells[1].is_empty() {
                    c.fail(format!("docs/{}: 계약 대응 표의 행은 '계약 요건 | 이 문서의 위치' 두 칸을 채워야 함({})", doc.no, row.cells.first().map(String::as_str).unwrap_or("")));
                }
            }
        }
        // 요구사항은 기능으로 이어지고, 그 기능은 프로세스의 단계에 놓여야 한다. 끊기면 그 요구가 설계의 어디에 반영됐는지 보일 수 없다.
        let trace = docs::build_trace(&model, &prose_docs);
        let functional = &trace.sections[0];
        let at = |name: &str| functional.columns.iter().position(|col| col == name).expect("추적표의 열");
        for row in &functional.rows {
            if row.cells[at("기능")].is_empty() {
                c.fail(format!("요구사항 추적표: {}을 구현하는 기능이 없음", row.cells[0]));
            } else if row.cells[at("프로세스")].is_empty() {
                c.fail(format!("요구사항 추적표: {}의 기능이 프로세스 정의서의 어느 단계에도 없음", row.cells[0]));
            }
        }
    }

    // 여기부터는 기존 도구에 없던 검사다. 검토 화면이 열지 못하는 값을 버전으로 남기지 않게 한다.
    let mut seen_apps: HashMap<&str, ()> = HashMap::new();
    for app in list(&model, "apps") {
        let id = s(app, "id");
        if seen_apps.insert(id, ()).is_some() {
            c.fail(format!("apps: 번호 중복 {id}"));
        }
        let widths = strs(app, "widths");
        if widths.is_empty() || widths.iter().any(|w| !WIDTHS.contains(w)) || widths.len() != list(app, "widths").len() {
            c.fail(format!("{id}: 화면 폭(widths)은 {} 가운데서 하나 이상 적어야 함", WIDTHS.join(", ")));
        }
    }
    for sc in screens {
        if sc.get("states").is_some_and(Value::is_array) && list(sc, "states").is_empty() {
            c.fail(format!("{}: 상태가 하나도 없는 화면", s(sc, "id")));
        }
    }

    let counts = Counts {
        screens: screens.len(),
        planned: planned.len(),
        elements: elements.len(),
        functions: functions.len(),
        rules: rules.len(),
        interfaces: interfaces.len(),
        actions: actions.len(),
        prose: prose_docs.len(),
    };
    Report { errors: c.errors, counts }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// 검사를 통과하는 가장 작은 설계 폴더를 `change` 로 고쳐 임시 폴더에 쓰고 검사한다. 화면 파일은 원본의 화면 항목과 동작대로 짓는다.
    /// 인터페이스 하나가 엔티티 하나를 가리킨다. 설계 폴더는 `<임시>/design/` 이라 윗폴더의 feedev.json 을 줍지 않는다
    fn check_small_design(name: &str, change: impl Fn(&mut Value)) -> Report {
        let root = std::env::temp_dir().join(format!("feedev-check-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("design/screens")).unwrap();
        let mut model = json!({
            "apps": [{ "id": "web", "label": "사용자", "widths": ["pc"] }],
            "requirements": [{ "id": "RQ-CK-01", "text": "공지 목록을 보고 읽을 공지를 고름", "source": "계약 1조" }],
            "functions": [{ "id": "FN-CK-01", "name": "공지 목록 조회", "actor": "사용자", "requirements": ["RQ-CK-01"] }],
            "rules": [{ "id": "RL-CK-01", "name": "목록 정렬", "text": "올린 날이 늦은 공지부터 보임", "status": "설계 기준" }],
            "processes": [{ "id": "PR-CK-01", "name": "공지 확인", "steps": [{ "id": "PR-CK-01-01", "actor": "사용자", "text": "공지 목록에서 읽을 공지를 고름", "screen": "UI-CK-010", "functions": ["FN-CK-01"] }] }],
            "interfaces": [{ "id": "IF-CK-01", "name": "공지 목록", "method": "GET", "path": "/notices", "service": "api", "function": "FN-CK-01", "entities": ["ENT-CK-01"] }],
            "entities": [{ "id": "ENT-CK-01", "name": "Notice", "table": "notices", "columns": [{ "name": "id", "type": "uuid", "pk": true }] }],
            "services": [{ "id": "api", "label": "업무 서비스" }],
            "resources": [{ "id": "browser", "label": "사용자 브라우저" }],
            "actions": [{ "id": "ACT-CK-01", "label": "공지 목록 조회", "trigger": "화면 진입", "function": "FN-CK-01", "interface": "IF-CK-01", "access": "로그인한 사용자",
                "steps": [{ "node": "browser", "text": "공지 목록 요청" }, { "node": "svc:api", "text": "공지를 올린 날 순으로 조회" }], "result": "공지 목록 표시" }],
            "screens": [{ "id": "UI-CK-010", "app": "web", "title": "공지 목록", "file": "screens/ck-010.html", "desc": "로그인한 사용자가 공지를 올린 날 순으로 보는 화면",
                "states": [{ "id": "normal", "label": "기본" }], "onLoad": "ACT-CK-01",
                "elements": [{ "id": "UI-CK-010-01", "label": "공지 목록", "type": "목록", "desc": "공지를 올린 날이 늦은 것부터 나열함", "function": "FN-CK-01", "rules": ["RL-CK-01"] }] }],
        });
        change(&mut model);
        fs::write(root.join("design/model.json"), serde_json::to_string(&model).unwrap()).unwrap();
        for sc in list(&model, "screens") {
            let items: String = list(sc, "elements").iter().map(|e| format!("<ul data-rid=\"{}\"></ul>", s(e, "id"))).collect();
            let calls: String = list(sc, "elements").iter().map(|e| s(e, "action")).chain([s(sc, "onLoad")]).filter(|a| !a.is_empty()).map(|a| format!("Demo.emit('{a}');")).collect();
            let html = format!(r#"<body data-screen="{}"><section class="state" data-state="normal">{items}</section><script>{calls}</script></body>"#, s(sc, "id"));
            fs::write(root.join("design").join(s(sc, "file")), html).unwrap();
        }
        let report = check(&root.join("design"), Options { work: true });
        let _ = fs::remove_dir_all(&root);
        report
    }

    #[test]
    fn interface_entities_must_be_declared_in_the_model() {
        // 원본에 있는 엔티티를 가리키면 통과한다
        let ok = check_small_design("entity-ok", |_| {});
        assert!(ok.passed(), "{:#?}", ok.errors);
        assert_eq!(ok.counts.interfaces, 1);
        // 없는 엔티티를 가리키면 그 인터페이스 번호로 알린다
        let missing = check_small_design("entity-missing", |m| m["interfaces"][0]["entities"] = json!(["ENT-CK-01", "ENT-NOPE-99"]));
        assert_eq!(missing.errors, ["IF-CK-01: 없는 번호 ENT-NOPE-99"]);
        // 원본에 entities 가 아예 없어도 엔티티를 가리키는 인터페이스는 오류다
        let undeclared = check_small_design("entity-undeclared", |m| {
            m.as_object_mut().unwrap().remove("entities");
        });
        assert_eq!(undeclared.errors, ["IF-CK-01: 없는 번호 ENT-CK-01"]);
        // 엔티티를 가리키지 않는 인터페이스는 예전처럼 본다(entities 를 쓰지 않는 기존 원본의 모양)
        let unlinked = check_small_design("entity-unlinked", |m| {
            m.as_object_mut().unwrap().remove("entities");
            m["interfaces"][0].as_object_mut().unwrap().remove("entities");
        });
        assert!(unlinked.passed(), "{:#?}", unlinked.errors);
    }

    /// 화면 항목의 data(그 항목에 데이터가 보이는 동작): 동작 번호 글자 하나나 그 목록이고, 원본에 있는 동작이며, 그 동작에 인터페이스가 있다
    #[test]
    fn element_data_points_to_actions_with_an_interface() {
        // 목록·글자 하나·빈 목록(어느 인터페이스의 데이터도 아님)은 통과
        for (name, data) in [("data-list", json!(["ACT-CK-01"])), ("data-one", json!("ACT-CK-01")), ("data-none", json!([]))] {
            let ok = check_small_design(name, |m| m["screens"][0]["elements"][0]["data"] = data.clone());
            assert!(ok.passed(), "{name}: {:#?}", ok.errors);
        }
        // 글자·글자 목록이 아니면(숫자, null, 섞인 목록, 빈 번호) 그 항목 번호로 알린다
        for (name, data) in [("data-number", json!(3)), ("data-null", Value::Null), ("data-mixed", json!(["ACT-CK-01", 3])), ("data-blank", json!(" ")), ("data-object", json!({ "action": "ACT-CK-01" }))] {
            let bad = check_small_design(name, |m| m["screens"][0]["elements"][0]["data"] = data.clone());
            assert_eq!(bad.errors, ["UI-CK-010-01: data 는 동작 번호(글자)나 동작 번호 목록이어야 함"], "{name}");
        }
        // 원본에 없는 동작
        let missing = check_small_design("data-missing", |m| m["screens"][0]["elements"][0]["data"] = json!(["ACT-CK-01", "ACT-NOPE-09"]));
        assert_eq!(missing.errors, ["UI-CK-010-01: data 에 없는 동작 ACT-NOPE-09"]);
        // 인터페이스가 없는 동작(주기 실행)은 데이터를 가져오는 동작이 아니다
        let system = check_small_design("data-system", |m| {
            m["actions"].as_array_mut().unwrap().push(json!({ "id": "ACT-CK-02", "label": "지난 공지 정리", "trigger": "매일 0시", "system": true, "access": "시스템",
                "steps": [{ "node": "svc:api", "text": "보관 기간이 지난 공지를 정리" }], "result": "지난 공지 보관" }));
            m["screens"][0]["elements"][0]["data"] = json!("ACT-CK-02");
        });
        assert_eq!(system.errors, ["UI-CK-010-01: data 에 인터페이스가 없는 동작 ACT-CK-02"]);
    }

    /// 화면 항목의 data 는 그 화면이 부르는 인터페이스의 동작만 가리킨다. 화면 진입 동작이든 화면 항목의 동작이든 부르면 되고,
    /// 다른 화면이 부르는 것(앞 화면에서 받아 온 값)은 그 항목 번호로 알린다
    #[test]
    fn element_data_points_to_an_interface_the_screen_calls() {
        // 공지 상세 화면과 그 인터페이스·동작을 더한 설계. 공지 상세의 항목에 적을 data 와, 그 화면이 상세 조회를 부르는 자리를 바꿔 본다
        let with_detail = |name: &str, data: Value, calls: fn(&mut Value)| {
            check_small_design(name, |m| {
                let push = |list: &mut Value, item: Value| list.as_array_mut().unwrap().push(item);
                let mut read = m["interfaces"][0].clone();
                read["id"] = json!("IF-CK-02");
                push(&mut m["interfaces"], read);
                for (id, interface) in [("ACT-CK-02", "IF-CK-02"), ("ACT-CK-03", "IF-CK-02")] {
                    let mut act = m["actions"][0].clone();
                    (act["id"], act["interface"], act["system"]) = (json!(id), json!(interface), json!(true));
                    push(&mut m["actions"], act);
                }
                let mut detail = m["screens"][0].clone();
                (detail["id"], detail["file"], detail["onLoad"]) = (json!("UI-CK-020"), json!("screens/ck-020.html"), json!(""));
                (detail["elements"][0]["id"], detail["elements"][0]["data"]) = (json!("UI-CK-020-01"), data.clone());
                let mut button = detail["elements"][0].clone();
                (button["id"], button["data"]) = (json!("UI-CK-020-02"), json!([]));
                push(&mut detail["elements"], button);
                calls(&mut detail);
                push(&mut m["screens"], detail);
            })
        };
        let on_load: fn(&mut Value) = |sc| sc["onLoad"] = json!("ACT-CK-02");
        let by_button: fn(&mut Value) = |sc| sc["elements"][1]["action"] = json!("ACT-CK-02");
        for (name, calls) in [("data-entry", on_load), ("data-button", by_button)] {
            // 부르는 동작을 적어도, 같은 인터페이스를 부르는 다른 동작을 적어도 된다
            let ok = with_detail(name, json!(["ACT-CK-02", "ACT-CK-03"]), calls);
            assert!(ok.passed(), "{name}: {:#?}", ok.errors);
            let other = with_detail(name, json!(["ACT-CK-02", "ACT-CK-01"]), calls);
            assert_eq!(
                other.errors,
                ["UI-CK-020-01: data 에 이 화면이 부르지 않는 인터페이스의 동작 ACT-CK-01(화면 진입 동작이나 화면 항목의 동작이 부르는 인터페이스의 것만 적으십시오. 앞 화면에서 받아 온 값이면 [] 로 두십시오)"],
                "{name}"
            );
        }
        let none = with_detail("data-uncalled", json!("ACT-CK-02"), |_| {});
        assert_eq!(none.errors.len(), 1, "{:#?}", none.errors);
    }

    #[test]
    fn tool_generated_descriptions_are_internal_notation() {
        // 회의 화면·OpenAPI 에 그대로 나오는 계약 설명과 엔티티 설명에 도구의 작업 방식을 적은 말이 들어가면 떨어진다
        let auto = check_small_design("tool-phrase", |m| {
            m["interfaces"][0]["contract"] = json!({ "response": [{ "name": "readingTime", "type": "integer", "desc": "실호출 응답에서 감지된 항목(integer)" }] });
            m["entities"][0]["desc"] = json!("백엔드 모드에서 추가한 데이터 모델");
        });
        assert_eq!(auto.errors.len(), 2, "{:#?}", auto.errors);
        assert!(auto.errors.iter().all(|e| e.starts_with("model.json:") && e.contains("도구가 지어 넣은 설명")), "{:#?}", auto.errors);
        // 출처를 내부 메모에 적은 것은 회의에 나오지 않으므로 통과
        let noted = check_small_design("tool-phrase-internal", |m| {
            m["interfaces"][0]["contract"] = json!({ "response": [{ "name": "readingTime", "type": "integer", "desc": "", "internal": { "note": "실호출 응답에서 감지된 항목" } }] });
        });
        assert!(noted.passed(), "{:#?}", noted.errors);
    }

    #[test]
    fn leak_words_follow_ascii_word_boundaries() {
        // 한글 조사가 붙어도 낱말 경계로 본다(기존 도구와 같다)
        assert_eq!(leak_in("이 값은 AI가 정함"), Some("AI"));
        assert_eq!(leak_in("MAIL 발송"), None);
        assert_eq!(leak_in("결정 D-12 참고"), Some("D-12"));
        assert_eq!(leak_in("UI-AD-12"), None);
        assert_eq!(leak_in("P1 과제"), Some("P1"));
        assert_eq!(leak_in("PDF 파일"), None);
        assert_eq!(export_leak_in("이미 구현 완료, Claude 사용"), Some("이미 구현"));
    }

    #[test]
    fn strips_internal_and_prints_like_the_old_tool() {
        let v: Value = serde_json::from_str(r#"{"b":[1,{"internal":1,"c":[]}],"internal":{"note":"x"},"a":{}}"#).unwrap();
        assert_eq!(stringify_one_space(&strip_internal(&v)), "{\n \"b\": [\n  1,\n  {\n   \"c\": []\n  }\n ],\n \"a\": {}\n}");
    }

    #[test]
    fn project_policy_supports_extra_ignore_and_custom_leaks() {
        let cfg = CheckConfig {
            leak_mode: "default".into(),
            extra_leaks: vec!["비밀코드명".into()],
            ignore_leaks: vec!["WABS".into(), "G[0-5]".into()],
            ..Default::default()
        };
        let policy = CheckPolicy::from_config(&cfg);
        assert!(policy.config_errors.is_empty());
        assert_eq!(policy.leak_in("이 항목은 비밀코드명 참고"), Some("비밀코드명"));
        assert_eq!(policy.leak_in("WABS 및 G1 허용"), None);
        assert_eq!(policy.leak_in("Claude 작성"), Some("Claude"));

        let custom = CheckPolicy::from_config(&CheckConfig { leak_mode: "custom".into(), leaks: vec!["내부용어".into()], ..Default::default() });
        assert_eq!(custom.leak_in("WABS 와 Claude 허용"), None);
        assert_eq!(custom.leak_in("내부용어 금지"), Some("내부용어"));

        let bad = CheckPolicy::from_config(&CheckConfig { leak_mode: "custom".into(), leaks: vec!["[열린괄호".into()], ..Default::default() });
        assert!(!bad.config_errors.is_empty());
    }

    /// 기존 코드 파일 경로로 보는 낱말: 폴더 구분이 있고 코드·화면 틀·설정 확장자로 끝난다. API 경로·웹 주소·설계 폴더의 시연 화면은 아니다
    #[test]
    fn code_paths_are_told_from_api_paths_and_design_files() {
        for path in [
            "src/main/java/com/acme/order/web/OrderController.java",
            "routes/orders.js:12",
            "(src/main/resources/templates/list.html)",
            "app\\Http\\Controllers\\OrderController.php",
            "src/main/resources/schema.sql,",
            "web/WEB-INF/views/order.JSP",
        ] {
            assert!(is_code_path(path), "{path}");
        }
        for word in ["/api/orders", "/api/orders/{id}", "schema.sql", "Node.js", "screens/ui-an-010.html", "assets/base.css", "https://example.com/a.html", "계약서 별첨 1의 2.(결제)", "a/b", "src/.java", "기존"] {
            assert!(!is_code_path(word), "{word}");
        }
    }

    /// 회의용 원본에서 기존 코드 경로를 뺀다: 예전 초안의 화면·보류 화면·인터페이스 경로 칸, 요구사항 출처, 데이터 모델 설명.
    /// 기존 API 의 방식·경로·처리 방침, 자료에서 온 출처, 경로가 없는 설명은 그대로다
    #[test]
    fn legacy_paths_are_removed_from_meeting_models() {
        let model = json!({
            "screens": [{ "id": "UI-AN-010", "title": "목록", "asIsSource": "src/main/resources/templates/list.html" }],
            "planned": [{ "id": "UI-AN-910", "title": "보류", "asIsSource": "templates/old.html" }],
            "interfaces": [
                { "id": "IF-AN-01", "asIs": { "method": "GET", "path": "/api/x", "file": "src/X.java", "source": "src/X.java", "disposition": "현행 유지" } },
                { "id": "IF-AN-02", "asIs": "GET /api/y (src/Y.java)" },
                { "id": "IF-AN-03", "method": "POST", "path": "/api/z" }
            ],
            "requirements": [
                { "id": "RQ-AN-01", "source": "src/main/java/com/acme/OrderController.java" },
                { "id": "RQ-AN-02", "source": "AS-IS routes/orders.js" },
                { "id": "RQ-AN-03", "source": "계약서 별첨 1의 2.(주문)" },
                { "id": "RQ-AN-05", "source": "app.js" },
                { "id": "RQ-AN-06", "source": "Node.js 로 만든 기존 화면" },
                { "id": "RQ-AN-04" }
            ],
            "entities": [
                { "id": "ENT-AN-01", "desc": "기존 코드 src/main/resources/schema.sql 에서 추출한 데이터 모델" },
                { "id": "ENT-AN-04", "desc": "기존 코드 schema.sql 에서 추출한 데이터 모델" },
                { "id": "ENT-AN-02", "desc": "주문 데이터(기존 db/orders.sql 기준)" },
                { "id": "ENT-AN-03", "desc": "기존 시스템에서 쓰던 고객 데이터" }
            ]
        });
        let out = strip_legacy_paths(model);
        assert!(out["screens"][0].get("asIsSource").is_none() && out["planned"][0].get("asIsSource").is_none(), "{out}");
        assert_eq!(out["interfaces"][0]["asIs"], json!({ "method": "GET", "path": "/api/x", "disposition": "현행 유지" }));
        assert!(out["interfaces"][1].get("asIs").is_none() && out["interfaces"][2].get("asIs").is_none());
        let sources: Vec<Option<&str>> = out["requirements"].as_array().unwrap().iter().map(|r| r["source"].as_str()).collect();
        assert_eq!(sources, [Some("기존 시스템"), Some("기존 시스템"), Some("계약서 별첨 1의 2.(주문)"), Some("기존 시스템"), Some("Node.js 로 만든 기존 화면"), None]);
        let descs: Vec<&str> = out["entities"].as_array().unwrap().iter().map(|e| e["desc"].as_str().unwrap()).collect();
        assert_eq!(descs, ["기존 코드에서 추출한 데이터 모델", "기존 코드에서 추출한 데이터 모델", "주문 데이터(기존 기준)", "기존 시스템에서 쓰던 고객 데이터"]);
        // 목록이 아니거나 없는 칸은 건드리지 않는다
        assert_eq!(strip_legacy_paths(json!({ "screens": "x", "meta": { "project": "p" } })), json!({ "screens": "x", "meta": { "project": "p" } }));
    }
}
