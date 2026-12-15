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

mod openapi;
pub use openapi::OpenApiContract;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    docs::{list, strs},
    figures,
};

fn re(pat: &str) -> Regex {
    Regex::new(pat).expect("정규식")
}

// ---- AS-IS 코드 분석 --------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredEndpoint {
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: usize,
    #[serde(default)]
    pub summary: String,
    /// 이 경로를 처리하는 메서드·함수 이름(예: `cancel`, `changeStatus`). 동작 이름을 정할 때 쓴다
    #[serde(default)]
    pub handler: String,
    /// 경로 값의 타입(처리 메서드 선언에서 읽음, 예: `id` → `integer`). 계약의 경로 값 타입과 예시 값을 정할 때 쓴다
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub param_types: BTreeMap<String, String>,
    /// OpenAPI 에 명시된 계약. 필드와 접근 기준을 추정하기 전에 적용한다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<OpenApiContract>,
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
    /// 화면 파일의 `<title>`·`<h1>`에서 읽은 제목(없으면 빈 값)
    #[serde(default)]
    pub title: String,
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
    /// 상한·크기·형식 때문에 읽지 못한 코드가 있어 결과가 일부만 담겼는지
    #[serde(default)]
    pub partial: bool,
    /// 읽지 않고 건너뛴 파일 묶음(까닭별 수와 예시 경로)
    #[serde(default)]
    pub skipped: Vec<SkippedGroup>,
    /// 레거시 스택(빌드 도구, 언어·프레임워크 버전, 템플릿, DB 엔진, 지원 종료 여부)
    #[serde(default)]
    pub stack: Vec<StackItem>,
    /// 시험 파일 안에서 센 시험 수(@Test, it(, test(, def test_ 등)
    #[serde(default)]
    pub test_cases: usize,
    /// 시험이 하나도 없는 시험 파일
    #[serde(default)]
    pub empty_test_files: Vec<String>,
    /// TODO·FIXME·HACK·XXX 주석(파일:줄·본문)
    #[serde(default)]
    pub debt_items: Vec<CodeFinding>,
    /// 업무 규칙 후보(상태 값, 금액·비율 분기, 물리 삭제, 규칙 주석, 예약 작업)
    #[serde(default)]
    pub rule_candidates: Vec<CodeFinding>,
    /// 버전을 올릴 때 고칠 곳(Jakarta 로 바꿀 javax.* 사용처 등)
    #[serde(default)]
    pub upgrade_items: Vec<CodeFinding>,
    /// 예약 작업(@Scheduled, cron)
    #[serde(default)]
    pub scheduled_jobs: Vec<ScheduledJob>,
    /// 새 인프라로 옮길 운영 의존성(메일·예약 작업·파일 경로·환경 변수·DB 등, 위치 포함)
    #[serde(default)]
    pub ops_dependencies: Vec<OpsDependency>,
    /// 보안 설정에서 읽은 경로별 접근 규칙(예: /api/** 인증 필요)
    #[serde(default)]
    pub access_rules: Vec<AccessRule>,
    /// 접근 규칙을 Spring 이 견주는 차례(로그인 화면 → 경로 규칙의 선언 차례 → 나머지 요청 기본값 표시)로 적었는지.
    /// 예전에 저장한 분석에는 없다(경로 규칙 → 나머지 요청 `/**` → 로그인 화면 차례였다). 그런 분석은 초안을 만들 때 차례를 바로잡는다
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub access_rules_ordered: bool,
    /// 분석에서 나온 결정 필요 질문(목표 스택, 예약 작업·메일·파일 폴더를 옮길 방법)
    #[serde(default)]
    pub open_questions: Vec<String>,
}

/// 분석에서 찾은 근거 한 건(파일:줄과 내용)
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CodeFinding {
    /// 종류(예: `TODO`, `FIXME`, `상태 값`, `금액·비율 분기`, `물리 삭제`, `규칙 주석`, `예약 작업`, `javax 사용`)
    pub kind: String,
    pub file: String,
    pub line: usize,
    /// 코드나 주석에서 뽑은 한 줄
    pub text: String,
    /// 그 줄이 들어 있는 메서드·함수 이름(알 때만)
    pub symbol: String,
    /// 같은 내용이 되풀이된 곳의 수(1 이상)
    pub count: usize,
}

/// 레거시 스택 한 줄
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StackItem {
    /// `빌드 도구` · `언어` · `프레임워크` · `템플릿` · `데이터베이스`
    pub kind: String,
    pub name: String,
    pub version: String,
    /// `지원 종료` · `확인 필요` · 빈 값(판단하지 않음)
    pub support: String,
    pub note: String,
    pub file: String,
    pub line: usize,
}

/// 새 인프라로 옮겨야 하는 운영 의존성
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpsDependency {
    /// `메일` · `예약 작업` · `파일 경로` · `환경 변수` · `데이터베이스` · `메시지 큐` · `캐시` · `파일 저장소` · `결제` · `검색 엔진` · `실시간`
    pub kind: String,
    pub name: String,
    pub detail: String,
    pub file: String,
    pub line: usize,
}

/// 예약 작업(@Scheduled, cron)
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScheduledJob {
    /// 메서드·작업 이름
    pub name: String,
    /// cron 식 또는 `fixedRate=60000` 같은 주기
    pub schedule: String,
    /// 사람이 읽는 주기(예: `매일 02:00`). 풀지 못하면 빈 값
    pub when: String,
    pub file: String,
    pub line: usize,
}

/// 보안 설정에서 읽은 경로별 접근 규칙
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AccessRule {
    /// 경로 패턴(예: `/api/**`). 모든 나머지 요청은 `/**`
    pub pattern: String,
    /// 정해진 HTTP 메서드(없으면 빈 값)
    pub method: String,
    /// `인증 필요` · `공개` · `역할 필요` · `거부` · `조건부`
    pub access: String,
    pub roles: Vec<String>,
    pub file: String,
    pub line: usize,
    /// `anyRequest()` 로 정한 나머지 요청 규칙인지(맞는 경로 규칙이 하나도 없을 때만 쓰는 기본값)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub any_request: bool,
    /// 병합에서 앞 원천에 같은 상대 경로의 다른 보안 설정이 있어 따로 가른 규칙이면 그 원천의 차례(2부터). 0 이면 가르지 않음.
    /// 같은 파일·같은 표시의 규칙끼리만 한 보안 설정의 선언 차례로 본다
    #[serde(skip_serializing_if = "is_zero")]
    pub origin: usize,
}

/// 0 인 값은 저장할 때 적지 않는다(예전 분석과 같은 모양)
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// 분석하지 않고 건너뛴 파일 묶음
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SkippedGroup {
    /// 건너뛴 까닭(한 줄)
    pub reason: String,
    pub count: usize,
    pub examples: Vec<String>,
    /// 이 묶음 때문에 결과가 일부만 담겼는지(산출물 폴더처럼 일부러 뺀 것은 false)
    pub affects_result: bool,
}

/// 코드 폴더 분석 상한. 넘은 것은 `skipped` 에 적고 `partial` 을 켠다
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScanLimits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_depth: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self { max_files: 5000, max_file_bytes: 512 * 1024, max_depth: 16 }
    }
}

impl ScanLimits {
    /// 기본값에 환경 변수 `FEEDEV_ANALYZE_MAX_FILES` · `FEEDEV_ANALYZE_MAX_FILE_KB` · `FEEDEV_ANALYZE_MAX_DEPTH` 를 덮어쓴다
    pub fn from_env() -> Self {
        let mut limits = Self::default();
        let num = |key: &str| std::env::var(key).ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|v| *v > 0);
        if let Some(v) = num("FEEDEV_ANALYZE_MAX_FILES") {
            limits.max_files = v.min(200_000) as usize;
        }
        if let Some(v) = num("FEEDEV_ANALYZE_MAX_FILE_KB") {
            limits.max_file_bytes = v.min(64 * 1024) * 1024;
        }
        if let Some(v) = num("FEEDEV_ANALYZE_MAX_DEPTH") {
            limits.max_depth = v.min(64) as usize;
        }
        limits
    }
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
    re(r#"(?i)create\s+table\s+(?:if\s+not\s+exists\s+)?(?:["`\[]?[a-zA-Z_][a-zA-Z0-9_]*["`\]]?\.)?["`\[]?([a-zA-Z_][a-zA-Z0-9_]*)["`\]]?\s*\("#)
});
static RE_SQL_DDL_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?s)--[^\n]*|/\*.*?\*/|'(?:''|[^'])*'|"(?:""|[^"])*"|\x60[^\x60]*\x60|\[[^\]]*\]|[a-zA-Z_][a-zA-Z0-9_]*|\S"#)
});
static RE_PRISMA_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r#"model\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{([^}]{1,2000})\}"#));
/// Prisma `datasource db { provider = "mysql" url = env("DATABASE_URL") }`(generator 블록의 provider 는 DB 가 아니다)
static RE_PRISMA_DATASOURCE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^\s*datasource\s+\w+\s*\{([^}]{0,2000})\}"#));
static RE_PRISMA_PROVIDER: LazyLock<Regex> = LazyLock::new(|| re(r#"\bprovider\s*=\s*"([^"]+)""#));
static RE_PRISMA_ENV: LazyLock<Regex> = LazyLock::new(|| re(r#"\benv\(\s*"([A-Z][A-Z0-9_]{2,})"\s*\)"#));
static RE_DRIZZLE_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:pgTable|mysqlTable|sqliteTable)\s*\(\s*['"]([a-zA-Z_][a-zA-Z0-9_]*)['"]\s*,\s*\{([^}]{1,2000})\}"#));
static RE_TYPEORM_ENTITY: LazyLock<Regex> = LazyLock::new(|| re(r#"@Entity\(\s*(?:['"]([a-zA-Z_][a-zA-Z0-9_]*)['"])?\s*\)\s*(?:export\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)"#));
static RE_MONGOOSE_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r#"mongoose\.model\(\s*['"]([A-Za-z_][A-Za-z0-9_]*)['"]"#));
static RE_SQLALCHEMY_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"__tablename__\s*=\s*['"]([a-zA-Z_][a-zA-Z0-9_]*)['"]"#));
static RE_PY_CLASS: LazyLock<Regex> = LazyLock::new(|| re(r#"^class\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*:"#));
static RE_PY_TYPED_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s+([a-z_][a-z0-9_]*)\s*:\s*([^=\n]+)"#));
static RE_DJANGO_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s+([a-z_][a-z0-9_]*)\s*=\s*models\.[A-Za-z0-9_]*Field\s*\("#));
static RE_GO_STRUCT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)type\s+([A-Za-z_][A-Za-z0-9_]*)\s+struct\s*\{([^}]{1,2500})\}"#));

// 환경 변수: Node·Rust·Python·Go·Java(System.getenv)·Ruby·PHP·.NET·clap(env = "X")
static RE_ENV_VAR: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?:process\.env\.|process\.env\[\s*['"]|(?:std::)?env::var(?:_os)?\(\s*"|os\.environ(?:\.get)?\(\s*['"]|os\.environ\[\s*['"]|os\.(?:Getenv|LookupEnv)\(\s*"|System\.getenv\(\s*"|Environment\.GetEnvironmentVariable\(\s*"|ENV(?:\.fetch\(\s*|\[\s*)['"]|\bgetenv\(\s*['"]|env\s*=\s*")([A-Z][A-Z0-9_]{2,})"#)
});
/// `${DB_URL}` · `${DB_URL:기본값}` · `${DB_URL:-기본값}`(설정 파일, @Value, docker-compose)
static RE_ENV_PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| re(r#"\$\{([A-Z][A-Z0-9_]{2,})(?::-?([^}]*))?\}"#));
static RE_DOCKER_ENV: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:ENV|ARG)\s+([A-Z][A-Z0-9_]{2,})"#));
static RE_DOTENV_KEY: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:export\s+)?([A-Z][A-Z0-9_]{2,})\s*="#));
/// 설정 줄 앞의 대입 열쇠: docker-compose 목록 꼴 `- SPRING_DATASOURCE_PASSWORD=${…}`, 셸·env 꼴 `export DB_PASSWORD=${…}`, Dockerfile `ENV DB_PASSWORD=${…}`
static RE_ASSIGN_KEY: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:-\s+)?(?:export\s+|ENV\s+)?["']?([A-Za-z_][A-Za-z0-9_.\-]*)\s*="#));
static RE_TODO: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(TODO|FIXME|HACK|XXX)\b"#));
static RE_TODO_NOTE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(TODO|FIXME|HACK|XXX)\b[\s:()\-]*(.*)"#));
static RE_HARDCODED_SECRET: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)(?:-----BEGIN [A-Z ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|(?:secret|api_?key|password)\s*[:=]\s*['"][A-Za-z0-9_\-/+=]{16,}['"])"#));

// 설정·연결 문자열
static RE_JDBC_URL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)jdbc:(?:log4jdbc:|p6spy:)?(mariadb|mysql|oracle|sqlserver|postgresql|h2|sqlite|db2|tibero|cubrid|altibase|hsqldb|derby)\b"#));
static RE_URL_SCHEME: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|rediss?|amqps?)://"#));
static RE_PROP_LINE: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*([A-Za-z0-9_.\-\[\]]+)\s*[=:]\s*(.*?)\s*$"#));
static RE_YAML_LINE: LazyLock<Regex> = LazyLock::new(|| re(r#"^(\s*)([A-Za-z0-9_.\-]+):(?:\s+(.*?))?\s*$"#));
static RE_COMPOSE_IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*image:\s*['"]?([^\s'"]+)"#));

// import 문(연계 신호는 의존성 좌표와 import 로만 판정한다)
static RE_JAVA_IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*import\s+(?:static\s+)?([A-Za-z_][\w.]*)"#));
static RE_JS_IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:\bfrom\s+|\brequire\(\s*|\bimport\(\s*|^\s*import\s+)['"]([^'"]+)['"]"#));
static RE_PY_IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:from\s+([A-Za-z_][\w.]*)\s+import\b|import\s+([A-Za-z_][\w.]*))"#));
static RE_GO_IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:import\s+)?(?:[A-Za-z_.]+\s+)?"([a-z0-9][\w.\-]*(?:/[\w.\-]+)*)"\s*$"#));
static RE_RS_USE: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:pub\s+)?use\s+([a-z_][a-z0-9_]*)::"#));

// 의존성 파일
static RE_POM_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)<(dependency|parent|plugin)>(.*?)</(?:dependency|parent|plugin)>"#));
static RE_GRADLE_DEP: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?m)^\s*(?:implementation|api|compile|compileOnly|runtimeOnly|runtime|testImplementation|testCompile|annotationProcessor|developmentOnly|providedCompile|providedRuntime|kapt)\s*\(?\s*(?:platform\(\s*)?['"]([^'"]+)['"]"#)
});
static RE_GRADLE_PLUGIN: LazyLock<Regex> = LazyLock::new(|| re(r#"\bid\s*\(?\s*['"]([^'"]+)['"]\s*\)?\s*version\s*\(?\s*['"]([^'"]+)['"]"#));
static RE_GRADLE_JAVA: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?:sourceCompatibility|targetCompatibility)\s*=\s*['"]?(?:JavaVersion\.VERSION_)?([0-9][0-9_.]*)|JavaLanguageVersion\.of\(\s*(\d+)\s*\)|jvmTarget\s*=\s*['"]([0-9.]+)['"]"#)
});
static RE_GO_REQUIRE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^\s*(?:require\s+)?([a-z0-9][\w.\-]*\.[a-z]{2,}(?:/[\w.\-]+)+)\s+v[0-9]"#));
static RE_PKG_NAME: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*([A-Za-z0-9][A-Za-z0-9_.\-]*)"#));

// Spring Security 경로 규칙: .antMatchers("/api/**").authenticated() · .requestMatchers(HttpMethod.POST, "/x").hasRole("ADMIN")
static RE_SEC_MATCHER: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?:antMatchers|requestMatchers|mvcMatchers|regexMatchers|pathMatchers)\(\s*((?:HttpMethod\.[A-Z]+\s*,?\s*)?(?:"[^"]*"\s*,?\s*)*)\)\s*\.\s*(authenticated|permitAll|denyAll|anonymous|fullyAuthenticated|hasRole|hasAnyRole|hasAuthority|hasAnyAuthority|access)\s*\(([^)]*)\)"#)
});
static RE_SEC_ANY: LazyLock<Regex> = LazyLock::new(|| re(r#"anyRequest\(\)\s*\.\s*(authenticated|permitAll|denyAll|fullyAuthenticated|hasRole|hasAnyRole|hasAuthority|hasAnyAuthority)\s*\(([^)]*)\)"#));
static RE_LOGIN_PAGE: LazyLock<Regex> = LazyLock::new(|| re(r#"\.loginPage\(\s*"([^"]+)""#));
static RE_QUOTED: LazyLock<Regex> = LazyLock::new(|| re(r#""([^"]*)""#));

// 예약 작업
/// `@Scheduled(` 의 여는 괄호까지. 인자는 `scheduled_annotations` 가 괄호 짝을 세어 닫는 괄호까지 읽는다
static RE_SCHEDULED: LazyLock<Regex> = LazyLock::new(|| re(r#"@Scheduled\s*\("#));
static RE_SCHED_ZONE: LazyLock<Regex> = LazyLock::new(|| re(r#"\bzone\s*=\s*"([^"]*)""#));
/// 코드에서 cron 식을 넘기는 곳. `cronSchedule`(CronScheduleBuilder)·`setCronExpression`(CronTriggerFactoryBean 등)은 Quartz 식이다
static RE_CRON_CALL: LazyLock<Regex> = LazyLock::new(|| re(r#"(cron\.schedule|@Cron|cronSchedule|new\s+CronJob|setCronExpression)\(\s*['"]([^'"]+)['"]"#));
static RE_XML_TASK: LazyLock<Regex> = LazyLock::new(|| re(r#"<task:scheduled\b[^>]*>"#));
static RE_XML_ATTR: LazyLock<Regex> = LazyLock::new(|| re(r#"([\w:\-]+)\s*=\s*"([^"]*)""#));
/// Quartz 설정의 cron 식: Spring XML 의 `<property name="cronExpression" value="…"/>`, Quartz 작업 XML 의 `<cron-expression>…</cron-expression>`
static RE_XML_QUARTZ_CRON: LazyLock<Regex> = LazyLock::new(|| re(r#"<property\s+name\s*=\s*"cronExpression"\s+value\s*=\s*"([^"]+)"|<cron-expression>\s*([^<]+?)\s*</cron-expression>"#));
static RE_XML_BEAN_ID: LazyLock<Regex> = LazyLock::new(|| re(r#"<bean\b[^>]*?\bid\s*=\s*"([^"]+)""#));
static RE_XML_NAME_ELEM: LazyLock<Regex> = LazyLock::new(|| re(r#"<name>\s*([^<]+?)\s*</name>"#));

// 메서드·함수 이름(동작 이름과 규칙 후보가 들어 있는 곳)
static RE_JAVA_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"\b(?:public|protected|private)\s+(?:(?:static|final|synchronized|abstract|default)\s+)*(?:<[^>]+>\s+)?[\w.]+(?:<[^()]*>)?(?:\[\])*\s+(\w+)\s*\("#)
});
static RE_KT_FUN: LazyLock<Regex> = LazyLock::new(|| re(r#"\bfun\s+(?:<[^>]+>\s+)?(?:[\w.]+\.)?(\w+)\s*\("#));
static RE_JS_FUNC: LazyLock<Regex> = LazyLock::new(|| re(r#"\bfunction\s+(\w+)\s*\(|\b(?:const|let|var)\s+(\w+)\s*=\s*(?:async\s*)?(?:\([^)]*\)|\w+)\s*=>"#));
static RE_PY_DEF: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:async\s+)?def\s+(\w+)\s*\("#));
static RE_TRAILING_IDENT: LazyLock<Regex> = LazyLock::new(|| re(r#"([A-Za-z_$][\w$.]*)\s*\)\s*;?\s*$"#));
// 경로 값 선언: Spring `@PathVariable("id") Long orderId` · FastAPI `item_id: int` · Nest `@Param('id', ParseIntPipe) id: number`
static RE_SPRING_PATH_VAR: LazyLock<Regex> = LazyLock::new(|| re(r#"@PathVariable(?:\s*\(\s*(?:(?:name|value)\s*=\s*)?"(\w+)"[^)]*\))?\s+(?:final\s+)?([\w.]+)\s+(\w+)"#));
static RE_PY_TYPED_PARAM: LazyLock<Regex> = LazyLock::new(|| re(r#"(\w+)\s*:\s*(int|str|float|bool|UUID|uuid\.UUID)\b"#));
static RE_NEST_PARAM: LazyLock<Regex> = LazyLock::new(|| re(r#"@Param\(\s*['"](\w+)['"]\s*(,\s*(?:new\s+)?Parse(?:Int|Float|UUID)Pipe[^)]*)?\)\s*\w+\s*:\s*(\w+)"#));

// 시험
static RE_TEST_CASE: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"@(?:Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)\b|#\[(?:tokio::|async_std::)?test\]|(?m:^\s*(?:async\s+)?def\s+test)|(?m:^\s*func\s+Test[A-Z0-9_])|\b(?:it|test|specify)\s*\(\s*['"`]|(?m:^\s*(?:public\s+)?function\s+test[A-Z_])"#)
});
static RE_ASSERT: LazyLock<Regex> = LazyLock::new(|| re(r#"\bassert\w*\s*[(\s]|\bexpect\s*\("#));

// JPA 엔티티
static RE_JPA_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"@Table\s*\(\s*(?:[^)]*?\bname\s*=\s*)?"(\w+)""#));
static RE_JAVA_CLASS: LazyLock<Regex> = LazyLock::new(|| re(r#"\bclass\s+([A-Z]\w*)"#));
static RE_JAVA_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:private|protected|public)\s+(?:final\s+)?([\w.]+(?:<[^>]*>)?(?:\[\])?)\s+(\w+)\s*(?:=[^;]*)?;"#));
static RE_COLUMN_NAME: LazyLock<Regex> = LazyLock::new(|| re(r#"@(?:Column|JoinColumn)\s*\([^)]*?\bname\s*=\s*"(\w+)""#));

// MyBatis·iBatis 매퍼
static RE_MAPPER_STMT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)<(select|insert|update|delete|statement)\b[^>]*>(.*?)</(?:select|insert|update|delete|statement)>"#));
static RE_SQL_TABLE_REF: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(?:from|join|into|update)\s+([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?)"#));
static RE_SQL_INSERT_COLS: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)\binsert\s+into\s+([A-Za-z_][\w.]*)\s*\(([^)]*)\)"#));
static RE_MYBATIS_ANNOT: LazyLock<Regex> = LazyLock::new(|| re(r#"@(?:Select|Insert|Update|Delete)\s*\(\s*(?:\{\s*)?"([^"]*)""#));

// 업무 규칙 후보
static RE_ENUM: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)\benum\s+(?:class\s+)?(\w+)[^{;=]*\{([^}]*)\}"#));
static RE_UPPER_TOKEN: LazyLock<Regex> = LazyLock::new(|| re(r#"\b[A-Z][A-Z0-9_]{2,}\b"#));
static RE_STATUS_COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(status|state|type|grade|level)\b[^;\n]*;\s*//\s*(.+)$"#));
static RE_AMOUNT_BRANCH: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?i)\b(?:if|elif|else\s+if|case|when)\b.*\b\w*(?:amount|price|total|discount|rate|fee|point|grade|level|qty|quantity|stock|limit|balance|coupon)\w*\b.*?(?:[<>]=?|==|!=)\s*-?\d[\d_.,]*"#)
});
static RE_RATE_MULT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b\w*(?:amount|price|total|fee|cost)\w*\s*\*\s*\(?\s*(?:1\s*-\s*)?0?\.\d+"#));
static RE_PHYS_DELETE: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"\.(?:deleteById|deleteAllById|deleteAll|deleteAllInBatch|deleteInBatch|deleteOne|deleteMany|destroy|findByIdAndDelete|findOneAndDelete)\s*\(|(?i:\bdelete\s+from\s+\w)|\b\w*(?i:repo|repository|dao|mapper|entitymanager|session|objects|model)\s*\.\s*(?:delete|remove)\s*\("#)
});
static RE_RULE_WORD: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)(규칙|정책|할인|수수료|등급|한도|정산|환불|적립|포인트|business rule|policy|discount)"#));
static RE_JAVAX_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^\s*import\s+(?:static\s+)?(javax\.(?:persistence|servlet|validation|annotation|transaction|mail|inject|ws\.rs|faces|ejb|jms|websocket|xml\.bind|json)\b)"#)
});

// 화면 제목
static RE_TITLE_TAG: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)<title[^>]*>(.*?)</title>"#));
static RE_H1_TAG: LazyLock<Regex> = LazyLock::new(|| re(r#"(?is)<h1[^>]*>(.*?)</h1>"#));
static RE_HTML_COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)<!--(.*?)-->"#));
static RE_ANY_TAG: LazyLock<Regex> = LazyLock::new(|| re(r#"<[^>]*>"#));

/// Spring·Java 계열 설정 파일(application*.properties·yml, bootstrap*, globals.properties 등)
fn is_app_config_file(low_name: &str) -> bool {
    if low_name.ends_with(".properties") {
        return true;
    }
    let is_yaml = low_name.ends_with(".yml") || low_name.ends_with(".yaml");
    is_yaml && ["application", "bootstrap", "config", "settings", "database", "datasource", "mail"].iter().any(|p| low_name.starts_with(p))
}

/// Spring XML 설정(applicationContext.xml, context-*.xml, *-servlet.xml 등), Quartz 작업 XML(quartz_jobs.xml 등)과 MyBatis·iBatis 매퍼 XML
fn is_scannable_xml(low_name: &str, low_rel: &str) -> bool {
    if !low_name.ends_with(".xml") {
        return false;
    }
    let stem = low_name.trim_end_matches(".xml");
    low_rel.contains("mapper")
        || low_rel.contains("sqlmap")
        || low_rel.contains("mybatis")
        || low_rel.contains("ibatis")
        || stem.ends_with("dao")
        || stem.ends_with("_sql")
        || stem.ends_with("-sql")
        || stem.starts_with("applicationcontext")
        || stem.starts_with("context-")
        || stem.ends_with("-context")
        || stem.ends_with("-servlet")
        || stem.starts_with("spring-")
        || stem.starts_with("dispatcher")
        || stem.contains("quartz")
}

/// 화면 템플릿 확장자(JSP·Thymeleaf·FreeMarker 등)
fn is_template_ext(ext: &str) -> bool {
    matches!(ext, "html" | "htm" | "jsp" | "jspx" | "ftl" | "vm" | "ejs" | "hbs" | "mustache" | "cshtml" | "twig")
}

fn is_scannable_source_file(name: &str, rel: &str) -> bool {
    if matches!(
        name,
        "package.json"
            | "Cargo.toml"
            | "requirements.txt"
            | "pyproject.toml"
            | "go.mod"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "Dockerfile"
            | "docker-compose.yml"
            | "docker-compose.yaml"
            | ".env.example"
            | ".env.sample"
            | ".env.template"
    ) {
        return true;
    }
    if rel == "scripts/seed.sql" || rel.ends_with("/scripts/seed.sql") {
        return false;
    }
    let low = name.to_ascii_lowercase();
    // 압축해 배포한 파일은 사람이 쓴 코드가 아니다
    if low.ends_with(".min.js") || low.ends_with(".min.css") || low.ends_with(".bundle.js") {
        return false;
    }
    if matches!(low.as_str(), "openapi.yaml" | "openapi.yml" | "openapi.json" | "swagger.yaml" | "swagger.yml" | "swagger.json") {
        return true;
    }
    if is_app_config_file(&low) || is_scannable_xml(&low, &rel.to_ascii_lowercase()) {
        return true;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    is_template_ext(&ext)
        || matches!(
            ext.as_str(),
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "java" | "kt" | "go" | "sql" | "vue" | "svelte" | "prisma" | "rb" | "php" | "cs"
        )
}

/// 읽지 않는 코드 형식(분석기가 아직 풀지 못하는 언어). 건너뛴 수를 알린다
fn unsupported_code_ext(name: &str) -> Option<String> {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "scala" | "groovy" | "clj" | "vb" | "vbs" | "aspx" | "ascx" | "asax" | "asp" | "cfm" | "cfc" | "pl" | "pm" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "m" | "mm" | "swift"
            | "dart" | "lua" | "ex" | "exs" | "erl" | "hs" | "fs" | "cob" | "cbl" | "cpy" | "pc" | "pkb" | "pks" | "pls" | "prc" | "fnc" | "trg" | "abap" | "pas" | "frm" | "bas"
    )
    .then_some(ext)
}

/// 어느 깊이에서든 건너뛰는 도구 폴더(버전 관리·의존성 설치·캐시)
fn is_tool_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".svn" | ".hg" | "node_modules" | "bower_components" | ".next" | ".nuxt" | ".feedev" | "__pycache__" | ".venv" | "venv" | ".gradle" | ".idea" | ".mvn" | ".pytest_cache" | ".mypy_cache" | ".tox" | ".terraform"
    )
}

/// 저장소 바로 아래에서만 건너뛰는 산출물·설계 폴더. `src/` 아래의 같은 이름 패키지(infra·design·public·assets)는 읽는다
fn is_root_artifact_dir(name: &str) -> bool {
    matches!(name, "target" | "dist" | "build" | "out" | "vendor" | "coverage" | "design" | "versions" | "specs" | "infra" | ".devcontainer" | "assets" | "public")
}

const WALK_ENTRY_BUDGET: usize = 300_000;
const SKIP_EXAMPLES: usize = 6;

#[derive(Default)]
struct WalkState {
    files: Vec<(String, std::path::PathBuf)>,
    /// 저장소 바로 아래 파일 이름(소문자). 잠금 파일로 빌드 도구를 가른다
    root_files: BTreeSet<String>,
    entries: usize,
    budget_hit: bool,
    over_limit: (usize, Vec<String>),
    large: (usize, Vec<String>),
    large_generated: (usize, Vec<String>),
    deep: (usize, Vec<String>),
    excluded: (usize, Vec<String>),
    unreadable: (usize, Vec<String>),
    unsupported: BTreeMap<String, (usize, Vec<String>)>,
}

fn note_skip(slot: &mut (usize, Vec<String>), path: &str) {
    slot.0 += 1;
    if slot.1.len() < SKIP_EXAMPLES {
        slot.1.push(path.to_string());
    }
}

fn walk_code(dir: &Path, rel: &str, depth: usize, limits: &ScanLimits, st: &mut WalkState) {
    if st.entries >= WALK_ENTRY_BUDGET {
        st.budget_hit = true;
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        if !rel.is_empty() {
            note_skip(&mut st.unreadable, &format!("{rel}/"));
        }
        return;
    };
    let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    names.sort();
    // 빌드 결과 폴더는 그 옆에 빌드 파일이 있을 때만 산출물로 본다(다중 모듈의 module/target 등)
    let has = |n: &str| names.iter().any(|x| x == n);
    let beside_maven = has("pom.xml") || has("build.sbt");
    let beside_gradle = has("build.gradle") || has("build.gradle.kts");
    let beside_node = has("package.json");
    let beside_dotnet = names.iter().any(|n| n.ends_with(".csproj") || n.ends_with(".sln"));
    for name in &names {
        st.entries += 1;
        if st.entries >= WALK_ENTRY_BUDGET {
            st.budget_hit = true;
            return;
        }
        let full = dir.join(name);
        let Ok(meta) = fs::symlink_metadata(&full) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if meta.is_dir() {
            if is_tool_dir(name) {
                continue;
            }
            let artifact = (depth == 0 && is_root_artifact_dir(name))
                || (name == "target" && beside_maven)
                || (name == "build" && (beside_gradle || beside_node))
                || (matches!(name.as_str(), "dist" | "out") && beside_node)
                || (matches!(name.as_str(), "bin" | "obj") && beside_dotnet);
            if artifact {
                note_skip(&mut st.excluded, &format!("{path}/"));
                continue;
            }
            if depth + 1 > limits.max_depth {
                note_skip(&mut st.deep, &format!("{path}/"));
                continue;
            }
            walk_code(&full, &path, depth + 1, limits, st);
        } else if meta.is_file() {
            if depth == 0 {
                st.root_files.insert(name.to_ascii_lowercase());
            }
            if is_scannable_source_file(name, &path) {
                if meta.len() > limits.max_file_bytes {
                    let low = name.to_ascii_lowercase();
                    if low.contains(".min.") || low.contains("bundle") || low.ends_with(".map") || low.contains("generated") {
                        note_skip(&mut st.large_generated, &path);
                    } else {
                        note_skip(&mut st.large, &path);
                    }
                } else if st.files.len() >= limits.max_files {
                    note_skip(&mut st.over_limit, &path);
                } else {
                    st.files.push((path, full));
                }
            } else if let Some(ext) = unsupported_code_ext(name) {
                let slot = st.unsupported.entry(ext).or_default();
                note_skip(slot, &path);
            }
        }
    }
}

/// 걸어 본 결과에서 건너뛴 묶음을 만든다
fn skipped_groups(st: &WalkState, limits: &ScanLimits) -> Vec<SkippedGroup> {
    let mut out = Vec::new();
    let mut push = |reason: String, slot: &(usize, Vec<String>), affects: bool| {
        if slot.0 > 0 {
            out.push(SkippedGroup { reason, count: slot.0, examples: slot.1.clone(), affects_result: affects });
        }
    };
    push(format!("파일 수 상한({}개)을 넘어 읽지 않은 파일", limits.max_files), &st.over_limit, true);
    push(format!("크기 상한({}KB)을 넘어 읽지 않은 파일", limits.max_file_bytes / 1024), &st.large, true);
    push(format!("크기 상한({}KB)을 넘은 압축·생성 파일", limits.max_file_bytes / 1024), &st.large_generated, false);
    push(format!("폴더 깊이 상한({}단계)을 넘어 들어가지 않은 폴더", limits.max_depth), &st.deep, true);
    push("열지 못한 폴더(권한 등)".into(), &st.unreadable, true);
    for (ext, slot) in &st.unsupported {
        push(format!("분석하지 않는 형식(.{ext})"), slot, true);
    }
    push("빌드 산출물·설계 폴더로 보고 뺀 폴더".into(), &st.excluded, false);
    if st.budget_hit {
        out.push(SkippedGroup {
            reason: format!("폴더가 너무 커서 {WALK_ENTRY_BUDGET}개 항목 뒤로는 둘러보지 않음"),
            count: 1,
            examples: Vec::new(),
            affects_result: true,
        });
    }
    out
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

/// 업무 낱말 → 한국어 이름표(레거시에 없는 낱말을 지어 붙이지 않게, 한 낱말에 한 뜻만 둔다)
fn kr_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "auth" | "login" | "logout" | "session" | "sessions" | "oauth" | "token" | "tokens" | "signin" => "인증·로그인",
        "signup" | "register" | "registration" | "join" => "가입",
        "user" | "users" | "member" | "members" | "account" | "accounts" => "회원·계정",
        "profile" | "profiles" => "프로필",
        "admin" | "admins" | "manage" | "backoffice" => "관리·운영",
        "audit" | "audits" => "감사",
        "moderation" | "moderate" | "moderations" => "검수",
        "approval" | "approvals" => "승인",
        "role" | "roles" => "역할",
        "permission" | "permissions" => "권한",
        "order" | "orders" | "purchase" | "purchases" => "주문",
        "cart" | "carts" | "basket" | "baskets" => "장바구니",
        "checkout" => "주문 결제",
        "customer" | "customers" | "client" | "clients" => "고객",
        "payment" | "payments" | "billing" | "invoice" | "invoices" | "settlement" | "settlements" => "결제·정산",
        "article" | "articles" | "post" | "posts" => "게시글",
        "board" | "boards" => "게시판",
        "comment" | "comments" | "reply" | "replies" => "댓글",
        "notice" | "notices" => "공지",
        "faq" | "faqs" => "자주 묻는 질문",
        "qna" | "inquiry" | "inquiries" => "문의",
        "product" | "products" | "goods" | "catalog" | "catalogs" => "상품",
        "item" | "items" => "품목",
        "category" | "categories" => "분류",
        "tag" | "tags" => "태그",
        "search" => "검색",
        "booking" | "bookings" | "reservation" | "reservations" | "appointment" | "appointments" => "예약",
        "schedule" | "schedules" | "calendar" | "calendars" => "일정",
        "file" | "files" | "upload" | "uploads" | "attachment" | "attachments" | "media" => "파일·첨부",
        "image" | "images" | "photo" | "photos" => "이미지",
        "notification" | "notifications" | "alert" | "alerts" => "알림",
        "mail" | "mails" | "email" | "emails" => "메일",
        "message" | "messages" | "sms" => "메시지",
        "setting" | "settings" | "config" | "configs" | "preference" | "preferences" => "설정",
        "dashboard" | "dashboards" => "현황",
        "report" | "reports" => "보고서",
        "stat" | "stats" | "statistics" => "통계",
        "inventory" | "inventories" | "stock" | "stocks" => "재고",
        "shipment" | "shipments" | "shipping" | "delivery" | "deliveries" => "배송",
        "coupon" | "coupons" => "쿠폰",
        "point" | "points" => "포인트",
        "review" | "reviews" => "후기",
        "employee" | "employees" | "staff" | "staffs" => "직원",
        "department" | "departments" | "dept" | "depts" => "부서",
        "company" | "companies" => "회사",
        "contract" | "contracts" => "계약",
        "patient" | "patients" => "환자",
        "doctor" | "doctors" => "의사",
        "hospital" | "hospitals" => "병원",
        "student" | "students" => "학생",
        "course" | "courses" => "과정",
        "grade" | "grades" => "등급",
        "code" | "codes" => "코드",
        "log" | "logs" => "기록",
        "history" | "histories" => "이력",
        "export" | "exports" => "내보내기",
        "favorite" | "favorites" | "bookmark" | "bookmarks" => "즐겨찾기",
        "follow" | "follows" | "follower" | "followers" => "팔로우",
        "health" | "healthz" | "ping" => "서비스 상태",
        "status" | "statuses" => "상태",
        "address" | "addresses" => "주소",
        "store" | "stores" | "shop" | "shops" => "매장",
        "feed" | "feeds" => "피드",
        "event" | "events" => "이벤트",
        "task" | "tasks" | "todo" | "todos" => "할 일",
        "project" | "projects" => "프로젝트",
        "team" | "teams" => "팀",
        "group" | "groups" => "그룹",
        "menu" | "menus" => "메뉴",
        "core" => "핵심 업무",
        _ => return None,
    })
}

/// 낱말이 모두 사전에 있으면 한국어 이름표를 만든다(`order-items` → `주문 품목`). 하나라도 모르면 None
pub fn kr_label(key: &str) -> Option<String> {
    let low = key.trim().to_ascii_lowercase();
    if let Some(w) = kr_word(&low) {
        return Some(w.to_string());
    }
    let words: Vec<String> = camel_to_snake(key.trim()).split(['_', '-', ' ', '.']).filter(|w| !w.is_empty()).map(str::to_string).collect();
    if words.len() < 2 {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for w in &words {
        let kr = kr_word(w)?;
        if out.last() != Some(&kr) {
            out.push(kr);
        }
    }
    Some(out.join(" "))
}

/// 도메인 이름표. 사전에 없으면 코드 이름을 그대로 쓴다(초안은 '이름 확인 필요'를 내부 메모로 남긴다)
fn domain_label_kr(key: &str) -> String {
    kr_label(key).unwrap_or_else(|| to_pascal(key))
}

/// 여러 AS-IS 분석 리포트를 하나로 병합한다(로컬 폴더 + Git 저장소 병합 분석용)
pub fn merge_as_is_reports(parts: Vec<AsIsReport>) -> AsIsReport {
    let mut merged = AsIsReport::default();
    let mut fw_set = BTreeSet::new();
    let mut env_set = BTreeSet::new();
    let mut auth_set = BTreeSet::new();
    let mut int_set = BTreeSet::new();
    let mut job_set = BTreeSet::new();
    let mut seen_jobs: BTreeSet<(String, String, String, usize)> = BTreeSet::new();
    let mut debt_set = BTreeSet::new();
    let mut seen_ent = BTreeSet::new();
    let mut seen_scr = BTreeSet::new();
    let mut seen_risk = BTreeSet::new();
    let mut all_eps = Vec::new();
    for (source_at, part) in parts.into_iter().enumerate() {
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
        merged.partial |= part.partial;
        for g in part.skipped {
            match merged.skipped.iter_mut().find(|m| m.reason == g.reason) {
                Some(m) => {
                    m.count += g.count;
                    for ex in g.examples {
                        if m.examples.len() < SKIP_EXAMPLES {
                            m.examples.push(ex);
                        }
                    }
                }
                None => merged.skipped.push(g),
            }
        }
        for st in part.stack {
            if !merged.stack.iter().any(|m| m.kind == st.kind && m.name == st.name && m.version == st.version) {
                merged.stack.push(st);
            }
        }
        merged.test_cases += part.test_cases;
        merged.empty_test_files.extend(part.empty_test_files);
        merged.debt_items.extend(part.debt_items);
        merged.rule_candidates.extend(part.rule_candidates);
        merged.upgrade_items.extend(part.upgrade_items);
        // 같은 코드를 두 번 넣은 경우(같은 파일·같은 이름·같은 일정)만 하나로 본다. 원천마다 파일 경로는 저장소 안의 상대 경로라
        // 다른 저장소가 같은 경로에 같은 이름의 작업을 두기도 한다(일정이 다르면 둘 다 남긴다). 한 원천 안의 똑같은 작업은 차례로 가른다
        let mut nth: BTreeMap<(String, String, String), usize> = BTreeMap::new();
        for job in part.scheduled_jobs {
            let k = nth.entry((job.file.clone(), job.name.clone(), job.schedule.clone())).or_default();
            *k += 1;
            if seen_jobs.insert((job.file.clone(), job.name.clone(), job.schedule.clone(), *k)) {
                merged.scheduled_jobs.push(job);
            }
        }
        for op in part.ops_dependencies {
            // 예약 작업은 파일·일정(detail)까지 같아야 같은 작업이다(원천이 다르면 이름이 같아도 남기고, 아래에서 이름을 가른다)
            let same = |m: &OpsDependency| m.kind == op.kind && m.name == op.name && (op.kind != "예약 작업" || (m.file == op.file && m.detail == op.detail));
            if !merged.ops_dependencies.iter().any(same) {
                merged.ops_dependencies.push(op);
            }
        }
        // 접근 규칙은 보안 설정 파일 안의 차례가 뜻을 정하므로, 같은 보안 설정을 두 번 넣은 것만 하나로 본다.
        // 다른 파일·원천의 같은 규칙과 견주면 이 파일의 앞 규칙이 빠져, 그 규칙에 가려졌던 뒤 규칙이 쓰이는 규칙처럼 남는다.
        // 같은 상대 경로에 다른 보안 설정을 둔 원천은 원천 표시로 가른다
        let rules = if part.access_rules_ordered { part.access_rules } else { legacy_access_order(&part.access_rules) };
        merge_access_rules(&mut merged.access_rules, rules, source_at);
    }
    merged.access_rules_ordered = true;
    split_same_named_jobs(&mut merged.ops_dependencies);
    merged.endpoints = dedup_endpoints(&all_eps);
    merged.frameworks = fw_set.into_iter().collect();
    merged.env_vars = env_set.into_iter().collect();
    merged.auth_signals = auth_set.into_iter().collect();
    merged.integrations = int_set.into_iter().collect();
    merged.background_jobs = job_set.into_iter().collect();
    merged.domains = compute_domains(&merged.endpoints, &merged.entities, &merged.screens);
    // 결정 질문은 합친 결과로 다시 만든다(원천마다 매긴 번호가 겹치지 않고, 예약 작업 규칙의 번호와 맞게)
    merged.open_questions = decision_questions(&merged);
    merged
}

/// 원천이 다른데 이름이 같은 예약 작업(원천마다 하나뿐인 run, 이름 없는 cron 작업 등)의 이름을 한 원천 안에서와 같은 규칙으로 가른다:
/// 파일 이름을 앞에 붙이고(이미 붙어 있으면 그대로), 그래도 겹치면 번호를 붙인다. 이름이 같으면 새 인프라의 일정과 대응표가 하나로 합쳐져 나머지가 말없이 빠진다
fn split_same_named_jobs(ops: &mut [OpsDependency]) {
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for o in ops.iter().filter(|o| o.kind == "예약 작업") {
        *count.entry(o.name.clone()).or_default() += 1;
    }
    let clashing = |name: &str| count.get(name).is_some_and(|n| *n > 1);
    if !count.keys().any(|n| clashing(n)) {
        return;
    }
    let mut taken: BTreeSet<String> = ops.iter().filter(|o| o.kind == "예약 작업" && !clashing(&o.name)).map(|o| o.name.clone()).collect();
    for o in ops.iter_mut().filter(|o| o.kind == "예약 작업") {
        if !clashing(&o.name) {
            continue;
        }
        let stem = Path::new(&o.file).file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let base = if stem.is_empty() || o.name.starts_with(&format!("{stem}.")) { o.name.clone() } else { format!("{stem}.{}", o.name) };
        let mut name = base.clone();
        let mut k = 2;
        while taken.contains(&name) {
            name = format!("{base} {k}");
            k += 1;
        }
        taken.insert(name.clone());
        o.name = name;
    }
}

/// 단·복수를 같은 줄기로 본다(orders·order, categories·category)
fn domain_stem(word: &str) -> String {
    let w = word.trim().to_ascii_lowercase();
    if let Some(stem) = w.strip_suffix("ies").filter(|s| s.len() >= 3) {
        return format!("{stem}y");
    }
    w.strip_suffix('s').filter(|s| s.len() >= 3).map(str::to_string).unwrap_or(w)
}

fn existing_domain_for(map: &BTreeMap<String, (usize, usize, usize)>, raw: &str) -> Option<String> {
    let stem = domain_stem(raw);
    map.keys().find(|k| domain_stem(k) == stem).cloned()
}

fn canonical_domain_key(map: &BTreeMap<String, (usize, usize, usize)>, raw: &str) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() || matches!(clean.as_str(), "home" | "index" | "root" | "app" | "main" | "default") {
        return "core".into();
    }
    existing_domain_for(map, &clean).unwrap_or(clean)
}

/// 화면 경로·이름에서 업무 낱말만 뽑는다(admin·list·detail 같은 화면 낱말은 뺀다)
pub fn screen_words(route: &str, name: &str) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "admin", "admins", "list", "lists", "detail", "details", "view", "views", "page", "pages", "screen", "screens", "form", "forms", "edit", "new", "create", "add", "index", "main", "home",
        "dashboard", "manage", "management", "mgmt", "search", "regist", "update", "modify", "write", "read", "show", "info", "popup", "pop", "my", "all", "sub", "status", "summary",
        "overview",
    ];
    let mut out: Vec<String> = Vec::new();
    for raw in [route, name] {
        for seg in raw.split('/') {
            if seg.starts_with('{') || seg.starts_with(':') || seg.starts_with('[') {
                continue;
            }
            for w in camel_to_snake(seg).split(['_', '-', '.', ' ']) {
                let w = w.trim().to_ascii_lowercase();
                if w.len() >= 2 && w.chars().all(|ch| ch.is_ascii_alphanumeric()) && w.chars().any(|ch| ch.is_ascii_alphabetic()) && !GENERIC.contains(&w.as_str()) && !out.contains(&w) {
                    out.push(w);
                }
            }
        }
    }
    out
}

fn compute_domains(endpoints: &[DiscoveredEndpoint], entities: &[DiscoveredEntity], screens: &[DiscoveredScreen]) -> Vec<DiscoveredDomain> {
    let mut map: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for ep in endpoints {
        let key = canonical_domain_key(&map, &domain_key_of_path(&ep.path));
        map.entry(key).or_default().0 += 1;
    }
    for ent in entities {
        let raw = ent.table.to_ascii_lowercase();
        // 자식 테이블(order_items)은 부모 도메인(orders)으로 묶는다
        let target = existing_domain_for(&map, &raw)
            .or_else(|| raw.split('_').next().filter(|first| first.len() >= 3 && *first != raw).and_then(|first| existing_domain_for(&map, first)))
            .unwrap_or_else(|| canonical_domain_key(&map, &raw));
        map.entry(target).or_default().1 += 1;
    }
    for sc in screens {
        // 화면은 경로·이름의 업무 낱말로 이미 있는 도메인에 붙인다. 없을 때만 새 도메인을 만든다
        let words = screen_words(&sc.route, &sc.name);
        let target = words
            .iter()
            .find_map(|w| existing_domain_for(&map, w))
            .or_else(|| words.first().map(|w| canonical_domain_key(&map, w)))
            .unwrap_or_else(|| "core".into());
        map.entry(target).or_default().2 += 1;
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

// ---- 연계·인증·스택 판정 ------------------------------------------------------

/// 의존성 좌표·import 이름으로 외부 연계와 데이터저장소를 가른다. 파일 본문의 낱말 일부로는 판정하지 않는다(거짓 신호 방지)
fn integration_of(spec: &str) -> Option<&'static str> {
    let s = spec.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
    if s.is_empty() || s.starts_with('.') || s.starts_with('/') {
        return None;
    }
    let last = s.rsplit(['/', ':', '.']).next().unwrap_or(s.as_str()).to_string();
    let has = |marks: &[&str]| marks.iter().any(|m| s.contains(m));
    let aws = |svc: &str| (s.contains("awssdk") || s.contains("aws-sdk") || s.contains("amazonaws")) && last == svc;
    if has(&["mariadb"]) {
        Some("MariaDB")
    } else if has(&["mysql"]) {
        Some("MySQL")
    } else if has(&["ojdbc", "cx_oracle", "oracledb", "oracle.jdbc", "godror"]) {
        Some("Oracle")
    } else if has(&["mssql", "sqlserver", "tedious", "microsoft.data.sqlclient"]) {
        Some("SQL Server")
    } else if has(&["tibero"]) {
        Some("Tibero")
    } else if has(&["cubrid"]) {
        Some("CUBRID")
    } else if has(&["altibase"]) {
        Some("Altibase")
    } else if has(&["postgresql", "psycopg", "asyncpg", "jackc/pgx", "lib/pq", "node-postgres"]) || s == "pg" || s == "postgres" {
        Some("PostgreSQL")
    } else if has(&["mongodb", "mongoose", "pymongo", "mongo-driver"]) || s == "mongo" {
        Some("MongoDB")
    } else if has(&["redis", "jedis", "lettuce"]) {
        Some("Redis")
    } else if has(&[
        "spring-boot-starter-mail",
        "org.springframework.mail",
        "javax.mail",
        "jakarta.mail",
        "javamail",
        "nodemailer",
        "sendgrid",
        "mailgun",
        "client-ses",
        "aws-java-sdk-ses",
        "services.ses",
        "simpleemail",
        "smtplib",
        "net/smtp",
        "postmark",
        "commons-email",
        "lettre",
        "aws_sdk_ses",
        "mailhog",
        "mailpit",
    ]) || aws("ses")
    {
        Some("이메일/SMTP/SES")
    } else if has(&["client-s3", "aws-java-sdk-s3", "services.s3", "service/s3", "minio", "aws_sdk_s3", "multer-s3"]) || aws("s3") {
        Some("S3/파일 저장소")
    } else if has(&["kafka", "amqp", "rabbitmq", "bullmq", "client-sqs", "aws-java-sdk-sqs", "services.sqs", "service/sqs", "activemq", "aws_sdk_sqs"]) || s == "bull" || s == "pika" || aws("sqs") {
        Some("메시지 큐/SQS/Kafka")
    } else if has(&["stripe", "iamport", "tosspayments", "portone", "inicis", "braintree", "paypal"]) {
        Some("결제/PG")
    } else if has(&["socket.io", "websocket", "sockjs", "web.socket"]) || s == "ws" {
        Some("실시간/WebSocket")
    } else if has(&["elasticsearch", "opensearch", "solr"]) {
        Some("검색 엔진")
    } else {
        None
    }
}

/// 의존성 좌표·import 이름으로 인증 방식을 가른다
fn auth_of(spec: &str) -> Option<&'static str> {
    let s = spec.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
    if s.is_empty() || s.starts_with('.') || s.starts_with('/') {
        return None;
    }
    let has = |marks: &[&str]| marks.iter().any(|m| s.contains(m));
    if has(&["spring-boot-starter-security", "spring-security", "org.springframework.security"]) {
        Some("Spring Security")
    } else if has(&["next-auth", "@auth/"]) {
        Some("NextAuth")
    } else if has(&["jwt", "jsonwebtoken", "python-jose", "node-jose", "jose4j"]) || s == "jose" {
        // 이름에 jwt 가 든 패키지·import 는 모두 JWT 다(Flask-JWT-Extended·flask_jwt_extended·fastapi-jwt-auth·djangorestframework-simplejwt·PyJWT·golang-jwt·passport-jwt 등)
        Some("JWT")
    } else if has(&["passport"]) {
        Some("Passport")
    } else if has(&["keycloak"]) {
        Some("Keycloak")
    } else if has(&["cognito"]) {
        Some("Cognito")
    } else if has(&["oauth2", "oauth", "authlib"]) {
        Some("OAuth2")
    } else if has(&["bcrypt"]) {
        Some("bcrypt")
    } else if has(&["argon2"]) {
        Some("Argon2")
    } else if has(&["speakeasy", "otplib", "pyotp"]) {
        Some("2FA/MFA")
    } else if has(&["express-session", "cookie-session", "flask-login", "spring-session"]) {
        Some("세션 로그인")
    } else {
        None
    }
}

/// 코드 안의 관용구로 읽는 인증 신호(Spring Security 설정, 폼 로그인, 토큰 검증 등)
const AUTH_IDIOMS: &[(&str, &str)] = &[
    ("WebSecurityConfigurerAdapter", "Spring Security"),
    ("SecurityFilterChain", "Spring Security"),
    ("@EnableWebSecurity", "Spring Security"),
    ("formLogin(", "폼 로그인(세션)"),
    ("httpBasic(", "HTTP 기본 인증"),
    ("oauth2Login(", "OAuth2"),
    ("oauth2ResourceServer(", "OAuth2"),
    ("@PreAuthorize", "메서드 권한 검사"),
    ("@Secured", "메서드 권한 검사"),
    ("@RolesAllowed", "메서드 권한 검사"),
    ("jwt.sign(", "JWT"),
    ("jwt.verify(", "JWT"),
    ("Jwts.", "JWT"),
    ("JWT.create(", "JWT"),
    ("jwt.encode(", "JWT"),
    ("jwt.decode(", "JWT"),
    ("@jwt_required", "JWT"),
    ("verify_jwt_in_request(", "JWT"),
    ("create_access_token(", "JWT"),
    ("AuthGuard('jwt')", "JWT"),
    ("AuthGuard(\"jwt\")", "JWT"),
    ("passport.authenticate(", "Passport"),
    ("'Bearer ", "Bearer Token"),
    ("\"Bearer ", "Bearer Token"),
    ("`Bearer ", "Bearer Token"),
    ("@login_required", "세션 로그인"),
    ("LoginRequiredMixin", "세션 로그인"),
    ("BCryptPasswordEncoder", "bcrypt"),
    ("getServerSession(", "NextAuth"),
];

/// 연계 이름표 → (운영 의존성 종류, 이름)
fn ops_kind_of(label: &str) -> (&'static str, String) {
    match label {
        "이메일/SMTP/SES" => ("메일", "메일 발송".into()),
        "S3/파일 저장소" => ("파일 저장소", label.into()),
        "메시지 큐/SQS/Kafka" => ("메시지 큐", label.into()),
        "Redis" => ("캐시", label.into()),
        "결제/PG" => ("결제", label.into()),
        "실시간/WebSocket" => ("실시간", label.into()),
        "검색 엔진" => ("검색 엔진", label.into()),
        _ => ("데이터베이스", label.into()),
    }
}

/// 데이터베이스 엔진 이름표인지
pub fn is_database_label(label: &str) -> bool {
    matches!(label, "PostgreSQL" | "MySQL" | "MariaDB" | "Oracle" | "SQL Server" | "Tibero" | "CUBRID" | "Altibase" | "MongoDB" | "H2" | "SQLite" | "DB2" | "HSQLDB" | "Derby" | "CockroachDB")
}

/// Prisma datasource 의 provider → DB 엔진 이름표(모르는 값이면 None)
fn prisma_provider_label(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "postgresql" | "postgres" => Some("PostgreSQL"),
        "mysql" => Some("MySQL"),
        "sqlserver" => Some("SQL Server"),
        "mongodb" => Some("MongoDB"),
        "sqlite" => Some("SQLite"),
        "cockroachdb" => Some("CockroachDB"),
        _ => None,
    }
}

fn jdbc_label(engine: &str) -> &'static str {
    match engine.to_ascii_lowercase().as_str() {
        "mariadb" => "MariaDB",
        "mysql" => "MySQL",
        "oracle" => "Oracle",
        "sqlserver" => "SQL Server",
        "postgresql" => "PostgreSQL",
        "h2" => "H2",
        "sqlite" => "SQLite",
        "db2" => "DB2",
        "tibero" => "Tibero",
        "cubrid" => "CUBRID",
        "altibase" => "Altibase",
        "hsqldb" => "HSQLDB",
        _ => "Derby",
    }
}

fn scheme_label(scheme: &str) -> &'static str {
    match scheme.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => "PostgreSQL",
        "mysql" => "MySQL",
        "mariadb" => "MariaDB",
        "redis" | "rediss" => "Redis",
        "amqp" | "amqps" => "메시지 큐/SQS/Kafka",
        _ => "MongoDB",
    }
}

fn line_at(text: &str, byte_idx: usize) -> usize {
    text.as_bytes()[..byte_idx.min(text.len())].iter().filter(|b| **b == b'\n').count() + 1
}

/// 한 줄로 줄이고 길이를 자른다(근거 표시용)
fn one_line(text: &str, max_chars: usize) -> String {
    let flat = text.replace('\u{FFFD}', "").split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars { flat } else { format!("{}…", flat.chars().take(max_chars).collect::<String>()) }
}

/// 비밀값으로 보이는 설정·환경 변수 이름이면 값을 감춘다(인프라·개발환경과 같은 기준 `infra::is_secret_env`: DB_PASS·SMTP_PW·MYSQL_PWD 포함).
/// 이름이 평범해도 값에 접속 정보(`사용자:비밀번호@`)가 들어 있으면 감춘다
fn shown_config_value(key: &str, value: &str) -> String {
    if crate::design::infra::is_secret_env(key) || crate::design::infra::looks_like_credential(value) {
        "(값 숨김)".into()
    } else {
        one_line(value, 80)
    }
}

fn xml_tag<'a>(body: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&close)? + start;
    Some(body[start..end].trim())
}

/// 의존성 파일에서 (좌표·이름, 줄 번호, 시험·개발용 여부)를 뽑는다
fn manifest_dependencies(fname: &str, text: &str) -> Vec<(String, usize, bool)> {
    let mut out = Vec::new();
    match fname {
        "pom.xml" => {
            for m in RE_POM_BLOCK.captures_iter(text) {
                let body = m.get(2).map(|x| x.as_str()).unwrap_or("");
                let Some(artifact) = xml_tag(body, "artifactId") else { continue };
                let group = xml_tag(body, "groupId").unwrap_or("");
                let test = xml_tag(body, "scope").is_some_and(|s| s == "test");
                let spec = if group.is_empty() { artifact.to_string() } else { format!("{group}:{artifact}") };
                out.push((spec, line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0)), test));
            }
        }
        "build.gradle" | "build.gradle.kts" => {
            for m in RE_GRADLE_DEP.captures_iter(text) {
                let whole = m.get(0).expect("전체");
                out.push((m[1].to_string(), line_at(text, whole.start()), whole.as_str().trim_start().starts_with("test")));
            }
            for m in RE_GRADLE_PLUGIN.captures_iter(text) {
                out.push((m[1].to_string(), line_at(text, m.get(0).expect("전체").start()), false));
            }
        }
        "package.json" => {
            if let Ok(v) = serde_json::from_str::<Value>(text) {
                for (key, dev) in [("dependencies", false), ("peerDependencies", false), ("optionalDependencies", false), ("devDependencies", true)] {
                    if let Some(obj) = v.get(key).and_then(Value::as_object) {
                        for name in obj.keys() {
                            let line = text.find(&format!("\"{name}\"")).map(|i| line_at(text, i)).unwrap_or(1);
                            out.push((name.clone(), line, dev));
                        }
                    }
                }
            }
        }
        "requirements.txt" => {
            for (i, l) in text.lines().enumerate() {
                let t = l.trim();
                if t.is_empty() || t.starts_with('#') || t.starts_with('-') {
                    continue;
                }
                if let Some(c) = RE_PKG_NAME.captures(t) {
                    out.push((c[1].to_string(), i + 1, false));
                }
            }
        }
        "pyproject.toml" | "cargo.toml" => {
            let mut in_table = false;
            let mut in_array = false;
            for (i, l) in text.lines().enumerate() {
                let t = l.trim();
                if t.starts_with('[') && !in_array {
                    in_table = t.contains("dependencies");
                    continue;
                }
                if t.contains("dependencies") && t.contains('=') && t.contains('[') {
                    in_array = true;
                }
                if in_array {
                    for q in RE_QUOTED.captures_iter(t) {
                        if let Some(c) = RE_PKG_NAME.captures(&q[1]) {
                            out.push((c[1].to_string(), i + 1, false));
                        }
                    }
                    if t.contains(']') {
                        in_array = false;
                    }
                } else if in_table && t.contains('=') && !t.starts_with('#') {
                    if let Some(c) = RE_PKG_NAME.captures(t) {
                        out.push((c[1].to_string(), i + 1, false));
                    }
                }
            }
        }
        "go.mod" => {
            for m in RE_GO_REQUIRE.captures_iter(text) {
                out.push((m[1].to_string(), line_at(text, m.get(0).expect("전체").start()), false));
            }
        }
        _ => {}
    }
    out
}

fn version_number(raw: &str) -> Vec<u32> {
    raw.trim().trim_start_matches(['^', '~', '>', '<', '=', 'v', ' ']).split(['.', '-', ' ', ',']).map_while(|p| p.parse::<u32>().ok()).collect()
}

/// `1.8` · `11` · `VERSION_1_8` · `17.0.2` → 자바 주 버전
fn java_major(raw: &str) -> Option<u32> {
    let t = raw.trim().trim_matches(['\'', '"']).trim_start_matches("JavaVersion.").trim_start_matches("VERSION_").replace('_', ".");
    let t = t.strip_prefix("1.").filter(|r| !r.is_empty()).map(str::to_string).unwrap_or(t);
    t.split(['.', '-']).next()?.parse::<u32>().ok().filter(|v| (1..=40).contains(v))
}

fn java_support(major: u32) -> (&'static str, String) {
    match major {
        0..=7 => ("지원 종료", format!("Java {major}은 지원이 끝난 버전입니다")),
        8 | 11 => ("확인 필요", "오래된 LTS 버전입니다. Spring Boot 3 이상은 Java 17 이상이 필요합니다".into()),
        9 | 10 | 12..=16 | 18..=20 | 22..=24 => ("지원 종료", "LTS가 아니어서 지원 기간이 끝난 버전입니다".into()),
        _ => ("", String::new()),
    }
}

fn spring_boot_support(version: &str) -> (&'static str, String) {
    match version_number(version).first().copied() {
        Some(0..=2) => ("지원 종료", "Spring Boot 2.x 이하는 공개 지원이 끝났습니다(2.7도 2023년 11월 종료). 3 이상으로 올리려면 Java 17과 jakarta.* 전환이 필요합니다".into()),
        Some(3) => ("확인 필요", "Spring Boot 3.x 의 공개 지원 기간을 확인하십시오".into()),
        _ => ("", String::new()),
    }
}

fn node_support(version: &str) -> (&'static str, String) {
    match version_number(version).first().copied() {
        Some(0..=20) => ("지원 종료", "Node.js 20 이하는 공개 지원이 끝났습니다".into()),
        _ => ("", String::new()),
    }
}

fn python_support(version: &str) -> (&'static str, String) {
    let v = version_number(version);
    match (v.first().copied(), v.get(1).copied()) {
        (Some(0..=2), _) | (Some(3), Some(0..=9)) => ("지원 종료", "Python 3.9 이하는 지원이 끝났습니다".into()),
        _ => ("", String::new()),
    }
}

fn stack(kind: &str, name: &str, version: &str, file: &str, line: usize) -> StackItem {
    StackItem { kind: kind.into(), name: name.into(), version: version.trim().to_string(), file: file.into(), line, ..Default::default() }
}

fn with_support(mut item: StackItem, support: (&str, String)) -> StackItem {
    item.support = support.0.into();
    item.note = support.1;
    item
}

/// pom.xml 의 `${속성}` 버전을 `<properties>` 에서 찾는다
fn pom_property(text: &str, raw: &str) -> String {
    let t = raw.trim();
    match t.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
        Some(prop) => xml_tag(text, prop).unwrap_or("").to_string(),
        None => t.to_string(),
    }
}

/// 의존성 파일에서 빌드 도구·언어·프레임워크 버전을 읽는다
fn stack_from_manifest(c: &mut Collect, rel: &str, fname: &str, text: &str) {
    match fname {
        "pom.xml" => {
            c.stack_item(stack("빌드 도구", "Maven", "", rel, 1));
            let mut boot: Option<(String, usize)> = None;
            let mut spring: Option<(String, usize)> = None;
            let mut egov: Option<(String, usize)> = None;
            for m in RE_POM_BLOCK.captures_iter(text) {
                let body = &m[2];
                let line = line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0));
                let artifact = xml_tag(body, "artifactId").unwrap_or("");
                let group = xml_tag(body, "groupId").unwrap_or("");
                let version = pom_property(text, xml_tag(body, "version").unwrap_or(""));
                if version.is_empty() {
                    continue;
                }
                if boot.is_none() && matches!(artifact, "spring-boot-starter-parent" | "spring-boot-dependencies" | "spring-boot-maven-plugin") {
                    boot = Some((version, line));
                } else if spring.is_none() && group == "org.springframework" && artifact.starts_with("spring-") {
                    spring = Some((version, line));
                } else if egov.is_none() && group.starts_with("egovframework") {
                    egov = Some((version, line));
                }
            }
            if boot.is_none()
                && let Some(v) = xml_tag(text, "spring-boot.version")
            {
                boot = Some((v.to_string(), text.find("<spring-boot.version>").map(|i| line_at(text, i)).unwrap_or(1)));
            }
            if let Some((v, line)) = boot {
                let sup = spring_boot_support(&v);
                c.stack_item(with_support(stack("프레임워크", "Spring Boot", &v, rel, line), sup));
            } else if let Some((v, line)) = spring {
                let sup = match version_number(&v).first().copied() {
                    Some(0..=5) => ("지원 종료", "Spring Framework 5.3 이하는 공개 지원이 끝났습니다(2024년 8월)".to_string()),
                    Some(6) => ("확인 필요", "Spring Framework 6.x 의 공개 지원 기간을 확인하십시오".to_string()),
                    _ => ("", String::new()),
                };
                c.stack_item(with_support(stack("프레임워크", "Spring Framework", &v, rel, line), sup));
            }
            if let Some((v, line)) = egov {
                c.stack_item(with_support(stack("프레임워크", "전자정부 표준프레임워크", &v, rel, line), ("확인 필요", "기반 Spring 버전과 지원 기간을 확인하십시오".into())));
            }
            for tag in ["java.version", "maven.compiler.release", "maven.compiler.source", "maven.compiler.target", "release", "source"] {
                if let Some(v) = xml_tag(text, tag).map(|v| pom_property(text, v))
                    && let Some(major) = java_major(&v)
                {
                    let line = text.find(&format!("<{tag}>")).map(|i| line_at(text, i)).unwrap_or(1);
                    c.stack_item(with_support(stack("언어", "Java", &v, rel, line), java_support(major)));
                    break;
                }
            }
        }
        "build.gradle" | "build.gradle.kts" => {
            c.stack_item(stack("빌드 도구", "Gradle", "", rel, 1));
            for m in RE_GRADLE_PLUGIN.captures_iter(text) {
                let line = line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0));
                if &m[1] == "org.springframework.boot" {
                    let sup = spring_boot_support(&m[2]);
                    c.stack_item(with_support(stack("프레임워크", "Spring Boot", &m[2], rel, line), sup));
                } else if m[1].contains("kotlin") {
                    c.stack_item(stack("언어", "Kotlin", &m[2], rel, line));
                }
            }
            if let Some(i) = text.find("spring-boot-gradle-plugin:") {
                let v: String = text[i + "spring-boot-gradle-plugin:".len()..].chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '.' || *ch == '-').collect();
                if !v.is_empty() {
                    let sup = spring_boot_support(&v);
                    c.stack_item(with_support(stack("프레임워크", "Spring Boot", &v, rel, line_at(text, i)), sup));
                }
            }
            if let Some(m) = RE_GRADLE_JAVA.captures(text) {
                let raw = m.get(1).or(m.get(2)).or(m.get(3)).map(|x| x.as_str()).unwrap_or("");
                if let Some(major) = java_major(raw) {
                    let line = line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0));
                    c.stack_item(with_support(stack("언어", "Java", &raw.replace('_', "."), rel, line), java_support(major)));
                }
            }
        }
        "package.json" => {
            c.stack_item(stack("빌드 도구", "npm", "", rel, 1));
            let Ok(v) = serde_json::from_str::<Value>(text) else { return };
            if let Some(node) = v.pointer("/engines/node").and_then(Value::as_str) {
                let line = text.find("\"engines\"").map(|i| line_at(text, i)).unwrap_or(1);
                c.stack_item(with_support(stack("언어", "Node.js", node, rel, line), node_support(node)));
            }
            for (dep, label) in [("express", "Express"), ("next", "Next.js"), ("react", "React"), ("vue", "Vue"), ("@nestjs/core", "NestJS"), ("nuxt", "Nuxt"), ("@angular/core", "Angular"), ("angular", "AngularJS"), ("fastify", "Fastify"), ("koa", "Koa")] {
                let ver = v.pointer(&format!("/dependencies/{}", dep.replace('/', "~1"))).and_then(Value::as_str);
                if let Some(ver) = ver {
                    let line = text.find(&format!("\"{dep}\"")).map(|i| line_at(text, i)).unwrap_or(1);
                    let major = version_number(ver).first().copied();
                    let sup = match (label, major) {
                        ("Vue", Some(0..=2)) => ("지원 종료", "Vue 2 는 2023년 말에 지원이 끝났습니다".to_string()),
                        ("AngularJS", _) => ("지원 종료", "AngularJS(1.x)는 2022년 1월에 지원이 끝났습니다".to_string()),
                        _ => ("", String::new()),
                    };
                    c.stack_item(with_support(stack("프레임워크", label, ver, rel, line), sup));
                }
            }
        }
        "pyproject.toml" | "requirements.txt" => {
            c.stack_item(stack("빌드 도구", if fname == "pyproject.toml" { "Poetry/pip" } else { "pip" }, "", rel, 1));
            for (i, l) in text.lines().enumerate() {
                let t = l.trim();
                let py = t.strip_prefix("requires-python").or_else(|| t.strip_prefix("python ").filter(|_| t.contains('=')).or_else(|| t.strip_prefix("python=")));
                if let Some(rest) = py {
                    let v = rest.trim_start_matches([' ', '=']).trim_matches('"');
                    if !v.is_empty() {
                        c.stack_item(with_support(stack("언어", "Python", v, rel, i + 1), python_support(v)));
                    }
                }
                let low = t.to_ascii_lowercase();
                if let Some(rest) = low.strip_prefix("django").filter(|r| r.starts_with("==") || r.starts_with(">=") || r.starts_with("~=")) {
                    let ver = rest.trim_start_matches(['=', '>', '~']);
                    let sup = match version_number(ver).first().copied() {
                        Some(0..=4) => ("지원 종료", "Django 4.2 이하는 지원이 끝났습니다".to_string()),
                        _ => ("", String::new()),
                    };
                    c.stack_item(with_support(stack("프레임워크", "Django", ver, rel, i + 1), sup));
                }
            }
        }
        "go.mod" => {
            c.stack_item(stack("빌드 도구", "Go 모듈", "", rel, 1));
            for (i, l) in text.lines().enumerate() {
                if let Some(v) = l.trim().strip_prefix("go ") {
                    c.stack_item(stack("언어", "Go", v.trim(), rel, i + 1));
                    break;
                }
            }
        }
        "cargo.toml" => c.stack_item(stack("빌드 도구", "Cargo", "", rel, 1)),
        _ => {}
    }
}

/// 레거시 스택을 한 줄로(언어 · 프레임워크 · 템플릿 · 데이터베이스 · 빌드 도구)
pub fn stack_summary(items: &[StackItem]) -> String {
    let mut parts = Vec::new();
    for kind in ["언어", "프레임워크", "템플릿", "데이터베이스", "빌드 도구"] {
        for it in items.iter().filter(|s| s.kind == kind) {
            let label = if it.version.is_empty() { it.name.clone() } else { format!("{} {}", it.name, it.version) };
            if !parts.contains(&label) {
                parts.push(label);
            }
        }
    }
    parts.join(" · ")
}

// ---- 설정 파일 --------------------------------------------------------------

/// 설정 값이 서버 폴더 경로인지(파일 내보내기·올리기 폴더). `${VAR:/var/x}` 는 기본값을 본다
fn path_value(value: &str) -> Option<String> {
    let mut v = value.trim().trim_matches(['"', '\'']).to_string();
    if let Some(m) = RE_ENV_PLACEHOLDER.captures(&v) {
        v = m.get(2).map(|x| x.as_str().to_string()).unwrap_or_default();
    }
    let v = v.trim().trim_start_matches("file:").to_string();
    if v.is_empty() || v.contains("://") || v.starts_with("classpath") || v.contains('$') {
        return None;
    }
    let segs = v.trim_matches('/').split('/').filter(|s| !s.is_empty()).count();
    let relative = (v.starts_with("./") || v.starts_with("../")) && segs >= 1 && v.trim_start_matches(['.', '/']).len() >= 2;
    let is_path = (v.starts_with('/') && segs >= 2) || v.starts_with("~/") || relative || v.contains('\\') || (v.len() > 2 && v.as_bytes()[1] == b':' && v.as_bytes()[0].is_ascii_alphabetic());
    is_path.then_some(v)
}

fn is_dir_key(k: &str) -> bool {
    ["dir", "path", "folder", "location", "upload", "export", "storage", "root"].iter().any(|w| k.contains(w))
        && !["context-path", "servlet", "url", "uri", "prefix", "suffix", "pattern", "mapping", "classpath", "endpoint"].iter().any(|w| k.contains(w))
        && !is_log_key(k)
}

/// 로그 설정 열쇠인지(`logging.file.path`·`logging.path`·`app.log.dir`·`server.tomcat.accesslog.directory`).
/// 로그 폴더는 업무 파일을 두는 서버 폴더가 아니다(컨테이너 로그는 CloudWatch 로그 그룹으로 간다). `catalog`·`blog` 같은 낱말은 로그가 아니다
fn is_log_key(k: &str) -> bool {
    // 붙여 쓴 낱말(`logfile`·`logdir`·`logsPath`·`logFolder`)도 로그 위치다. `login`·`logo` 는 아니다
    const PLACE: [&str; 10] = ["file", "files", "dir", "dirs", "path", "folder", "root", "location", "home", "base"];
    k.to_ascii_lowercase().split(['.', '-', '_', '[', ']']).any(|w| {
        matches!(w, "log" | "logs" | "logging" | "logback" | "log4j" | "log4j2" | "logger" | "accesslog")
            || ["logs", "log"].iter().any(|p| w.strip_prefix(p).is_some_and(|rest| PLACE.contains(&rest)))
    })
}

fn config_key_signal(c: &mut Collect, rel: &str, line: usize, key: &str, value: &str) {
    let k = key.to_ascii_lowercase();
    // 원래 열쇠로 판정한다(소문자로 바꾸면 낙타 꼴 `smtpPw` 의 낱말 경계를 잃는다)
    let shown = shown_config_value(key, value);
    if k.starts_with("spring.mail.") || k.starts_with("mail.") || k.contains(".mail.") || k.contains("smtp") {
        c.integration("이메일/SMTP/SES", rel, line);
        let detail = format!("{key}={shown}");
        if let Some(op) = c.ops.iter_mut().find(|o| o.kind == "메일") {
            if k.ends_with("host") && !op.detail.contains("host=") {
                op.detail = detail;
                op.file = rel.into();
                op.line = line;
            }
        } else {
            c.op("메일", "메일 발송", detail, rel, line);
        }
    }
    if k.contains("redis.") {
        c.integration_op("Redis", format!("설정 {key}"), rel, line);
    }
    if k.starts_with("spring.kafka.") || k.contains("kafka.bootstrap") || k.starts_with("spring.rabbitmq.") || k.contains("rabbitmq.") {
        c.integration_op("메시지 큐/SQS/Kafka", format!("설정 {key}"), rel, line);
    }
    if (k.contains("driver-class-name") || k.contains("driverclassname") || k.ends_with(".driver"))
        && let Some(label) = integration_of(value)
    {
        c.integration_op(label, format!("드라이버 {}", one_line(value, 60)), rel, line);
    }
    if is_dir_key(&k)
        && let Some(path) = path_value(value)
    {
        let detail = if value.contains("${") { format!("{key}={shown}, 서버 폴더 {path}") } else { format!("{key}={shown}") };
        c.op("파일 경로", key, detail, rel, line);
    }
    if k == "distributionurl"
        && let Some(i) = value.find("gradle-")
    {
        let v: String = value[i + 7..].chars().take_while(|ch| ch.is_ascii_digit() || *ch == '.').collect();
        let v = v.trim_end_matches('.').to_string();
        if !v.is_empty() {
            c.stack_item(stack("빌드 도구", "Gradle", &v, rel, line));
        }
    }
}

fn config_signals(c: &mut Collect, rel: &str, fname: &str, ext: &str, text: &str) {
    let is_props = fname.ends_with(".properties");
    let is_yaml = ext == "yml" || ext == "yaml";
    let is_xml = ext == "xml";
    let is_compose = fname.starts_with("docker-compose");
    let is_dotenv = fname.starts_with(".env.");
    let is_dockerfile = fname == "dockerfile";
    let mut yaml_stack: Vec<(usize, String)> = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || (is_props && trimmed.starts_with('!')) {
            continue;
        }
        for m in RE_JDBC_URL.captures_iter(line) {
            let label = jdbc_label(&m[1]);
            c.integration_op(label, format!("연결 주소 jdbc:{}", m[1].to_ascii_lowercase()), rel, line_no);
        }
        for m in RE_URL_SCHEME.captures_iter(line) {
            let label = scheme_label(&m[1]);
            c.integration_op(label, format!("연결 주소 {}://", m[1].to_ascii_lowercase()), rel, line_no);
        }
        // 이 줄의 설정 열쇠(spring.datasource.password 등)를 먼저 읽는다. 비밀 꼴 열쇠에 쓴 `${VAR:기본값}` 의 기본값은 감춘다.
        // 열쇠는 설정 줄(`열쇠=값`·YAML), 목록·셸 꼴 대입(`- SPRING_DATASOURCE_PASSWORD=${…}`·`export DB_PASSWORD=${…}`),
        // XML 의 이름 속성(`name="password" value="${…}"`)과 값을 담은 속성 이름(`password="${…}"`)에서 읽는다
        let kv = config_line_kv(line, is_props, is_yaml, &mut yaml_stack);
        let secret_line = kv.as_ref().is_some_and(|(k, _)| crate::design::infra::is_secret_env(k))
            || RE_ASSIGN_KEY.captures(line).is_some_and(|a| crate::design::infra::is_secret_env(&a[1]))
            || (is_xml
                && RE_XML_ATTR.captures_iter(line).any(|a| {
                    (matches!(&a[1], "name" | "key" | "id") && crate::design::infra::is_secret_env(&a[2])) || (a[2].contains("${") && crate::design::infra::is_secret_env(&a[1]))
                }));
        for m in RE_ENV_PLACEHOLDER.captures_iter(line) {
            c.env(&m[1], rel, line_no, m.get(2).map(|x| x.as_str()).unwrap_or(""));
            if secret_line {
                c.secret_env.insert(m[1].to_string());
            }
        }
        if is_dockerfile && let Some(m) = RE_DOCKER_ENV.captures(line) {
            c.env(&m[1], rel, line_no, "");
        }
        if is_dotenv && let Some(m) = RE_DOTENV_KEY.captures(line) {
            c.env(&m[1], rel, line_no, "");
        }
        if is_compose && let Some(m) = RE_COMPOSE_IMAGE.captures(line) {
            let image = m[1].split(':').next().unwrap_or("");
            let base = image.rsplit('/').next().unwrap_or(image);
            if let Some(label) = integration_of(base) {
                c.integration_op(label, format!("컨테이너 이미지 {image}"), rel, line_no);
            }
        }
        if let Some((key, value)) = kv {
            config_key_signal(c, rel, line_no, &key, &value);
        }
        if is_xml {
            for m in RE_XML_ATTR.captures_iter(line) {
                if &m[1] == "class"
                    && let Some(label) = integration_of(&m[2])
                {
                    c.integration_op(label, format!("빈 {}", one_line(&m[2], 80)), rel, line_no);
                }
            }
        }
    }
}

/// `@Value("${X:기본값}")` 를 단 필드·매개변수·세터의 이름(`private String password;` → password, `String apiToken,` → apiToken,
/// Kotlin `lateinit var dbPw: String` → dbPw, `void setPassword(` → setPassword). 애너테이션만 있는 줄이면 다음 선언 줄(다른 애너테이션은 건너뜀)에서 찾는다.
/// `rest` 는 그 줄에서 `${…}` 뒤의 글이다
fn declared_name<'a>(rest: &str, following: impl Iterator<Item = &'a str>) -> Option<String> {
    let last_word = |s: &str| -> Option<String> {
        let end = s.find([';', ',', '=', '{', '(', ')', '@', ':']).unwrap_or(s.len());
        s[..end].split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).filter(|w| !w.is_empty()).last().map(str::to_string)
    };
    let tail = rest.trim_start_matches(|ch: char| ch == '"' || ch == ')' || ch.is_whitespace());
    // 애너테이션 뒤의 줄 끝 주석(`// 메일 비밀번호`)은 선언이 아니다
    if !tail.trim().is_empty() && !tail.starts_with("//") {
        return last_word(tail);
    }
    following.map(str::trim).find(|l| !l.is_empty() && !l.starts_with('@') && !l.starts_with("//")).and_then(last_word)
}

/// 설정 파일 한 줄의 (열쇠, 값). YAML 은 들여쓰기로 윗 열쇠를 이어 붙인다(`spring:` 아래 `mail:` 아래 `host:` → `spring.mail.host`)
fn config_line_kv(line: &str, is_props: bool, is_yaml: bool, yaml_stack: &mut Vec<(usize, String)>) -> Option<(String, String)> {
    if is_props {
        RE_PROP_LINE.captures(line).map(|m| (m[1].to_string(), m[2].to_string()))
    } else if is_yaml {
        RE_YAML_LINE.captures(line).and_then(|m| {
            let indent = m[1].len();
            while yaml_stack.last().is_some_and(|(i, _)| *i >= indent) {
                yaml_stack.pop();
            }
            let key = match yaml_stack.last() {
                Some((_, parent)) => format!("{parent}.{}", &m[2]),
                None => m[2].to_string(),
            };
            let value = m.get(3).map(|x| x.as_str().trim()).unwrap_or("");
            if value.is_empty() || value.starts_with('|') || value.starts_with('>') {
                yaml_stack.push((indent, key));
                None
            } else {
                Some((key, value.trim_matches(['"', '\'']).to_string()))
            }
        })
    } else {
        None
    }
}

// ---- 코드 신호 --------------------------------------------------------------

fn import_signals(c: &mut Collect, rel: &str, ext: &str, text: &str) {
    for (idx, line) in text.lines().enumerate() {
        let spec: Option<String> = match ext {
            "java" | "kt" => RE_JAVA_IMPORT.captures(line).map(|m| m[1].to_string()),
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "vue" | "svelte" => RE_JS_IMPORT.captures(line).map(|m| m[1].to_string()),
            "py" => RE_PY_IMPORT.captures(line).and_then(|m| m.get(1).or(m.get(2)).map(|x| x.as_str().to_string())),
            "go" => RE_GO_IMPORT.captures(line).map(|m| m[1].to_string()),
            "rs" => RE_RS_USE.captures(line).map(|m| m[1].to_string()),
            _ => None,
        };
        let Some(spec) = spec else { continue };
        if let Some(label) = integration_of(&spec) {
            c.integration_op(label, format!("import {spec}"), rel, idx + 1);
        }
        if let Some(sig) = auth_of(&spec) {
            c.auth_signals.insert(sig.to_string());
        }
    }
}

/// 주석을 떼어 (코드, 주석)으로 나눈다(대략. 같은 줄의 `/* … */` 는 떼어 내고, 문자열 안의 `//` 는 `://` 만 거른다)
fn split_comment(line: &str, ext: &str) -> (String, String) {
    let t = line.trim_start();
    if t.starts_with("/*") || t.starts_with('*') || t.starts_with("<!--") {
        return (String::new(), t.trim_start_matches(['/', '*', '<', '!', '-', ' ']).to_string());
    }
    if matches!(ext, "py" | "rb" | "properties" | "yml" | "yaml" | "sh") {
        return match line.find('#') {
            Some(i) => (line[..i].to_string(), line[i + 1..].trim().to_string()),
            None => (line.to_string(), String::new()),
        };
    }
    let mut code = String::new();
    let mut comment = String::new();
    let mut rest = line;
    loop {
        let bytes = rest.as_bytes();
        let slash = bytes.windows(2).enumerate().find(|(i, w)| *w == b"//" && (*i == 0 || bytes[i - 1] != b':')).map(|(i, _)| i);
        let block = rest.find("/*");
        match (block, slash) {
            (Some(b), s) if s.is_none_or(|s| b < s) => {
                code.push_str(&rest[..b]);
                match rest[b + 2..].find("*/") {
                    Some(e) => {
                        comment.push_str(rest[b + 2..b + 2 + e].trim());
                        comment.push(' ');
                        rest = &rest[b + 2 + e + 2..];
                    }
                    None => {
                        comment.push_str(rest[b + 2..].trim());
                        break;
                    }
                }
            }
            (_, Some(s)) => {
                code.push_str(&rest[..s]);
                comment.push_str(rest[s + 2..].trim());
                break;
            }
            _ => {
                code.push_str(rest);
                break;
            }
        }
    }
    (code, comment.trim().to_string())
}

/// TODO·FIXME·HACK·XXX 주석을 파일:줄·본문과 함께 모은다(주석 안의 표시만 센다)
fn collect_todos(rep: &mut AsIsReport, c: &mut Collect, rel: &str, text: &str) {
    for (i, line) in text.lines().enumerate() {
        if !RE_TODO.is_match(line) {
            continue;
        }
        let opener = ["//", "#", "/*", "<!--", "-- "].iter().filter_map(|o| line.find(o)).min().or_else(|| line.trim_start().starts_with('*').then_some(0));
        let Some(start) = opener else { continue };
        let Some(m) = RE_TODO_NOTE.captures(&line[start..]) else { continue };
        c.todo_total += 1;
        if rep.debt_items.len() < 300 {
            let body = one_line(m[2].trim_end_matches("*/").trim_end_matches("-->"), 160);
            rep.debt_items.push(CodeFinding { kind: m[1].to_ascii_uppercase(), file: rel.into(), line: i + 1, text: body, symbol: String::new(), count: 1 });
        }
    }
}

/// 업무 규칙 후보를 넣는다(같은 파일의 같은 문장은 숫자만 다르면 한 건으로 세고 수를 늘린다)
fn push_rule_candidate(rep: &mut AsIsReport, kind: &str, rel: &str, line: usize, text: String, symbol: &str) {
    if text.trim().is_empty() {
        return;
    }
    // 숫자만 다른 같은 문장(예: '할인 규칙 1', '할인 규칙 120')은 한 건으로 센다
    let norm = |s: &str| {
        let mut out = String::new();
        for ch in s.chars() {
            if ch.is_ascii_digit() {
                if !out.ends_with('#') {
                    out.push('#');
                }
            } else {
                out.push(ch);
            }
        }
        out
    };
    let key = norm(&text);
    if let Some(found) = rep.rule_candidates.iter_mut().find(|f| f.kind == kind && f.file == rel && norm(&f.text) == key) {
        found.count += 1;
        return;
    }
    if rep.rule_candidates.len() < 300 {
        rep.rule_candidates.push(CodeFinding { kind: kind.into(), file: rel.into(), line, text, symbol: symbol.into(), count: 1 });
    }
}

fn enclosing_symbol(line: &str, ext: &str) -> Option<String> {
    let cap = match ext {
        "java" => RE_JAVA_METHOD.captures(line),
        "kt" => RE_KT_FUN.captures(line).or_else(|| RE_JAVA_METHOD.captures(line)),
        "py" => RE_PY_DEF.captures(line),
        "go" => RE_GO_FUNC.captures(line),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => RE_JS_FUNC.captures(line),
        _ => None,
    }?;
    cap.iter().skip(1).flatten().next().map(|m| m.as_str().to_string()).filter(|n| !matches!(n.as_str(), "if" | "for" | "while" | "switch" | "catch" | "return" | "new"))
}

fn rule_candidates(rep: &mut AsIsReport, rel: &str, ext: &str, text: &str) {
    let mut symbol = String::new();
    let braces = !matches!(ext, "py" | "rb");
    let mut depth: i64 = 0;
    let mut symbol_depth: Option<i64> = None;
    for (i, line) in text.lines().enumerate() {
        if let Some(sym) = enclosing_symbol(line, ext) {
            symbol = sym;
            symbol_depth = Some(depth);
        }
        let (code, comment) = split_comment(line, ext);
        let at_line = symbol.clone();
        if braces {
            depth += code.matches('{').count() as i64 - code.matches('}').count() as i64;
            // 메서드 본문이 이 줄에서 닫혔으면 다음 줄부터는 메서드 밖이다
            if symbol_depth.is_some_and(|d| depth <= d) && code.contains('}') {
                symbol.clear();
                symbol_depth = None;
            }
        }
        let symbol = at_line;
        if let Some(m) = RE_STATUS_COMMENT.captures(line) {
            let vals: Vec<&str> = RE_UPPER_TOKEN.find_iter(&m[2]).map(|x| x.as_str()).collect();
            if vals.len() >= 2 {
                push_rule_candidate(rep, "상태 값", rel, i + 1, format!("{}: {}", m[1].to_ascii_lowercase(), vals.join(", ")), &symbol);
            }
        }
        if RE_AMOUNT_BRANCH.is_match(&code) || RE_RATE_MULT.is_match(&code) {
            push_rule_candidate(rep, "금액·비율 분기", rel, i + 1, one_line(&code, 120), &symbol);
        }
        if RE_PHYS_DELETE.is_match(&code) {
            push_rule_candidate(rep, "물리 삭제", rel, i + 1, one_line(&code, 120), &symbol);
        }
        if !comment.is_empty() && RE_RULE_WORD.is_match(&comment) && !RE_TODO.is_match(&comment) {
            push_rule_candidate(rep, "규칙 주석", rel, i + 1, one_line(&comment, 120), &symbol);
        }
    }
    for m in RE_ENUM.captures_iter(text) {
        let name = &m[1];
        let vals: Vec<String> = m[2]
            .split([',', ';'])
            .filter_map(|part| {
                let tok: String = part.trim().chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect();
                (tok.len() >= 2 && tok.chars().next().is_some_and(|ch| ch.is_ascii_uppercase())).then_some(tok)
            })
            .collect();
        // 대문자 상수가 둘 이상이면 그것만 값으로 본다(생성자·필드 이름을 빼려고)
        let caps: Vec<String> = vals.iter().filter(|v| v.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')).cloned().collect();
        let vals = if caps.len() >= 2 { caps } else { vals };
        if vals.len() >= 2 {
            let line = line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0));
            let shown: Vec<String> = vals.iter().take(12).cloned().collect();
            push_rule_candidate(rep, "상태 값", rel, line, format!("{name}: {}", shown.join(", ")), name);
        }
    }
}

/// Spring Security 경로 규칙을 읽는다. Spring 이 실제로 견주는 차례대로 둔다:
/// 로그인 화면(formLogin().permitAll() 은 맨 앞에 더해진다) → 경로 규칙(선언 차례) → anyRequest()(나머지 요청 기본값)
fn security_rules(rep: &mut AsIsReport, rel: &str, text: &str) {
    let mut found: Vec<AccessRule> = Vec::new();
    let mut push = |pattern: &str, method: &str, access: &str, roles: Vec<String>, line: usize, any_request: bool| {
        let rule = AccessRule { pattern: pattern.into(), method: method.into(), access: access.into(), roles, file: rel.into(), line, any_request, origin: 0 };
        // 겹침은 이 파일에서 읽은 규칙과만 견준다(다른 보안 설정 파일의 같은 규칙과 견주면 이 파일의 앞 규칙이 빠진다)
        if pattern.is_empty() || found.iter().any(|r| same_access_rule(r, &rule)) {
            return;
        }
        found.push(rule);
    };
    let access_of = |verb: &str, args: &str| -> (&'static str, Vec<String>) {
        let roles: Vec<String> = RE_QUOTED.captures_iter(args).map(|q| q[1].to_string()).filter(|r| !r.is_empty()).collect();
        match verb {
            "authenticated" | "fullyAuthenticated" => ("인증 필요", Vec::new()),
            "permitAll" | "anonymous" => ("공개", Vec::new()),
            "denyAll" => ("거부", Vec::new()),
            "access" => ("조건부", roles),
            _ => ("역할 필요", roles),
        }
    };
    for m in RE_LOGIN_PAGE.captures_iter(text) {
        push(&m[1], "", "공개", Vec::new(), line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0)), false);
    }
    for m in RE_SEC_MATCHER.captures_iter(text) {
        let args = &m[1];
        let method: String = args.find("HttpMethod.").map(|i| args[i + 11..].chars().take_while(|ch| ch.is_ascii_uppercase()).collect()).unwrap_or_default();
        let (access, roles) = access_of(&m[2], &m[3]);
        let line = line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0));
        for q in RE_QUOTED.captures_iter(args) {
            push(&q[1], &method, access, roles.clone(), line, false);
        }
    }
    for m in RE_SEC_ANY.captures_iter(text) {
        let (access, roles) = access_of(&m[1], &m[2]);
        push("/**", "", access, roles, line_at(text, m.get(0).map(|x| x.start()).unwrap_or(0)), true);
    }
    rep.access_rules.extend(found);
}

/// 같은 보안 설정 파일의 같은 접근 규칙인지(경로·메서드·접근·역할·나머지 요청 표시·원천 표시. 줄 번호는 보지 않는다)
fn same_access_rule(a: &AccessRule, b: &AccessRule) -> bool {
    a.file == b.file && a.origin == b.origin && a.pattern == b.pattern && a.method == b.method && a.access == b.access && a.roles == b.roles && a.any_request == b.any_request
}

/// 한 원천의 접근 규칙을 병합 결과에 더한다. 보안 설정(파일·원천 표시)마다 묶어 견준다.
/// 앞 원천에 같은 상대 경로의 보안 설정이 있으면 규칙이 모두 같을 때(같은 코드를 두 번 넣음)는 더하지 않고, 다르면 원천 표시를 붙여
/// 다른 보안 설정으로 더한다(한 파일의 선언 차례로 이어 붙이면 원천 차례에 따라 접근이 달라진다). 처음 나온 보안 설정은 그대로 더한다
fn merge_access_rules(merged: &mut Vec<AccessRule>, rules: Vec<AccessRule>, source_at: usize) {
    /// 규칙 차례와 내용(줄 번호·원천 표시는 보지 않는다)
    fn content<'a>(rules: impl Iterator<Item = &'a AccessRule>) -> Vec<(&'a str, &'a str, &'a str, &'a [String], bool)> {
        rules.map(|r| (r.pattern.as_str(), r.method.as_str(), r.access.as_str(), r.roles.as_slice(), r.any_request)).collect()
    }
    // 보안 설정(파일·원천 표시)마다 처음 나온 차례로 묶는다. 한 설정 안의 같은 규칙은 하나로 본다
    let mut groups: Vec<Vec<AccessRule>> = Vec::new();
    for r in rules {
        match groups.iter_mut().find(|g| g[0].file == r.file && g[0].origin == r.origin) {
            Some(g) if g.iter().any(|m| same_access_rule(m, &r)) => {}
            Some(g) => g.push(r),
            None => groups.push(vec![r]),
        }
    }
    for group in groups {
        let file = group[0].file.clone();
        let origins: BTreeSet<usize> = merged.iter().filter(|m| m.file == file).map(|m| m.origin).collect();
        if origins.is_empty() {
            merged.extend(group);
            continue;
        }
        let mine = content(group.iter());
        if origins.iter().any(|&o| content(merged.iter().filter(|m| m.file == file && m.origin == o)) == mine) {
            continue;
        }
        // 이 원천의 차례(2부터). 앞에서 쓴 표시와 겹치지 않게 한다
        let mut origin = (source_at + 1).max(2);
        while origins.contains(&origin) {
            origin += 1;
        }
        merged.extend(group.into_iter().map(|r| AccessRule { origin, ..r }));
    }
}

/// 요일 칸을 요일 번호 모음(0=일요일 … 6=토요일)으로 푼다. 이름(MON 등)은 어디서나 같고, 숫자는
/// Spring·Unix 가 0·7=일요일·1=월요일, Quartz 가 1=일요일 … 7=토요일이다. `L`·`#` 같은 특수 꼴은 풀지 않는다
fn dow_days(raw: &str, quartz: bool) -> Option<BTreeSet<u8>> {
    const NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    let day = |t: &str| -> Option<u8> {
        if let Some(i) = NAMES.iter().position(|n| *n == t) {
            return u8::try_from(i).ok();
        }
        let n: u8 = t.parse().ok()?;
        if quartz { (1..=7).contains(&n).then(|| n - 1) } else { (n <= 7).then_some(n % 7) }
    };
    let mut days = BTreeSet::new();
    for part in raw.trim().to_ascii_uppercase().split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                let (mut d, end) = (day(a)?, day(b)?);
                // 일요일을 넘는 범위(예: Spring 5-0)도 하루씩 센다
                loop {
                    days.insert(d);
                    if d == end {
                        break;
                    }
                    d = (d + 1) % 7;
                }
            }
            None => {
                days.insert(day(part)?);
            }
        }
    }
    (!days.is_empty()).then_some(days)
}

fn dow_kr(raw: &str, quartz: bool) -> &'static str {
    const KR: [&str; 7] = ["일요일", "월요일", "화요일", "수요일", "목요일", "금요일", "토요일"];
    let Some(days) = dow_days(raw, quartz) else { return "" };
    match days.into_iter().collect::<Vec<u8>>().as_slice() {
        [1, 2, 3, 4, 5] => "평일",
        [0, 6] => "주말",
        [d] => KR[usize::from(*d)],
        _ => "",
    }
}

/// 자주 쓰는 cron 식을 사람이 읽는 말로 푼다(예: `0 0 2 * * *` → `매일 02:00`). 풀지 못하면 빈 값.
/// 6칸은 Spring(초 포함, 요일 0·7=일요일·1=월요일), 5칸은 Unix, 7칸은 Quartz(연 포함, 요일 1=일요일). 연을 정한 7칸 식은 풀지 않는다
pub fn describe_cron(expr: &str) -> String {
    let p: Vec<&str> = expr.split_whitespace().collect();
    let (min, hour, dom, mon, dow, quartz) = match p.len() {
        7 if matches!(p[6], "*" | "?") => (p[1], p[2], p[3], p[4], p[5], true),
        6 => (p[1], p[2], p[3], p[4], p[5], false),
        5 => (p[0], p[1], p[2], p[3], p[4], false),
        _ => return String::new(),
    };
    // 7칸이 아닌 식에 '?'와 숫자 요일이 함께 있으면 Spring(1=월요일)인지 Quartz(1=일요일)인지 모호하다. 새 인프라 일정과 같은 기준으로 풀지 않는다(확인 필요)
    if !quartz && expr.contains('?') && dow.split([',', '-']).any(|t| t.trim().parse::<u8>().is_ok()) {
        return String::new();
    }
    let any = |s: &str| s == "*" || s == "?";
    let num = |s: &str| s.parse::<u32>().ok();
    let every_day = any(dow) || dow_days(dow, quartz).is_some_and(|d| d.len() == 7);
    if let (Some(h), Some(m)) = (num(hour), num(min)) {
        let hm = format!("{h:02}:{m:02}");
        if any(dom) && any(mon) && every_day {
            return format!("매일 {hm}");
        }
        let day = dow_kr(dow, quartz);
        if any(dom) && any(mon) && !day.is_empty() {
            return format!("매주 {day} {hm}");
        }
        if let Some(d) = num(dom)
            && any(mon)
            && every_day
        {
            return format!("매월 {d}일 {hm}");
        }
    }
    if any(hour) && any(dom) && any(mon) && every_day {
        if let Some(m) = num(min) {
            return format!("매시 {m}분");
        }
        if let Some(n) = min.strip_prefix("*/").or_else(|| min.strip_prefix("0/")).and_then(num) {
            return format!("{n}분마다");
        }
    }
    String::new()
}

/// Quartz 식(요일 1=일요일)은 7칸으로 남긴다. 6칸이면 연 칸(`*`, 해마다)을 붙인다(Quartz 에서 뜻은 같다).
/// 7칸 식은 설명(`describe_cron`)과 새 인프라 일정이 모두 Quartz 요일 번호로 풀어, 같은 요일을 가리킨다
fn quartz_cron(expr: &str) -> String {
    let p: Vec<&str> = expr.split_whitespace().collect();
    if p.len() == 6 { format!("{} *", p.join(" ")) } else { expr.trim().to_string() }
}

/// 고정 주기(밀리초)를 사람이 읽는 말로 푼다. 1초보다 짧거나 초로 나눠지지 않으면 밀리초로 적는다(1초로 올려 쓰지 않는다)
fn describe_fixed(attr: &str, ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let gap = if ms >= 60_000 && ms.is_multiple_of(60_000) {
        format!("{}분", ms / 60_000)
    } else if ms.is_multiple_of(1000) {
        format!("{}초", ms / 1000)
    } else {
        format!("{ms}밀리초")
    };
    if attr.starts_with("fixedDelay") || attr.starts_with("fixed-delay") { format!("끝난 뒤 {gap}마다") } else { format!("{gap}마다") }
}

/// 코드에서 `@Scheduled( … )` 를 찾아 (시작 위치, 끝 위치, 인자)로 돌려준다. 인자는 괄호 짝을 세어 닫는 괄호까지 읽는다(`fixedRate = (2 * 60) * 1000`).
/// 따옴표 글·주석 안의 괄호는 세지 않고, 주석은 인자에서 뺀다. 문장 끝(`;`·`{`·`}`)까지 닫히지 않으면(깨진 코드·주석 속 낱말) 예전처럼 첫 `)` 까지만 읽는다
fn scheduled_annotations(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for m in RE_SCHEDULED.find_iter(text) {
        let body = &text[m.end()..];
        let mut args = String::new();
        let mut depth = 1usize;
        let mut close = None;
        let mut chars = body.char_indices().peekable();
        while let Some((i, ch)) = chars.next() {
            match ch {
                '"' | '\'' => {
                    args.push(ch);
                    let mut escaped = false;
                    for (_, c) in chars.by_ref() {
                        args.push(c);
                        // 따옴표 글은 한 줄이다(닫는 따옴표가 없어도 줄 끝에서 끝낸다)
                        if escaped {
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c == ch || c == '\n' {
                            break;
                        }
                    }
                }
                '/' if chars.peek().is_some_and(|(_, c)| *c == '/') => {
                    for (_, c) in chars.by_ref() {
                        if c == '\n' {
                            args.push('\n');
                            break;
                        }
                    }
                }
                '/' if chars.peek().is_some_and(|(_, c)| *c == '*') => {
                    chars.next();
                    let mut prev = ' ';
                    for (_, c) in chars.by_ref() {
                        if prev == '*' && c == '/' {
                            break;
                        }
                        prev = c;
                    }
                    args.push(' ');
                }
                ';' | '{' | '}' => break,
                '(' => {
                    depth += 1;
                    args.push(ch);
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(m.end() + i + 1);
                        break;
                    }
                    args.push(ch);
                }
                _ => args.push(ch),
            }
        }
        match close {
            Some(end) => out.push((m.start(), end, args)),
            None => {
                if let Some(c) = body.find(')') {
                    out.push((m.start(), m.end() + c + 1, body[..c].to_string()));
                }
            }
        }
    }
    out
}

/// @Scheduled 인자를 맨 바깥 `,` 로 나눠 아는 속성의 (이름, 값)을 읽는다. 값은 따옴표 글이면 그 안의 글,
/// 아니면 괄호까지 포함한 식 전체(`(2 * 60) * 1000`, `60_000L`, `ONE_MINUTE`)
fn scheduled_attrs(args: &str) -> Vec<(String, String)> {
    const KEYS: [&str; 8] = ["cron", "fixedRateString", "fixedDelayString", "initialDelayString", "fixedRate", "fixedDelay", "initialDelay", "timeUnit"];
    let mut parts: Vec<String> = vec![String::new()];
    let (mut depth, mut quote, mut escaped) = (0i32, None::<char>, false);
    for ch in args.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(String::new());
                    continue;
                }
                _ => {}
            }
        }
        if let Some(last) = parts.last_mut() {
            last.push(ch);
        }
    }
    parts
        .iter()
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            let k = k.trim();
            if !KEYS.contains(&k) {
                return None;
            }
            let v = v.trim();
            let v = match v.strip_prefix('"') {
                Some(rest) => rest.split('"').next().unwrap_or(""),
                None => v,
            };
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

/// @Scheduled 의 고정 주기 속성(fixedRate·fixedDelay·initialDelay 와 그 String 꼴, timeUnit)을 (일정, 사람이 읽는 주기)로 푼다.
/// 값은 곱셈식(`60 * 1000`)·밑줄(`60_000`)·L 접미사·ISO-8601(`PT5M`)까지 밀리초로 계산해 `fixedRate=60000` 꼴로 적는다.
/// 상수처럼 계산할 수 없는 값은 원래 글 그대로 두고 주기는 비운다(틀린 값으로 읽지 않는다)
fn fixed_schedule(attrs: &[(String, String)]) -> (String, String) {
    let unit = attrs.iter().find(|(k, _)| k == "timeUnit").map(|(_, v)| v.as_str());
    let Some((key, value)) = attrs.iter().find(|(k, _)| k.starts_with("fixedRate") || k.starts_with("fixedDelay")) else {
        return (attrs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", "), String::new());
    };
    let ms = crate::design::infra::period_ms(value, unit).filter(|ms| *ms > 0);
    let base = key.trim_end_matches("String");
    let mut parts = vec![match ms {
        Some(ms) => format!("{base}={ms}"),
        None => format!("{key}={value}"),
    }];
    if let Some((ik, iv)) = attrs.iter().find(|(k, _)| k.starts_with("initialDelay")) {
        parts.push(match crate::design::infra::period_ms(iv, unit) {
            Some(ms) => format!("initialDelay={ms}"),
            None => format!("{ik}={iv}"),
        });
    }
    // 계산하지 못한 값이 있으면 단위도 남긴다(계산한 값은 이미 밀리초)
    if let Some(u) = unit
        && parts.iter().any(|p| !p.split_once('=').is_some_and(|(_, v)| v.bytes().all(|b| b.is_ascii_digit())))
    {
        parts.push(format!("timeUnit={u}"));
    }
    (parts.join(", "), ms.map(|ms| describe_fixed(base, ms)).unwrap_or_default())
}

/// 예약 작업 신호 낱말 → 사람이 알아볼 이름(일정을 읽지 못한 예약 작업의 이름에 쓴다)
fn cron_signal_label(needle: &str) -> &'static str {
    match needle {
        "quartz" => "Quartz",
        "@scheduled" => "@Scheduled",
        "task:scheduled" => "XML task:scheduled",
        "@cron(" => "@Cron",
        "node-cron" => "node-cron",
        _ => "cron",
    }
}

/// 애너테이션 줄부터 몇 줄 안에서 메서드 이름을 찾는다
fn method_name_near(lines: &[&str], idx: usize) -> String {
    for (k, line) in lines.iter().enumerate().skip(idx).take(6) {
        if let Some(m) = RE_JAVA_METHOD.captures(line).or_else(|| RE_KT_FUN.captures(line)) {
            return m[1].to_string();
        }
        if k > idx && line.trim_start().starts_with('@') && line.contains("Mapping") {
            break;
        }
    }
    String::new()
}

fn py_def_after(lines: &[&str], idx: usize) -> String {
    lines.iter().skip(idx + 1).take(4).find_map(|l| RE_PY_DEF.captures(l).map(|m| m[1].to_string())).unwrap_or_default()
}

/// 경로 등록 뒤에 남은 글(`, auth, listOrders);`)에서 마지막 함수 이름을 꺼낸다
/// 코드 타입 이름 → 계약 타입(`Long`·`int` → `integer`, `UUID` → `uuid`). 모르면 None
fn contract_type_of_code(ty: &str) -> Option<&'static str> {
    let t = ty.rsplit('.').next().unwrap_or(ty).trim();
    match t {
        "Long" | "long" | "Integer" | "int" | "Short" | "short" | "BigInteger" | "number" | "ParseIntPipe" => Some("integer"),
        "UUID" | "ParseUUIDPipe" => Some("uuid"),
        "Double" | "double" | "Float" | "float" | "BigDecimal" | "ParseFloatPipe" => Some("number"),
        "String" | "str" | "string" => Some("string"),
        "bool" | "boolean" | "Boolean" => Some("boolean"),
        _ => None,
    }
}

/// 매핑 줄 다음 몇 줄(메서드 선언)에서 경로 값의 타입을 읽는다
fn declared_param_types(lines: &[&str], idx: usize, ext: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let window: String = lines.iter().skip(idx).take(5).copied().collect::<Vec<_>>().join(" ");
    match ext {
        "java" | "kt" => {
            for cap in RE_SPRING_PATH_VAR.captures_iter(&window) {
                let name = cap.get(1).map(|m| m.as_str()).unwrap_or(&cap[3]);
                if let Some(t) = contract_type_of_code(&cap[2]) {
                    out.entry(name.to_string()).or_insert_with(|| t.to_string());
                }
            }
        }
        "py" => {
            if let Some(def_line) = lines.iter().skip(idx).take(5).find(|l| l.trim_start().starts_with("def ") || l.trim_start().starts_with("async def ")) {
                for cap in RE_PY_TYPED_PARAM.captures_iter(def_line) {
                    if let Some(t) = contract_type_of_code(&cap[2]) {
                        out.entry(cap[1].to_string()).or_insert_with(|| t.to_string());
                    }
                }
            }
        }
        _ => {
            for cap in RE_NEST_PARAM.captures_iter(&window) {
                let pipe_type = cap.get(2).and_then(|p| ["ParseIntPipe", "ParseFloatPipe", "ParseUUIDPipe"].into_iter().find(|n| p.as_str().contains(n)));
                if let Some(t) = pipe_type.and_then(contract_type_of_code).or_else(|| contract_type_of_code(&cap[3])) {
                    out.entry(cap[1].to_string()).or_insert_with(|| t.to_string());
                }
            }
        }
    }
    out
}

fn trailing_handler(rest: &str) -> String {
    RE_TRAILING_IDENT.captures(rest).map(|m| m[1].rsplit('.').next().unwrap_or("").to_string()).unwrap_or_default()
}

fn scheduled_jobs(rep: &mut AsIsReport, rel: &str, lines: &[&str]) {
    // @Scheduled( … )는 속성을 여러 줄에 나눠 쓰기도 한다(cron·zone 을 줄 바꿔 씀). 줄이 아니라 파일 본문 전체에서 닫는 괄호까지 찾는다
    let text = lines.join("\n");
    let mut found: Vec<ScheduledJob> = Vec::new();
    let mut annotated_lines: BTreeSet<usize> = BTreeSet::new();
    // Quarkus 의 @Scheduled cron 은 Quartz 식이다(요일 1=일요일)
    let quarkus = text.contains("io.quarkus.scheduler");
    for (at, end_at, args) in scheduled_annotations(&text) {
        let (start, end) = (line_at(&text, at), line_at(&text, end_at));
        annotated_lines.extend(start..=end);
        let attrs = scheduled_attrs(&args);
        let cron = attrs.iter().find(|(k, _)| k == "cron").map(|(_, v)| if quarkus { quartz_cron(v) } else { v.clone() });
        // cron 의 시간대(zone)를 정했으면 식 뒤에 붙여 둔다(새 인프라의 일정이 같은 시간대로 돈다)
        let zone = RE_SCHED_ZONE.captures(&args).map(|z| z[1].trim().to_string()).filter(|z| !z.is_empty());
        let (schedule, when) = match &cron {
            Some(expr) => (zone.as_ref().map_or_else(|| expr.clone(), |z| format!("{expr}, zone={z}")), describe_cron(expr)),
            None => fixed_schedule(&attrs),
        };
        // 메서드 이름은 애너테이션이 끝난 줄부터 찾는다
        let name = method_name_near(lines, end - 1);
        found.push(ScheduledJob { name: if name.is_empty() { "예약 작업".into() } else { name }, schedule, when, file: rel.into(), line: start });
    }
    for (i, line) in lines.iter().enumerate() {
        if annotated_lines.contains(&(i + 1)) {
            continue;
        }
        if let Some(m) = RE_CRON_CALL.captures(line) {
            // Quartz 로 넘기는 식은 요일 번호가 1=일요일이다(7칸으로 남겨 설명과 새 인프라가 같은 요일을 가리키게 한다)
            let expr = if matches!(&m[1], "cronSchedule" | "setCronExpression") { quartz_cron(&m[2]) } else { m[2].to_string() };
            let name = method_name_near(lines, i);
            found.push(ScheduledJob { name: if name.is_empty() { "cron 작업".into() } else { name }, when: describe_cron(&expr), schedule: expr, file: rel.into(), line: i + 1 });
        }
    }
    // 파일 안의 차례(줄 순서)대로 둔다
    found.sort_by_key(|j| j.line);
    rep.scheduled_jobs.extend(found);
}

fn xml_scheduled_jobs(rep: &mut AsIsReport, rel: &str, text: &str) {
    for m in RE_XML_TASK.find_iter(text) {
        let attrs: BTreeMap<String, String> = RE_XML_ATTR.captures_iter(m.as_str()).map(|a| (a[1].to_string(), a[2].to_string())).collect();
        let name = attrs.get("method").cloned().unwrap_or_else(|| attrs.get("ref").cloned().unwrap_or_else(|| "예약 작업".into()));
        let fixed = |attr: &str, v: &str| crate::design::infra::period_ms(v, None).map(|ms| describe_fixed(attr, ms)).unwrap_or_default();
        let (schedule, when) = if let Some(expr) = attrs.get("cron") {
            (expr.clone(), describe_cron(expr))
        } else if let Some(v) = attrs.get("fixed-rate") {
            (format!("fixed-rate={v}"), fixed("fixedRate", v))
        } else if let Some(v) = attrs.get("fixed-delay") {
            (format!("fixed-delay={v}"), fixed("fixedDelay", v))
        } else {
            (String::new(), String::new())
        };
        rep.scheduled_jobs.push(ScheduledJob { name, schedule, when, file: rel.into(), line: line_at(text, m.start()) });
    }
    // Quartz 설정(Spring XML 의 CronTriggerFactoryBean cronExpression, Quartz 작업 XML 의 cron-expression). 이름은 바로 앞의 bean id·name
    for m in RE_XML_QUARTZ_CRON.captures_iter(text) {
        let whole = m.get(0).expect("전체");
        let raw = m.get(1).or_else(|| m.get(2)).map(|x| x.as_str()).unwrap_or("");
        let mut from = whole.start().saturating_sub(4000);
        while !text.is_char_boundary(from) {
            from += 1;
        }
        let before = &text[from..whole.start()];
        let near = if m.get(1).is_some() { &RE_XML_BEAN_ID } else { &RE_XML_NAME_ELEM };
        let name = near.captures_iter(before).last().map(|c| c[1].trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Quartz 작업".into());
        let expr = quartz_cron(raw);
        rep.scheduled_jobs.push(ScheduledJob { name, when: describe_cron(&expr), schedule: expr, file: rel.into(), line: line_at(text, whole.start()) });
    }
}

fn javax_usages(rep: &mut AsIsReport, rel: &str, text: &str) {
    for (i, line) in text.lines().enumerate() {
        let Some(m) = RE_JAVAX_IMPORT.captures(line) else { continue };
        let pkg = m[1].to_string();
        if let Some(found) = rep.upgrade_items.iter_mut().find(|f| f.file == rel && f.text == pkg) {
            found.count += 1;
        } else if rep.upgrade_items.len() < 300 {
            rep.upgrade_items.push(CodeFinding { kind: "javax 사용".into(), file: rel.into(), line: i + 1, text: pkg, symbol: String::new(), count: 1 });
        }
    }
}

/// JPA `@Entity` 클래스를 엔티티로 읽는다(DDL 이 있으면 DDL 의 컬럼이 이긴다)
fn jpa_entity(rep: &mut AsIsReport, c: &mut Collect, rel: &str, text: &str) {
    let Some(at) = text.find("@Entity") else { return };
    let Some(class_m) = RE_JAVA_CLASS.captures(&text[at..]) else { return };
    let class_name = class_m[1].to_string();
    let table = RE_JPA_TABLE.captures(text).map(|m| m[1].to_ascii_lowercase()).unwrap_or_else(|| camel_to_snake(&class_name));
    if !is_valid_sql_table_ident(&table) {
        return;
    }
    let mut cols: Vec<String> = Vec::new();
    let mut pending = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('@') && !t.contains(';') {
            pending.push_str(t);
            pending.push(' ');
            continue;
        }
        if let Some(f) = RE_JAVA_FIELD.captures(t) {
            let annots = format!("{pending}{t}");
            pending.clear();
            let ty = &f[1];
            let field = &f[2];
            if annots.contains("@Transient") || annots.contains(" static ") || annots.contains("@OneToMany") || annots.contains("@ManyToMany") || ty.starts_with("List<") || ty.starts_with("Set<") || ty.starts_with("Collection<") {
                continue;
            }
            let col = RE_COLUMN_NAME.captures(&annots).map(|m| m[1].to_ascii_lowercase()).unwrap_or_else(|| {
                if annots.contains("@ManyToOne") || annots.contains("@OneToOne") { format!("{}_id", camel_to_snake(field)) } else { camel_to_snake(field) }
            });
            if !col.is_empty() && !cols.contains(&col) {
                cols.push(col);
            }
        } else if !t.is_empty() && !t.starts_with("//") && !t.starts_with('*') && !t.starts_with("/*") {
            pending.clear();
        }
    }
    if let Some(found) = rep.entities.iter_mut().find(|e| e.table == table) {
        if found.name == entity_name_of(&table) || found.name == to_pascal(&table) {
            found.name = class_name;
        }
        if found.columns.is_empty() {
            found.columns = cols;
        }
    } else if c.seen_ent.insert(table.clone()) {
        rep.entities.push(DiscoveredEntity { name: class_name, table, file: rel.into(), columns: if cols.is_empty() { vec!["id".into()] } else { cols } });
    }
}

/// CREATE TABLE 의 여는 괄호 다음부터 읽는다. 최상위 쉼표로만 컬럼을 구분한다.
/// 닫는 괄호를 확인할 수 없는 구문과 컬럼이 없는 테이블을 구별한다.
fn sql_ddl_columns(body: &str) -> Option<Vec<String>> {
    let mut depth = 0usize;
    let mut first = true;
    let mut cols = Vec::new();
    let mut seen = BTreeSet::new();
    for m in RE_SQL_DDL_TOKEN.find_iter(body) {
        let token = m.as_str();
        match token {
            t if t.starts_with("--") || t.starts_with("/*") => continue,
            ";" => return None,
            ")" if depth == 0 => return Some(cols),
            ")" => depth -= 1,
            "(" => depth += 1,
            "," if depth == 0 => first = true,
            _ if first && depth == 0 => {
                first = false;
                if matches!(token.to_ascii_uppercase().as_str(), "CONSTRAINT" | "CHECK" | "PRIMARY" | "FOREIGN" | "UNIQUE" | "KEY" | "INDEX" | "LIKE" | "EXCLUDE" | "FULLTEXT" | "SPATIAL") {
                    continue;
                }
                let name = token.trim_matches(['"', '`', '[', ']']).to_ascii_lowercase();
                if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && seen.insert(name.clone()) {
                    cols.push(name);
                }
            }
            _ => {}
        }
    }
    None
}

/// SQL 문(매퍼 XML · @Select 등)에서 테이블을 읽어 엔티티로 넣는다
fn sql_tables_into(rep: &mut AsIsReport, c: &mut Collect, rel: &str, sql: &str) {
    let mut insert_cols: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in RE_SQL_INSERT_COLS.captures_iter(sql) {
        let table = m[1].rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let cols: Vec<String> = m[2]
            .split(',')
            .map(|s| s.trim().trim_matches(['"', '`', '[', ']']).to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_'))
            .collect();
        if !cols.is_empty() {
            insert_cols.entry(table).or_insert(cols);
        }
    }
    for t in RE_SQL_TABLE_REF.captures_iter(sql) {
        let table = t[1].rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if !is_valid_sql_table_ident(&table) || matches!(table.as_str(), "dual" | "set" | "lateral" | "unnest") {
            continue;
        }
        if c.seen_ent.insert(table.clone()) {
            let cols = insert_cols.get(&table).cloned().unwrap_or_else(|| vec!["id".into()]);
            rep.entities.push(DiscoveredEntity { name: entity_name_of(&table), table, file: rel.into(), columns: cols });
        } else if let Some(cols) = insert_cols.get(&table)
            && let Some(found) = rep.entities.iter_mut().find(|e| e.table == table && e.columns == ["id"])
        {
            // 먼저 본 SELECT 로는 컬럼을 몰랐다. INSERT 의 컬럼 목록으로 채운다
            found.columns = cols.clone();
        }
    }
}

fn is_code_ext(ext: &str) -> bool {
    matches!(ext, "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "java" | "kt" | "go" | "rb" | "php" | "cs" | "vue" | "svelte")
}

// ---- 화면 ------------------------------------------------------------------

/// 파일 이름 끝의 -page · -view · -screen 꼬리만 낱말 경계에서 뗀다(`order-list-page` → `order-list`, `OrderListPage` → `OrderList`)
pub fn strip_screen_suffix(stem: &str) -> String {
    let low = stem.to_ascii_lowercase();
    for suf in ["page", "view", "screen"] {
        if low.len() > suf.len() && low.ends_with(suf) {
            let cut = stem.len() - suf.len();
            let before = &stem[..cut];
            let prev = before.chars().last();
            let camel = stem[cut..].starts_with(|ch: char| ch.is_ascii_uppercase()) && prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit());
            if matches!(prev, Some('-' | '_' | '.')) || camel {
                return before.trim_end_matches(['-', '_', '.']).to_string();
            }
        }
    }
    stem.to_string()
}

fn to_kebab(part: &str) -> String {
    camel_to_snake(part).replace('_', "-").trim_matches('-').to_string()
}

/// 화면 파일의 `<title>` · `<h1>` · 첫 주석에서 제목을 읽는다
fn screen_title(text: &str) -> String {
    let clean = |raw: &str| -> Option<String> {
        let t = RE_ANY_TAG.replace_all(raw, " ");
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        let t = t.trim().trim_end_matches("화면").trim();
        let bad = t.is_empty() || t.chars().count() > 40 || ["${", "{{", "<%", "#{", "th:", "\u{FFFD}"].iter().any(|b| t.contains(b));
        (!bad).then(|| t.to_string())
    };
    if let Some(t) = RE_TITLE_TAG.captures(text).and_then(|m| clean(&m[1])) {
        return t;
    }
    if let Some(t) = RE_H1_TAG.captures(text).and_then(|m| clean(&m[1])) {
        return t;
    }
    RE_HTML_COMMENT.captures(text).and_then(|m| clean(&m[1])).filter(|t| t.chars().any(|ch| ('가'..='힣').contains(&ch))).unwrap_or_default()
}

const FRAGMENT_DIRS: &[&str] = &[
    "fragments", "fragment", "layout", "layouts", "include", "includes", "inc", "common", "partials", "partial", "tiles", "decorators", "components", "component", "shared", "error", "errors", "mail", "email", "emails",
];

/// 템플릿·화면 컴포넌트 파일이면 (이름, 경로)를 돌려준다. 머리·꼬리·레이아웃 같은 조각은 화면이 아니다
fn template_screen(rel: &str, ext: &str) -> Option<(String, String)> {
    let is_template = is_template_ext(ext);
    let is_component = matches!(ext, "tsx" | "jsx" | "vue" | "svelte");
    if !is_template && !is_component {
        return None;
    }
    let segs: Vec<&str> = rel.split('/').collect();
    let low_segs: Vec<String> = segs.iter().map(|s| s.to_ascii_lowercase()).collect();
    if low_segs[..low_segs.len() - 1].iter().any(|s| FRAGMENT_DIRS.contains(&s.as_str())) {
        return None;
    }
    let last = *segs.last()?;
    let orig_stem = Path::new(last).file_stem()?.to_str()?;
    let low_stem = orig_stem.to_ascii_lowercase();
    if matches!(low_stem.as_str(), "header" | "footer" | "menu" | "nav" | "navbar" | "sidebar" | "layout" | "head" | "top" | "bottom" | "left" | "right" | "base" | "default" | "template" | "error" | "404" | "500") {
        return None;
    }
    let base = low_segs.iter().rposition(|s| matches!(s.as_str(), "templates" | "views" | "view" | "jsp" | "pages" | "screens" | "web-inf")).filter(|b| b + 1 < segs.len());
    let named = low_stem.contains("page") || low_stem.contains("screen") || low_stem.contains("view") || (is_component && low_stem.contains("route"));
    let view_path: Vec<&str> = if let Some(b) = base {
        segs[b + 1..].to_vec()
    } else if named || (is_template && !matches!(ext, "html" | "htm")) {
        vec![last]
    } else {
        return None;
    };
    let mut parts: Vec<String> = view_path.iter().map(|s| s.to_string()).collect();
    let last_part = parts.pop()?;
    let stripped = strip_screen_suffix(Path::new(&last_part).file_stem()?.to_str()?);
    if !stripped.is_empty() && !stripped.eq_ignore_ascii_case("index") {
        parts.push(stripped);
    }
    let route_segs: Vec<String> = parts.iter().map(|p| to_kebab(p)).filter(|p| !p.is_empty()).collect();
    let route = if route_segs.is_empty() { "/".to_string() } else { format!("/{}", route_segs.join("/")) };
    let name = if route == "/" { "Home".to_string() } else { to_pascal(&route_segs.join("_")) };
    Some((name, route))
}

fn detect_screens(rep: &mut AsIsReport, c: &mut Collect, rel: &str, low: &str, fname: &str, ext: &str, text: &str) {
    // Next.js App Router / Pages Router 화면
    if matches!(fname, "page.tsx" | "page.jsx" | "page.ts" | "page.js")
        && let Some(route) = next_app_route_from_path(rel, &format!("/{fname}"))
    {
        let name = if route == "/" { "HomePage".into() } else { to_pascal(route.trim_start_matches('/').replace('/', "_").as_str()) };
        if c.seen_scr.insert((rel.to_string(), route.clone())) {
            rep.screens.push(DiscoveredScreen { name, file: rel.into(), app_group: infer_app_group(&format!("{rel} {route}")).into(), route, title: screen_title(text) });
        }
        return;
    }
    if low.contains("/api/") || fname.starts_with('_') {
        return;
    }
    if let Some((name, route)) = template_screen(rel, ext)
        && c.seen_scr.insert((rel.to_string(), route.clone()))
    {
        if matches!(ext, "jsp" | "jspx") {
            c.jsp_files += 1;
        }
        rep.screens.push(DiscoveredScreen { name, file: rel.into(), app_group: infer_app_group(rel).into(), route, title: screen_title(text) });
    }
}

// ---- 분석 한 벌 -------------------------------------------------------------

#[derive(Default)]
struct Collect {
    frameworks: BTreeSet<String>,
    env_vars: BTreeSet<String>,
    auth_signals: BTreeSet<String>,
    integrations: BTreeSet<String>,
    background_jobs: BTreeSet<String>,
    seen_ep: BTreeSet<(String, String)>,
    seen_ent: BTreeSet<String>,
    seen_scr: BTreeSet<(String, String)>,
    todo_total: usize,
    large_files: Vec<(String, usize)>,
    non_utf8: (usize, Vec<String>),
    unreadable: (usize, Vec<String>),
    mapper_files: usize,
    mapper_statements: usize,
    jsp_files: usize,
    templates: BTreeMap<String, (String, usize)>,
    /// 환경 변수 → (처음 나온 파일, 줄, 기본값)
    env_first: BTreeMap<String, (String, usize, String)>,
    /// 비밀 꼴 설정 열쇠(spring.datasource.password 등)에 쓰인 환경 변수. 이름이 평범해도 기본값을 감춘다
    secret_env: BTreeSet<String>,
    /// 백그라운드 작업 종류 → (처음 나온 파일, 줄, 찾은 낱말). 예약 작업 신호는 있는데 일정을 읽지 못했을 때 위치를 알린다
    background_at: BTreeMap<String, (String, usize, String)>,
    ops: Vec<OpsDependency>,
    integration_at: BTreeMap<String, (String, usize)>,
    stack: Vec<StackItem>,
}

impl Collect {
    fn integration(&mut self, label: &str, file: &str, line: usize) {
        self.integrations.insert(label.to_string());
        self.integration_at.entry(label.to_string()).or_insert_with(|| (file.to_string(), line));
    }
    fn op(&mut self, kind: &str, name: &str, detail: String, file: &str, line: usize) {
        if !self.ops.iter().any(|o| o.kind == kind && o.name == name) {
            self.ops.push(OpsDependency { kind: kind.into(), name: name.into(), detail, file: file.into(), line });
        }
    }
    fn integration_op(&mut self, label: &str, detail: String, file: &str, line: usize) {
        self.integration(label, file, line);
        let (kind, name) = ops_kind_of(label);
        self.op(kind, &name, detail, file, line);
    }
    fn env(&mut self, name: &str, file: &str, line: usize, default: &str) {
        self.env_vars.insert(name.to_string());
        let entry = self.env_first.entry(name.to_string()).or_insert_with(|| (file.to_string(), line, String::new()));
        if entry.2.is_empty() && !default.trim().is_empty() {
            entry.2 = default.trim().to_string();
        }
    }
    fn stack_item(&mut self, item: StackItem) {
        match self.stack.iter_mut().find(|s| s.kind == item.kind && s.name == item.name) {
            Some(found) if found.version.is_empty() && !item.version.is_empty() => *found = item,
            Some(_) => {}
            None => self.stack.push(item),
        }
    }
}

/// 폴더(AS-IS 또는 기존 코드 저장소)를 정적 분석해
/// 언어·스택·프레임워크·도메인·API·엔티티·화면·외부 연계·운영 의존성·환경변수·시험·부채·규칙 후보·리빌드 위험 리포트를 만든다.
/// 상한은 `ScanLimits::from_env()`(기본 파일 5000개 · 파일 512KB · 깊이 16). 넘은 것은 `skipped` 와 `partial` 로 알린다
pub fn analyze_codebase(root: &Path) -> AsIsReport {
    analyze_codebase_with(root, ScanLimits::from_env())
}

/// 정한 상한으로 폴더를 분석한다
pub fn analyze_codebase_with(root: &Path, limits: ScanLimits) -> AsIsReport {
    let mut walk = WalkState::default();
    walk_code(root, "", 0, &limits, &mut walk);
    let files = std::mem::take(&mut walk.files);
    let mut rep = AsIsReport { files_scanned: files.len(), access_rules_ordered: true, ..Default::default() };
    let mut c = Collect::default();
    for (rel, full) in &files {
        analyze_file(&mut rep, &mut c, rel, full);
    }
    finish_report(&mut rep, c, &walk, &limits);
    rep
}

fn analyze_file(rep: &mut AsIsReport, c: &mut Collect, rel: &str, full: &Path) {
    let rel = rel.to_string();
    let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let fname = full.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let low = rel.to_ascii_lowercase();
    let is_manifest = matches!(fname.as_str(), "package.json" | "cargo.toml" | "requirements.txt" | "pyproject.toml" | "go.mod" | "pom.xml" | "build.gradle" | "build.gradle.kts");
    let is_config = !is_manifest
        && (is_app_config_file(&fname) || ext == "xml" || ext == "yml" || ext == "yaml" || matches!(fname.as_str(), "dockerfile" | ".env.example" | ".env.sample" | ".env.template"))
        && !fname.starts_with("openapi")
        && !fname.starts_with("swagger");
    let is_code = is_code_ext(&ext);

    let Ok(bytes) = fs::read(full) else {
        note_skip(&mut c.unreadable, &rel);
        return;
    };
    let text = match String::from_utf8(bytes) {
        Ok(t) => t,
        Err(e) => {
            note_skip(&mut c.non_utf8, &rel);
            String::from_utf8_lossy(e.as_bytes()).into_owned()
        }
    };
    let is_mapper = ext == "xml" && (text.contains("<mapper") || text.contains("<sqlMap"));
    let lang = match ext.as_str() {
        "rs" => Some("Rust"),
        "ts" | "tsx" => Some("TypeScript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
        "py" => Some("Python"),
        "java" | "kt" => Some("Java/Kotlin"),
        "go" => Some("Go"),
        "sql" => Some("SQL"),
        "html" | "htm" | "vue" | "svelte" | "ftl" | "vm" | "ejs" | "hbs" | "mustache" | "cshtml" | "twig" => Some("HTML/Template"),
        "jsp" | "jspx" => Some("JSP"),
        "prisma" => Some("Prisma"),
        "rb" => Some("Ruby"),
        "php" => Some("PHP"),
        "cs" => Some("C#"),
        "xml" if is_mapper => Some("SQL 매퍼(XML)"),
        _ if is_config => Some("설정 파일"),
        _ => None,
    };
    if let Some(l) = lang {
        *rep.languages.entry(l.into()).or_insert(0) += 1;
    }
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
    if is_test_file && is_code {
        rep.test_files.push(rel.clone());
        let mut cases = RE_TEST_CASE.find_iter(&text).count();
        if cases == 0 && RE_ASSERT.is_match(&text) {
            cases = 1;
        }
        rep.test_cases += cases;
        if cases == 0 {
            rep.empty_test_files.push(rel.clone());
        }
    }
    if !is_test_file {
        detect_screens(rep, c, &rel, &low, &fname, &ext, &text);
    }

    let line_count = text.lines().count();
    if line_count > 600 && is_code && !matches!(ext.as_str(), "vue" | "svelte") && !is_test_file {
        c.large_files.push((rel.clone(), line_count));
    }
    collect_todos(rep, c, &rel, &text);

    // 내장 OpenAPI / Swagger 스펙 파일 자동 추출
    if matches!(fname.as_str(), "openapi.yaml" | "openapi.yml" | "openapi.json" | "swagger.yaml" | "swagger.yml" | "swagger.json") {
        let doc_res = extract_from_document(&rel, &text, 1);
        // 같은 경로가 코드에도 있으면 파일 순서와 관계없이 처리 메서드와 계약을 함께 남긴다.
        for ep in doc_res.endpoints {
            if ep.contract.is_some() || c.seen_ep.insert((ep.method.clone(), ep.path.clone())) {
                rep.endpoints.push(ep);
            }
        }
        return;
    }

    // 하드코딩된 시크릿 위험 점검 (테스트·예시 파일 제외)
    if !is_test_file && !low.contains("example") && !low.contains("sample") && !low.contains("mock") && RE_HARDCODED_SECRET.is_match(&text) {
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P0".into(),
            category: "인증/보안".into(),
            location: rel.clone(),
            detail: "소스 코드 안에 비밀키 또는 하드코딩 자격 증명 패턴이 감지되었습니다".into(),
            recommendation: "리빌드 시 환경 변수 및 시크릿 매니저(Vault/AWS Secrets Manager)로 분리하십시오".into(),
        });
    }

    // 프레임워크(의존성 파일의 이름) · 의존성 좌표로 연계·인증 · 스택 버전
    let low_text = text.to_ascii_lowercase();
    if fname == "package.json" {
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
                c.frameworks.insert(fw.to_string());
            }
        }
    } else if fname == "cargo.toml" {
        for (needle, fw) in [("axum", "Axum"), ("actix-web", "Actix"), ("sqlx", "SQLx"), ("diesel", "Diesel"), ("gpui", "GPUI")] {
            if low_text.contains(needle) {
                c.frameworks.insert(fw.to_string());
            }
        }
    } else if fname == "requirements.txt" || fname == "pyproject.toml" {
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
                c.frameworks.insert(fw.to_string());
            }
        }
    } else if fname == "go.mod" {
        for (needle, fw) in [("gin-gonic", "Gin"), ("labstack/echo", "Echo"), ("gofiber/fiber", "Fiber"), ("gorm.io", "GORM")] {
            if low_text.contains(needle) {
                c.frameworks.insert(fw.to_string());
            }
        }
    } else if fname == "pom.xml" || fname == "build.gradle" || fname == "build.gradle.kts" {
        if low_text.contains("spring-boot") || low_text.contains("springframework") {
            c.frameworks.insert("Spring Boot".into());
        }
        if low_text.contains("mybatis") {
            c.frameworks.insert("MyBatis".into());
        }
        if low_text.contains("ibatis") {
            c.frameworks.insert("iBatis".into());
        }
        if low_text.contains("spring-boot-starter-data-jpa") || low_text.contains("hibernate") {
            c.frameworks.insert("JPA/Hibernate".into());
        }
        if low_text.contains("spring-boot-starter-security") || low_text.contains("spring-security") {
            c.frameworks.insert("Spring Security".into());
        }
        if low_text.contains("thymeleaf") {
            c.frameworks.insert("Thymeleaf".into());
        }
    }
    if is_manifest {
        for (spec, line, dev) in manifest_dependencies(&fname, &text) {
            let low_spec = spec.to_ascii_lowercase();
            for (needle, engine) in [("thymeleaf", "Thymeleaf"), ("jasper", "JSP"), ("jstl", "JSP"), ("freemarker", "FreeMarker"), ("velocity", "Velocity"), ("mustache", "Mustache")] {
                if low_spec.contains(needle) {
                    c.templates.entry(engine.into()).or_insert_with(|| (rel.clone(), line));
                }
            }
            if dev {
                continue;
            }
            if let Some(label) = integration_of(&spec) {
                c.integration_op(label, format!("의존성 {spec}"), &rel, line);
            }
            if let Some(sig) = auth_of(&spec) {
                c.auth_signals.insert(sig.to_string());
            }
        }
        stack_from_manifest(c, &rel, &fname, &text);
    }
    // 시험 코드와 시험용 설정은 운영 의존성·연계 판정에서 뺀다
    if is_config && !is_test_file {
        config_signals(c, &rel, &fname, &ext, &text);
    }
    if is_code && !is_test_file {
        import_signals(c, &rel, &ext, &text);
        for (needle, sig) in AUTH_IDIOMS {
            if text.contains(needle) {
                c.auth_signals.insert(sig.to_string());
            }
        }
        for (idx, line) in text.lines().enumerate() {
            for m in RE_JDBC_URL.captures_iter(line) {
                let label = jdbc_label(&m[1]);
                c.integration_op(label, format!("연결 주소 jdbc:{}", m[1].to_ascii_lowercase()), &rel, idx + 1);
            }
            for m in RE_URL_SCHEME.captures_iter(line) {
                let label = scheme_label(&m[1]);
                c.integration_op(label, format!("연결 주소 {}://", m[1].to_ascii_lowercase()), &rel, idx + 1);
            }
        }
    }

    // 백그라운드 작업·스케줄러·웹훅 신호(코드·의존성·설정 파일)
    if (is_code || is_manifest || is_config) && !is_test_file {
        for (needle, job) in [
            ("node-cron", "주기 작업/Cron"),
            ("@scheduled", "주기 작업/Cron"),
            ("cron.schedule", "주기 작업/Cron"),
            ("@cron(", "주기 작업/Cron"),
            ("task:scheduled", "주기 작업/Cron"),
            ("quartz", "주기 작업/Cron"),
            ("celery", "비동기 큐 워커"),
            ("bullmq", "비동기 큐 워커"),
            ("webhook", "웹훅 수신"),
        ] {
            if let Some(at) = low_text.find(needle) {
                c.background_jobs.insert(job.to_string());
                c.background_at.entry(job.to_string()).or_insert_with(|| (rel.clone(), line_at(&text, at), needle.to_string()));
            }
        }
    }

    // 환경 변수(위치와 기본값을 함께 남긴다)
    if (is_code || is_config) && !is_test_file {
        let env_lines: Vec<&str> = text.lines().collect();
        for (idx, line) in env_lines.iter().enumerate() {
            for cap in RE_ENV_VAR.captures_iter(line) {
                if let Some(m) = cap.get(1) {
                    c.env(m.as_str(), &rel, idx + 1, "");
                }
            }
            if matches!(ext.as_str(), "java" | "kt") {
                for m in RE_ENV_PLACEHOLDER.captures_iter(line) {
                    c.env(&m[1], &rel, idx + 1, m.get(2).map(|x| x.as_str()).unwrap_or(""));
                    // `@Value("${X:기본값}")` 를 단 필드·매개변수 이름이 비밀 꼴이면(password·apiToken 등) 변수 이름이 평범해도 기본값을 감춘다
                    let rest = m.get(0).map_or("", |x| &line[x.end()..]);
                    if declared_name(rest, env_lines.iter().skip(idx + 1).copied()).is_some_and(|n| crate::design::infra::is_secret_env(&n)) {
                        c.secret_env.insert(m[1].to_string());
                    }
                }
            }
        }
    }

    // React Router <Route path="..."> 화면 탐지
    if matches!(ext.as_str(), "tsx" | "jsx" | "ts" | "js") && !is_test_file {
        for cap in RE_REACT_ROUTE.captures_iter(&text) {
            let route = cap[1].trim().to_string();
            if route.starts_with('/') && route != "*" && c.seen_scr.insert((rel.clone(), route.clone())) {
                let name = if route == "/" { "Home".into() } else { to_pascal(route.trim_start_matches('/').replace(['/', ':'], "_").as_str()) };
                rep.screens.push(DiscoveredScreen { name, file: rel.clone(), app_group: infer_app_group(&route).into(), route, title: String::new() });
            }
        }
    }

    if is_test_file {
        return;
    }
    let scan_text = if ext == "rs" { strip_rust_test_module(&text) } else { text.as_str() };
    let all_lines: Vec<&str> = scan_text.lines().collect();

    // Java·Kotlin: 보안 설정 · 예약 작업 · javax · JPA 엔티티 · MyBatis 애너테이션
    if matches!(ext.as_str(), "java" | "kt") {
        security_rules(rep, &rel, scan_text);
        scheduled_jobs(rep, &rel, &all_lines);
        javax_usages(rep, &rel, scan_text);
        if ext == "java" {
            jpa_entity(rep, c, &rel, scan_text);
        }
        for m in RE_MYBATIS_ANNOT.captures_iter(scan_text) {
            let sql = m[1].to_string();
            sql_tables_into(rep, c, &rel, &sql);
        }
    } else if matches!(ext.as_str(), "js" | "ts" | "mjs" | "cjs" | "py") {
        scheduled_jobs(rep, &rel, &all_lines);
    }
    if ext == "xml" {
        if is_mapper {
            c.mapper_files += 1;
            for m in RE_MAPPER_STMT.captures_iter(scan_text) {
                c.mapper_statements += 1;
                let sql = m[2].to_string();
                sql_tables_into(rep, c, &rel, &sql);
            }
        }
        xml_scheduled_jobs(rep, &rel, scan_text);
    }
    if is_code && !matches!(ext.as_str(), "vue" | "svelte") {
        rule_candidates(rep, &rel, &ext, scan_text);
    }

    // Next.js App Router API (app/api/.../route.ts) — 함수·상수·재수출(export { GET, POST }) 모두 지원
    if matches!(fname.as_str(), "route.ts" | "route.js")
        && let Some(route_path) = next_app_route_from_path(&rel, &format!("/{fname}"))
    {
        for (idx, line) in all_lines.iter().enumerate() {
            for cap in RE_NEXT_METHOD.captures_iter(line) {
                let m = cap[1].to_ascii_uppercase();
                if c.seen_ep.insert((m.clone(), route_path.clone())) {
                    rep.endpoints.push(DiscoveredEndpoint { method: m, path: route_path.clone(), file: rel.clone(), line: idx + 1, ..Default::default() });
                }
            }
            for cap in RE_NEXT_REEXPORT.captures_iter(line) {
                for part in cap[1].split(',') {
                    let exported = part.split(" as ").last().unwrap_or(part).trim();
                    if matches!(exported, "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
                        let m = exported.to_string();
                        if c.seen_ep.insert((m.clone(), route_path.clone())) {
                            rep.endpoints.push(DiscoveredEndpoint { method: m, path: route_path.clone(), file: rel.clone(), line: idx + 1, ..Default::default() });
                        }
                    }
                }
            }
        }
    }

    // 프레임워크별 파일 컨텍스트 (NestJS @Controller, FastAPI APIRouter prefix, Spring 클래스 @RequestMapping, Go package)
    let nest_prefix = RE_NEST_CTRL
        .captures(scan_text)
        .map(|cap| {
            let p = cap[1].trim().trim_matches('/');
            if p.is_empty() { String::new() } else { format!("/{p}") }
        })
        .unwrap_or_default();
    let py_router_prefix = if ext == "py" { RE_PY_ROUTER_PREFIX.captures(scan_text).map(|cap| cap[1].trim().to_string()).unwrap_or_default() } else { String::new() };
    let go_pkg = if ext == "go" { RE_GO_PKG.captures(scan_text).map(|cap| cap[1].to_string()).unwrap_or_default() } else { String::new() };
    let mut spring_class_prefix = String::new();
    let mut in_spring_class = false;
    let mut current_go_func = String::new();
    let mut in_py_docstring = false;

    // 엔드포인트 추출
    for (idx, line) in all_lines.iter().enumerate() {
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
        let mut push_ep = |method: &str, path: &str, handler: String, param_types: BTreeMap<String, String>| {
            let m = method.to_ascii_uppercase();
            let p = normalize_route_path("", path);
            if p.starts_with('/') && c.seen_ep.insert((m.clone(), p.clone())) {
                // 선언에서 읽은 타입 가운데 이 경로에 있는 값만 남긴다
                let param_types: BTreeMap<String, String> = param_types.into_iter().filter(|(k, _)| p.contains(&format!("{{{k}}}")) || p.contains(&format!(":{k}"))).collect();
                rep.endpoints.push(DiscoveredEndpoint { method: m, path: p, file: rel.clone(), line: line_no, summary: String::new(), handler, param_types, ..Default::default() });
            }
        };
        if matches!(ext.as_str(), "js" | "ts" | "jsx" | "tsx" | "mjs" | "cjs") {
            for cap in RE_JS_ROUTE.captures_iter(line) {
                let rest = &line[cap.get(0).map(|x| x.end()).unwrap_or(0)..];
                // 라우트 등록에는 경로 뒤에 핸들러가 필요하다. 동적 URL 이나 경로만 받는 클라이언트 호출은 제외한다.
                let has_arg = rest.trim_start().starts_with(',') || (rest.trim().is_empty() && all_lines.get(idx + 1).is_some_and(|l| l.trim_start().starts_with(',')));
                if !has_arg || cap[2].contains("${") {
                    continue;
                }
                push_ep(&cap[1], &cap[2], trailing_handler(rest), BTreeMap::new());
            }
            if !nest_prefix.is_empty() {
                for cap in RE_NEST_METHOD.captures_iter(line) {
                    let sub = cap.get(2).map(|m| m.as_str()).unwrap_or("");
                    let full_p = normalize_route_path(&nest_prefix, sub);
                    let handler = all_lines.iter().skip(idx).take(4).find_map(|l| RE_JS_FUNC.captures(l).and_then(|m| m.get(1).or(m.get(2)).map(|x| x.as_str().to_string()))).unwrap_or_default();
                    push_ep(&cap[1], &full_p, handler, declared_param_types(&all_lines, idx, "ts"));
                }
            }
        }
        if ext == "rs" {
            for cap in RE_AXUM_ROUTE.captures_iter(line) {
                let rest = &line[cap.get(0).map(|x| x.end()).unwrap_or(0)..];
                let handler: String = rest.trim_start().chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == ':').collect();
                push_ep(&cap[2], &cap[1], handler.rsplit("::").next().unwrap_or("").to_string(), BTreeMap::new());
            }
        }
        if ext == "py" {
            for cap in RE_PY_ROUTE.captures_iter(line) {
                let full_p = normalize_route_path(&py_router_prefix, &cap[2]);
                push_ep(&cap[1], &full_p, py_def_after(&all_lines, idx), declared_param_types(&all_lines, idx, "py"));
            }
            if low.contains("url") {
                for cap in RE_DJANGO_ROUTER_REG.captures_iter(line) {
                    let base = normalize_route_path("", &cap[1]);
                    for (m, suffix) in [("GET", ""), ("POST", ""), ("GET", "/{id}"), ("PUT", "/{id}"), ("DELETE", "/{id}")] {
                        push_ep(m, &format!("{base}{suffix}"), String::new(), BTreeMap::new());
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
                            push_ep(m, &clean_p, String::new(), BTreeMap::new());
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
                        push_ep(&cap[1], &full_p, method_name_near(&all_lines, idx), declared_param_types(&all_lines, idx, "java"));
                    }
                }
                if let Some(cap) = RE_SPRING_REQ_MAP.captures(line) {
                    let args = &cap[1];
                    let method = RE_SPRING_METHOD_ATTR.captures(args).map(|m| m[1].to_string()).unwrap_or_else(|| "GET".into());
                    let sub = RE_SPRING_PATH_ATTR.captures(args).map(|p| p[1].to_string()).unwrap_or_default();
                    if !spring_class_prefix.is_empty() || !sub.is_empty() {
                        let full_p = normalize_route_path(&spring_class_prefix, &sub);
                        push_ep(&method, &full_p, method_name_near(&all_lines, idx), declared_param_types(&all_lines, idx, "java"));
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
                let rest = &line[cap.get(0).map(|x| x.end()).unwrap_or(0)..];
                push_ep(&cap[1], &full_p, trailing_handler(rest), BTreeMap::new());
            }
            for cap in RE_GO_HTTP.captures_iter(line) {
                let rest = &line[cap.get(0).map(|x| x.end()).unwrap_or(0)..];
                push_ep("GET", &cap[1], trailing_handler(rest), BTreeMap::new());
            }
        }
    }

    // SQL 테이블 추출 (.sql 파일 우선; Rust 코드 생성 템플릿 오탐 방지를 위해 .rs 제외 + 키워드 검증). JPA 가 먼저 읽은 테이블은 DDL 컬럼으로 바꾼다
    if ext == "sql" || matches!(ext.as_str(), "ts" | "js" | "py" | "go" | "java" | "kt") {
        for cap in RE_SQL_TABLE.captures_iter(scan_text) {
            let table = cap[1].to_ascii_lowercase();
            if !is_valid_sql_table_ident(&table) {
                continue;
            }
            let Some(cols) = sql_ddl_columns(&scan_text[cap.get(0).expect("전체 일치").end()..]) else { continue };
            if c.seen_ent.insert(table.clone()) {
                rep.entities.push(DiscoveredEntity { name: entity_name_of(&table), table, file: rel.clone(), columns: cols });
            } else if !cols.is_empty()
                && let Some(found) = rep.entities.iter_mut().find(|e| e.table == table && (e.file.ends_with(".java") || e.columns == ["id"]))
            {
                found.columns = cols;
            }
        }
    }
    // Prisma 모델 추출
    if ext == "prisma" {
        // DB 엔진은 datasource 의 provider 로만 밝혀진다(package.json 에는 @prisma/client 만 있고 드라이버가 없다). 연결 주소 환경 변수도 함께 남긴다
        for ds in RE_PRISMA_DATASOURCE.captures_iter(scan_text) {
            let Some(body) = ds.get(1) else { continue };
            // 줄마다 읽고 주석 줄(`// provider = "sqlite"` 처럼 예전 값을 남긴 것)은 건너뛴다
            let mut at = body.start();
            let mut provider_seen = false;
            for l in body.as_str().split_inclusive('\n') {
                if !l.trim_start().starts_with("//") {
                    if !provider_seen && let Some(p) = RE_PRISMA_PROVIDER.captures(l) {
                        provider_seen = true;
                        if let Some(label) = prisma_provider_label(&p[1]) {
                            let line = line_at(scan_text, at + p.get(0).map(|x| x.start()).unwrap_or(0));
                            c.integration_op(label, format!("Prisma datasource provider \"{}\"", &p[1]), &rel, line);
                        }
                    }
                    for e in RE_PRISMA_ENV.captures_iter(l) {
                        let line = line_at(scan_text, at + e.get(0).map(|x| x.start()).unwrap_or(0));
                        c.env(&e[1], &rel, line, "");
                    }
                }
                at += l.len();
            }
        }
        for cap in RE_PRISMA_MODEL.captures_iter(scan_text) {
            let name = cap[1].to_string();
            let table = name.to_ascii_lowercase();
            if c.seen_ent.insert(table.clone()) {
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
            if c.seen_ent.insert(table.clone()) {
                let cols: Vec<String> = cap[2]
                    .lines()
                    .filter_map(|l| l.trim().split(':').next().map(str::trim).filter(|col| !col.is_empty() && !col.starts_with("//") && col.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')).map(str::to_string))
                    .collect();
                rep.entities.push(DiscoveredEntity { name: entity_name_of(&table), table, file: rel.clone(), columns: cols });
            }
        }
        for cap in RE_TYPEORM_ENTITY.captures_iter(scan_text) {
            let name = cap[2].to_string();
            let table = cap.get(1).map(|m| m.as_str().to_ascii_lowercase()).unwrap_or_else(|| name.to_ascii_lowercase());
            if c.seen_ent.insert(table.clone()) {
                rep.entities.push(DiscoveredEntity { name, table, file: rel.clone(), columns: vec!["id".into(), "created_at".into()] });
            }
        }
        for cap in RE_MONGOOSE_MODEL.captures_iter(scan_text) {
            let name = cap[1].to_string();
            let table = name.to_ascii_lowercase();
            if c.seen_ent.insert(table.clone()) {
                rep.entities.push(DiscoveredEntity { name, table, file: rel.clone(), columns: vec!["id".into(), "created_at".into()] });
            }
        }
    }
    // Python 모델 추출: SQLAlchemy (__tablename__), SQLModel (table=True), Django (models.py)
    if ext == "py" && !low.contains("migrations/") {
        for cap in RE_SQLALCHEMY_TABLE.captures_iter(scan_text) {
            let table = cap[1].to_ascii_lowercase();
            if c.seen_ent.insert(table.clone()) {
                rep.entities.push(DiscoveredEntity { name: entity_name_of(&table), table, file: rel.clone(), columns: vec!["id".into(), "created_at".into()] });
            }
        }
        // 클래스 블록 파싱 (SQLModel + Django Model)
        let mut py_classes: Vec<(String, String, Vec<&str>)> = Vec::new();
        let mut cur_class: Option<(String, String, Vec<&str>)> = None;
        for line in &all_lines {
            if let Some(cap) = RE_PY_CLASS.captures(line) {
                if let Some(prev) = cur_class.take() {
                    py_classes.push(prev);
                }
                cur_class = Some((cap[1].to_string(), cap[2].to_string(), Vec::new()));
            } else if let Some((_, _, body)) = cur_class.as_mut() {
                if !line.trim().is_empty() && !line.starts_with(' ') && !line.starts_with('\t') {
                    if let Some(finished) = cur_class.take() {
                        py_classes.push(finished);
                    }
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
                if is_valid_sql_table_ident(&table) && c.seen_ent.insert(table.clone()) {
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
            } else if is_django_model_file && !body_joined.contains("abstract = True") && !body_joined.contains("abstract=True") && body_joined.contains("models.") {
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
                    if !cols.iter().any(|col| col == "id") {
                        cols.insert(0, "id".into());
                    }
                    let table = camel_to_snake(cname);
                    if is_valid_sql_table_ident(&table) && c.seen_ent.insert(table.clone()) {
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
            if !is_valid_sql_table_ident(&table) || !c.seen_ent.insert(table.clone()) {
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
                if !fname_go.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()) || ftype_go.starts_with("[]") {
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

/// 모은 신호로 스택·운영 의존성·건너뛴 묶음·도메인·위험·결정 필요 질문을 채운다
fn finish_report(rep: &mut AsIsReport, c: Collect, walk: &WalkState, limits: &ScanLimits) {
    let Collect { frameworks, env_vars, auth_signals, integrations, background_jobs, todo_total, large_files, non_utf8, unreadable, mapper_files, mapper_statements, jsp_files, templates, env_first, mut ops, integration_at, mut stack, secret_env, background_at, .. } = c;
    rep.frameworks = frameworks.into_iter().collect();
    rep.env_vars = env_vars.into_iter().collect();
    rep.auth_signals = auth_signals.into_iter().collect();
    rep.integrations = integrations.into_iter().collect();
    rep.background_jobs = background_jobs.into_iter().collect();
    if rep.endpoints.iter().any(|ep| ep.contract.is_some()) {
        rep.endpoints = dedup_endpoints(&rep.endpoints);
    }
    rep.domains = compute_domains(&rep.endpoints, &rep.entities, &rep.screens);

    // 스택: 잠금 파일로 빌드 도구를 바로잡고, DB 엔진·템플릿을 더한다
    let root = &walk.root_files;
    if let Some(npm) = stack.iter_mut().find(|s| s.kind == "빌드 도구" && s.name == "npm") {
        if root.contains("yarn.lock") {
            npm.name = "Yarn".into();
        } else if root.contains("pnpm-lock.yaml") {
            npm.name = "pnpm".into();
        }
    }
    for label in &rep.integrations {
        if is_database_label(label) && !stack.iter().any(|s| s.kind == "데이터베이스" && &s.name == label) {
            let (file, line) = integration_at.get(label).cloned().unwrap_or_default();
            stack.push(StackItem { kind: "데이터베이스".into(), name: label.clone(), file, line, note: if matches!(label.as_str(), "H2" | "HSQLDB" | "Derby" | "SQLite") { "내장형(시험·개발용일 수 있음)".into() } else { String::new() }, ..Default::default() });
        }
    }
    for (engine, (file, line)) in &templates {
        if !stack.iter().any(|s| s.kind == "템플릿" && &s.name == engine) {
            stack.push(StackItem { kind: "템플릿".into(), name: engine.clone(), file: file.clone(), line: *line, ..Default::default() });
        }
    }
    if jsp_files > 0 && !stack.iter().any(|s| s.kind == "템플릿" && s.name == "JSP") {
        stack.push(StackItem { kind: "템플릿".into(), name: "JSP".into(), note: format!("JSP 화면 {jsp_files}개"), ..Default::default() });
    }
    rep.stack = stack;

    // 예약 작업 → 규칙 후보 · 운영 의존성
    let jobs = rep.scheduled_jobs.clone();
    // 이름이 같은 작업(여러 클래스의 run, 이름 없는 cron 작업 등)은 파일 이름을 붙여 따로 센다. 하나로 합치면 나머지 일정이 새 인프라에서 빠진다
    let mut same_name: BTreeMap<&str, usize> = BTreeMap::new();
    for job in &jobs {
        *same_name.entry(job.name.as_str()).or_default() += 1;
    }
    for job in &jobs {
        let when = if job.when.is_empty() { job.schedule.clone() } else { job.when.clone() };
        push_rule_candidate(rep, "예약 작업", &job.file, job.line, format!("{when} 실행 · {}", job.name), &job.name);
        let mut name = job.name.clone();
        if same_name.get(job.name.as_str()).copied().unwrap_or(0) > 1 {
            let stem = Path::new(&job.file).file_stem().and_then(|s| s.to_str()).unwrap_or("");
            name = if stem.is_empty() { name } else { format!("{stem}.{name}") };
            let base = name.clone();
            let mut k = 2;
            while ops.iter().any(|o| o.kind == "예약 작업" && o.name == name) {
                name = format!("{base} {k}");
                k += 1;
            }
        }
        if !ops.iter().any(|o| o.kind == "예약 작업" && o.name == name) {
            ops.push(OpsDependency { kind: "예약 작업".into(), name, detail: if job.schedule.is_empty() { when } else { format!("{when} ({})", job.schedule) }, file: job.file.clone(), line: job.line });
        }
    }
    // 예약 작업 신호(@Scheduled·cron·Quartz 등)는 있는데 일정을 하나도 읽지 못했으면 운영 의존성으로 남긴다(일정 없이 → 새 인프라에서 '확인 필요').
    // 남기지 않으면 새 인프라에서 그 작업이 말없이 빠진다
    let unread_jobs = if jobs.is_empty() { background_at.get("주기 작업/Cron").map(|(file, line, needle)| (file.clone(), *line, cron_signal_label(needle))) } else { None };
    if let Some((file, line, what)) = &unread_jobs {
        ops.push(OpsDependency { kind: "예약 작업".into(), name: format!("{what} 예약 작업"), detail: String::new(), file: file.clone(), line: *line });
    }
    // 환경 변수 → 운영 의존성(위치와 기본값). 비밀 꼴 설정에 쓰인 변수의 기본값은 이름이 평범해도 감춘다
    for (name, (file, line, default)) in &env_first {
        let detail = if default.is_empty() {
            "기본값 없음".to_string()
        } else if secret_env.contains(name) {
            "기본값 (값 숨김)".to_string()
        } else {
            format!("기본값 {}", shown_config_value(name, default))
        };
        ops.push(OpsDependency { kind: "환경 변수".into(), name: name.clone(), detail, file: file.clone(), line: *line });
    }
    rep.ops_dependencies = ops;

    // 건너뛴 묶음과 부분 분석 표시
    let mut skipped = skipped_groups(walk, limits);
    if unreadable.0 > 0 {
        skipped.push(SkippedGroup { reason: "읽지 못한 파일".into(), count: unreadable.0, examples: unreadable.1.clone(), affects_result: true });
    }
    if non_utf8.0 > 0 {
        skipped.push(SkippedGroup { reason: "UTF-8 이 아닌 파일(EUC-KR 등): 한글이 깨진 채로 읽음".into(), count: non_utf8.0, examples: non_utf8.1.clone(), affects_result: false });
    }
    rep.partial = skipped.iter().any(|g| g.affects_result);
    rep.skipped = skipped;
    if rep.partial {
        let missed: usize = rep.skipped.iter().filter(|g| g.affects_result).map(|g| g.count).sum();
        rep.debt_notes.push(format!("부분 분석: {missed}개 파일·폴더를 읽지 못함(건너뛴 목록 참고)"));
    }
    if mapper_files > 0 {
        rep.debt_notes.push(format!("SQL 매퍼 XML {mapper_files}개에서 SQL 문 {mapper_statements}개를 읽음"));
    }

    // 리빌드 위험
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
            recommendation: "먼저 레거시 동작을 고정하는 시험이 필요합니다. 설계 시나리오(TS) 기반 API 계약 테스트와 AS-IS 동등성 회귀 스위트를 먼저 구축하십시오".into(),
        });
    } else if !rep.test_files.is_empty() {
        rep.debt_notes.push(format!("시험 파일 {}개 · 시험 {}개", rep.test_files.len(), rep.test_cases));
        if rep.test_cases == 0 {
            rep.rebuild_risks.push(RebuildRisk {
                severity: "P1".into(),
                category: "테스트 부재".into(),
                location: rep.empty_test_files.first().cloned().unwrap_or_else(|| "시험 폴더".into()),
                detail: format!("시험 파일 {}개가 있지만 시험이 하나도 없습니다(빈 시험 파일 {}개)", rep.test_files.len(), rep.empty_test_files.len()),
                recommendation: "먼저 레거시 동작을 고정하는 시험이 필요합니다. 핵심 API 의 현재 응답을 고정하는 회귀 시험부터 만드십시오".into(),
            });
        }
    }
    let has_write_ep = rep.endpoints.iter().any(|e| matches!(e.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"));
    if has_write_ep && rep.auth_signals.is_empty() && rep.access_rules.is_empty() {
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P1".into(),
            category: "인증/보안".into(),
            location: "API 라우트".into(),
            detail: if rep.partial {
                "데이터 변경 API가 있지만 인증 신호를 찾지 못했습니다(읽지 못한 파일이 있어 놓쳤을 수 있습니다)".into()
            } else {
                "데이터 변경 API가 존재하나 표준 인증 토큰/세션 신호가 감지되지 않았습니다".into()
            },
            recommendation: "보안·권한 설계서(09)에 역할별 인가 기준과 토큰 검증 절차를 명시하십시오".into(),
        });
    }
    if rep.env_vars.len() >= 4 {
        let first = env_first.values().next().map(|(f, l, _)| format!("{f}:{l}")).unwrap_or_else(|| "환경 변수".into());
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P2".into(),
            category: "설정/환경 이관".into(),
            location: first,
            detail: format!("환경 변수 {}종이 코드와 설정 파일에 흩어져 있습니다", rep.env_vars.len()),
            recommendation: "데이터 설계서 설정값 목록과 .env.example 로 표준화하고, 비밀값은 Secrets Manager·SSM 으로 옮기십시오".into(),
        });
    }
    let javax = rep.upgrade_items.iter().map(|f| f.count).sum::<usize>();
    for st in rep.stack.clone() {
        let place = if st.file.is_empty() { "빌드 설정".to_string() } else { format!("{}:{}", st.file, st.line) };
        let label = if st.version.is_empty() { st.name.clone() } else { format!("{} {}", st.name, st.version) };
        if st.support == "지원 종료" {
            let extra = if javax > 0 && st.name.starts_with("Spring") { format!(" javax.* 사용처 {javax}곳을 jakarta.* 로 바꿔야 합니다.") } else { String::new() };
            rep.rebuild_risks.push(RebuildRisk {
                severity: "P1".into(),
                category: "지원 종료 버전".into(),
                location: place,
                detail: format!("{label}: {}", st.note),
                recommendation: format!("목표 스택을 정할 때 지원되는 버전으로 올리는 범위를 계획하십시오.{extra}"),
            });
        } else if st.support == "확인 필요" {
            rep.rebuild_risks.push(RebuildRisk {
                severity: "P2".into(),
                category: "버전 확인".into(),
                location: place,
                detail: format!("{label}: {}", st.note),
                recommendation: "목표 스택 확인 질문에서 이 버전을 그대로 둘지 올릴지 정하십시오".into(),
            });
        }
    }
    for (kind, detail_head, rec) in [
        ("메일", "기존 시스템이 메일을 보냅니다", "새 인프라에서 메일 발송 수단(SES 등)을 정하고 인계 문서에 적으십시오"),
        ("예약 작업", "기존 시스템에 정해진 시각에 도는 예약 작업이 있습니다", "새 인프라의 일정 실행(EventBridge Scheduler 등)으로 옮길 방법을 정하십시오"),
        ("파일 경로", "기존 시스템이 서버 폴더에 파일을 읽고 씁니다", "컨테이너에서는 서버 폴더가 사라지므로 파일 저장소(S3 등)로 옮길지 정하십시오"),
    ] {
        let found: Vec<&OpsDependency> = rep.ops_dependencies.iter().filter(|o| o.kind == kind).collect();
        let Some(first) = found.first() else { continue };
        let names: Vec<String> = found
            .iter()
            .take(4)
            .map(|o| match kind {
                "예약 작업" => format!("{} {}", o.name, o.detail).trim_end().to_string(),
                _ if o.detail.is_empty() => o.name.clone(),
                _ => o.detail.clone(),
            })
            .collect();
        rep.rebuild_risks.push(RebuildRisk {
            severity: "P1".into(),
            category: "운영 의존성".into(),
            location: format!("{}:{}", first.file, first.line),
            detail: format!("{detail_head}: {}", names.join(" · ")),
            recommendation: rec.into(),
        });
    }

    // 결정 필요 질문(초안의 01 설계 개요 결정 사항 표로 간다)
    rep.open_questions = decision_questions(rep);
}

/// 예약 작업 신호는 있는데 일정을 하나도 읽지 못해 남긴 운영 의존성이면 그 신호 이름(`Quartz` 등).
/// 여러 원천을 합치며 이름 앞에 파일 이름이 붙거나 뒤에 번호가 붙었어도 찾는다(`node-cron` 을 `cron` 보다 먼저 본다)
fn unread_job_signal(op: &OpsDependency) -> Option<&'static str> {
    if op.kind != "예약 작업" || !op.detail.is_empty() {
        return None;
    }
    ["quartz", "@scheduled", "task:scheduled", "@cron(", "node-cron", "cron"].into_iter().map(cron_signal_label).find(|what| op.name.contains(&format!("{what} 예약 작업")))
}

/// 설계 원본의 옮길 운영 의존성 목록에 넣는 종류별 한도. 종류마다 따로 세므로 환경 변수가 많아도 예약 작업·메일·DB 가 밀려나지 않는다
fn ops_kind_limit(kind: &str) -> usize {
    match kind {
        "예약 작업" => 40,
        "파일 경로" => 20,
        "환경 변수" => 80,
        _ => 20,
    }
}

/// 옮길 운영 의존성을 종류별 한도로 자른다(차례는 그대로). 둘째 값은 한도를 넘은 종류별 (전체 수, 넣은 수)
fn limit_ops_dependencies(ops: &[OpsDependency]) -> (Vec<&OpsDependency>, BTreeMap<String, (usize, usize)>) {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut kept = Vec::new();
    for op in ops {
        let n = count.entry(op.kind.as_str()).or_default();
        *n += 1;
        if *n <= ops_kind_limit(&op.kind) {
            kept.push(op);
        }
    }
    let cut = count.into_iter().filter(|(kind, n)| *n > ops_kind_limit(kind)).map(|(kind, n)| (kind.to_string(), (n, ops_kind_limit(kind)))).collect();
    (kept, cut)
}

/// 결정 사항 표에 쓰는 예약 작업 이름: 여럿이면 번호를 붙인다(동작 조건의 '기존 예약 작업 기준 N'과 같은 번호·차례)
fn job_decision_label(k: usize, total: usize) -> String {
    if total > 1 { format!("기존 예약 작업 {}", k + 1) } else { "기존 예약 작업".to_string() }
}

/// 결정 사항 표에 쓰는 서버 폴더 설정 이름: 여럿이면 번호를 붙인다
fn folder_decision_label(k: usize, total: usize) -> String {
    if total > 1 { format!("기존 서버 폴더 설정 {}", k + 1) } else { "기존 서버 폴더 설정".to_string() }
}

/// 분석에서 나온 결정 필요 질문. 초안의 01 설계 개요 '4.2 결정 사항' 표(고객이 보는 글)로 가므로 메서드 이름·설정 키·원래 일정 식·코드 위치를 적지 않는다:
/// 예약 작업은 번호와 사람이 읽는 주기(모르면 '정해진 주기'), 서버 폴더 설정은 번호만 적는다. 번호와 이름·식·위치의 대응은 01 문서 4장의 내부 메모에 남긴다.
/// 여러 원천을 합칠 때도 합친 결과로 다시 만든다(번호가 겹치지 않게)
fn decision_questions(rep: &AsIsReport) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let summary = stack_summary(&rep.stack);
    if !summary.is_empty() {
        out.push(format!("목표 스택(언어·프레임워크·데이터베이스)을 정해야 합니다. 기존: {summary}"));
    }
    for (k, job) in rep.scheduled_jobs.iter().take(3).enumerate() {
        let when = if job.when.is_empty() { "정해진 주기" } else { job.when.as_str() };
        out.push(format!("{}({when})의 새 시스템 실행 방법을 정해야 합니다", job_decision_label(k, rep.scheduled_jobs.len())));
    }
    for what in rep.ops_dependencies.iter().filter_map(unread_job_signal) {
        let q = format!("예약 작업 신호({what})는 찾았지만 일정을 읽지 못했습니다. 기존 일정과 새 시스템 실행 방법을 정해야 합니다");
        if !out.contains(&q) {
            out.push(q);
        }
    }
    if rep.ops_dependencies.iter().any(|o| o.kind == "메일") {
        out.push("기존 메일 발송(SMTP 서버 설정)을 새 시스템에서 무엇으로 보낼지 정해야 합니다".into());
    }
    let folders = rep.ops_dependencies.iter().filter(|o| o.kind == "파일 경로").count();
    for k in 0..folders.min(3) {
        out.push(format!("{}의 새 위치(파일 저장소 등)를 정해야 합니다", folder_decision_label(k, folders)));
    }
    if rep.integrations.iter().any(|i| i == "결제/PG") {
        out.push("외부 결제 연동의 계약·키를 새 시스템으로 어떻게 옮길지 정해야 합니다".into());
    }
    out
}

/// 테이블 이름에서 엔티티 이름을 짓는다(복수형을 단수로: `customers` → `Customer`, `order_items` → `OrderItem`)
fn entity_name_of(table: &str) -> String {
    let mut parts: Vec<String> = table.split(['_', '-']).filter(|p| !p.is_empty()).map(str::to_string).collect();
    if let Some(last) = parts.last_mut() {
        let low = last.to_ascii_lowercase();
        let single = if let Some(stem) = low.strip_suffix("ies").filter(|s| s.len() >= 2) {
            format!("{stem}y")
        } else if low.ends_with("ss") || low.ends_with("us") || low.len() <= 3 {
            low.clone()
        } else {
            low.strip_suffix('s').map(str::to_string).unwrap_or(low.clone())
        };
        *last = single;
    }
    to_pascal(&parts.join("_"))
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
    // `/api/orders/{id}/status` 같은 업무 경로의 상태 변경은 점검용이 아니다
    let has_param = low.contains('{') || low.contains(':');
    matches!(last, "health" | "healthz" | "ready" | "readyz" | "livez" | "ping" | "metrics") || (last == "status" && !has_param)
}

fn camel_words(name: &str) -> Vec<String> {
    camel_to_snake(name).split(['_', '-']).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// 경로·HTTP 메서드·처리 메서드 이름으로 동작 이름을 짓는다(`PUT /orders/{id}/status` → `주문 상태 변경`, `DELETE /orders/{id}` + `cancel` → `주문 취소`)
fn describe_endpoint_kr(method: &str, path: &str, handler: &str) -> String {
    let raw_segs: Vec<&str> = path.split('/').map(str::trim).filter(|s| !s.is_empty()).collect();
    let ends_with_param = raw_segs.last().is_some_and(|s| s.starts_with(':') || s.starts_with('{'));
    let segs: Vec<String> = raw_segs
        .iter()
        .filter(|s| !matches!(**s, "api" | "v1" | "v2" | "v3" | "internal") && !s.starts_with(':') && !s.starts_with('{'))
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let domain_key = segs.first().cloned().unwrap_or_else(|| "core".into());
    if matches!(domain_key.as_str(), "health" | "healthz" | "ping") {
        return "서비스 상태 점검 조회".into();
    }
    let (domain, rest): (String, &[String]) = if domain_key == "admin" && segs.len() > 1 {
        (format!("관리자 {}", domain_label_kr(&segs[1])), &segs[2..])
    } else {
        (domain_label_kr(&domain_key), if segs.is_empty() { &[] } else { &segs[1..] })
    };
    let m = method.to_ascii_uppercase();
    let tail = rest.last().map(String::as_str).unwrap_or("");
    let hwords = camel_words(handler);
    let hw = |w: &str| hwords.iter().any(|x| x == w);
    let by_tail = match tail {
        "cancel" => Some("취소"),
        "approve" => Some("승인"),
        "reject" => Some("반려"),
        "confirm" => Some("확정"),
        "login" | "signin" => Some("로그인"),
        "logout" | "signout" => Some("로그아웃"),
        "register" | "signup" | "join" => Some("가입"),
        "export" | "download" => Some("내보내기"),
        "upload" | "import" => Some("올리기"),
        "search" => Some("검색"),
        "status" if m != "GET" => Some("상태 변경"),
        "status" => Some("상태 조회"),
        "favorite" => Some(if m == "DELETE" { "즐겨찾기 해제" } else { "즐겨찾기" }),
        "follow" => Some(if m == "DELETE" { "팔로우 해제" } else { "팔로우" }),
        "health" | "healthz" | "ping" => Some("점검 조회"),
        _ => None,
    };
    let action = by_tail.or_else(|| {
        if hw("cancel") {
            Some("취소")
        } else if hw("approve") {
            Some("승인")
        } else if hw("reject") {
            Some("반려")
        } else if hw("status") && m != "GET" {
            Some("상태 변경")
        } else if hw("export") || hw("download") {
            Some("내보내기")
        } else if hw("search") {
            Some("검색")
        } else {
            None
        }
    });
    // 중첩 자원(/articles/{slug}/comments)은 그 자원의 이름을 붙인다
    let nested = if action.is_none() && !tail.is_empty() { Some(kr_label(tail).unwrap_or_else(|| to_pascal(tail))) } else { None };
    let verb = action.unwrap_or(match (m.as_str(), ends_with_param) {
        ("GET", true) => "상세 조회",
        ("GET", false) => "목록 조회",
        ("POST", _) => "신규 등록",
        ("PUT" | "PATCH", _) => "정보 수정",
        ("DELETE", _) => "삭제 처리",
        _ => "업무 처리",
    });
    match nested {
        Some(n) => format!("{domain} {n} {verb}"),
        None => format!("{domain} {verb}"),
    }
}

/// OpenAPI 문서와 AS-IS 코드에서 중복 감지된 엔드포인트(`:slug` vs `{slug}`)를 정규화 기준으로 합친다(설명이 있는 항목과 핵심 업무 경로 우선)
pub fn dedup_endpoints(endpoints: &[DiscoveredEndpoint]) -> Vec<DiscoveredEndpoint> {
    let mut out: Vec<DiscoveredEndpoint> = Vec::new();
    let mut idx_by_key: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for ep in endpoints {
        let key = normalize_ep_key(&ep.method, &ep.path);
        if let Some(&pos) = idx_by_key.get(&key) {
            if let Some(contract) = &ep.contract {
                if let Some(current) = out[pos].contract.as_mut() {
                    if current.public.is_none() || contract.public == Some(false) {
                        current.public = contract.public;
                        current.roles.clone_from(&contract.roles);
                    }
                } else {
                    // 경로 변수의 이름도 같은 문서의 파라미터와 맞춘다.
                    out[pos].path.clone_from(&ep.path);
                    out[pos].contract = Some(contract.clone());
                }
            }
            if out[pos].summary.is_empty() && !ep.summary.is_empty() {
                out[pos].summary = ep.summary.clone();
            }
            // 문서(OpenAPI)에서 먼저 나온 경로라도 코드에서 읽은 처리 메서드·경로 값 타입과 위치를 함께 남긴다
            if out[pos].handler.is_empty() && !ep.handler.is_empty() {
                out[pos].handler = ep.handler.clone();
            }
            if out[pos].param_types.is_empty() && !ep.param_types.is_empty() {
                out[pos].param_types = ep.param_types.clone();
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

    // 1. JSON 과 YAML 에 같은 계약 해석을 적용한다.
    if let Some(endpoints) = openapi::extract(filename, text) {
        res.endpoints = endpoints;
        return res;
    }

    // 2. 일부만 작성된 YAML 이라면 기존처럼 경로와 제목만 읽는다.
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
                res.endpoints.push(DiscoveredEndpoint { method: cur_method.clone(), path: cur_path.clone(), file: filename.into(), line: idx + 1, ..Default::default() });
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
    /// 초안을 만들며 알릴 것(기존 API 와 잇지 못한 요구사항, 너무 많아 일부만 옮긴 API, 접근 기준을 모르는 API 등)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// 기존 설계(design/model.json)의 번호를 이어받은 결과. 기존 설계 없이 만들었으면 없다
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carry: Option<IdCarry>,
    /// 서버가 초안을 쓴 설계 폴더(폴더에 썼을 때만)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub written_to: String,
    /// 덮어쓰기 전에 옮겨 둔 이전 design/ 의 자리(`.feedev/checkpoint/draft-<시각>`). 지우지 않고 남긴다
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backup: String,
}

/// 다시 만든 초안이 기존 설계의 번호를 이어받은 결과
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct IdCarry {
    /// 같은 열쇠(같은 API·요구사항 글·화면 원본·테이블)라 기존 번호를 그대로 쓴 항목 수
    pub kept: usize,
    /// 기존 설계에서 쓴 적 없는 다음 번호를 받은 새 항목 수
    pub added: usize,
    /// 이번 분석에서 찾지 못해 보류로 옮긴 기존 항목(`번호 이름`). 이 번호는 다른 항목에 다시 주지 않는다
    pub retired: Vec<String>,
}

static RE_PUBLIC_AI: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)AI(?-u:\b)"));
static RE_PUBLIC_PR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)PR\s*#\d*"));
static RE_PUBLIC_ADR: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)ADR-[0-9]+"));
static RE_PUBLIC_AC: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)AC-[0-9]+"));
static RE_PROSE_REF: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(?:RQ|FN|RL|PR|IF|ACT|UI|ENT|TS)-[A-Z0-9]{2,6}-[0-9]{2,3}(?:-[0-9]{2})?(?-u:\b)"));

/// 리빌드 초안의 회의용·고객용 글에 넣지 않는 낱말. 초안이 만드는 `feedev.json` 누출 검사 목록에도 넣는다
pub const REBUILD_LEAK_WORDS: &[&str] = &["역공학", "정적 분석"];
/// 레거시 소스 경로(Maven·Gradle 소스 폴더, WEB-INF, 서버 코드 파일). 초안의 `feedev.json` 누출 검사 목록에 넣는다
pub const SOURCE_PATH_LEAK: &str = r"(?-u:\b)src/(?:main|test)/|WEB-INF/|\.(?:java|kt|py|rb|php|cs|jsp|sql)(?-u:\b)";
/// 보이는 글에서 소스 경로를 통째로 지우는 식(누출 검사 식에 걸리는 경로를 남기지 않는다)
static RE_SOURCE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"[A-Za-z0-9_.\-/]*(?:(?-u:\b)src/(?:main|test)/|WEB-INF/)[^\s)\],;'"]*|[A-Za-z0-9_.\-/]*\.(?:java|kt|py|rb|php|cs|jsp|sql)(?-u:\b)"#)
});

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
        .replace("역공학 분석", "분석")
        .replace("역공학", "분석")
        .replace("정적 분석", "코드 분석")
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
    s = RE_SOURCE_PATH.replace_all(&s, "기존 코드").into_owned();
    s.replace(['\r', '\n'], " ").trim().to_string()
}

fn sanitize_prose_cell(text: &str) -> String {
    let cleaned = sanitize_public(text).replace('|', "/").replace(['[', ']'], "");
    RE_PROSE_REF.replace_all(&cleaned, "관련 항목").into_owned()
}

/// 번호 자체가 값인 칸(엔티티 번호·기능 번호). 원본에 있는 번호는 그대로 두고, 없는 번호만 '관련 항목'으로 바꾼다
fn id_cell(id: &str, known: &BTreeSet<String>) -> String {
    let clean = sanitize_public(id).replace('|', "/").replace(['[', ']'], "");
    if known.contains(clean.as_str()) { clean } else { RE_PROSE_REF.replace_all(&clean, "관련 항목").into_owned() }
}

fn html_esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ---- 번호 이어받기 -------------------------------------------------------------

/// 번호 계열(`IF-AN`, `UI-AN`, `UI-AN#plan`, `UI-AN-030`(화면 항목), `PR-AN-01`(단계)…)과 숫자로 나눈다
fn split_id(id: &str) -> Option<(String, usize)> {
    let (prefix, digits) = id.rsplit_once('-')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || !prefix.contains('-') && !prefix.starts_with("UI") {
        return None;
    }
    let n: usize = digits.parse().ok()?;
    // 화면 번호(UI-AN-010) 가운데 900 이후는 목록에만 있는 화면(planned)이다
    let is_screen = prefix.starts_with("UI-") && prefix.matches('-').count() == 1;
    Some((if is_screen && n >= 900 { format!("{prefix}#plan") } else { prefix.to_string() }, n))
}

fn family_start_step(family: &str) -> (usize, usize) {
    if family.ends_with("#plan") {
        (900, 1)
    } else if family.starts_with("UI-") && family.matches('-').count() == 1 {
        (10, 10)
    } else if family == "RL-SY" {
        (3, 1)
    } else {
        (1, 1)
    }
}

fn format_id(family: &str, n: usize) -> String {
    let base = family.trim_end_matches("#plan");
    if family.ends_with("#plan") || (family.starts_with("UI-") && family.matches('-').count() == 1) { format!("{base}-{n:03}") } else { format!("{base}-{n:02}") }
}

/// 요구사항 글을 견주는 열쇠(띄어쓰기·대소문자 차이는 같은 글로 본다)
fn text_key(text: &str) -> String {
    sanitize_public(text).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 다시 만든 초안이 기존 설계(`design/model.json`)의 번호를 이어받게 하는 번호부.
/// 열쇠(같은 API·같은 요구사항 글·같은 화면 원본·같은 테이블)가 같은 항목은 기존 번호를 그대로 쓴다.
/// 열쇠가 같은 항목이 여럿이면(한 파일의 여러 화면, 이름·문장이 같은 규칙) 기존 설계에 나온 차례대로 하나씩 이어받는다(같은 분석이면 같은 번호).
/// 앞서 빠졌던 항목의 열쇠가 돌아오면 그 옛 번호를 다시 준다(원본 `internal.retiredKeys`).
/// 새 항목은 기존 설계에서 쓴 적 없는 다음 번호를 받는다(없어진 항목의 번호를 다른 항목에 다시 주지 않는다).
/// 기존 설계가 없으면 부르는 차례대로 1번부터 매긴다
#[derive(Default)]
struct IdBook {
    /// (계열, 열쇠) → 기존 설계의 번호들(나온 차례). 앞서 빠진 항목의 번호는 뒤에 붙는다
    prev: BTreeMap<(String, String), Vec<String>>,
    /// 계열마다 기존 설계에서 쓴 가장 큰 번호(빠진 항목의 번호 포함)
    max_prev: BTreeMap<String, usize>,
    next: BTreeMap<String, usize>,
    used: BTreeSet<String>,
    /// 기존 설계의 항목: (종류, 열쇠, 번호, 이름). 종류는 IF·FN·ACT·TS·RQ·RL·ENT·UI·EL·PR
    prev_items: Vec<(String, String, String, String)>,
    /// 앞서 빠진 번호(원본 internal.retiredIds)
    retired_before: Vec<String>,
    /// 앞서 빠진 항목의 (열쇠, 번호)(원본 internal.retiredKeys). 같은 열쇠가 돌아오면 옛 번호를 다시 준다
    retired_keys_before: Vec<(String, String)>,
    has_prev: bool,
    kept: usize,
    added: usize,
}

impl IdBook {
    fn from_model(model: &Value) -> Self {
        let mut book = IdBook { has_prev: true, ..Default::default() };
        let get = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let ikey = |v: &Value| v.get("internal").and_then(|i| i.get("key")).and_then(Value::as_str).map(str::to_string);
        // 인터페이스의 열쇠: 기존 API 면 (메서드, 정규화 경로), 아니면 그 기능이 잇는 요구사항 글
        let req_text: BTreeMap<String, String> = list(model, "requirements").iter().map(|r| (get(r, "id"), get(r, "text"))).collect();
        let fn_reqs: BTreeMap<String, Vec<String>> = list(model, "functions").iter().map(|f| (get(f, "id"), strs(f, "requirements").iter().map(|s| s.to_string()).collect())).collect();
        let mut fn_key: BTreeMap<String, String> = BTreeMap::new();
        let mut if_key: BTreeMap<String, String> = BTreeMap::new();
        for itf in list(model, "interfaces") {
            let id = get(itf, "id");
            let key = ikey(itf).unwrap_or_else(|| match itf.get("asIs").filter(|a| a.is_object()) {
                Some(a) if !get(a, "path").is_empty() => format!("ep:{}", normalize_ep_key(&get(a, "method"), &get(a, "path"))),
                _ => {
                    let first_req = fn_reqs.get(&get(itf, "function")).and_then(|r| r.first()).and_then(|rid| req_text.get(rid)).cloned().unwrap_or_default();
                    format!("doc:{}", text_key(&first_req))
                }
            });
            fn_key.insert(get(itf, "function"), key.clone());
            if_key.insert(id.clone(), key.clone());
            book.remember("IF", &id, &key, &get(itf, "name"));
        }
        for f in list(model, "functions") {
            let id = get(f, "id");
            let key = ikey(f).or_else(|| fn_key.get(&id).cloned()).unwrap_or_else(|| format!("doc:{}", text_key(fn_reqs.get(&id).and_then(|r| r.first()).and_then(|rid| req_text.get(rid)).map(String::as_str).unwrap_or(""))));
            fn_key.entry(id.clone()).or_insert_with(|| key.clone());
            book.remember("FN", &id, &key, &get(f, "name"));
        }
        // 요구사항: 분석에서 지은 것(출처가 '기존 시스템 …')은 그 API 의 열쇠, 자료에서 온 것은 글
        for r in list(model, "requirements") {
            let id = get(r, "id");
            let key = ikey(r).unwrap_or_else(|| {
                let from_code = get(r, "source").starts_with("기존 시스템");
                let via_fn = list(model, "functions").iter().find(|f| strs(f, "requirements").contains(&id.as_str())).and_then(|f| fn_key.get(&get(f, "id")).cloned());
                match via_fn {
                    Some(k) if from_code && k.starts_with("ep:") => k,
                    _ => format!("doc:{}", text_key(&get(r, "text"))),
                }
            });
            book.remember("RQ", &id, &key, &get(r, "text"));
        }
        for a in list(model, "actions") {
            if let Some(k) = ikey(a).or_else(|| if_key.get(&get(a, "interface")).cloned()) {
                book.remember("ACT", &get(a, "id"), &k, &get(a, "label"));
            }
        }
        for t in list(model, "acceptance") {
            if let Some(k) = ikey(t).or_else(|| if_key.get(&get(t, "interface")).cloned()) {
                book.remember("TS", &get(t, "id"), &k, &get(t, "title"));
            }
        }
        // 화면 원본 경로: 지금 초안은 internal.asIsSource, 예전 초안은 맨 위 asIsSource
        let src_of = |sc: &Value| -> String {
            sc.get("internal")
                .and_then(|i| i.get("asIsSource"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| sc.get("asIsSource").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_string()
        };
        // 원본 파일마다 화면 수. 한 파일에 화면이 여럿이면 예전 꼴 열쇠(`asis:<파일>`)로는 어느 화면인지 가를 수 없다
        let mut screens_in_file: BTreeMap<String, usize> = BTreeMap::new();
        for sc in list(model, "screens").iter().chain(list(model, "planned")) {
            let src = src_of(sc);
            if !src.is_empty() {
                *screens_in_file.entry(src).or_default() += 1;
            }
        }
        // 화면 번호 → 그 화면을 기억한 열쇠들(단계 열쇠 `step:<화면 열쇠>` 도 같은 열쇠들로 기억한다)
        let mut screen_key: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for sc in list(model, "screens").iter().chain(list(model, "planned")) {
            let id = get(sc, "id");
            let src = src_of(sc);
            let stored = ikey(sc).unwrap_or_else(|| if !src.is_empty() { format!("asis:{src}") } else { format!("ui:{}:{}", get(sc, "app"), get(sc, "title")) });
            let mut keys = vec![stored.clone()];
            if !src.is_empty() {
                let file_key = format!("asis:{src}");
                if stored == file_key || stored.starts_with(&format!("{file_key}#")) {
                    // 화면을 가르는 열쇠(`asis:<파일>#<경로>`): 원본 열쇠가 그 꼴이면 그것, 아니면 내부 메모의 '경로 추정'으로 만든다.
                    // 파일 열쇠(`asis:<파일>`)는 그 파일의 화면이 하나뿐일 때만 기억한다(경로 추정이 달라져도 같은 화면).
                    // 한 파일에 화면이 여럿이면 파일 열쇠로는 어느 화면인지 가를 수 없어, 새 화면이 다른 화면의 번호를 가져간다
                    let note = sc.get("internal").and_then(|i| i.get("note")).and_then(Value::as_str).unwrap_or("");
                    let route_key = if stored != file_key { Some(stored.clone()) } else { note_route(note).map(|r| format!("{file_key}#{r}")) };
                    if let Some(rk) = route_key {
                        keys = if screens_in_file.get(&src).copied().unwrap_or(0) <= 1 { vec![rk, file_key] } else { vec![rk] };
                    }
                }
            }
            for k in &keys {
                book.remember("UI", &id, k, &get(sc, "title"));
            }
            screen_key.insert(id.clone(), keys);
            for el in list(sc, "elements") {
                let k = ikey(el).unwrap_or_else(|| format!("el:{}", fn_key.get(&get(el, "function")).cloned().unwrap_or_else(|| get(el, "label"))));
                book.remember("EL", &get(el, "id"), &k, &get(el, "label"));
            }
        }
        for r in list(model, "rules") {
            let id = get(r, "id");
            let (name, text) = (get(r, "name"), get(r, "text"));
            let named = rule_name_key(&name, &text);
            // 예전 꼴 열쇠(rule:{이름}|{글})는 횟수·상태 값 목록을 뗀 꼴로 읽는다(지금 초안과 같은 방식)
            let stored = match ikey(r) {
                Some(k) if k.starts_with("rule:") => normalize_rule_key(&k),
                Some(k) => k,
                None => named.clone(),
            };
            book.remember("RL", &id, &stored, &name);
            // 출처 열쇠(종류·파일·메서드)로 저장한 규칙도 이름 열쇠로 한 번 더 기억한다(출처가 바뀌면 이름으로 찾는다. 이름 열쇠는 출처 열쇠를 다 찾은 뒤에만 쓴다)
            if named != stored {
                book.remember("RL", &id, &named, &name);
            }
            // 예약 작업 규칙: 내부 메모(`이름 · 파일:줄 · 일정`)로 '파일이름.이름' 열쇠와 '이름' 열쇠를 함께 기억한다(이름이 같은 작업을 가른다)
            if stored.starts_with("job:")
                && let Some((job_name, file)) = r.get("internal").and_then(|i| i.get("note")).and_then(Value::as_str).and_then(job_note_parts)
            {
                for k in [job_rule_key(&job_name, &file), format!("job:{job_name}")] {
                    if k != stored {
                        book.remember("RL", &id, &k, &name);
                    }
                }
            }
        }
        for e in list(model, "entities") {
            book.remember("ENT", &get(e, "id"), &format!("ent:{}", get(e, "table").to_ascii_lowercase()), &get(e, "name"));
        }
        for p in list(model, "processes") {
            for st in list(p, "steps") {
                let sid = get(st, "screen");
                let keys: Vec<String> = match screen_key.get(&sid) {
                    Some(ks) if !sid.is_empty() => ks.iter().map(|k| format!("step:{k}")).collect(),
                    _ => vec![format!("step:sys:{}", get(st, "text"))],
                };
                for key in &keys {
                    book.remember("PR", &get(st, "id"), key, &get(st, "text"));
                }
            }
        }
        for id in model.pointer("/internal/retiredIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if let Some((family, n)) = split_id(id) {
                let m = book.max_prev.entry(family).or_insert(0);
                *m = (*m).max(n);
            }
            book.retired_before.push(id.to_string());
        }
        // 앞서 빠진 항목의 (계열, 열쇠, 번호): 같은 열쇠가 돌아오면 옛 번호를 다시 준다(지금 원본의 같은 열쇠 항목 뒤에 붙는다). 계열은 번호에서 다시 읽는다
        for rk in model.pointer("/internal/retiredKeys").and_then(Value::as_array).into_iter().flatten() {
            let (key, id) = (get(rk, "key"), get(rk, "id"));
            let Some((family, n)) = split_id(&id).filter(|_| !key.is_empty()) else { continue };
            let m = book.max_prev.entry(family.clone()).or_insert(0);
            *m = (*m).max(n);
            let ids = book.prev.entry((family, key.clone())).or_default();
            if !ids.contains(&id) {
                ids.push(id.clone());
            }
            if !book.retired_keys_before.iter().any(|(k, i)| k == &key && i == &id) {
                book.retired_keys_before.push((key, id));
            }
        }
        book
    }

    fn remember(&mut self, kind: &str, id: &str, key: &str, label: &str) {
        let Some((family, n)) = split_id(id) else { return };
        let m = self.max_prev.entry(family.clone()).or_insert(0);
        *m = (*m).max(n);
        // 고정 번호(RQ-SY-01, RL-SY-01·02 등)는 이어받기 대상이 아니다
        if family.ends_with("-SY") && n <= 2 {
            return;
        }
        let ids = self.prev.entry((family, key.to_string())).or_default();
        if !ids.iter().any(|x| x == id) {
            ids.push(id.to_string());
        }
        self.prev_items.push((kind.to_string(), key.to_string(), id.to_string(), label.to_string()));
    }

    /// 열쇠의 번호. 기존 설계에 같은 열쇠가 있으면 그 번호(여럿이면 아직 주지 않은 것을 나온 차례로), 없으면 그 계열의 다음 번호
    fn assign(&mut self, family: &str, key: &str) -> String {
        match self.take(family, key) {
            Some(id) => id,
            None => self.fresh(family),
        }
    }

    /// 여러 항목의 번호를 한꺼번에 정한다: 먼저 모든 항목을 첫 열쇠(출처까지 담은 열쇠)로 찾고, 못 찾은 것만 둘째 열쇠(이름 열쇠·예전 꼴)로 찾는다.
    /// 하나씩 차례로 찾으면 앞 항목이 둘째 열쇠로 뒤 항목의 번호를 가져갈 수 있다. 둘째 열쇠가 비면 첫 열쇠만 본다
    fn assign_many(&mut self, family: &str, keys: &[(String, String)]) -> Vec<String> {
        let mut found: Vec<Option<String>> = keys.iter().map(|(first, _)| self.take(family, first)).collect();
        for (slot, (_, second)) in found.iter_mut().zip(keys) {
            if slot.is_none() && !second.is_empty() {
                *slot = self.take(family, second);
            }
        }
        found.into_iter().map(|slot| slot.unwrap_or_else(|| self.fresh(family))).collect()
    }

    /// 기존 설계에서 이 열쇠로 받은 번호 가운데 아직 주지 않은 첫 번호
    fn take(&mut self, family: &str, key: &str) -> Option<String> {
        let ids = self.prev.get(&(family.to_string(), key.to_string()))?;
        let id = ids.iter().find(|id| !self.used.contains(*id))?.clone();
        self.used.insert(id.clone());
        self.kept += 1;
        Some(id)
    }

    /// 첫 열쇠로 못 찾은 항목의 번호: 둘째 열쇠(예전 꼴)로 찾고, 없으면 그 계열의 다음 번호
    fn take_or_fresh(&mut self, family: &str, second: &str) -> String {
        if !second.is_empty()
            && let Some(id) = self.take(family, second)
        {
            return id;
        }
        self.fresh(family)
    }

    /// 먼저 찾아 두었다가 쓰지 않게 된 번호를 되돌린다(이번 초안에 넣지 못한 항목. 빠진 항목으로 남는다)
    fn release(&mut self, id: &str) {
        if self.used.remove(id) {
            self.kept = self.kept.saturating_sub(1);
        }
    }

    /// 그 계열에서 기존 설계가 쓴 적 없는 다음 번호
    fn fresh(&mut self, family: &str) -> String {
        let (start, step) = family_start_step(family);
        let max = self.max_prev.get(family).copied();
        let n = self.next.entry(family.to_string()).or_insert_with(|| max.map(|m| m - m % step + step).unwrap_or(start));
        loop {
            let id = format_id(family, *n);
            *n += step;
            if self.used.insert(id.clone()) {
                if self.has_prev {
                    self.added += 1;
                }
                return id;
            }
        }
    }

    /// 기존 설계에 있었는데 이번에 번호를 받지 못한 항목(빠진 항목). `(번호, 이름, 사람이 알아볼 항목인지)`.
    /// 기능·동작·시나리오·화면 항목·단계 번호도 돌려준다(다시 쓰지 않게 기록만 한다). 알릴 것은 요구사항·인터페이스·화면·동작 조건·엔티티
    fn retired(&self) -> Vec<(String, String, bool)> {
        let mut out: Vec<(String, String, bool)> = Vec::new();
        for (kind, _, id, label) in &self.prev_items {
            if !self.used.contains(id) && !out.iter().any(|(i, _, _)| i == id) {
                out.push((id.clone(), label.clone(), matches!(kind.as_str(), "IF" | "UI" | "RQ" | "RL" | "ENT")));
            }
        }
        out
    }

    /// 다음 초안이 되찾을 수 있게 남길 빠진 항목의 (열쇠, 번호): 앞서 빠졌고 이번에도 돌아오지 않은 것 + 이번에 빠진 것
    fn retired_keys(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (key, id) in self.retired_keys_before.iter().cloned().chain(self.prev_items.iter().map(|(_, k, id, _)| (k.clone(), id.clone()))) {
            if !self.used.contains(&id) && !out.iter().any(|(k, i)| k == &key && i == &id) {
                out.push((key, id));
            }
        }
        out
    }
}

/// 되풀이 횟수(`(같은 내용 n곳)`)와 상태 값 목록(`상태 값은 A, B 임`) — 규칙 열쇠에서 뺀다
static RE_RULE_TIMES: LazyLock<Regex> = LazyLock::new(|| re(r"\s*\(같은 내용 \d+곳\)"));
static RE_RULE_STATUS_VALUES: LazyLock<Regex> = LazyLock::new(|| re(r"상태 값은 .* 임$"));

/// 규칙 열쇠(`rule:{이름}|{글}`)에서 되풀이 횟수와 상태 값 목록을 뗀다. 같은 규칙이 한 곳 늘거나 상태 값이 하나 늘어도 같은 열쇠다
fn normalize_rule_key(key: &str) -> String {
    let k = RE_RULE_TIMES.replace_all(key, "");
    RE_RULE_STATUS_VALUES.replace_all(&k, "상태 값").trim().to_string()
}

/// 규칙의 이름 열쇠(이름 · 글, 횟수·상태 값 목록 뺌). 출처 열쇠로 못 찾을 때와 예전 원본을 이어받을 때 쓴다
fn rule_name_key(name: &str, text: &str) -> String {
    normalize_rule_key(&format!("rule:{name}|{text}"))
}

/// 규칙 후보의 출처 열쇠(종류 · 파일 · 메서드, 상태 값은 필드·열거형 이름). 내용(횟수·값 목록·기준값)이 바뀌어도 같다
fn rule_source_key(f: &CodeFinding) -> String {
    let subject = if f.kind == "상태 값" { f.text.split_once(':').map(|(s, _)| s.trim().to_ascii_lowercase()).unwrap_or_default() } else { String::new() };
    format!("rulesrc:{}|{}|{}|{subject}", f.kind, f.file, f.symbol)
}

/// 예약 작업 규칙의 열쇠(`job:{파일이름}.{이름}`). 분석의 운영 의존성 이름과 같은 꼴이라 이름이 같은 작업을 가른다
fn job_rule_key(name: &str, file: &str) -> String {
    match Path::new(file).file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) {
        Some(stem) => format!("job:{stem}.{name}"),
        None => format!("job:{name}"),
    }
}

/// 예약 작업 규칙의 내부 메모(`이름 · 파일:줄 · 일정`)에서 (이름, 파일)을 꺼낸다
fn job_note_parts(note: &str) -> Option<(String, String)> {
    let mut parts = note.splitn(3, " · ");
    let name = parts.next()?.trim();
    let loc = parts.next()?.trim();
    let file = loc.rsplit_once(':').map(|(f, _)| f).unwrap_or(loc);
    (!name.is_empty() && !file.is_empty()).then(|| (name.to_string(), file.to_string()))
}

// ---- API 접근 기준 ----------------------------------------------------------

/// Spring Security 경로 패턴(`/api/**`, `/orders/*`, `/login`)이 경로에 맞는지. 경로의 `{id}`·`:id` 는 한 칸 값으로 본다
fn ant_match(pattern: &str, path: &str) -> bool {
    fn seg_match(p: &str, s: &str) -> bool {
        if p == "*" || (p.starts_with('{') && p.ends_with('}')) {
            return true;
        }
        if !p.contains('*') && !p.contains('?') {
            return p.eq_ignore_ascii_case(s);
        }
        let rx = format!("^{}$", regex::escape(p).replace("\\*", ".*").replace("\\?", "."));
        Regex::new(&rx).map(|r| r.is_match(s)).unwrap_or(false)
    }
    fn go(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some(first) => !s.is_empty() && seg_match(first, s[0]) && go(&p[1..], &s[1..]),
        }
    }
    let pp: Vec<&str> = pattern.split('?').next().unwrap_or(pattern).split('/').filter(|x| !x.is_empty()).collect();
    let ss: Vec<&str> = path.split('?').next().unwrap_or(path).split('/').filter(|x| !x.is_empty()).collect();
    go(&pp, &ss)
}

/// 패턴이 얼마나 구체적인지(와일드카드가 아닌 글자 수). 앞 규칙에 가려진 뒤 규칙을 알아볼 때 쓴다
fn pattern_weight(pattern: &str) -> usize {
    pattern.split('/').filter(|s| !s.is_empty() && *s != "**" && *s != "*").map(|s| s.chars().filter(|c| *c != '*' && *c != '?').count() + 1).sum()
}

/// 규칙 `a` 가 `b` 보다 좁은지(경로가 더 구체적이거나, 경로가 같은 정도인데 HTTP 메서드까지 정함)
fn narrower_rule(a: &AccessRule, b: &AccessRule) -> bool {
    let (wa, wb) = (pattern_weight(&a.pattern), pattern_weight(&b.pattern));
    wa > wb || (wa == wb && !a.method.is_empty() && b.method.is_empty())
}

/// 이 요청에 규칙 `a` 를 `b` 보다 앞세우는지: 경로 규칙(나머지 요청 기본값보다) → 더 좁은 규칙 → 넓이가 같으면 더 엄한 접근
/// (거부 → 역할 필요 → 조건부 → 인증 필요 → 공개), 그다음 역할·파일·원천 표시·줄 차례. 보안 설정이 읽힌 차례와 관계없이 같은 규칙을 고른다
fn preferred_rule(a: &AccessRule, b: &AccessRule) -> bool {
    let rank = |r: &AccessRule| match r.access.as_str() {
        "공개" => 0,
        "인증 필요" => 1,
        "역할 필요" => 3,
        "거부" => 4,
        _ => 2,
    };
    match (a.any_request, b.any_request) {
        (false, true) => true,
        (true, false) => false,
        _ if narrower_rule(a, b) => true,
        _ if narrower_rule(b, a) => false,
        _ => rank(a).cmp(&rank(b)).then_with(|| (&b.roles, &b.file, b.origin, b.line, &b.pattern, &b.method).cmp(&(&a.roles, &a.file, a.origin, a.line, &a.pattern, &a.method))).is_gt(),
    }
}

/// 접근 기준 내부 메모의 표시: 보안 설정끼리 같은 요청에 처음 맞는 규칙의 접근이 어긋남(초안은 가려진 규칙과 따로 센다)
const ACCESS_CONFLICT: &str = "보안 설정끼리 이 요청의 접근이 어긋남";

/// 접근 기준 근거에 적는 규칙 한 줄(`GET /api/notices/** 공개 (파일:줄)`). 원천 표시가 있으면 몇 번째 분석 대상인지 덧붙인다
fn access_rule_at(r: &AccessRule) -> String {
    let method = if r.method.is_empty() { String::new() } else { format!("{} ", r.method) };
    let source = if r.origin > 0 { format!(", {}번째 분석 대상", r.origin) } else { String::new() };
    let at = if r.file.is_empty() { String::new() } else { format!(" ({}:{}{source})", r.file, r.line) };
    format!("{method}{} {}{at}", r.pattern, r.access)
}

/// 한 API 의 접근 기준
#[derive(Debug, Clone, PartialEq)]
enum ApiAccess {
    Public,
    Auth,
    Role(Vec<String>),
    Deny,
    Conditional,
    /// 보안 설정에서 맞는 규칙을 찾지 못함(인증 필요로 두고 확인 질문을 남긴다)
    Unknown,
}

fn is_login_like(path: &str) -> bool {
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    matches!(last.as_str(), "login" | "signin" | "register" | "signup" | "join" | "logout" | "token" | "refresh")
}

/// 인증을 시작하는 경로인지(로그인·가입·토큰 발급처럼 인증 전에 닿아야 해서 다른 보안 설정의 나머지 요청 기본값이 맡을 리 없는 경로).
/// 로그인 꼴 낱말로 끝나도 경로 변수 칸(`{id}`·`:id`·`<id>`)이 있으면 자원 하나에 딸린 업무 API(`/rooms/{id}/join`)라 아니다.
/// join·register·token·refresh 는 업무 동작(`/rooms/join`, `/products/register`, `/push/token`, `/cache/refresh`)에도 쓰므로
/// 앞 칸이 모두 api·버전이나 계정·인증 낱말일 때(`/api/members/join`, `/oauth/token`)만 인증 시작 경로로 본다
fn auth_entry_path(path: &str) -> bool {
    let segs: Vec<String> = path.split('/').filter(|s| !s.is_empty()).map(str::to_ascii_lowercase).collect();
    let Some((last, before)) = segs.split_last() else { return false };
    if !is_login_like(path) || segs.iter().any(|s| s.starts_with(['{', ':', '<'])) {
        return false;
    }
    let account_word = |s: &str| {
        matches!(s, "api" | "rest" | "auth" | "oauth" | "oauth2" | "sso" | "jwt" | "token" | "tokens" | "member" | "members" | "user" | "users" | "account" | "accounts" | "session" | "sessions")
            || (s.len() > 1 && s.starts_with('v') && s[1..].bytes().all(|b| b.is_ascii_digit()))
    };
    matches!(last.as_str(), "login" | "signin" | "signup" | "logout") || before.iter().all(|s| account_word(s))
}

/// 로그인 화면 주소 꼴인지(마지막 칸에 login·signin·logon 이 든다. 예: `/login`, `/member/loginForm`, `/auth/sign-in.do`)
fn login_page_path(path: &str) -> bool {
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_ascii_lowercase().replace(['-', '_'], "");
    ["login", "signin", "logon"].iter().any(|w| last.contains(w))
}

/// 예전에 저장한 분석의 접근 규칙(파일마다 경로 규칙 → 나머지 요청 `/**`(표시 없음) → 로그인 화면 차례)을 Spring 이 견주는 차례로 바로잡는다.
/// 파일마다 나머지 요청 표시가 없고, 메서드 없는 마지막 `/**` 뒤에 규칙이 없거나 로그인 화면 규칙 하나만 있을 때
/// 그 `/**` 를 나머지 요청 기본값으로 보고 로그인 화면 규칙을 그 파일의 맨 앞으로 옮긴다(formLogin().permitAll() 은 맨 앞에 더해진다).
/// 로그인 화면은 메서드·역할 없는 공개 규칙이고, 와일드카드 없는 로그인 주소다(loginPage 값). 직접 적은 `/**` 뒤의 죽은 공개 규칙
/// (`/public/**`, `/health`)과 가를 수 없는 꼴은 옮기지 않는다(앞 규칙에 가려진 규칙으로 남아 공개로 열리지 않는다)
fn legacy_access_order(rules: &[AccessRule]) -> Vec<AccessRule> {
    let mut configs: Vec<(&str, usize)> = Vec::new();
    for r in rules {
        if !configs.contains(&(r.file.as_str(), r.origin)) {
            configs.push((r.file.as_str(), r.origin));
        }
    }
    let mut out = Vec::with_capacity(rules.len());
    for (file, origin) in configs {
        let mut group: Vec<AccessRule> = rules.iter().filter(|r| r.file == file && r.origin == origin).cloned().collect();
        let login_page = |r: &AccessRule| r.method.is_empty() && r.access == "공개" && r.roles.is_empty() && !r.pattern.contains('*') && login_page_path(&r.pattern);
        if !group.iter().any(|r| r.any_request)
            && let Some(i) = group.iter().rposition(|r| r.pattern == "/**" && r.method.is_empty())
            && group.len() - i <= 2
            && group[i + 1..].iter().all(login_page)
        {
            group[i].any_request = true;
            let login: Vec<AccessRule> = group.drain(i + 1..).collect();
            group.splice(0..0, login);
        }
        out.extend(group);
    }
    out
}

/// 초안에 쓸 접근 규칙. 예전에 저장한 분석(차례 표시 없음)이면 Spring 이 견주는 차례로 바로잡은 사본을 쓴다
fn access_rules_in_match_order(as_is: &AsIsReport) -> std::borrow::Cow<'_, [AccessRule]> {
    if as_is.access_rules_ordered { std::borrow::Cow::Borrowed(&as_is.access_rules) } else { std::borrow::Cow::Owned(legacy_access_order(&as_is.access_rules)) }
}

/// 분석한 보안 설정(경로별 접근 규칙)과 로그인·가입 같은 경로로만 공개 여부를 정한다. 모르면 인증 필요(`Unknown`).
/// 보안 설정 파일 하나 안에서는 Spring Security 처럼 선언 차례대로 처음 맞는 규칙을 쓴다(가장 구체적인 규칙이 아니다). anyRequest() 는 맞는 경로 규칙이 없을 때의 기본값이다.
/// 설정 파일이 여럿이면(설정 묶음끼리는 선언 차례가 없다) 파일마다 고른 규칙 가운데 경로 규칙을, 그 가운데 더 좁은 규칙을, 넓이가 같으면 더 엄한 규칙을 쓴다.
/// 병합에서 같은 상대 경로의 다른 원천 설정(원천 표시가 다름)은 다른 보안 설정으로 본다.
/// 세 번째 값: 확인이 필요한지. 처음 맞는 규칙 뒤에 더 좁은데 접근이 다른 규칙이 있거나(기존 설정에서 가려져 닿지 않음),
/// 보안 설정끼리 이 요청에 처음 맞는 규칙의 접근이 어긋날 때다(어느 설정이 이 요청을 맡는지 모른다). 그때는 공개로 두지 않는다.
/// 공개 경로 규칙을 고르면 다른 설정의 비공개 나머지 요청 기본값(anyRequest)과도 어긋난 것으로 본다(인증 시작 경로만 뺀다).
/// 고르지 않은 파일의 가려진 규칙·어긋난 규칙도 보므로 파일·원천 차례와 관계없이 같은 결과다
fn decide_access(rules: &[AccessRule], method: &str, path: &str) -> (ApiAccess, String, bool) {
    decide_access_with_contract(rules, method, path, None)
}

fn decide_access_with_contract(rules: &[AccessRule], method: &str, path: &str, contract: Option<&OpenApiContract>) -> (ApiAccess, String, bool) {
    let fits = |r: &AccessRule| (r.method.is_empty() || r.method.eq_ignore_ascii_case(method)) && ant_match(&r.pattern, path);
    let differs = |a: &AccessRule, b: &AccessRule| a.access != b.access || a.roles != b.roles;
    let mut configs: Vec<(&str, usize)> = Vec::new();
    for r in rules {
        if !configs.contains(&(r.file.as_str(), r.origin)) {
            configs.push((r.file.as_str(), r.origin));
        }
    }
    // 보안 설정마다 (처음 맞는 규칙, 그 뒤에 가려진 더 좁은 규칙)
    let mut picks: Vec<(&AccessRule, Option<&AccessRule>)> = Vec::new();
    // 이 요청을 맡을 수 있는 규칙: 보안 설정마다 처음 맞는 규칙과, 같은 설정에서 경로·메서드까지 같은데 접근이 다른 뒤 규칙
    // (원천 표시가 없던 예전 병합은 같은 상대 경로의 두 원천 설정이 한 파일처럼 이어져 있다)
    let mut cands: Vec<&AccessRule> = Vec::new();
    for (file, origin) in configs {
        let in_config = |r: &AccessRule| r.file == file && r.origin == origin;
        let matched: Vec<&AccessRule> = rules.iter().filter(|r| in_config(r) && !r.any_request && fits(r)).collect();
        let pool = if matched.is_empty() { rules.iter().filter(|r| in_config(r) && r.any_request && fits(r)).collect() } else { matched };
        let Some(&first) = pool.first() else { continue };
        let hidden = pool.iter().skip(1).copied().find(|s| differs(s, first) && narrower_rule(s, first));
        picks.push((first, hidden));
        cands.push(first);
        cands.extend(pool.iter().skip(1).copied().filter(|s| differs(s, first) && s.pattern == first.pattern && s.method == first.method));
    }
    if let Some(r) = cands.iter().copied().reduce(|b, c| if preferred_rule(c, b) { c } else { b }) {
        let access = match r.access.as_str() {
            "공개" => ApiAccess::Public,
            "인증 필요" => ApiAccess::Auth,
            "역할 필요" => ApiAccess::Role(r.roles.clone()),
            "거부" => ApiAccess::Deny,
            _ => ApiAccess::Conditional,
        };
        // 어긋난 규칙: 같은 층(경로 규칙끼리, 나머지 요청 기본값끼리)에서 접근이나 역할이 다른 후보. 고른 규칙이 공개 경로 규칙이면
        // 다른 설정이 이 요청에 처음 맞는 비공개 나머지 요청 기본값과도 견준다(그 설정이 이 요청을 맡으면 공개가 아니다).
        // 인증 시작 경로(로그인·가입·토큰 발급)는 다른 설정의 기본값이 맡을 리 없으므로 견주지 않는다. 로그인 꼴 낱말로 끝나는 업무 API 는 견준다
        let same_layer = cands.iter().copied().filter(|c| c.any_request == r.any_request && differs(c, r)).reduce(|b, c| if preferred_rule(c, b) { c } else { b });
        let open_path = r.access == "공개" && !r.any_request && !auth_entry_path(path);
        let other = same_layer.or_else(|| if open_path { cands.iter().copied().filter(|c| c.any_request && differs(c, r)).reduce(|b, c| if preferred_rule(c, b) { c } else { b }) } else { None });
        // 가려진 규칙: 고른 규칙의 설정 것, 없으면 다른 보안 설정 것(그 설정이 이 요청을 맡으면 먼저 맞는 규칙이 쓰인다)
        let shadow = picks.iter().find(|(first, _)| std::ptr::eq(*first, r)).and_then(|&(first, h)| h.map(|s| (first, s))).or_else(|| {
            picks.iter().filter_map(|&(first, h)| h.map(|s| (first, s))).min_by(|a, b| (&a.1.file, a.1.origin, a.1.line, &a.1.pattern).cmp(&(&b.1.file, b.1.origin, b.1.line, &b.1.pattern)))
        });
        if other.is_none() && shadow.is_none() {
            if let Some(public) = contract.and_then(|c| c.public)
                && public != (access == ApiAccess::Public)
            {
                let restricted = if public { access } else { ApiAccess::Auth };
                return (restricted, format!("접근 기준 확인 필요: 기존 보안 설정 {}과 OpenAPI 보안 선언이 다름", access_rule_at(r)), true);
            }
            return (access, format!("접근 기준: 기존 보안 설정 {}", access_rule_at(r)), false);
        }
        let public = access == ApiAccess::Public;
        let access = if public { ApiAccess::Conditional } else { access };
        let mut why: Vec<String> = Vec::new();
        if let Some(o) = other {
            let fallback = if o.any_request && !r.any_request { "나머지 요청 기본값 " } else { "" };
            why.push(format!("{ACCESS_CONFLICT}. 기존 보안 설정 {}을 기준으로 두되, 다른 보안 설정은 {fallback}{}을 씀", access_rule_at(r), access_rule_at(o)));
        }
        if let Some((first, s)) = shadow {
            let lead = if std::ptr::eq(first, r) {
                format!("기존 보안 설정은 먼저 맞는 규칙 {}을 쓰고", access_rule_at(r))
            } else {
                format!("기존 보안 설정 {}을 기준으로 두되, 다른 보안 설정은 먼저 맞는 규칙 {}을 쓰고", access_rule_at(r), access_rule_at(first))
            };
            why.push(format!("{lead}, 뒤의 더 좁은 규칙 {}은 가려져 쓰이지 않음", access_rule_at(s)));
        }
        let tail = match (public, other.is_some()) {
            (false, _) => "",
            (true, true) => ". 어느 보안 설정이 이 요청을 맡는지 몰라 공개로 두지 않음",
            (true, false) => ". 가려진 규칙과 어긋나 공개로 두지 않음",
        };
        return (access, format!("접근 기준 확인 필요: {}{tail}", why.join(". ")), true);
    }
    if let Some(contract) = contract
        && let Some(public) = contract.public
    {
        let access = if public { ApiAccess::Public } else if contract.roles.is_empty() { ApiAccess::Auth } else { ApiAccess::Role(contract.roles.clone()) };
        return (access, "접근 기준: OpenAPI 보안 선언".into(), false);
    }
    if is_login_like(path) || (rules.is_empty() && method.eq_ignore_ascii_case("POST") && path.trim_end_matches('/') == "/api/users") {
        return (ApiAccess::Public, "접근 기준: 로그인·가입 경로라 공개로 둠".into(), false);
    }
    let why = if rules.is_empty() { "기존 코드에서 경로별 접근 규칙을 찾지 못함" } else { "기존 보안 설정에 이 경로에 맞는 규칙이 없음" };
    (ApiAccess::Unknown, format!("접근 기준 확인 필요: {why}. 인증 필요로 둠"), false)
}

/// 동작의 접근 문구. 앞 규칙에 가려진 규칙이 있으면(확인 필요) 그 표시를 붙인다
fn access_label(access: &ApiAccess, actor: &str, hidden: bool) -> String {
    let check = if hidden { "(접근 기준 확인 필요)" } else { "" };
    match access {
        ApiAccess::Public => "누구나 호출 가능(공개 경로)".to_string(),
        ApiAccess::Auth => format!("인증된 {actor}{check}"),
        ApiAccess::Role(roles) if !roles.is_empty() => format!("{} 역할이 있는 {actor}{check}", roles.join("·")),
        ApiAccess::Role(_) => format!("역할이 있는 {actor}{check}"),
        ApiAccess::Deny if hidden => "기존 시스템에서 막아 둔 경로(누구도 호출할 수 없음, 접근 기준 확인 필요)".to_string(),
        ApiAccess::Deny => "기존 시스템에서 막아 둔 경로(누구도 호출할 수 없음)".to_string(),
        ApiAccess::Conditional => format!("조건을 만족한 {actor}(기존 접근 조건 확인 필요)"),
        ApiAccess::Unknown => format!("인증된 {actor}(접근 기준 확인 필요)"),
    }
}

// ---- 요구사항과 기존 API 잇기 --------------------------------------------------

/// 요구사항 글이 가리키는 동작 종류
fn req_actions(text: &str) -> BTreeSet<&'static str> {
    let t = text.to_lowercase();
    let has = |w: &str| t.contains(w);
    let mut out = BTreeSet::new();
    if has("목록") || has("리스트") {
        out.insert("list");
    }
    if has("상세") {
        out.insert("detail");
    }
    // '목록'·'상세'를 말하지 않은 조회는 둘 다로 본다
    if (has("조회") || has("보기") || has("본다") || has("열람") || has("확인할") || has("확인한다") || has("볼 수")) && !has("목록") && !has("상세") {
        out.insert("list");
        out.insert("detail");
    }
    if has("검색") {
        out.insert("search");
        out.insert("list");
    }
    if has("등록") || has("작성") || has("생성") || has("추가") || has("신청") || has("만든다") || has("만들") || has("올린다") {
        out.insert("create");
    }
    if has("수정") || has("편집") || has("갱신") || has("고친다") || has("고칠") {
        out.insert("update");
    }
    if has("변경") || has("바꾼다") || has("바꿀") {
        out.insert("update");
        if has("상태") {
            out.insert("status");
        }
    }
    if has("삭제") || has("제거") || has("지운다") || has("지울") {
        out.insert("delete");
    }
    for (w, a) in [("취소", "cancel"), ("승인", "approve"), ("반려", "reject"), ("확정", "confirm"), ("가입", "register"), ("내보내", "export"), ("다운로드", "export"), ("내려받", "export"), ("업로드", "upload"), ("즐겨찾기", "favorite"), ("좋아요", "favorite"), ("팔로우", "follow"), ("로그아웃", "logout")] {
        if has(w) {
            out.insert(a);
        }
    }
    if has("로그인") && !has("로그아웃") && !["로그인한", "로그인 한", "로그인된", "로그인 된", "로그인 후", "로그인 상태", "로그인하지"].iter().any(|q| has(q)) {
        out.insert("login");
    }
    let words: Vec<&str> = t.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    for (w, a) in [("list", "list"), ("view", "detail"), ("create", "create"), ("add", "create"), ("update", "update"), ("edit", "update"), ("delete", "delete"), ("remove", "delete"), ("cancel", "cancel"), ("approve", "approve"), ("login", "login"), ("search", "search"), ("export", "export"), ("upload", "upload")] {
        if words.contains(&w) {
            out.insert(a);
        }
    }
    out
}

/// 기존 API 의 동작 종류(경로 꼬리·처리 메서드 이름·HTTP 메서드)
fn endpoint_action(method: &str, path: &str, handler: &str) -> &'static str {
    let segs: Vec<String> = path.split('/').filter(|s| !s.is_empty() && !s.starts_with('{') && !s.starts_with(':')).map(|s| s.to_ascii_lowercase()).collect();
    let ends_with_param = path.trim_end_matches('/').rsplit('/').next().is_some_and(|s| s.starts_with('{') || s.starts_with(':'));
    let m = method.to_ascii_uppercase();
    let tail = segs.last().map(String::as_str).unwrap_or("");
    let hw = camel_words(handler);
    let h = |w: &str| hw.iter().any(|x| x == w);
    match tail {
        "cancel" => return "cancel",
        "approve" => return "approve",
        "reject" => return "reject",
        "confirm" => return "confirm",
        "login" | "signin" => return "login",
        "logout" | "signout" => return "logout",
        "register" | "signup" | "join" => return "register",
        "export" | "download" => return "export",
        "upload" | "import" => return "upload",
        "search" => return "search",
        "favorite" => return "favorite",
        "follow" => return "follow",
        "status" if m != "GET" => return "status",
        _ => {}
    }
    if h("cancel") {
        return "cancel";
    }
    if h("approve") {
        return "approve";
    }
    if h("reject") {
        return "reject";
    }
    if h("status") && m != "GET" {
        return "status";
    }
    match (m.as_str(), ends_with_param) {
        ("GET", true) => "detail",
        ("GET", false) => "list",
        ("POST", _) => "create",
        ("PUT" | "PATCH", _) => "update",
        ("DELETE", _) => "delete",
        _ => "list",
    }
}

/// 기존 API 하나를 요구사항 글과 견주는 데 쓰는 낱말(도메인 이름표, 중첩 자원 이름표, 영문 낱말)
struct EpWords {
    domain_kr: String,
    domain_en: String,
    nested_kr: String,
    nested_en: String,
    action: &'static str,
    admin: bool,
}

fn endpoint_words(ep: &DiscoveredEndpoint) -> EpWords {
    let domain = business_domain_of(&ep.path);
    let segs: Vec<String> = ep.path.split('/').filter(|s| !s.is_empty() && !s.starts_with('{') && !s.starts_with(':')).map(|s| s.to_ascii_lowercase()).filter(|s| !matches!(s.as_str(), "api" | "v1" | "v2" | "v3" | "admin" | "internal")).collect();
    let action = endpoint_action(&ep.method, &ep.path, &ep.handler);
    let nested = segs.iter().skip_while(|s| domain_stem(s) != domain_stem(&domain)).nth(1).cloned().filter(|t| !matches!(t.as_str(), "status" | "cancel" | "approve" | "reject" | "confirm" | "search" | "export" | "download" | "upload" | "import" | "favorite" | "follow")).unwrap_or_default();
    EpWords {
        domain_kr: kr_label(&domain).unwrap_or_default(),
        domain_en: domain_stem(&domain),
        nested_kr: if nested.is_empty() { String::new() } else { kr_label(&nested).unwrap_or_default() },
        nested_en: domain_stem(&nested),
        action,
        admin: infer_app_group(&ep.path) == "admin",
    }
}

/// 요구사항 하나와 기존 API 하나가 맞는 정도. 도메인이 맞지 않으면 0
fn link_score(req_text: &str, actor: &str, w: &EpWords) -> i32 {
    let t = req_text.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_ascii_alphanumeric()).filter(|x| x.len() >= 3).collect();
    let en_hit = |stem: &str| !stem.is_empty() && stem.len() >= 3 && words.iter().any(|x| domain_stem(x) == stem);
    let kr_hit = |label: &str| !label.is_empty() && label.split(['·', ' ']).filter(|p| p.chars().count() >= 2).any(|p| req_text.contains(p));
    if !(kr_hit(&w.domain_kr) || en_hit(&w.domain_en)) {
        return 0;
    }
    let mut score = 3;
    if !w.nested_en.is_empty() {
        score += if kr_hit(&w.nested_kr) || en_hit(&w.nested_en) { 2 } else { -1 };
    }
    let acts = req_actions(req_text);
    if acts.contains(w.action) {
        score += 2;
    } else if !acts.is_empty() {
        score -= 1;
    }
    // 관리자 경로는 관리자 요구사항일 때 더 맞고, 일반 사용자 요구사항에는 덜 맞는다
    // (관리자가 일반 경로의 기능을 쓰는 요구사항도 있어 그 반대는 깎지 않는다)
    let req_admin = actor == "관리자" || req_text.contains("관리자");
    if w.admin {
        score += if req_admin { 1 } else { -1 };
    }
    score
}

/// 요구사항마다 이을 기존 API(번호)를 고른다. 도메인과 동작이 모두 맞고(5점 이상) 가장 맞는 API 가 하나일 때 잇는다.
/// 같은 점수가 둘이면 둘 다 잇고 '연결 확인 필요'를 남긴다. 그보다 애매하면 잇지 않는다
fn link_requirements(reqs: &[ExtractedReq], endpoints: &[DiscoveredEndpoint]) -> Vec<(Vec<usize>, bool)> {
    let words: Vec<EpWords> = endpoints.iter().map(endpoint_words).collect();
    reqs.iter()
        .map(|r| {
            let scored: Vec<(usize, i32)> = words.iter().enumerate().map(|(i, w)| (i, if is_utility_endpoint(&endpoints[i].path) { 0 } else { link_score(&r.text, &r.actor, w) })).collect();
            let best = scored.iter().map(|(_, s)| *s).max().unwrap_or(0);
            if best < 5 {
                return (Vec::new(), false);
            }
            let top: Vec<usize> = scored.iter().filter(|(_, s)| *s == best).map(|(i, _)| *i).collect();
            match top.len() {
                1 => (top, false),
                2 => (top, true),
                _ => (Vec::new(), false),
            }
        })
        .collect()
}

struct BuiltItem {
    /// 번호를 이어받는 열쇠(`ep:GET /api/orders/{param}` 또는 `doc:<요구사항 글>`)
    key: String,
    /// 이 기능이 함께 잇는 다른 요구사항 번호(자료의 요구사항 여럿이 같은 API 에 이어질 때)
    extra_rqs: Vec<String>,
    /// 동작의 접근 문구(`access`)와 접근 기준의 근거(내부 메모)
    access: String,
    access_note: String,
    /// 접근 기준을 몰라 인증 필요로 둔 API(확인 질문 대상)
    auth_unknown: bool,
    /// 기존 보안 설정에서 앞 규칙에 가려진 더 좁은 규칙이 있거나, 보안 설정끼리 접근이 어긋나는 API(공개로 두지 않고 확인 질문에 넣는다)
    auth_hidden: bool,
    /// 요구사항 잇기에 대한 내부 메모(`연결 확인 필요` 등)
    link_note: String,
    /// 경로 값의 타입(코드 선언에서 읽음)
    param_types: BTreeMap<String, String>,
    contract: Option<OpenApiContract>,
    rq_id: String,
    fn_id: String,
    if_id: String,
    act_id: String,
    ts_id: String,
    clean_text: String,
    short_name: String,
    actor: String,
    method: String,
    path: String,
    /// 기존 코드 위치(내부 메모에만 쓴다)
    source_file: String,
    source_line: usize,
    handler: String,
    /// 화면을 정할 때 쓰는 업무 도메인(관리자 경로는 그 다음 낱말)
    domain: String,
    domain_label: String,
    /// 도메인 이름표를 사전에서 찾았는지(못 찾으면 '이름 확인 필요')
    label_known: bool,
    service_id: String,
    has_endpoint: bool,
    ends_with_param: bool,
    is_admin: bool,
    is_write: bool,
    is_public: bool,
    is_utility: bool,
}

impl BuiltItem {
    /// 접근 기준 확인의 까닭: (앞 규칙에 가려진 규칙이 있음, 보안 설정끼리 접근이 어긋남). 둘 다일 수 있다
    fn access_check_kinds(&self) -> (bool, bool) {
        let conflict = self.auth_hidden && self.access_note.contains(ACCESS_CONFLICT);
        (self.auth_hidden && (!conflict || self.access_note.contains("가려져")), conflict)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ScreenKind {
    List,
    Detail,
    Create,
    Dashboard,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ItemKind {
    ReadList,
    ReadOne,
    Create,
    Act,
}

fn item_kind(it: &BuiltItem) -> ItemKind {
    let has_param = it.path.contains('{') || it.path.contains(':');
    match it.method.as_str() {
        // 한 건 조회와, 한 건 아래의 목록(/articles/{slug}/comments)은 상세 화면에 둔다
        "GET" if it.ends_with_param || has_param => ItemKind::ReadOne,
        "GET" => ItemKind::ReadList,
        "POST" if !it.ends_with_param && !it.path.contains('{') && !it.path.contains(':') => ItemKind::Create,
        _ => ItemKind::Act,
    }
}

fn kind_score(item: ItemKind, screen: ScreenKind) -> i32 {
    use ItemKind as I;
    use ScreenKind as S;
    match (item, screen) {
        (I::ReadList, S::List | S::Dashboard) | (I::ReadOne, S::Detail) | (I::Create, S::Create) | (I::Act, S::Detail) => 3,
        (_, S::Other) | (I::Create, S::List) => 2,
        (I::ReadOne, S::List | S::Dashboard) | (I::Create, S::Detail) | (I::Act, S::List | S::Create) | (I::ReadList, S::Create) => 1,
        _ => 0,
    }
}

fn screen_kind_of(route: &str, name: &str) -> ScreenKind {
    let words: Vec<String> = [route, name].iter().flat_map(|r| camel_to_snake(r).split(['/', '_', '-', '.', ' ']).map(|w| w.to_ascii_lowercase()).collect::<Vec<_>>()).collect();
    let has = |ws: &[&str]| words.iter().any(|w| ws.contains(&w.as_str()));
    if route.contains('{') || route.contains(':') || has(&["detail", "details", "view", "show", "edit", "modify", "update", "info"]) {
        ScreenKind::Detail
    } else if has(&["new", "create", "add", "register", "regist", "write", "form"]) {
        ScreenKind::Create
    } else if has(&["dashboard", "summary", "overview", "stat", "stats", "status", "monitor"]) {
        ScreenKind::Dashboard
    } else if has(&["list", "lists", "index", "search", "manage", "management"]) {
        ScreenKind::List
    } else {
        // `/orders` 처럼 복수 명사 하나로 끝나는 경로는 목록 화면으로 본다
        let last = route.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        if last.len() > 3 && last.ends_with('s') && !last.ends_with("ss") { ScreenKind::List } else { ScreenKind::Other }
    }
}

fn kind_title(kind: ScreenKind) -> &'static str {
    match kind {
        ScreenKind::List => "목록",
        ScreenKind::Detail => "상세",
        ScreenKind::Create => "등록",
        ScreenKind::Dashboard => "현황",
        ScreenKind::Other => "화면",
    }
}

fn kind_desc(kind: ScreenKind) -> &'static str {
    match kind {
        ScreenKind::List => "목록을 조회하고 다음 작업 화면으로 이동함",
        ScreenKind::Detail => "선택한 항목의 상세 내용을 확인하고 처리함",
        ScreenKind::Create => "새 항목을 입력하고 등록함",
        ScreenKind::Dashboard => "현황을 한눈에 확인하고 필요한 처리로 이동함",
        ScreenKind::Other => "업무를 조회하고 처리함",
    }
}

fn has_hangul(text: &str) -> bool {
    text.chars().any(|ch| ('가'..='힣').contains(&ch))
}

/// 경로에서 업무 도메인을 고른다(관리자 경로 `/api/admin/users` 는 `users`)
fn business_domain_of(path: &str) -> String {
    let key = domain_key_of_path(path);
    if key != "admin" {
        return key;
    }
    let segs: Vec<String> = path.split('/').filter(|s| !s.is_empty() && !s.starts_with(':') && !s.starts_with('{')).map(|s| s.to_ascii_lowercase()).collect();
    segs.iter().skip_while(|s| *s != "admin").nth(1).cloned().unwrap_or(key)
}

struct ScreenPlan {
    id: String,
    file: String,
    app: String,
    title: String,
    desc: String,
    /// 대응하는 AS-IS 화면 파일(내부 메모에만 쓴다)
    as_is_source: String,
    note: String,
    domain_label: String,
    items: Vec<usize>, // indices into BuiltItem
    /// 화면 항목 번호(`items` 와 같은 차례). 다시 만들어도 같은 기능의 항목은 같은 번호
    element_ids: Vec<String>,
    /// 번호를 이어받는 열쇠(`asis:<원본 화면>` 또는 `ui:<앱>:<제목>`). 원본(internal.key)에 이 꼴로 남긴다
    key: String,
    /// 화면을 가르는 열쇠(`asis:<원본 화면>#<경로>`). 한 파일에 화면이 여럿이어도 화면마다 다르다. 경로를 모르면 빈 값
    route_key: String,
    /// 화면에 들어올 때 부르는 항목(없으면 진입 동작 없음)
    on_load: Option<usize>,
}

/// 기존 화면의 (원본에 남기는 파일 열쇠 `asis:<원본 화면>`, 화면을 가르는 열쇠 `asis:<원본 화면>#<경로>`). 경로를 모르면 둘째는 빈 값
fn screen_source_keys(file: &str, route: &str) -> (String, String) {
    let file_key = format!("asis:{file}");
    match route.trim() {
        "" => (file_key, String::new()),
        r => (file_key.clone(), format!("{file_key}#{r}")),
    }
}

/// 초안 화면의 내부 메모(`AS-IS 원본 화면: <파일> (경로 추정 <경로>)…`)에서 경로를 꺼낸다. 원본 열쇠는 파일 열쇠라, 화면을 가르는 열쇠는 이 경로로 만든다
fn note_route(note: &str) -> Option<String> {
    let rest = note.split_once("(경로 추정 ")?.1;
    let route = rest.find(") · ").map(|i| &rest[..i]).or_else(|| rest.strip_suffix(')'))?.trim();
    (!route.is_empty()).then(|| route.to_string())
}

/// 분석한 화면마다 초안 화면을 하나씩 만든다. 기능(API)을 잇지 못한 화면은 보류(`planned`)와 확인 질문으로 남기고,
/// 화면이 없는 기능은 (앱, 도메인)마다 새 화면에 모은다
fn plan_screens(project: &str, as_is: &AsIsReport, items: &[BuiltItem], book: &mut IdBook) -> (Vec<ScreenPlan>, Vec<Value>) {
    struct Slot {
        app: String,
        title: String,
        desc: String,
        as_is_source: String,
        /// 기존 화면의 경로(번호 열쇠에 쓴다). 기존 화면이 아니면 빈 값
        route: String,
        note: String,
        domain: String,
        domain_label: String,
        kind: ScreenKind,
        items: Vec<usize>,
    }
    let item_domain = |word: &str| -> Option<String> {
        let stem = domain_stem(word);
        items.iter().find(|it| !it.is_utility && domain_stem(&it.domain) == stem).map(|it| it.domain.clone())
    };
    let mut slots: Vec<Slot> = Vec::new();
    // 화면이 아주 많으면 앞의 60개만 하나씩 나누고, 나머지는 보류 묶음 하나로 알린다(말없이 버리지 않는다)
    const MAX_AS_IS_SCREENS: usize = 60;
    let mut leftover: Vec<(String, String)> = as_is.screens.iter().skip(MAX_AS_IS_SCREENS).map(|sc| (if sc.app_group == "admin" { "admin" } else { "web" }.to_string(), sc.file.clone())).collect();
    for sc in as_is.screens.iter().take(MAX_AS_IS_SCREENS) {
        let words = screen_words(&sc.route, &sc.name);
        let domain = words.iter().find_map(|w| item_domain(w)).or_else(|| words.first().cloned()).unwrap_or_else(|| "core".into());
        let kind = screen_kind_of(&sc.route, &sc.name);
        let label = domain_label_kr(&domain);
        let as_is_title = sanitize_public(&sc.title);
        let title = if has_hangul(&as_is_title) { trim_label(&as_is_title, 30) } else { format!("{label} {}", kind_title(kind)) };
        let app = if sc.app_group == "admin" { "admin" } else { "web" };
        let unsure = if !has_hangul(&as_is_title) && kr_label(&domain).is_none() { format!(" · 이름 확인 필요('{label}'는 기존 코드의 이름)") } else { String::new() };
        slots.push(Slot {
            app: app.into(),
            desc: format!("기존 시스템의 {title} 화면을 옮긴 화면으로 {}", kind_desc(kind)),
            title,
            as_is_source: sc.file.clone(),
            route: sc.route.clone(),
            note: format!("AS-IS 원본 화면: {} (경로 추정 {}){unsure}", sc.file, sc.route),
            domain,
            domain_label: label,
            kind,
            items: Vec::new(),
        });
    }

    // 1) 기능을 같은 도메인의 가장 맞는 화면에 둔다(관리자 기능은 관리자 화면에만)
    let mut assigned = vec![false; items.len()];
    for (i, it) in items.iter().enumerate() {
        if it.is_utility {
            continue;
        }
        let ik = item_kind(it);
        let mut best: Option<(usize, i32)> = None;
        for (si, sl) in slots.iter().enumerate() {
            let admin_slot = sl.app == "admin";
            if domain_stem(&sl.domain) != domain_stem(&it.domain) || (it.is_admin && !admin_slot) {
                continue;
            }
            let score = kind_score(ik, sl.kind) + if it.is_admin == admin_slot { 2 } else { 0 };
            if best.is_none_or(|(_, b)| score > b) {
                best = Some((si, score));
            }
        }
        // 관리자 기능인데 같은 도메인의 관리자 화면이 없으면, 기능을 잇지 못한 관리자 화면에 둔다
        if best.is_none() && it.is_admin {
            best = slots.iter().position(|s| s.app == "admin" && item_domain(&s.domain).is_none()).map(|si| (si, 0));
        }
        if let Some((si, _)) = best {
            slots[si].items.push(i);
            assigned[i] = true;
        }
    }
    // 2) 비어 있는 현황·목록 화면에는 같은 도메인의 목록 조회를 함께 보인다(관리자 주문 현황 등)
    for sl in slots.iter_mut().filter(|s| s.items.is_empty() && matches!(s.kind, ScreenKind::Dashboard | ScreenKind::List | ScreenKind::Other)) {
        if let Some(i) = items.iter().position(|it| !it.is_utility && domain_stem(&it.domain) == domain_stem(&sl.domain) && item_kind(it) == ItemKind::ReadList && (!it.is_admin || sl.app == "admin")) {
            sl.items.push(i);
        }
    }
    // 3) 화면이 없는 기능은 (앱, 도메인)마다 새 화면에 모은다. 기존 화면도 실제 API 도 없으면(문서만) 앱마다 하나
    let has_endpoints = items.iter().any(|it| it.has_endpoint);
    let mut groups: Vec<((String, String), Vec<usize>)> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if assigned[i] || it.is_utility {
            continue;
        }
        let app = if it.is_admin { "admin" } else { "web" }.to_string();
        let domain = if has_endpoints { it.domain.clone() } else { String::new() };
        match groups.iter_mut().find(|(k, _)| k.0 == app && k.1 == domain) {
            Some((_, v)) => v.push(i),
            None => groups.push(((app, domain), vec![i])),
        }
    }
    for ((app, domain), idxs) in groups {
        if domain.is_empty() {
            let (title, desc) = if app == "admin" {
                ("관리자 운영 화면".to_string(), "관리자가 운영 데이터·권한·정책을 점검하고 기존 운영 기능을 처리하는 관리 화면".to_string())
            } else {
                (format!("{project} 주요 업무 화면"), "핵심 요구사항을 점검하고 동작을 시연하는 초기 화면".to_string())
            };
            slots.push(Slot { app, title, desc, as_is_source: String::new(), route: String::new(), note: "기존 화면·API 없음: 요구사항 자료만으로 정한 화면".into(), domain: String::new(), domain_label: String::new(), kind: ScreenKind::Other, items: idxs });
            continue;
        }
        let label = domain_label_kr(&domain);
        let list_part: Vec<usize> = idxs.iter().copied().filter(|&i| matches!(item_kind(&items[i]), ItemKind::ReadList | ItemKind::Create)).collect();
        let detail_part: Vec<usize> = idxs.iter().copied().filter(|&i| matches!(item_kind(&items[i]), ItemKind::ReadOne | ItemKind::Act)).collect();
        let note = format!("기존 화면 파일 없음: API 묶음({domain})으로 정한 화면");
        let desc_tail = "실제 화면 구성은 확인 필요";
        let has_read = idxs.iter().any(|&i| items[i].method == "GET");
        let parts: Vec<(ScreenKind, Vec<usize>)> = if !has_read {
            // 조회 없이 처리만 있는 묶음(로그인 등)은 한 화면
            vec![(ScreenKind::Other, idxs.clone())]
        } else if !list_part.is_empty() && !detail_part.is_empty() {
            vec![(ScreenKind::List, list_part), (ScreenKind::Detail, detail_part)]
        } else if !list_part.is_empty() {
            vec![(ScreenKind::List, list_part)]
        } else {
            vec![(ScreenKind::Detail, detail_part)]
        };
        for (kind, part) in parts {
            let title = if kind == ScreenKind::Other && part.len() == 1 {
                items[part[0]].short_name.clone()
            } else if kind == ScreenKind::Other {
                format!("{label} 처리")
            } else {
                format!("{label} {}", kind_title(kind))
            };
            slots.push(Slot {
                app: app.clone(),
                title,
                desc: format!("기존 화면을 찾지 못해 {label} 기능을 모아 정한 화면으로 {}. {desc_tail}", kind_desc(kind)),
                as_is_source: String::new(),
                route: String::new(),
                note: note.clone(),
                domain: domain.clone(),
                domain_label: label.clone(),
                kind,
                items: part,
            });
        }
    }
    // 4) 점검용 기능(health 등)은 관리자 화면(없으면 첫 화면)에 둔다
    let utility: Vec<usize> = items.iter().enumerate().filter(|(_, it)| it.is_utility).map(|(i, _)| i).collect();
    if !utility.is_empty() {
        let target = slots.iter().position(|s| s.app == "admin" && !s.items.is_empty()).or_else(|| slots.iter().position(|s| !s.items.is_empty()));
        match target {
            Some(si) => slots[si].items.extend(utility),
            None => slots.push(Slot {
                app: "web".into(),
                title: "서비스 상태 점검".into(),
                desc: "서비스가 정상으로 응답하는지 확인하는 점검 화면".into(),
                as_is_source: String::new(),
                route: String::new(),
                note: "점검용 API 만 있어 정한 화면".into(),
                domain: String::new(),
                domain_label: "서비스 상태".into(),
                kind: ScreenKind::Other,
                items: utility,
            }),
        }
    }

    // 5) 번호를 매긴다. 기능이 없는 기존 화면은 보류(planned) + 확인 질문으로 남긴다
    let mut plans: Vec<ScreenPlan> = Vec::new();
    let mut planned: Vec<Value> = Vec::new();
    let mut seen_titles: BTreeMap<String, usize> = BTreeMap::new();
    // 앱마다 목록·현황 화면을 앞에 둔다(시연은 첫 화면에서 시작하고, 목록에서 상세로 들어간다)
    let rank = |k: ScreenKind| match k {
        ScreenKind::List | ScreenKind::Dashboard => 0,
        ScreenKind::Other => 1,
        ScreenKind::Create => 2,
        ScreenKind::Detail => 3,
    };
    let mut ordered: Vec<&Slot> = slots.iter().filter(|s| s.app != "admin").chain(slots.iter().filter(|s| s.app == "admin")).collect();
    ordered.sort_by_key(|s| (s.app == "admin", rank(s.kind)));
    // 번호 열쇠: 기존 화면은 화면을 가르는 열쇠 `asis:<원본 화면>#<경로>`(React Router 처럼 한 파일에 화면이 여럿이어도 화면마다 다르다)로
    // 먼저 모든 화면을 찾고, 못 찾은 것만 파일 열쇠 `asis:<원본 화면>`(원본에 남기는 꼴)으로 찾는다. 그 밖의 화면은 `ui:<앱>:<제목>`.
    // 하나씩 찾으면 한 파일에 화면이 하나 늘 때 뒤 화면들이 앞 화면의 번호를 가져가 번호가 밀린다
    let keyed: Vec<(String, String, String, String)> = ordered
        .iter()
        .map(|sl| {
            let n = seen_titles.entry(format!("{}:{}", sl.app, sl.title)).or_insert(0);
            *n += 1;
            let title = if *n > 1 { format!("{} {}", sl.title, n) } else { sl.title.clone() };
            let prefix = if sl.app == "admin" { "AD" } else { "AN" };
            let family = if sl.items.is_empty() { format!("UI-{prefix}#plan") } else { format!("UI-{prefix}") };
            let (key, route_key) = if sl.as_is_source.is_empty() { (format!("ui:{}:{}", sl.app, title), String::new()) } else { screen_source_keys(&sl.as_is_source, &sl.route) };
            (title, family, key, route_key)
        })
        .collect();
    let mut held: Vec<Option<String>> = keyed.iter().map(|(_, family, key, route_key)| book.take(family, if route_key.is_empty() { key } else { route_key })).collect();
    for (sl, ((title, family, key, route_key), held)) in ordered.into_iter().zip(keyed.into_iter().zip(held.iter_mut())) {
        // 화면을 가르는 열쇠로 못 찾았으면 파일 열쇠로 찾는다(파일 열쇠로 이미 찾았으면 다시 찾지 않는다)
        let second = if route_key.is_empty() { "" } else { key.as_str() };
        let prefix = if sl.app == "admin" { "AD" } else { "AN" };
        if sl.items.is_empty() {
            let no = planned.iter().filter(|p| p.get("app").and_then(Value::as_str) == Some(sl.app.as_str())).count();
            if no >= 40 {
                if let Some(id) = held.take() {
                    book.release(&id);
                }
                leftover.push((sl.app.clone(), sl.as_is_source.clone()));
                continue;
            }
            let id = match held.take() {
                Some(id) => id,
                None => book.take_or_fresh(&family, second),
            };
            planned.push(json!({
                "id": id,
                "app": sl.app,
                "title": title,
                "desc": format!("기존 시스템의 {title} 화면에 대응하는 기능을 분석에서 찾지 못해 보류로 둔 화면"),
                "status": "보류",
                "ask": format!("기존 {title} 화면이 어떤 기능을 쓰는지 확인 필요"),
                "internal": { "asIsSource": sl.as_is_source, "note": sl.note, "key": key }
            }));
            continue;
        }
        if plans.iter().filter(|p| p.app == sl.app).count() >= 89 {
            if let Some(id) = held.take() {
                book.release(&id);
            }
            leftover.push((sl.app.clone(), sl.as_is_source.clone()));
            continue;
        }
        let id = match held.take() {
            Some(id) => id,
            None => book.take_or_fresh(&family, second),
        };
        let no = split_id(&id).map(|(_, n)| n).unwrap_or(0);
        if no >= 900 {
            leftover.push((sl.app.clone(), sl.as_is_source.clone()));
            continue;
        }
        let mut list = sl.items.clone();
        let mut seen = BTreeSet::new();
        list.retain(|i| seen.insert(*i));
        let prefer = |k: ItemKind| list.iter().copied().find(|&i| item_kind(&items[i]) == k);
        let on_load = match sl.kind {
            ScreenKind::Detail => prefer(ItemKind::ReadOne).or_else(|| prefer(ItemKind::ReadList)),
            _ => prefer(ItemKind::ReadList).or_else(|| prefer(ItemKind::ReadOne)),
        };
        if let Some(first) = on_load {
            list.retain(|&i| i != first);
            list.insert(0, first);
        }
        let element_ids: Vec<String> = list.iter().map(|&i| book.assign(&id, &format!("el:{}", items[i].key))).collect();
        plans.push(ScreenPlan {
            file: format!("screens/{}-{no:03}.html", prefix.to_ascii_lowercase()),
            id,
            app: sl.app.clone(),
            title,
            desc: sanitize_public(&sl.desc),
            as_is_source: sl.as_is_source.clone(),
            note: sl.note.clone(),
            domain_label: sl.domain_label.clone(),
            items: list,
            element_ids,
            key,
            route_key,
            on_load,
        });
    }
    for app in ["web", "admin"] {
        let files: Vec<&str> = leftover.iter().filter(|(a, _)| a == app).map(|(_, f)| f.as_str()).collect();
        if files.is_empty() {
            continue;
        }
        let prefix = if app == "admin" { "AD" } else { "AN" };
        let shown: Vec<&str> = files.iter().take(20).copied().collect();
        planned.push(json!({
            "id": book.assign(&format!("UI-{prefix}#plan"), &format!("plan:{app}:rest")),
            "app": app,
            "title": format!("나머지 기존 화면 {}개", files.len()),
            "desc": "분석한 기존 화면이 많아 하나씩 나누지 못한 화면 묶음으로, 화면 목록은 내부 메모에 있음",
            "status": "보류",
            "ask": "나머지 기존 화면을 다음 단계에서 화면별로 나눌지 확인 필요",
            "internal": { "note": format!("나누지 못한 기존 화면 파일: {}{}", shown.join(", "), if files.len() > shown.len() { format!(" 외 {}개", files.len() - shown.len()) } else { String::new() }), "key": format!("plan:{app}:rest") }
        }));
    }
    (plans, planned)
}

/// 동작 조건 계획(업무 규칙 후보마다 하나, 후보가 없으면 '업무 규칙 확인' 하나)
struct RulePlan {
    id: String,
    key: String,
    name: String,
    text: String,
    ask: String,
    note: String,
    items: Vec<usize>,
}

fn rule_domain(f: &CodeFinding, items: &[BuiltItem]) -> Option<String> {
    let words = screen_words(&f.file.replace('.', "/"), &f.symbol);
    words.iter().find_map(|w| {
        let stem = domain_stem(w);
        items.iter().find(|it| !it.is_utility && domain_stem(&it.domain) == stem).map(|it| it.domain.clone())
    })
}

fn plan_rules(as_is: &AsIsReport, items: &[BuiltItem], book: &mut IdBook) -> Vec<RulePlan> {
    let priority = |k: &str| match k {
        "물리 삭제" => 0,
        "상태 값" => 1,
        "금액·비율 분기" => 2,
        "규칙 주석" => 3,
        _ => 9,
    };
    let mut cands: Vec<&CodeFinding> = as_is.rule_candidates.iter().filter(|f| priority(&f.kind) < 9).collect();
    cands.sort_by(|a, b| priority(&a.kind).cmp(&priority(&b.kind)).then(b.count.cmp(&a.count)));
    let mut out: Vec<RulePlan> = Vec::new();
    for f in cands.into_iter().take(8) {
        let domain = rule_domain(f, items);
        let label = domain.as_deref().map(domain_label_kr).unwrap_or_else(|| "업무".into());
        let sym = f.symbol.to_ascii_lowercase();
        // 처리 메서드 이름이 같은 기능이 있으면 그 기능에만, 아니면 같은 도메인의 기능에 잇는다
        let by_handler: Vec<usize> = items.iter().enumerate().filter(|(_, it)| !sym.is_empty() && it.handler.eq_ignore_ascii_case(&sym)).map(|(i, _)| i).collect();
        let in_domain: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| domain.as_ref().is_some_and(|d| domain_stem(d) == domain_stem(&it.domain)) && !it.is_utility)
            .map(|(i, _)| i)
            .collect();
        let writes: Vec<usize> = in_domain.iter().copied().filter(|&i| items[i].is_write).collect();
        let linked = if !by_handler.is_empty() {
            by_handler
        } else if matches!(f.kind.as_str(), "상태 값" | "금액·비율 분기" | "규칙 주석") && !writes.is_empty() {
            writes
        } else {
            in_domain
        };
        let times = if f.count > 1 { format!("(같은 내용 {}곳)", f.count) } else { String::new() };
        let action = camel_words(&f.symbol).into_iter().find_map(|w| match w.as_str() {
            "cancel" => Some("취소"),
            "delete" | "remove" | "destroy" => Some("삭제"),
            "withdraw" | "leave" => Some("탈퇴"),
            _ => None,
        });
        let (name, text, ask) = match f.kind.as_str() {
            "물리 삭제" => (
                format!("{label} {} 시 데이터 처리 기준", action.unwrap_or("삭제")),
                format!("기존 시스템은 {label} {} 때 데이터를 실제로 지움(물리 삭제)", action.map(|a| format!("{a}할")).unwrap_or_else(|| "삭제할".into())),
                format!("{label} {} 시 기록을 지울지, 상태만 바꿔 남길지 확인 필요", action.unwrap_or("삭제")),
            ),
            "상태 값" => {
                let vals = f.text.split_once(':').map(|(_, v)| v.trim()).unwrap_or(&f.text);
                (format!("{label} 상태 값 기준"), format!("기존 시스템의 {label} 상태 값은 {vals} 임"), "상태 값과 바뀌는 순서를 그대로 유지할지 확인 필요".to_string())
            }
            "금액·비율 분기" => (format!("{label} 금액·비율 기준"), format!("기존 시스템은 금액·비율 기준값으로 처리를 나눔{times}"), "금액·비율 기준값을 그대로 쓸지 확인 필요".to_string()),
            _ => (format!("{label} 업무 규칙 확인"), format!("기존 시스템의 업무 규칙: {}{times}", one_line(&f.text, 90)), "이 규칙을 새 시스템에 그대로 옮길지 확인 필요".to_string()),
        };
        let note = format!("근거: {}:{} {}{}", f.file, f.line, one_line(&f.text, 120), if linked.is_empty() { " · 연결 기능 확인 필요" } else { "" });
        out.push(RulePlan { id: String::new(), key: rule_source_key(f), name: sanitize_public(&name), text: sanitize_public(&text), ask: sanitize_public(&ask), note, items: linked });
    }
    if out.is_empty() {
        out.push(RulePlan {
            id: String::new(),
            key: String::new(),
            name: "업무 규칙 확인".into(),
            text: "기존 코드에서 업무 규칙 후보(상태 값, 금액·비율 기준, 삭제 방식)를 찾지 못해 담당자 확인 뒤 정함".into(),
            ask: "업무 규칙 확인 필요: 상태 변화, 금액 한도, 삭제 방식의 기존 기준을 알려 주십시오".into(),
            note: "분석에서 규칙 후보 0건".into(),
            items: (0..items.len()).filter(|&i| !items[i].is_utility).collect(),
        });
    }
    // 접근 기준을 몰라 인증 필요로 둔 API, 기존 보안 설정에서 앞 규칙에 가려진 더 좁은 규칙이 있는 API,
    // 보안 설정끼리 접근이 어긋나는 API 가 있으면 확인을 묻는 동작 조건을 둔다
    let unknown: Vec<usize> = (0..items.len()).filter(|&i| items[i].auth_unknown && !items[i].is_utility).collect();
    let hidden: Vec<usize> = (0..items.len()).filter(|&i| items[i].access_check_kinds().0 && !items[i].is_utility).collect();
    let conflict: Vec<usize> = (0..items.len()).filter(|&i| items[i].access_check_kinds().1 && !items[i].is_utility).collect();
    if !unknown.is_empty() || !hidden.is_empty() || !conflict.is_empty() {
        let (mut text, mut ask, mut note) = (Vec::new(), Vec::new(), Vec::new());
        if !unknown.is_empty() {
            let n = unknown.len();
            text.push(format!("기존 시스템에서 접근 기준을 찾지 못한 API {n}건은 로그인한 사용자만 호출할 수 있게 둠"));
            ask.push("로그인 없이 부를 수 있게(공개) 둘 API 가 있는지 확인 필요".to_string());
            note.push(format!("보안 설정(경로별 접근 규칙)에서 맞는 규칙을 찾지 못한 API {n}건: {}", unknown.iter().take(12).map(|&i| format!("{} {}", items[i].method, items[i].path)).collect::<Vec<_>>().join(", ")));
        }
        if !hidden.is_empty() {
            let n = hidden.len();
            text.push(format!("기존 보안 설정에서 앞의 넓은 규칙에 가려져 쓰이지 않는 규칙이 있는 API {n}건은 먼저 맞는 규칙을 기준으로 두되 공개로는 두지 않음"));
            ask.push("가려진 규칙의 뜻대로 접근 기준을 바꿀지 확인 필요".to_string());
            note.push(format!("앞 규칙에 가려진 규칙이 있는 API {n}건: {}", hidden.iter().take(12).map(|&i| format!("{} {} ({})", items[i].method, items[i].path, items[i].access_note)).collect::<Vec<_>>().join(" · ")));
        }
        if !conflict.is_empty() {
            let n = conflict.len();
            text.push(format!("기존 보안 설정끼리 접근 기준이 어긋나는 API {n}건은 어느 설정을 따를지 정할 때까지 공개로는 두지 않음"));
            ask.push("어느 보안 설정의 접근 기준을 따를지 확인 필요".to_string());
            note.push(format!("보안 설정끼리 접근이 어긋나는 API {n}건: {}", conflict.iter().take(12).map(|&i| format!("{} {} ({})", items[i].method, items[i].path, items[i].access_note)).collect::<Vec<_>>().join(" · ")));
        }
        let mut all: Vec<usize> = unknown.iter().chain(hidden.iter()).chain(conflict.iter()).copied().collect();
        all.sort_unstable();
        all.dedup();
        out.push(RulePlan { id: String::new(), key: String::new(), name: "API 접근 기준 확인".into(), text: text.join(". "), ask: ask.join(". "), note: note.join(" · "), items: all });
    }
    // 번호: 규칙 후보는 출처 열쇠(종류·파일·메서드)로 먼저 모두 찾고, 못 찾은 것만 이름 열쇠(이름·글, 횟수·상태 값 목록 뺌)로 찾는다.
    // 열쇠에 횟수·값 목록을 넣지 않아 같은 규칙이 한 곳 늘거나 값이 하나 늘어도 번호가 그대로다
    let keys: Vec<(String, String)> = out
        .iter()
        .map(|r| {
            if r.name == "API 접근 기준 확인" {
                ("rule:auth".to_string(), String::new())
            } else if r.key.is_empty() {
                (rule_name_key(&r.name, &r.text), String::new())
            } else {
                (r.key.clone(), rule_name_key(&r.name, &r.text))
            }
        })
        .collect();
    let ids = book.assign_many("RL-AN", &keys);
    // 어느 기능에도 닿지 않은 규칙은 첫 기능에 잇는다(검사는 연결 없는 동작 조건을 막는다)
    for ((r, id), (key, _)) in out.iter_mut().zip(ids).zip(keys) {
        r.id = id;
        r.key = key;
        if r.items.is_empty() && !items.is_empty() {
            r.items.push(0);
        }
    }
    out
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

/// AS-IS 분석 리포트와 자료실 추출 결과로 다중 화면 · 시스템 단계 · 다계층 호출 흐름 ·
/// SVG 4종 · 설계 문서 11종(01~10 + 11 자동 추적표)을 갖춘 검사 100% 통과 리빌드 설계 SSOT 를 합성한다.
/// - 분석한 화면마다 화면을 하나씩 만든다. 기능(API)을 잇지 못한 화면은 보류(`planned`)와 확인 질문으로 둔다
/// - 업무 규칙 후보마다 동작 조건(기본안 + 확인 질문)을 둔다. 후보가 없으면 '업무 규칙 확인' 하나만 둔다
/// - 목표 스택(Node.js·PostgreSQL)은 '제안'으로 표시하고 레거시 스택을 나란히 적는다(목표 스택 확인 질문)
/// - 레거시 소스 경로와 내부 낱말은 내부 메모(`internal`)에만 둔다
pub fn synthesize_rebuild_design(project_name: &str, as_is: &AsIsReport, extracted: &DocExtractResult) -> SynthesizedDraft {
    synthesize_rebuild_design_with(project_name, as_is, extracted, None)
}

/// `synthesize_rebuild_design` 과 같고, 기존 설계(`design/model.json`)를 주면 그 번호를 이어받는다(다시 분석해 다시 쓸 때).
/// - 같은 API(메서드·경로)·요구사항 글·화면 원본·테이블·규칙은 기존 번호를 그대로 쓰고, 새 항목만 기존에 없던 다음 번호를 받는다
/// - 이번 분석에서 찾지 못한 기존 항목은 보류 목록(`planned`)과 내부 메모에 남기고, 그 번호는 다른 항목에 다시 주지 않는다
pub fn synthesize_rebuild_design_with(project_name: &str, as_is: &AsIsReport, extracted: &DocExtractResult, previous: Option<&Value>) -> SynthesizedDraft {
    let clean_project = sanitize_public(if project_name.trim().is_empty() { "리빌드 프로젝트" } else { project_name.trim() });
    let doc_project = sanitize_prose_cell(&clean_project);
    let mut book = previous.map(IdBook::from_model).unwrap_or_default();
    let mut warnings: Vec<String> = Vec::new();
    // 접근 기준은 보안 설정의 규칙 차례로 정한다(예전에 저장한 분석은 차례를 바로잡아 쓴다)
    let access_rules = access_rules_in_match_order(as_is);

    // 1. 엔드포인트 병합(중복 제거). 기존 API 는 모두 인터페이스로 옮긴다(요구사항 수에 묶지 않는다)
    let mut combined_eps = extracted.endpoints.clone();
    combined_eps.extend(as_is.endpoints.clone());
    let mut endpoints = dedup_endpoints(&combined_eps);
    const MAX_DRAFT_APIS: usize = 200;
    if endpoints.len() > MAX_DRAFT_APIS {
        warnings.push(format!("기존 API {}건 가운데 앞의 {MAX_DRAFT_APIS}건만 초안에 옮겼습니다. 나머지 {}건은 하위 폴더로 나눠 분석한 뒤 옮기십시오", endpoints.len(), endpoints.len() - MAX_DRAFT_APIS));
        endpoints.truncate(MAX_DRAFT_APIS);
    }

    let is_nfr_or_intro = |r: &ExtractedReq| {
        let src = r.source.to_ascii_lowercase();
        src.contains("개요") || src.contains("비기능") || src.contains("보안") || src.contains("인프라") || src.contains("성능") || src.contains("non-functional")
    };
    let func_reqs: Vec<ExtractedReq> = extracted.requirements.iter().filter(|r| !is_nfr_or_intro(r)).cloned().collect();
    let mut doc_reqs: Vec<ExtractedReq> = if !func_reqs.is_empty() { func_reqs } else { extracted.requirements.clone() };
    const MAX_DOC_REQS: usize = 80;
    if doc_reqs.len() > MAX_DOC_REQS {
        warnings.push(format!("자료의 요구사항 {}건 가운데 앞의 {MAX_DOC_REQS}건만 초안에 옮겼습니다", doc_reqs.len()));
        doc_reqs.truncate(MAX_DOC_REQS);
    }

    // 2. 자료의 요구사항을 기존 API 와 잇는다. 경로·도메인·동작 낱말이 맞을 때만 잇고, 애매하면 잇지 않고 '연결 확인 필요'를 남긴다
    let links = link_requirements(&doc_reqs, &endpoints);
    let ep_words: Vec<EpWords> = endpoints.iter().map(endpoint_words).collect();
    let mut reqs_of_ep: Vec<Vec<usize>> = vec![Vec::new(); endpoints.len()];
    for (ri, (eps, _)) in links.iter().enumerate() {
        for &e in eps {
            reqs_of_ep[e].push(ri);
        }
    }
    // 요구사항 번호: 자료의 요구사항(자료 차례) → 기존 API 에서 지은 요구사항(API 차례)
    let doc_rq_ids: Vec<String> = doc_reqs.iter().map(|r| book.assign("RQ-AN", &format!("doc:{}", text_key(&r.text)))).collect();
    struct ReqRow {
        id: String,
        key: String,
        text: String,
        source: String,
        note: String,
        source_file: String,
    }
    let mut req_rows: Vec<ReqRow> = Vec::new();
    for (ri, r) in doc_reqs.iter().enumerate() {
        let (eps, tie) = &links[ri];
        let names = |eps: &[usize]| eps.iter().map(|&e| format!("{} {}", endpoints[e].method, endpoints[e].path)).collect::<Vec<_>>().join(", ");
        let note = if eps.is_empty() {
            format!("출처 자료: {} · 연결 확인 필요: 기존 API 와 잇지 못한 요구사항(새 API 가 필요한지, 기존 API 의 일부인지 확인)", one_line(&r.source, 120))
        } else if *tie {
            format!("출처 자료: {} · 연결 확인 필요: 같은 정도로 맞는 기존 API {}건에 함께 이음({})", one_line(&r.source, 120), eps.len(), names(eps))
        } else {
            format!("출처 자료: {} · 이은 기존 API: {}", one_line(&r.source, 120), names(eps))
        };
        req_rows.push(ReqRow { id: doc_rq_ids[ri].clone(), key: format!("doc:{}", text_key(&r.text)), text: sanitize_public(&r.text), source: r.source.clone(), note, source_file: String::new() });
    }
    if !doc_reqs.is_empty() {
        let unlinked = links.iter().filter(|(e, _)| e.is_empty()).count();
        if unlinked > 0 && !endpoints.is_empty() {
            warnings.push(format!("자료의 요구사항 {unlinked}건은 맞는 기존 API 를 찾지 못해 새 API 자리(/api/new/…)로 두었습니다. 기존 API 와 이을지 확인하십시오"));
        }
    }

    // 3. 핵심 항목: 기존 API 마다 하나(이은 요구사항 또는 API 에서 지은 요구사항) → 잇지 못한 요구사항마다 하나
    let mut items: Vec<BuiltItem> = Vec::new();
    let new_item = |key: String, rq_id: String, extra_rqs: Vec<String>, clean_text: String, short_name: String, actor: String, method: String, path: String, ep: Option<&DiscoveredEndpoint>, domain: String, link_note: String, book: &mut IdBook| -> BuiltItem {
        let is_admin = actor == "관리자" || infer_app_group(&path) == "admin";
        let is_write = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
        let contract = ep.and_then(|ep| ep.contract.as_ref());
        let (access, access_note, hidden) = decide_access_with_contract(&access_rules, &method, &path, contract);
        let is_public = access == ApiAccess::Public;
        let access_text = access_label(&access, &actor, hidden);
        let ends_with_param = path.trim_end_matches('/').rsplit('/').next().is_some_and(|s| s.starts_with(':') || s.starts_with('{'));
        BuiltItem {
            fn_id: book.assign("FN-AN", &key),
            if_id: book.assign("IF-AN", &key),
            act_id: book.assign("ACT-AN", &key),
            ts_id: book.assign("TS-AN", &key),
            key,
            extra_rqs,
            access: access_text,
            access_note,
            auth_unknown: access == ApiAccess::Unknown,
            auth_hidden: hidden,
            link_note,
            param_types: ep.map(|e| e.param_types.clone()).unwrap_or_default(),
            contract: contract.cloned(),
            rq_id,
            clean_text,
            short_name,
            actor,
            source_file: ep.map(|e| e.file.clone()).unwrap_or_default(),
            source_line: ep.map(|e| e.line).unwrap_or(0),
            handler: ep.map(|e| e.handler.clone()).unwrap_or_default(),
            domain_label: domain_label_kr(if domain.is_empty() { "core" } else { &domain }),
            label_known: domain.is_empty() || kr_label(&domain).is_some(),
            domain,
            service_id: if is_admin { "admin-api" } else { "core-api" }.to_string(),
            has_endpoint: ep.is_some(),
            ends_with_param,
            is_utility: ep.is_some() && is_utility_endpoint(&path),
            method,
            path,
            is_admin,
            is_write,
            is_public,
        }
    };
    for (e, ep) in endpoints.iter().enumerate() {
        let key = format!("ep:{}", normalize_ep_key(&ep.method, &ep.path));
        let name = if ep.summary.is_empty() { describe_endpoint_kr(&ep.method, &ep.path, &ep.handler) } else { sanitize_public(&ep.summary) };
        let linked = &reqs_of_ep[e];
        let (rq_id, extra, clean_text, actor) = match linked.first() {
            Some(&ri) => {
                let r = &doc_reqs[ri];
                let actor = if r.actor.is_empty() { "사용자".to_string() } else { r.actor.clone() };
                (doc_rq_ids[ri].clone(), linked.iter().skip(1).map(|&x| doc_rq_ids[x].clone()).collect(), sanitize_public(&r.text), actor)
            }
            None => {
                let actor = if infer_app_group(&ep.path) == "admin" { "관리자" } else { "사용자" };
                let src = format!("기존 시스템 {} 기능", domain_label_kr(&business_domain_of(&ep.path)));
                let id = book.assign("RQ-AN", &key);
                req_rows.push(ReqRow { id: id.clone(), key: key.clone(), text: name.clone(), source: src.clone(), note: format!("AS-IS 출처: {}:{} ({} {})", ep.file, ep.line, ep.method, ep.path), source_file: ep.file.clone() });
                (id, Vec::new(), name.clone(), actor.to_string())
            }
        };
        let link_note = if linked.iter().any(|&ri| links[ri].1) { "연결 확인 필요: 같은 정도로 맞는 기존 API 가 둘이라 함께 이음".to_string() } else { String::new() };
        items.push(new_item(key, rq_id, extra, clean_text, trim_label(&name, 28), actor, ep.method.clone(), ep.path.clone(), Some(ep), business_domain_of(&ep.path), link_note, &mut book));
    }
    // 기존 API 와 잇지 못한 요구사항: 새 API 자리를 두고 '연결 확인 필요'를 남긴다
    let mut leftovers: Vec<usize> = (0..doc_reqs.len()).filter(|&ri| links[ri].0.is_empty()).collect();
    if doc_reqs.is_empty() && endpoints.is_empty() {
        leftovers.clear();
        let id = book.assign("RQ-AN", "doc:placeholder");
        req_rows.push(ReqRow { id: id.clone(), key: "doc:placeholder".into(), text: "핵심 목록 조회 및 기존 기능 동등성 확인".into(), source: "리빌드 초기 요구사항".into(), note: "분석 결과와 자료가 없어 둔 자리 요구사항".into(), source_file: String::new() });
        items.push(new_item("doc:placeholder".into(), id, Vec::new(), "핵심 목록 조회 및 기존 기능 동등성 확인".into(), "핵심 목록 조회 및 기존 기능 동등성 확인".chars().take(28).collect(), "사용자".into(), "GET".into(), "/api/new/1".into(), None, String::new(), String::new(), &mut book));
    }
    for ri in leftovers {
        let r = &doc_reqs[ri];
        let clean_text = sanitize_public(&r.text);
        let acts = req_actions(&r.text);
        let method = if acts.contains("create") || acts.contains("register") || acts.contains("login") {
            "POST"
        } else if acts.contains("delete") || acts.contains("cancel") {
            "DELETE"
        } else if acts.contains("update") || acts.contains("status") {
            "PUT"
        } else {
            "GET"
        };
        let domain = ep_words.iter().zip(&endpoints).find(|(w, _)| !w.domain_kr.is_empty() && w.domain_kr.split(['·', ' ']).filter(|p| p.chars().count() >= 2).any(|p| r.text.contains(p))).map(|(_, ep)| business_domain_of(&ep.path)).unwrap_or_default();
        let actor = if r.actor.is_empty() { "사용자".to_string() } else { r.actor.clone() };
        let key = format!("doc:{}", text_key(&r.text));
        // 경로는 인터페이스 번호를 받은 뒤 정한다(새 API 자리)
        let mut it = new_item(key, doc_rq_ids[ri].clone(), Vec::new(), clean_text.clone(), trim_label(&clean_text, 28), actor, method.into(), "/api/new/0".into(), None, domain, "연결 확인 필요: 기존 API 와 잇지 못한 요구사항".into(), &mut book);
        let n = split_id(&it.if_id).map(|(_, n)| n).unwrap_or(items.len() + 1);
        it.path = format!("/api/new/{n}");
        let (access, access_note, hidden) = decide_access(&access_rules, &it.method, &it.path);
        it.auth_unknown = access == ApiAccess::Unknown;
        it.auth_hidden = hidden;
        it.is_public = access == ApiAccess::Public;
        it.access_note = access_note;
        if access == ApiAccess::Auth || hidden {
            it.access = access_label(&access, &it.actor, hidden);
        }
        items.push(it);
    }
    // 같은 이름이 겹치면 경로 꼬리(없으면 HTTP 메서드)로 구분한다
    for pass in 0..2 {
        let mut count: BTreeMap<String, usize> = BTreeMap::new();
        for it in &items {
            *count.entry(it.short_name.clone()).or_insert(0) += 1;
        }
        for it in items.iter_mut() {
            if count.get(&it.short_name).copied().unwrap_or(0) < 2 {
                continue;
            }
            let tail = it.path.trim_end_matches('/').rsplit('/').find(|s| !s.is_empty() && !s.starts_with('{') && !s.starts_with(':')).unwrap_or("");
            let mark = if pass == 0 && !tail.is_empty() && !it.short_name.contains(tail) { kr_label(tail).unwrap_or_else(|| tail.to_string()) } else { it.method.clone() };
            if !it.short_name.ends_with(&format!("({mark})")) {
                it.short_name = format!("{}({mark})", trim_label(&it.short_name, 24));
            }
        }
    }
    let unknown_auth = items.iter().filter(|it| it.auth_unknown && !it.is_utility).count();
    if unknown_auth > 0 {
        warnings.push(format!("접근 기준을 찾지 못한 API {unknown_auth}건은 로그인한 사용자만 부를 수 있게(인증 필요) 두었습니다. 공개로 둘 API 가 있는지 'API 접근 기준 확인' 조건에서 정하십시오"));
    }
    let hidden_auth = items.iter().filter(|it| it.access_check_kinds().0 && !it.is_utility).count();
    if hidden_auth > 0 {
        warnings.push(format!("기존 보안 설정에서 앞 규칙에 가려진 더 좁은 규칙이 있는 API {hidden_auth}건은 먼저 맞는 규칙(기존 동작)을 기준으로 두되 공개로는 두지 않았습니다. 'API 접근 기준 확인' 조건에서 정하십시오"));
    }
    let conflict_auth = items.iter().filter(|it| it.access_check_kinds().1 && !it.is_utility).count();
    if conflict_auth > 0 {
        warnings.push(format!("기존 보안 설정끼리 접근 기준이 어긋나는 API {conflict_auth}건은 어느 설정을 따를지 알 수 없어 공개로 두지 않았습니다. 'API 접근 기준 확인' 조건에서 정하십시오"));
    }
    // 예전에 저장한 분석(규칙 차례 표시 없음)은 차례를 바로잡아 쓰지만, 가를 수 없는 꼴은 공개로 열지 않았으므로 다시 분석하도록 알린다
    if !as_is.access_rules_ordered && !as_is.access_rules.is_empty() {
        warnings.push("예전에 저장한 분석이라 API 접근 기준이 정확하지 않을 수 있습니다. 기존 코드를 다시 분석하십시오".to_string());
    }

    // 3. 화면 계획(분석한 화면마다 하나, 잇지 못한 화면은 보류)
    let (screen_plans, mut planned_json) = plan_screens(&clean_project, as_is, &items, &mut book);
    let has_admin_screen = screen_plans.iter().any(|sp| sp.app == "admin");
    let has_admin = has_admin_screen
        || items.iter().any(|it| it.is_admin)
        || as_is.screens.iter().any(|s| s.app_group == "admin")
        || planned_json.iter().any(|p| p.get("app").and_then(Value::as_str) == Some("admin"));

    // 4. 다계층 아키텍처 구성 요소 (apps, services, resources)
    let mut apps_json = vec![json!({ "id": "web", "label": "사용자", "widths": ["phone", "pc"] })];
    if has_admin {
        apps_json.push(json!({ "id": "admin", "label": "관리자", "widths": ["pc"] }));
    }

    let mut services_json = vec![json!({
        "id": "core-api",
        "label": "핵심 업무 서비스",
        "desc": "기존 시스템의 핵심 업무 API 와 도메인 규칙을 처리하는 주 백엔드 서비스"
    })];
    if has_admin_screen || items.iter().any(|it| it.service_id == "admin-api") {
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

    let auth_sub = if as_is.auth_signals.is_empty() { "세션 · 권한 확인".into() } else { sanitize_public(&as_is.auth_signals.join(" · ")) };
    // 목표 DB 엔진은 확정 전이다. 회의용 글에는 엔진 이름을 정해진 값처럼 쓰지 않는다
    let stack_label = |s: &StackItem| if s.version.is_empty() { s.name.clone() } else { format!("{} {}", s.name, s.version) };
    let legacy_summary = stack_summary(&as_is.stack);
    let legacy_runtime: String = as_is.stack.iter().filter(|s| matches!(s.kind.as_str(), "언어" | "프레임워크")).map(stack_label).collect::<Vec<_>>().join(" · ");
    let legacy_db: String = as_is.stack.iter().filter(|s| s.kind == "데이터베이스" && s.note.is_empty()).map(|s| s.name.clone()).collect::<Vec<_>>().join(", ");
    let db_desc = if legacy_db.is_empty() {
        "새 데이터베이스 엔진은 목표 스택 확인 뒤 정함".to_string()
    } else {
        format!("기존 시스템의 데이터베이스는 {legacy_db} 임. 새 데이터베이스 엔진은 목표 스택 확인 뒤 정함")
    };
    let mut resources_json = vec![
        json!({ "id": "browser", "label": "사용자 브라우저", "sub": "반응형 웹", "group": "사용자" }),
        json!({ "id": "edge", "label": "웹 진입 · CDN", "sub": "정적 화면 제공", "group": "진입" }),
        json!({ "id": "gateway", "label": "API 게이트웨이", "sub": "경로 지정 · 요청 제한", "group": "진입" }),
        json!({ "id": "auth", "label": "인증 · 인가", "sub": auth_sub, "group": "진입" }),
        json!({ "id": "db", "label": "주 데이터베이스", "sub": "관계형 데이터베이스(확정 전)", "desc": sanitize_public(&db_desc), "group": "데이터" }),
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
    // 기존 코드가 경로의 번호를 숫자(Long·int)로 받으면 번호 컬럼도 숫자로 둔다(계약의 경로 값·응답 번호·DDL 이 같은 형식이 되게)
    let id_types: Vec<&str> = endpoints.iter().flat_map(|e| e.param_types.iter()).filter(|(k, _)| k.as_str() == "id" || k.ends_with("Id") || k.ends_with("_id")).map(|(_, t)| t.as_str()).collect();
    let numeric_ids = !id_types.is_empty() && id_types.iter().all(|t| *t == "integer");
    let infer_col_type = |ci: usize, col: &str| -> &'static str {
        let low = col.to_ascii_lowercase();
        // id 는 어느 자리든, *_id 는 첫 컬럼일 때만 uuid 로 본다(기존 번호가 숫자면 id·*_id 는 bigint)
        if numeric_ids && (low == "id" || low.ends_with("_id")) {
            "bigint"
        } else if low == "id" || (ci == 0 && low.ends_with("_id")) {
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
    const MAX_DRAFT_ENTITIES: usize = 100;
    let empty_tables: Vec<_> = as_is.entities.iter().filter(|e| e.columns.is_empty()).map(|e| e.table.as_str()).collect();
    if !empty_tables.is_empty() {
        let names = empty_tables.iter().take(8).copied().collect::<Vec<_>>().join(", ");
        warnings.push(format!("컬럼을 확인할 수 없는 테이블 {}개를 초안에서 제외했습니다 ({names})", empty_tables.len()));
    }
    let usable = as_is.entities.len() - empty_tables.len();
    if usable > MAX_DRAFT_ENTITIES {
        warnings.push(format!("기존 테이블 {usable}건 가운데 앞의 {MAX_DRAFT_ENTITIES}건만 초안의 엔티티로 옮겼습니다"));
    }
    for e in as_is.entities.iter().filter(|e| !e.columns.is_empty()).take(MAX_DRAFT_ENTITIES) {
        let cols: Vec<Value> = e.columns
            .iter()
            .enumerate()
            .map(|(ci, c)| json!({ "name": c, "type": infer_col_type(ci, c), "pk": ci == 0 || c == "id", "desc": sanitize_public(c) }))
            .collect();
        let label = kr_label(&e.table).unwrap_or_else(|| sanitize_public(&e.table));
        ent_json.push(json!({
            "id": book.assign("ENT-AN", &format!("ent:{}", e.table.to_ascii_lowercase())),
            "name": e.name,
            "table": e.table,
            "desc": format!("기존 시스템에서 쓰던 {label} 데이터"),
            "columns": cols,
            "internal": { "note": format!("기존 코드 {} 에서 읽은 데이터 모델", e.file) }
        }));
    }
    if ent_json.is_empty() {
        ent_json.push(json!({
            "id": book.assign("ENT-AN", "ent:items"),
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
    let rule_plans = plan_rules(as_is, &items, &mut book);
    let mut item_rules: Vec<Vec<String>> = vec![Vec::new(); items.len()];
    for rp in &rule_plans {
        for &i in &rp.items {
            if i < items.len() && !item_rules[i].contains(&rp.id) {
                item_rules[i].push(rp.id.clone());
            }
        }
    }
    let mut req_json = Vec::new();
    let mut fn_json = Vec::new();
    let mut rule_json = Vec::new();
    let mut if_json = Vec::new();
    let mut act_json = Vec::new();
    let mut accept_json = Vec::new();

    // 요구사항: 자료의 요구사항(자료 차례) → 기존 API 에서 지은 요구사항. 출처·잇기 메모와 번호 열쇠는 내부 메모에만
    for row in &req_rows {
        let unknown_label = items.iter().find(|it| it.rq_id == row.id && !it.label_known).map(|it| format!(" · 이름 확인 필요('{}'는 기존 코드의 이름을 그대로 씀)", it.domain_label)).unwrap_or_default();
        let mut req_internal = json!({ "note": format!("{}{unknown_label}", row.note), "key": row.key });
        if !row.source_file.is_empty() {
            req_internal["source"] = json!(row.source_file);
        }
        req_json.push(json!({
            "id": row.id,
            "text": row.text,
            "source": sanitize_public(&row.source),
            "internal": req_internal
        }));
    }
    for (i, it) in items.iter().enumerate() {
        let rules_of = &item_rules[i];
        let mut fn_reqs = vec![it.rq_id.clone()];
        fn_reqs.extend(it.extra_rqs.iter().cloned());
        let mut fn_item = json!({
            "id": it.fn_id,
            "name": it.short_name,
            "actor": it.actor,
            "requirements": fn_reqs,
            "internal": { "key": it.key }
        });
        if !it.link_note.is_empty() {
            fn_item["internal"]["note"] = json!(it.link_note);
        }
        fn_json.push(fn_item);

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

        let documented = it.contract.as_ref();
        let mut contract_params = documented.map(|c| c.params.clone()).unwrap_or_default();
        for seg in it.path.split('/') {
            let param_name = seg
                .strip_prefix(':')
                .map(|s| s.chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect::<String>())
                .or_else(|| seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')).map(str::to_string));
            if let Some(pname) = param_name.filter(|p| !p.is_empty()) {
                // 경로 값의 타입은 기존 코드의 선언(@PathVariable Long id 등)을 따르고, 예시 값도 그 형식으로 둔다(실호출이 형식 오류로 실패하지 않게)
                if contract_params.iter().any(|p| p["in"] == "path" && p["name"] == pname) {
                    continue;
                }
                let ty = it.param_types.get(&pname).cloned().unwrap_or_else(|| "string".into());
                let mut param = json!({
                    "name": pname,
                    "in": "path",
                    "type": ty,
                    "required": true,
                    "desc": format!("대상 {} 식별자", sanitize_public(&pname))
                });
                match ty.as_str() {
                    "integer" => param["example"] = json!(1),
                    "uuid" => param["example"] = json!("00000000-0000-4000-8000-000000000001"),
                    _ => {}
                }
                contract_params.push(param);
            }
        }
        let is_collection_get = documented.is_none() && it.method == "GET" && contract_params.is_empty() && !it.path.ends_with("/user") && !it.path.ends_with("/me") && !it.path.ends_with("/health");
        if is_collection_get {
            contract_params.push(json!({ "name": "limit", "in": "query", "type": "integer", "required": false, "desc": "조회 건수(기본 20)" }));
            contract_params.push(json!({ "name": "offset", "in": "query", "type": "integer", "required": false, "desc": "시작 오프셋(기본 0)" }));
        }

        let action_less_body = it.method == "POST" && (it.path.ends_with("/favorite") || it.path.ends_with("/follow") || it.path.ends_with("/logout"));
        let req_fields: Vec<Value> = if let Some(request) = documented.and_then(|c| c.request.as_ref()) {
            request.clone()
        } else if !it.is_write || it.method == "DELETE" || action_less_body {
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
                    !c.get("pk").and_then(Value::as_bool).unwrap_or(false) && low != "id" && low != "created_at" && low != "createdat" && low != "updated_at" && low != "updatedat"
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
            if writable.is_empty() { vec![json!({ "name": "payload", "type": "string", "required": true, "desc": "요청 입력 값" })] } else { writable }
        };

        let res_fields: Vec<Value> = if let Some(response) = documented.and_then(|c| c.response.as_ref()) {
            response.clone()
        } else if it.method == "DELETE" && !it.path.ends_with("/favorite") && !it.path.ends_with("/follow") {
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

        let mut iface = serde_json::Map::new();
        iface.insert("id".into(), json!(it.if_id));
        iface.insert("name".into(), json!(it.short_name));
        iface.insert("method".into(), json!(it.method));
        iface.insert("path".into(), json!(it.path));
        iface.insert("service".into(), json!(it.service_id));
        iface.insert("function".into(), json!(it.fn_id));
        iface.insert("entities".into(), json!(linked_ent_ids));
        if it.has_endpoint {
            // 기존 API 의 경로는 그대로 두고, 코드 위치는 내부 메모에만 둔다
            iface.insert(
                "asIs".into(),
                json!({
                    "method": it.method,
                    "path": it.path,
                    "disposition": "현행 유지",
                    "internal": { "file": it.source_file, "line": it.source_line, "handler": it.handler }
                }),
            );
        }
        // 번호 열쇠와 접근 기준의 근거(보안 설정 위치)는 내부 메모에만 둔다
        iface.insert("internal".into(), json!({ "key": it.key, "note": it.access_note }));
        iface.insert(
            "contract".into(),
            json!({
                "auth": if it.is_public { "public" } else { "bearer" },
                "roles": [it.actor],
                "params": contract_params,
                "request": req_fields,
                "response": res_fields,
                "errors": [
                    { "status": 400, "code": "INVALID_INPUT", "when": "필수 입력 누락 또는 형식 오류 시" },
                    { "status": 403, "code": "FORBIDDEN", "when": "호출 권한이 없을 때" }
                ]
            }),
        );
        if let Some(doc) = documented {
            let contract = &mut iface["contract"];
            if !doc.roles.is_empty() && !it.auth_hidden {
                contract["roles"] = json!(doc.roles);
            }
            if let Some(required) = doc.request_required {
                contract["requestRequired"] = json!(required);
            }
            if let Some(status) = doc.success_status {
                contract["successStatus"] = json!(status);
                contract["errors"] = Value::Array(doc.errors.iter().map(|status| json!({ "status": status, "code": "", "when": format!("HTTP {status}") })).collect());
            }
        }
        if_json.push(Value::Object(iface));
        let svc_node = format!("svc:{}", it.service_id);
        let mut svc_internal = json!({
            "data": [it.short_name],
            "audit": format!("{} 처리 감사 기록 적재", it.if_id)
        });
        if it.has_endpoint {
            svc_internal["note"] = json!(format!("AS-IS 원본 파일: {}:{}", it.source_file, it.source_line));
        }
        let mut steps = vec![
            json!({ "node": "browser", "text": format!("{} 요청 전송 ({} {})", it.short_name, it.method, it.path) }),
            json!({ "node": "gateway", "with": ["auth"], "text": if it.is_public { "요청 경로 확인 및 속도 제한 검사" } else { "로그인 토큰 검증 및 대상 권한 확인" } }),
            json!({
                "node": svc_node,
                "text": format!("{} 업무 규칙 검증 및 처리 수행", it.short_name),
                "rules": rules_of,
                "internal": svc_internal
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
            "access": it.access,
            "steps": steps,
            "result": format!("{} 결과를 화면에 표시하고 상태를 갱신함", it.short_name),
            "internal": { "key": it.key }
        }));
        accept_json.push(json!({
            "id": it.ts_id,
            "title": format!("{} 정상 및 기존 호환 처리", it.short_name),
            "requirement": it.rq_id,
            "function": it.fn_id,
            "interface": it.if_id,
            "rules": rules_of,
            "kind": "happy",
            "given": format!("인가된 {}가 화면을 연 상태", it.actor),
            "when": format!("{} 동작을 실행한다", it.short_name),
            "then": "규칙 검증을 통과하고 기존 시스템과 동일한 의미의 결과가 반영된다",
            "internal": { "key": it.key }
        }));
    }
    // 업무 규칙 후보마다 하나(기본안 + 확인 질문). 근거 위치는 내부 메모에만
    for rp in &rule_plans {
        rule_json.push(json!({
            "id": rp.id,
            "name": rp.name,
            "text": rp.text,
            "status": "기본안",
            "ask": rp.ask,
            "internal": { "note": rp.note, "key": rp.key }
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
    // 목표 스택은 정해진 값이 아니라 제안이다(기존 스택을 나란히 적고 확인 질문을 남긴다)
    let stack_text = if legacy_summary.is_empty() {
        "새 시스템의 실행 환경은 Node.js 24, 데이터베이스는 PostgreSQL 16 을 제안함(기존 시스템의 기술 스택은 분석에서 확인되지 않음)".to_string()
    } else {
        format!("새 시스템의 실행 환경은 Node.js 24, 데이터베이스는 PostgreSQL 16 을 제안함(기존 시스템: {legacy_summary})")
    };
    rule_json.push(json!({
        "id": "RL-SY-02",
        "name": "목표 스택 기준",
        "text": sanitize_public(&stack_text),
        "status": "기본안",
        "ask": "목표 스택 확인 필요: 기존 기술을 이어 쓸지, 제안한 Node.js·PostgreSQL 로 바꿀지 정해 주십시오",
        "internal": { "note": "분석한 레거시 스택과 다른 기본안. 결정 전까지 인프라·개발환경의 실행 환경과 DB 엔진은 제안 값임" }
    }));
    let mut sys_rules = vec!["RL-SY-01".to_string(), "RL-SY-02".to_string()];
    // 예약 작업 규칙의 열쇠는 '파일이름.이름'(이름이 같은 작업을 가른다). 파일을 옮긴 작업은 이름으로 찾는다
    let job_keys: Vec<(String, String)> = as_is.scheduled_jobs.iter().take(3).map(|job| (job_rule_key(&job.name, &job.file), format!("job:{}", job.name))).collect();
    let job_ids = book.assign_many("RL-SY", &job_keys);
    for (k, job) in as_is.scheduled_jobs.iter().take(3).enumerate() {
        let job_key = job_keys[k].0.clone();
        let id = job_ids[k].clone();
        let when = if job.when.is_empty() { "정해진 주기".to_string() } else { job.when.clone() };
        let name = if as_is.scheduled_jobs.len() > 1 { format!("기존 예약 작업 기준 {}", k + 1) } else { "기존 예약 작업 기준".to_string() };
        rule_json.push(json!({
            "id": id,
            "name": name,
            "text": format!("기존 시스템은 예약 작업을 실행함({when})"),
            "status": "기본안",
            "ask": "새 시스템에서 같은 주기로 같은 작업을 실행할지 확인 필요",
            "internal": { "note": format!("{} · {}:{} · {}", job.name, job.file, job.line, job.schedule), "key": job_key }
        }));
        sys_rules.push(id);
    }
    act_json.push(json!({
        "id": "ACT-SY-01",
        "label": "감사 이력 저장 및 정합성 비동기 점검",
        "trigger": "업무 변경 직후 또는 주기 점검 시각 도래 시",
        "system": true,
        "function": "FN-SY-01",
        "access": "시스템 내부 워커(외부 직접 호출 불가)",
        "steps": [
            { "node": "svc:audit-worker", "text": "변경 이벤트 수신 및 기존 데이터 대조 규칙 확인", "rules": sys_rules, "internal": { "data": ["변경 대상 식별자", "처리 시각"], "audit": "무결성 해시 체인 기록" } },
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
    // 단계 번호: 모든 화면 단계를 화면을 가르는 열쇠(`step:<화면 열쇠>`)로 먼저 찾고, 못 찾은 것만 파일 열쇠로 찾는다(화면 번호와 같은 방식)
    let step_keys = |admin: bool| -> Vec<(String, String)> {
        screen_plans
            .iter()
            .filter(|sp| (sp.app == "admin") == admin)
            .map(|sp| if sp.route_key.is_empty() { (format!("step:{}", sp.key), String::new()) } else { (format!("step:{}", sp.route_key), format!("step:{}", sp.key)) })
            .collect()
    };
    let (user_keys, admin_keys) = (step_keys(false), step_keys(true));
    let mut user_step_ids = book.assign_many("PR-AN-01", &user_keys).into_iter();
    let mut admin_step_ids = book.assign_many("PR-AD-01", &admin_keys).into_iter();

    for (s_idx, sp) in screen_plans.iter().enumerate() {
        let mut elements_json = Vec::new();
        let mut fns_in_screen = Vec::new();

        for (e_idx, &item_i) in sp.items.iter().enumerate() {
            let it = &items[item_i];
            let el_id = sp.element_ids.get(e_idx).cloned().unwrap_or_else(|| format!("{}-{:02}", sp.id, e_idx + 1));
            let el_type = if sp.on_load == Some(item_i) && !it.is_write && !it.ends_with_param {
                "목록"
            } else if it.is_write {
                "버튼"
            } else {
                "카드"
            };
            let el_note = if it.has_endpoint { format!("AS-IS 대응: {} {} ({}:{})", it.method, it.path, it.source_file, it.source_line) } else { "기존 API 없음(요구사항 자료에서 정한 기능)".to_string() };
            elements_json.push(json!({
                "id": el_id,
                "label": it.short_name,
                "type": el_type,
                "desc": format!("{} 기능을 수행하며 필수 조건 미충족 또는 권한 없음 시 안내와 함께 비활성화함", it.short_name),
                "function": it.fn_id,
                "rules": item_rules[item_i],
                "action": it.act_id,
                "internal": { "note": el_note, "key": format!("el:{}", it.key) }
            }));
            if !fns_in_screen.contains(&it.fn_id) {
                fns_in_screen.push(it.fn_id.clone());
            }
        }

        let mut screen = serde_json::Map::new();
        screen.insert("id".into(), json!(sp.id));
        screen.insert("app".into(), json!(sp.app));
        screen.insert("title".into(), json!(sp.title));
        screen.insert("file".into(), json!(sp.file));
        screen.insert("desc".into(), json!(sp.desc));
        if let Some(i) = sp.on_load {
            screen.insert("onLoad".into(), json!(items[i].act_id));
        }
        screen.insert(
            "states".into(),
            json!([
                { "id": "normal", "label": "기본" },
                { "id": "empty", "label": "비어 있음" },
                { "id": "loading", "label": "불러오는 중" },
                { "id": "error", "label": "오류" },
                { "id": "denied", "label": "권한 없음" }
            ]),
        );
        screen.insert("elements".into(), json!(elements_json));
        // AS-IS 원본 화면 경로는 내부용 보기에만 보인다
        screen.insert("internal".into(), json!({ "asIsSource": sp.as_is_source, "note": sp.note, "key": sp.key }));
        screens_json.push(Value::Object(screen));

        // 프로세스 단계 추가
        let step_actor = if sp.app == "admin" { "관리자" } else { items[sp.items[0]].actor.as_str() };
        if sp.app == "admin" {
            pr_admin_steps.push(json!({
                "id": admin_step_ids.next().unwrap_or_default(),
                "actor": step_actor,
                "text": format!("{} 에서 운영 항목 검토 및 처리", sp.title),
                "screen": sp.id,
                "functions": fns_in_screen
            }));
        } else {
            pr_user_steps.push(json!({
                "id": user_step_ids.next().unwrap_or_default(),
                "actor": step_actor,
                "text": if sp.domain_label.is_empty() { format!("{} 에서 핵심 업무 수행", sp.title) } else { format!("{} 에서 {} 업무 수행", sp.title, sp.domain_label) },
                "screen": sp.id,
                "functions": fns_in_screen
            }));
        }

        // 실제 상호작용 가능한 HTML 화면 시연본 생성
        let html = build_interactive_screen_html(&clean_project, sp, s_idx, &screen_plans, &items);
        screen_html_files.push(DraftFile { path: format!("design/{}", sp.file), content: html });
    }

    // 시스템 단계 추가 (화면 없는 백그라운드·감사·예외 처리 단계 → v0.25 시스템 단계 보기 활성화!)
    pr_user_steps.push(json!({
        "id": book.assign("PR-AN-01", "step:sys:처리 결과 감사 기록 적재 및 후속 알림 발송"),
        "actor": "시스템",
        "text": "처리 결과 감사 기록 적재 및 후속 알림 발송",
        "functions": ["FN-SY-01"],
        "actions": ["ACT-SY-01"]
    }));
    pr_user_steps.push(json!({
        "id": book.assign("PR-AN-01", "step:sys:비동기 전달 실패 시 재시도 및 정합성 점검 경보"),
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
        pr_admin_steps.push(json!({
            "id": book.assign("PR-AD-01", "step:sys:관리자 변경 이력 감사 저장소 기록"),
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

    // 7. 예정 · 보류 화면 (`planned`) — 잇지 못한 기존 화면 + 리빌드 범위 협의 항목
    let planned_app = if has_admin { "admin" } else { "web" };
    let planned_prefix = if planned_app == "admin" { "AD" } else { "AN" };
    let planned_family = format!("UI-{planned_prefix}#plan");
    if let Some(first_oos) = extracted.out_of_scope.first() {
        let oos_title = trim_label(&sanitize_public(first_oos), 24);
        let key = format!("plan:{planned_app}:oos:{}", text_key(first_oos));
        planned_json.push(json!({
            "id": book.assign(&planned_family, &key),
            "app": planned_app,
            "title": if oos_title.is_empty() { "범위 외 검토 화면".into() } else { oos_title },
            "desc": format!("{} 항목의 1차 리빌드 포함 여부를 협의하기 위해 보류로 분류한 화면", sanitize_public(first_oos)),
            "status": "보류",
            "ask": "1차 리빌드 일정에 포함할지 차기 단계로 이관할지 확인 필요",
            "internal": { "key": key }
        }));
    } else {
        let key = format!("plan:{planned_app}:기존 데이터 이관 점검");
        planned_json.push(json!({
            "id": book.assign(&planned_family, &key),
            "app": planned_app,
            "title": "기존 데이터 이관 점검",
            "desc": "기존 시스템에서 신규 스키마로 이관된 건수와 누락 여부를 대조하는 전환 점검 화면",
            "status": "보류",
            "ask": "이관 점검을 관리자 화면으로 제공할지 배치 리포트로 대체할지 확인 필요",
            "internal": { "key": key }
        }));
    }

    // 8. 다시 분석에서 빠진 기존 항목: 지우지 않고 보류 목록과 내부 메모에 남긴다(그 번호는 다시 쓰지 않는다)
    let retired_entry_key = format!("plan:{planned_app}:retired");
    let previous_entry = book.prev.get(&(format!("UI-{planned_prefix}#plan"), retired_entry_key.clone())).and_then(|ids| ids.first().cloned());
    // 앞선 '빠진 항목' 보류 묶음 자신은 빠진 항목으로 세지 않는다(이번에도 같은 번호로 다시 만든다)
    let retired_all: Vec<(String, String, bool)> = book.retired().into_iter().filter(|(id, _, _)| previous_entry.as_deref() != Some(id.as_str())).collect();
    let retired_named: Vec<(String, String)> = retired_all.iter().filter(|(_, _, named)| *named).map(|(id, label, _)| (id.clone(), label.clone())).collect();
    if !retired_named.is_empty() {
        let shown: Vec<String> = retired_named.iter().take(30).map(|(id, label)| format!("{id} {}", one_line(label, 40))).collect();
        let more = if retired_named.len() > shown.len() { format!(" 외 {}개", retired_named.len() - shown.len()) } else { String::new() };
        planned_json.push(json!({
            "id": book.assign(&planned_family, &retired_entry_key),
            "app": planned_app,
            "title": format!("다시 분석에서 빠진 기존 항목 {}개", retired_named.len()),
            "desc": "앞선 초안에 있었으나 이번 분석에서 찾지 못한 기능과 화면을 모아 둔 보류 항목으로, 목록은 내부 메모에 있음",
            "status": "보류",
            "ask": "빠진 항목을 새 시스템에서도 뺄지, 분석이 놓친 것인지 확인 필요",
            "internal": { "note": format!("이번 분석에서 찾지 못한 기존 번호(다른 항목에 다시 쓰지 않음): {}{more}", shown.join(", ")), "key": retired_entry_key }
        }));
    }
    // 앞서 빠진 번호 가운데 이번에 같은 열쇠로 돌아온 것은 뺀다(되찾은 번호)
    let mut retired_ids: Vec<String> = book.retired_before.iter().filter(|id| !book.used.contains(*id)).cloned().collect();
    for (id, _, _) in &retired_all {
        if !retired_ids.contains(id) {
            retired_ids.push(id.clone());
        }
    }
    // 빠진 항목의 열쇠도 남긴다. 다음 초안에서 같은 열쇠가 돌아오면 옛 번호를 다시 준다(보류 묶음 자신은 뺀다)
    let retired_keys: Vec<Value> = book
        .retired_keys()
        .into_iter()
        .filter(|(_, id)| previous_entry.as_deref() != Some(id.as_str()))
        .map(|(key, id)| json!({ "family": split_id(&id).map(|(f, _)| f).unwrap_or_default(), "key": key, "id": id }))
        .collect();
    let carry = book.has_prev.then(|| IdCarry { kept: book.kept, added: book.added, retired: retired_named.iter().map(|(id, label)| format!("{id} {}", one_line(label, 40))).collect() });
    if let Some(c) = &carry {
        warnings.push(format!(
            "기존 설계의 번호를 이어받았습니다: 같은 항목 {}개는 번호를 그대로 두고, 새 항목 {}개에 새 번호를 주었습니다{}",
            c.kept,
            c.added,
            if c.retired.is_empty() { String::new() } else { format!(". 이번 분석에서 빠진 기존 항목 {}개는 보류 목록에 남겼습니다", c.retired.len()) }
        ));
    }

    // 9. 설정값 (발견된 환경 변수 포함)
    let mut settings_json = vec![json!({ "key": "app.page_size", "value": "20", "type": "integer", "desc": "목록 기본 조회 건수" })];
    for env_k in as_is.env_vars.iter().take(6) {
        let low = env_k.to_ascii_lowercase();
        // 비밀값 이름(DB_PASS·SMTP_PW 포함)은 설정값 목록에 넣지 않는다(인프라·개발환경과 같은 기준)
        if crate::design::infra::is_secret_env(env_k) {
            continue;
        }
        settings_json.push(json!({
            "key": format!("env.{}", low),
            "value": "default",
            "type": "string",
            "desc": format!("기존 시스템 환경 변수 {} 이관 설정", env_k)
        }));
    }

    // 10. 인프라 명세 — 실행 환경과 DB 엔진은 '제안'(확정 전). 레거시 스택을 나란히 남긴다
    let mut infra_services = vec![json!({ "id": "core-api", "name": "핵심 업무 서비스", "runtime": "node:24-alpine", "runtimeStatus": "제안", "legacyRuntime": legacy_runtime, "port": 8080, "public": true })];
    if services_json.iter().any(|s| s.get("id").and_then(Value::as_str) == Some("admin-api")) {
        infra_services.push(json!({ "id": "admin-api", "name": "관리·운영 서비스", "runtime": "node:24-alpine", "runtimeStatus": "제안", "legacyRuntime": legacy_runtime, "port": 8081, "public": false }));
    }
    let mut infra_datastores = vec![json!({ "id": "main-db", "name": "주 데이터베이스", "kind": "postgres", "kindStatus": "제안", "legacyEngine": legacy_db, "encrypted": true, "privateOnly": true, "backupDays": 14 })];
    if has_redis {
        infra_datastores.push(json!({ "id": "cache-redis", "name": "캐시 저장소", "kind": "redis", "legacyEngine": "Redis", "encrypted": true, "privateOnly": true, "backupDays": 7 }));
    }
    let infra_basis = if legacy_summary.is_empty() { "기존 시스템 스택 정보 없음".to_string() } else { format!("기존 시스템: {legacy_summary}") };

    let scope_desc = format!(
        "기존 코드 리빌드 설계 (화면 {}개 · 프로세스 {}개 · API {}건 · 엔티티 {}건)",
        screens_json.len(),
        processes_json.len(),
        if_json.len(),
        ent_json.len()
    );
    // 옮길 운영 의존성은 종류별 한도로 자른다(환경 변수가 많아도 예약 작업·메일·DB 가 밀려나지 않게). 잘린 수는 경고와 인프라의 옮길 운영 의존성에 남긴다
    let (ops_kept, ops_cut) = limit_ops_dependencies(&as_is.ops_dependencies);
    for (kind, (total, kept)) in &ops_cut {
        let rest = total - kept;
        let then = if kind == "환경 변수" { "기존 코드에서 찾아 새 인프라와 개발환경에 옮기십시오" } else { "인프라 화면의 옮길 운영 의존성에 '빠짐'으로 남으니, 기존 코드에서 찾아 새 인프라에 더하십시오" };
        warnings.push(format!("기존 {kind} {total}건 가운데 앞의 {kept}건만 초안의 옮길 운영 의존성에 넣었습니다. 나머지 {rest}건은 {then}"));
    }
    let mut model = json!({
        "meta": {
            "project": clean_project,
            "scope": scope_desc,
            "notice": "기존 시스템을 바탕으로 만든 리빌드 설계 초안임. 화면의 이름과 값은 모두 예시이고, 실행 환경과 데이터베이스는 확정 전 제안임.",
            "mode": "rebuild"
        },
        "apps": apps_json,
        "services": services_json,
        "resources": resources_json,
        "infra": {
            "cloud": "aws",
            "region": "ap-northeast-2",
            "status": "제안",
            "basis": sanitize_public(&infra_basis),
            "ask": "목표 스택 확인 필요: 실행 환경(node:24-alpine)과 데이터베이스(PostgreSQL 16)는 제안 값임",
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
        "planned": planned_json,
        // 분석에서 찾은 레거시 스택·운영 의존성(인프라·개발환경 점검이 빠진 것을 알릴 때 쓴다). 회의용 보기에는 나가지 않는다
        "internal": {
            "legacyStack": as_is.stack,
            "opsDependencies": ops_kept,
            // 'AS-IS 동작 고정' 태스크의 맥락(기존 시험·업무 규칙 후보)
            "legacyTests": { "files": as_is.test_files.iter().take(40).collect::<Vec<_>>(), "cases": as_is.test_cases, "emptyFiles": as_is.empty_test_files.iter().take(20).collect::<Vec<_>>() },
            "ruleCandidates": as_is.rule_candidates.iter().take(40).collect::<Vec<_>>(),
            "openQuestions": decision_questions(as_is),
            "partialAnalysis": as_is.partial,
            "retiredIds": retired_ids,
            "retiredKeys": retired_keys
        }
    });
    if !ops_cut.is_empty() {
        model["internal"]["opsOmitted"] = ops_cut.iter().map(|(kind, (total, kept))| (kind.clone(), json!(total - kept))).collect::<serde_json::Map<String, Value>>().into();
    }

    // 11. SVG 구성도 4종 생성 (`screens.svg`, `flow-*.svg`, `system.svg`, `data.svg`)
    let mut leaks: Vec<String> = ["PR ?#", "(?-u:\\b)ADR-[0-9]", "스파이크", "선투입", "(?-u:\\b)AI(?-u:\\b)", "Claude", "GPT", "Codex", "LLM", "에이전트"].iter().map(|s| s.to_string()).collect();
    leaks.extend(REBUILD_LEAK_WORDS.iter().map(|s| s.to_string()));
    leaks.push(SOURCE_PATH_LEAK.to_string());
    let feedev_cfg = json!({ "leakMode": "custom", "leaks": leaks, "extraExportLeaks": [] });
    let mut files = vec![
        DraftFile { path: "design/model.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&model).unwrap_or_default()) },
        DraftFile { path: "design/feedev.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&feedev_cfg).unwrap_or_default()) },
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

    let as_is_screens = as_is.screens.len();
    let screen_note = if as_is_screens > 0 { format!(" · 기존 화면 {as_is_screens}개 반영") } else { String::new() };
    let summary = format!(
        "초안 설계 생성 완료: 요구사항 {}건 · 인터페이스 {}건 · 엔티티 {}건 · 시나리오 {}건 · 화면 {}개(보류 {}개){screen_note} · 확인할 동작 조건 {}건 · 문서 11종",
        req_json.len(),
        if_json.len(),
        ent_json.len(),
        accept_json.len(),
        screens_json.len(),
        planned_json.len(),
        rule_json.iter().filter(|r| r.get("status").and_then(Value::as_str) == Some("기본안")).count()
    );
    let ai_prompt = format!(
        "이 폴더의 design/ 에 {clean_project} 의 기존 코드 리빌드 설계 초안(화면 {}개 · 문서 11종 · SVG 4종)이 생성되었다.\n\
         .feedev/context/ 의 기존 코드(AS-IS)와 요구사항 문서를 참고해 다음을 고도화하라:\n\
         1. 기존 코드의 모든 업무 화면과 상태(normal/empty/loading/error/denied)를 실제 업무 흐름에 맞게 세분화한다.\n\
         2. interfaces[*].contract 와 entities 컬럼·인덱스·AS-IS 이관 매핑을 실제 스키마에 맞춰 상세화한다.\n\
         3. acceptance(TS-*)에 기존 기능 동등성·예외·권한 차단 시나리오를 보강하고, 06~10 문서의 리빌드 전환 절차를 구체화한다.",
        screens_json.len()
    );
    SynthesizedDraft { files, summary, ai_prompt, warnings, carry, written_to: String::new(), backup: String::new() }
}

/// 초안의 원본(`design/model.json`) `meta.internal.draft` 에 초안을 만든 분석(번호·시각·대상)을 적는다. 회의용 보기에는 나가지 않는다
pub fn stamp_draft_origin(draft: &mut SynthesizedDraft, origin: Value) {
    if let Some(f) = draft.files.iter_mut().find(|f| f.path == "design/model.json")
        && let Ok(mut model) = serde_json::from_str::<Value>(&f.content)
    {
        if let Some(meta) = model.get_mut("meta").and_then(Value::as_object_mut) {
            let internal = meta.entry("internal").or_insert_with(|| json!({}));
            if let Some(obj) = internal.as_object_mut() {
                obj.insert("draft".into(), origin);
            }
        }
        f.content = format!("{}\n", serde_json::to_string_pretty(&model).unwrap_or_default());
    }
}

fn build_interactive_screen_html(project: &str, sp: &ScreenPlan, _idx: usize, all_screens: &[ScreenPlan], items: &[BuiltItem]) -> String {
    let title_html = html_esc(&sp.title);
    let proj_html = html_esc(project);
    // 화면 진입 동작이 없는 화면(쓰기 동작만 있는 상세 등)은 진입 때 아무것도 부르지 않는다
    let on_load_emit = sp.on_load.map(|i| format!("    Demo.emit('{}');\n", items[i].act_id)).unwrap_or_default();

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
        let rid = sp.element_ids.get(e_idx).cloned().unwrap_or_else(|| format!("{}-{:02}", sp.id, e_idx + 1));
        let short_html = html_esc(&it.short_name);
        let desc_html = html_esc(&it.clean_text);
        action_cases.push_str(&format!("        case '{}': Demo.emit('{}'); break;\n", it.act_id, it.act_id));

        // 시연 글에는 API 경로를 넣지 않는다(회의에서 보이는 화면이다)
        if sp.on_load == Some(item_i) && !it.is_write && !it.ends_with_param {
            body_items.push_str(&format!(
                "        <div class=\"card\" data-rid=\"{rid}\">\n\
                 \x20         <div class=\"card-head\"><h2>{short_html}</h2><span class=\"badge\">조회</span></div>\n\
                 \x20         <p class=\"muted\">{desc_html}</p>\n\
                 \x20         <div class=\"filter-row\"><input type=\"search\" class=\"search\" id=\"q\" placeholder=\"예시 항목 검색\" /><button type=\"button\" class=\"btn secondary\" data-act=\"{act}\" data-notice=\"{short_html} 다시 조회\">새로고침</button></div>\n\
                 \x20         <ul class=\"item-list\" id=\"demo-list\"></ul>\n\
                 \x20       </div>\n",
                act = it.act_id
            ));
        } else if it.is_write {
            body_items.push_str(&format!(
                "        <div class=\"card action-card\">\n\
                 \x20         <div class=\"card-head\"><strong>{short_html}</strong><span class=\"badge\">처리</span></div>\n\
                 \x20         <p class=\"muted\">{desc_html}</p>\n\
                 \x20         <div class=\"form-row\"><input type=\"text\" class=\"input\" data-input-for=\"{rid}\" placeholder=\"예시 입력 값\" /><button type=\"button\" class=\"btn\" data-rid=\"{rid}\" data-act=\"{act}\" data-add-item=\"{short_html}\" data-notice=\"{short_html} 처리 완료\">{short_html}</button></div>\n\
                 \x20       </div>\n",
                act = it.act_id
            ));
        } else {
            body_items.push_str(&format!(
                "        <button type=\"button\" class=\"btn secondary\" data-rid=\"{rid}\" data-act=\"{act}\" data-notice=\"{short_html} 조회 완료\">{short_html}</button>\n",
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
{on_load_emit}    const renderDemoList = () => {{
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
        on_load_emit = on_load_emit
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
    let mut rows: Vec<(String, String)> = Vec::new();
    if extracted.open_questions.is_empty() {
        rows.push(("기존 기능의 세부 한도와 오류 응답 호환 기준".into(), "기존 동작을 기본안으로 유지하고 검토 확정".into()));
        rows.push(("기존 데이터베이스 전환 방식(일괄 전환 또는 병행 운영)".into(), "무중단 검증 후 단계 전환을 기본안으로 적용".into()));
    } else {
        for q in extracted.open_questions.iter().take(10) {
            let safe_q = sanitize_prose_cell(q);
            rows.push((if safe_q.is_empty() { "세부 정책 확인 필요".to_string() } else { safe_q }, "검토 필요".into()));
        }
    }
    // 목표 스택은 정해진 값이 아니다. 제안과 기존 스택을 나란히 적고 확인을 받는다
    let legacy = stack_summary(&as_is.stack);
    let stack_default = if legacy.is_empty() { "Node.js 24 · PostgreSQL 16 제안, 확인 필요".to_string() } else { format!("Node.js 24 · PostgreSQL 16 제안, 확인 필요(기존 {legacy})") };
    rows.push(("목표 스택(실행 환경·데이터베이스)".into(), sanitize_prose_cell(&stack_default)));
    // 결정 질문은 분석 결과로 다시 만든다(예전에 저장한 분석의 질문에 코드 이름이 남아 있어도 표에 나오지 않게)
    for q in decision_questions(as_is).iter().filter(|q| !q.starts_with("목표 스택")).take(6) {
        rows.push((sanitize_prose_cell(q), "검토 필요".into()));
    }
    for (i, (q, default)) in rows.iter().take(16).enumerate() {
        decisions.push_str(&format!("| {} | {} | {} |\n", i + 1, q, default));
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
        debt_internal.push_str("- 기존 코드 분석에서 특이 부채 없음. 상세 리뷰 시 도메인 경계 재확인 필요.\n");
    }
    for g in as_is.skipped.iter().filter(|g| g.affects_result) {
        debt_internal.push_str(&format!("- 분석하지 못함: {} {}개 (예: {})\n", g.reason, g.count, g.examples.join(", ")));
    }
    // 결정 사항 표는 번호와 주기만 적는다. 그 번호가 가리키는 코드의 이름·원래 일정 식·위치는 여기(회의용 보기에는 나가지 않는 메모)에 둔다
    for (k, job) in as_is.scheduled_jobs.iter().take(3).enumerate() {
        let schedule = if job.schedule.is_empty() { String::new() } else { format!(" · 일정 {}", job.schedule) };
        debt_internal.push_str(&format!("- 결정 사항의 {}: {} · {}:{}{schedule}\n", job_decision_label(k, as_is.scheduled_jobs.len()), job.name, job.file, job.line));
    }
    let folders: Vec<&OpsDependency> = as_is.ops_dependencies.iter().filter(|o| o.kind == "파일 경로").collect();
    for (k, op) in folders.iter().take(3).enumerate() {
        debt_internal.push_str(&format!("- 결정 사항의 {}: {} · {}:{}\n", folder_decision_label(k, folders.len()), op.name, op.file, op.line));
    }
    let stack_lines = {
        let legacy = sanitize_prose_cell(&stack_summary(&as_is.stack));
        let mut lines = String::new();
        if !legacy.is_empty() {
            lines.push_str(&format!("- 기존 기술 스택: {legacy}\n"));
        }
        lines.push_str("- 목표 실행 환경과 데이터베이스: Node.js 24 · PostgreSQL 16 제안(확정 전, 4.2 결정 사항 표에서 확인)\n");
        if as_is.partial {
            lines.push_str("- 일부 파일은 분석하지 못해 빠진 기능이 있을 수 있음\n");
        }
        lines
    };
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
         - 식별된 기존 API {}건, 데이터 테이블 {}건, 화면 {}개\n\
         {stack_lines}\n\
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
         - {doc_project} 의 기존 시스템 기능과 요구사항 자료에서 정리한 기능 요구사항 목록임\n\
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
         - 백그라운드 처리 구성: {job_text}\n\
         - 목표 실행 환경: Node.js 24 · PostgreSQL 16 (제안, 확정 전)\n\n\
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
    let known_ids: BTreeSet<String> = ["entities", "functions", "requirements", "rules", "interfaces"]
        .iter()
        .flat_map(|k| model.get(*k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter())
        .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    for ent in model.get("entities").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let eid = id_cell(ent.get("id").and_then(Value::as_str).unwrap_or(""), &known_ids);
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
    let auth_summary = if as_is.auth_signals.is_empty() && as_is.access_rules.is_empty() {
        "기존 코드에서 명시적 인증 미들웨어가 감지되지 않아 표준 토큰 인증(Bearer)과 역할 기반 인가를 신설함".into()
    } else if as_is.auth_signals.is_empty() {
        "기존 보안 설정의 경로 규칙을 기준으로 토큰 검증과 역할 권한 통제를 표준화함".to_string()
    } else {
        format!("기존 코드에서 감지된 인증 방식({})을 기준으로 토큰 검증과 역할 권한 통제를 표준화함", sanitize_prose_cell(&as_is.auth_signals.join(", ")))
    };
    let access_line = if as_is.access_rules.is_empty() {
        String::new()
    } else {
        // 보안 설정 파일마다 규칙을 따로 두므로 같은 글의 규칙은 한 번만 적는다
        let mut parts: Vec<String> = Vec::new();
        for r in access_rules_in_match_order(as_is).iter() {
            let method = if r.method.is_empty() { String::new() } else { format!("{} ", r.method) };
            let roles = if r.roles.is_empty() { String::new() } else { format!("({})", r.roles.join(", ")) };
            let label = format!("{method}{} {}{roles}", r.pattern, r.access);
            if !parts.contains(&label) {
                parts.push(label);
            }
            if parts.len() == 8 {
                break;
            }
        }
        format!("- 기존 보안 설정의 경로 규칙: {}\n", sanitize_prose_cell(&parts.join(", ")))
    };
    let doc_09 = format!(
        "# 보안·권한 설계서\n\n\
         ## 1. 개요\n\n\
         - {doc_project} 의 인증, 역할별 권한, 민감정보 보호 및 감사 기록 원칙을 정의함\n\
         - 모든 보호 경로는 기본 거부 원칙을 따르며 서버 API 계층에서 역할과 대상 소유권을 함께 검증함\n\n\
         ## 2. 인증 체계와 접근 통제\n\n\
         - {auth_summary}\n\
         {access_line}\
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
            id_cell(sc.get("function").and_then(Value::as_str).unwrap_or(""), &known_ids),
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

    fn write_tree(root: &Path, files: &[(&str, String)]) {
        for (rel, body) in files {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn openapi_contracts_reach_draft_and_export_without_copying_values() {
        let dir = temp_dir("openapi-contracts");
        write_tree(&dir, &[
            ("a/routes.js", "router.get('/tasks/:key', listTasks);".into()),
            ("b/openapi.yaml", r#"
openapi: 3.1.0
security: &login [{ bearer: [] }]
paths:
  /tasks/{id}:
    parameters:
      - { in: path, name: id, schema: { $ref: '#/components/schemas/Identifier' } }
      - { $ref: '#/components/parameters/Locale' }
    get:
      summary: 작업 목록
      security: []
      parameters:
        - { in: query, name: active, required: true, schema: { type: boolean } }
        - { in: header, name: X-Locale, required: false, schema: { type: string } }
      responses:
        '200':
          content:
            application/json:
              schema:
                type: object
                required: [items]
                properties:
                  items: { type: array, items: { $ref: '#/components/schemas/Task' } }
                  pending: { type: array, items: { $ref: '#/components/schemas/Task' } }
        '404': { description: do-not-copy }
    delete:
      security: *login
      responses:
        '204': { description: done }
  /tasks:
    post:
      x-example-roles: [editor]
      requestBody: { $ref: '#/components/requestBodies/Create' }
      responses:
        '202': { $ref: '#/components/responses/Task' }
components:
  parameters:
    Locale: { in: header, name: X-Locale, required: true, schema: { type: string } }
  requestBodies:
    Create:
      required: false
      content:
        application/json:
          schema: { $ref: '#/components/schemas/Task' }
  responses:
    Task:
      content:
        application/json:
          schema: { $ref: '#/components/schemas/Task' }
  schemas:
    Identifier: { type: string, format: uuid }
    Task:
      type: object
      required: [id, name]
      properties:
        id: { $ref: '#/components/schemas/Identifier' }
        name: { type: [string, 'null'], example: do-not-copy }
        parent: { oneOf: [{ $ref: '#/components/schemas/Identifier' }, { type: 'null' }] }
        assignee:
          type: object
          required: [active]
          properties:
            active: { type: boolean }
            email: { type: string, format: email, nullable: true }
"#.into()),
        ]);
        let report = analyze_codebase(&dir);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(report.endpoints.len(), 3);
        let get = report.endpoints.iter().find(|e| e.method == "GET").unwrap();
        assert_eq!((get.handler.as_str(), get.path.as_str()), ("listTasks", "/tasks/{id}"));
        let saved = serde_json::to_string(&report).unwrap();
        assert!(!saved.contains("do-not-copy"));
        let report = serde_json::from_str(&saved).unwrap();
        let draft = draft_model(&synthesize_rebuild_design("작업", &report, &DocExtractResult::default()));
        let contract = |method| &draft["interfaces"].as_array().unwrap().iter().find(|i| i["method"] == method).unwrap()["contract"];
        let read = contract("GET");
        assert_eq!(read["auth"], "public");
        assert_eq!(read["params"].as_array().unwrap().len(), 3);
        assert_eq!(read["params"][0]["type"], "uuid");
        assert_eq!(read["params"][1]["required"], false);
        assert_eq!(read["params"][2]["in"], "query");
        assert!(read["response"][0].get("children").is_none());
        assert_eq!(read["response"][1]["name"], "item.id");
        assert_eq!(read["response"][4]["name"], "item.assignee");
        assert_eq!(read["response"][4]["children"][0]["name"], "active");
        assert_eq!(read["response"][4]["children"][0]["nullable"], false);
        assert_eq!(read["response"][5]["children"][3]["children"][1]["nullable"], true);
        assert_eq!(read["errors"][0]["status"], 404);
        assert_eq!(contract("DELETE")["auth"], "bearer");
        assert_eq!(contract("DELETE")["response"], json!([]));
        let create = contract("POST");
        assert_eq!(create["auth"], "bearer");
        assert_eq!(create["roles"], json!(["editor"]));
        assert_eq!(create["successStatus"], 202);
        assert_eq!(create["request"][1]["nullable"], true);
        assert_eq!(create["request"][1]["required"], true);
        assert_eq!(create["response"][2]["type"], "uuid");
        assert_eq!(create["response"][2]["nullable"], true);
        let spec = crate::design::spec::generate_bundle_from_model(&draft);
        let paths = &spec.openapi_json["paths"];
        assert!(paths["/tasks/{id}"]["delete"]["responses"]["204"].get("content").is_none());
        let lists = &paths["/tasks/{id}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]["properties"];
        for key in ["items", "pending"] {
            let assignee = &lists[key]["items"]["properties"]["assignee"];
            assert_eq!(assignee["required"], json!(["active"]));
            assert_eq!(assignee["properties"]["active"]["type"], "boolean");
            assert_eq!(assignee["properties"]["email"]["type"], json!(["string", "null"]));
        }
        assert_eq!(paths["/tasks"]["post"]["requestBody"]["required"], false);
        assert_eq!(paths["/tasks"]["post"]["responses"]["202"]["content"]["application/json"]["schema"]["properties"]["name"]["type"], json!(["string", "null"]));
    }

    #[test]
    fn openapi_reused_yaml_anchors_and_alternative_requests() {
        let mut doc = String::from(r#"
openapi: 3.1.0
security: &auth [{ bearer: [] }]
components:
  requestBodies:
    Create: &body
      content:
        application/json:
          schema:
            oneOf:
              - required: [kind, email]
                properties: { kind: { type: string }, email: { type: string } }
              - required: [kind, id]
                properties: { kind: { type: string }, id: { type: integer } }
  responses:
    Created: &created { description: created }
paths:
"#);
        // 공통 보안 선언과 본문을 반복해서 쓰는 명세도 경로만 읽는 방식으로 돌아가면 안 된다.
        for i in 0..40 {
            doc.push_str(&format!("  /tasks/{i}:\n    post:\n      security: *auth\n      requestBody: *body\n      responses: {{ '201': *created }}\n"));
        }
        let endpoints = extract_from_document("openapi.yml", &doc, 1).endpoints;
        assert_eq!(endpoints.len(), 40);
        for ep in endpoints {
            let contract = ep.contract.unwrap();
            assert_eq!(contract.public, Some(false));
            assert_eq!(contract.success_status, Some(201));
            let fields = contract.request.unwrap();
            assert_eq!(fields.len(), 3);
            assert!(fields.iter().all(|f| f["required"] == (f["name"] == "kind")));
        }
    }

    #[test]
    fn openapi_json_ignores_nonlocal_and_circular_refs_and_respects_stricter_access() {
        let spec = json!({
            "openapi": "3.0.3",
            "paths": {"/login": {"post": {
                "security": [{"bearer": []}],
                "parameters": [{"$ref":"file:///example"}, {"$ref":"#/components/loop"}],
                "responses": {"200": {"$ref": "https://example.org/schemas.json"}}
            }}},
            "components": {"loop": {"$ref":"#/components/loop"}}
        });
        let report = extract_from_document("openapi.json", &spec.to_string(), 1);
        let contract = report.endpoints[0].contract.as_ref().unwrap();
        assert!(contract.params.is_empty());
        assert_eq!(contract.response, Some(vec![]));
        assert_eq!(decide_access_with_contract(&[], "POST", "/login", Some(contract)).0, ApiAccess::Auth);
        let rule = AccessRule { pattern: "/**".into(), access: "인증 필요".into(), ..Default::default() };
        let public = OpenApiContract { public: Some(true), ..Default::default() };
        let (access, _, check) = decide_access_with_contract(&[rule], "GET", "/tasks", Some(&public));
        assert_eq!(access, ApiAccess::Auth);
        assert!(check);
    }

    #[test]
    fn combined_sources_keep_route_declarations_and_ignore_client_calls() {
        let dir = temp_dir("combined-sources");
        write_tree(&dir, &[
            ("backend/openapi.yaml", "openapi: 3.1.0\npaths:\n  /tasks/{id}:\n    delete:\n      summary: 작업 삭제\n".into()),
            ("backend/routes.ts", "api.post('/tasks', createTask);\nrouter.get(`/list`, async () => []);\napp.get('/health',\n  health);".into()),
            ("web/requests.ts", r#"
                await api.delete('/me/session').catch(onError);
                api.post(`/tasks/${segment(id)}/cancel`, { idempotencyKey });
                api.delete(`${base(id)}/files/${key}`, options);
            "#.into()),
        ]);
        let report = analyze_codebase(&dir);
        let routes: BTreeSet<_> = report.endpoints.iter().map(|ep| (ep.method.as_str(), ep.path.as_str())).collect();
        assert_eq!(routes, BTreeSet::from([("DELETE", "/tasks/{id}"), ("POST", "/tasks"), ("GET", "/list"), ("GET", "/health")]));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn combined_sources_read_sql_column_lists_and_preserve_tables_beyond_forty() {
        let dir = temp_dir("combined-sql");
        let mut sql = String::from(r#"
            CREATE TABLE audit.locks ();
            CREATE TABLE app.records (
                id uuid, amount numeric(10, 2), -- comma, )
                title text DEFAULT 'a,b);c',
                /* field, ( */ owner_id uuid
                  REFERENCES app.owners (id),
                CONSTRAINT amounts CHECK (amount > 0
                  AND title <> 'a''b'),
                PRIMARY KEY (id, owner_id)
            );
        "#);
        for i in 1..=44 {
            sql.push_str(&format!("CREATE TABLE app.items_{i} (id uuid);\n"));
        }
        write_tree(&dir, &[("db/initial.sql", sql)]);
        let report = analyze_codebase(&dir);
        assert_eq!(report.entities.len(), 46);
        let table = |name: &str| report.entities.iter().find(|item| item.table == name).unwrap();
        assert!(table("locks").columns.is_empty());
        assert_eq!(table("records").columns, ["id", "amount", "title", "owner_id"]);
        let draft = synthesize_rebuild_design("테이블 확인", &report, &DocExtractResult::default());
        let model = draft_model(&draft);
        let entities = list(&model, "entities");
        assert_eq!(entities.len(), 45);
        assert!(entities.iter().all(|item| item["table"] != "locks"));
        assert!(draft.warnings.iter().any(|w| w.contains("locks")));
        let _ = fs::remove_dir_all(dir);
    }

    /// 점검에서 쓴 레거시 주문 관리 시스템(Spring Boot 2.3 · Java 8 · MariaDB · Thymeleaf)을 줄인 것
    fn legacy_order_fixture(root: &Path) {
        let mut service = String::from(
            "package com.acme.order.service;\nimport org.springframework.mail.javamail.JavaMailSender;\nimport org.springframework.scheduling.annotation.Scheduled;\n@Service\npublic class OrderService {\n  // TODO: 페이지 크기를 설정으로 빼기\n  public List<Order> list(String status, int page) { return orders.findAll(); }\n  // TODO: 재고 확인 없이 주문을 받음(레거시 결함)\n  public Order create(Map<String, Object> body) { return orders.save(new Order()); }\n  // FIXME: 상태 전이 규칙이 코드 곳곳에 흩어져 있음\n  public Order changeStatus(Long id, String status) { return orders.save(get(id)); }\n  public void cancel(Long id) { orders.deleteById(id); }\n  @Scheduled(cron = \"0 0 2 * * *\")\n  public void exportDailyOrders() { /* 매일 새벽 2시 주문을 CSV 로 내보냄 */ }\n",
        );
        for n in 1..=30 {
            service.push_str(&format!("  // 레거시 할인 규칙 {n}: 등급과 금액 구간마다 다른 할인율(하드코딩)\n"));
        }
        service.push_str("}\n");
        write_tree(
            root,
            &[
                ("pom.xml", "<project>\n  <parent><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-parent</artifactId><version>2.3.12.RELEASE</version></parent>\n  <properties><java.version>1.8</java.version></properties>\n  <dependencies>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-web</artifactId></dependency>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-data-jpa</artifactId></dependency>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-thymeleaf</artifactId></dependency>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-security</artifactId></dependency>\n    <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-mail</artifactId></dependency>\n    <dependency><groupId>org.mariadb.jdbc</groupId><artifactId>mariadb-java-client</artifactId></dependency>\n  </dependencies>\n</project>\n".into()),
                ("src/main/resources/application.properties", "spring.datasource.url=${DB_URL:jdbc:mariadb://localhost:3306/orders}\nspring.datasource.username=${DB_USER:order}\nspring.datasource.password=${DB_PASSWORD}\nspring.mail.host=${SMTP_HOST:smtp.example.com}\norder.export.dir=${EXPORT_DIR:/var/legacy/export}\n".into()),
                ("src/main/resources/schema.sql", "CREATE TABLE customers (\n  id BIGINT PRIMARY KEY,\n  name VARCHAR(100) NOT NULL,\n  grade VARCHAR(20) NOT NULL\n);\nCREATE TABLE orders (\n  id BIGINT PRIMARY KEY,\n  customer_id BIGINT NOT NULL,\n  status VARCHAR(20) NOT NULL,\n  total_amount DECIMAL(12,2) NOT NULL\n);\nCREATE TABLE order_items (\n  id BIGINT PRIMARY KEY,\n  order_id BIGINT NOT NULL,\n  quantity INT NOT NULL\n);\n".into()),
                ("src/main/java/com/acme/order/config/SecurityConfig.java", "package com.acme.order.config;\nimport org.springframework.security.config.annotation.web.builders.HttpSecurity;\nimport org.springframework.security.config.annotation.web.configuration.WebSecurityConfigurerAdapter;\npublic class SecurityConfig extends WebSecurityConfigurerAdapter {\n  @Override protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests().antMatchers(\"/api/**\").authenticated().and().formLogin().loginPage(\"/login\");\n  }\n}\n".into()),
                ("src/main/java/com/acme/order/web/CustomerController.java", "@RestController\n@RequestMapping(\"/api/customers\")\npublic class CustomerController {\n  @GetMapping\n  public List<Customer> list() { return repo.findAll(); }\n  @GetMapping(\"/{id}\")\n  public Customer get(@PathVariable Long id) { return repo.findById(id).orElseThrow(); }\n}\n".into()),
                ("src/main/java/com/acme/order/web/OrderController.java", "@RestController\n@RequestMapping(\"/api/orders\")\npublic class OrderController {\n  @GetMapping\n  public List<Order> list() { return service.list(null, 0); }\n  @GetMapping(\"/{id}\")\n  public Order get(@PathVariable Long id) { return service.get(id); }\n  @PostMapping\n  public Order create(@RequestBody Map<String, Object> body) { return service.create(body); }\n  @PutMapping(\"/{id}/status\")\n  public Order changeStatus(@PathVariable Long id, @RequestBody Map<String, String> body) { return service.changeStatus(id, body.get(\"status\")); }\n  @DeleteMapping(\"/{id}\")\n  public void cancel(@PathVariable Long id) { service.cancel(id); }\n}\n".into()),
                ("src/main/java/com/acme/order/domain/Order.java", "package com.acme.order.domain;\nimport javax.persistence.*;\n@Entity\n@Table(name = \"orders\")\npublic class Order {\n  @Id @GeneratedValue private Long id;\n  @ManyToOne @JoinColumn(name = \"customer_id\") private Customer customer;\n  @Column(nullable = false) private String status; // RECEIVED, PAID, SHIPPED, CANCELED\n  @OneToMany(mappedBy = \"order\") private List<OrderItem> items;\n}\n".into()),
                ("src/main/java/com/acme/order/domain/OrderItem.java", "package com.acme.order.domain;\nimport javax.persistence.*;\n@Entity\n@Table(name = \"order_items\")\npublic class OrderItem {\n  @Id private Long id;\n  @ManyToOne @JoinColumn(name = \"order_id\") private Order order;\n  @Column(nullable = false) private Integer quantity;\n}\n".into()),
                ("src/main/java/com/acme/order/service/OrderService.java", service),
                ("src/test/java/com/acme/order/OrderServiceTest.java", "package com.acme.order;\npublic class OrderServiceTest { /* 비어 있는 시험 */ }\n".into()),
                ("src/main/resources/templates/order-list-page.html", "<!-- 주문 목록 화면 --><html><body><h1>주문 목록</h1></body></html>".into()),
                ("src/main/resources/templates/order-detail-page.html", "<html><body><h1>주문 상세</h1><button>주문 취소</button></body></html>".into()),
                ("src/main/resources/templates/customer-list-page.html", "<html><body><h1>고객 목록</h1></body></html>".into()),
                ("src/main/resources/templates/admin/order-dashboard-page.html", "<html><body><h1>주문 현황</h1></body></html>".into()),
                ("src/main/resources/templates/fragments/header.html", "<header>머리</header>".into()),
            ],
        );
    }

    #[test]
    fn reads_spring_build_config_security_ops_dependencies_and_empty_tests() {
        let dir = temp_dir("legacy-order");
        legacy_order_fixture(&dir);
        let rep = analyze_codebase(&dir);
        // 인증: 보안 설정을 읽고, 있는 인증을 '인증 신호 없음'으로 거꾸로 알리지 않는다
        assert!(rep.auth_signals.contains(&"Spring Security".to_string()) && rep.auth_signals.contains(&"폼 로그인(세션)".to_string()), "{:?}", rep.auth_signals);
        assert!(rep.access_rules.iter().any(|r| r.pattern == "/api/**" && r.access == "인증 필요" && r.line == 6), "{:?}", rep.access_rules);
        assert!(rep.access_rules.iter().any(|r| r.pattern == "/login" && r.access == "공개"));
        assert!(!rep.rebuild_risks.iter().any(|r| r.category == "인증/보안"), "{:?}", rep.rebuild_risks);
        // 연계는 의존성 좌표·import·설정으로 판정한다(본문 낱말 일부로 잡던 거짓 신호 없음)
        assert_eq!(rep.integrations, vec!["MariaDB".to_string(), "이메일/SMTP/SES".to_string()]);
        // 환경 변수는 위치·기본값과 함께
        assert_eq!(rep.env_vars, ["DB_PASSWORD", "DB_URL", "DB_USER", "EXPORT_DIR", "SMTP_HOST"]);
        let db_url = rep.ops_dependencies.iter().find(|o| o.kind == "환경 변수" && o.name == "DB_URL").unwrap();
        assert_eq!((db_url.file.as_str(), db_url.line), ("src/main/resources/application.properties", 1));
        assert!(db_url.detail.contains("jdbc:mariadb://localhost:3306/orders"), "{db_url:?}");
        assert_eq!(rep.ops_dependencies.iter().find(|o| o.name == "DB_PASSWORD").unwrap().detail, "기본값 없음");
        // 메일·서버 폴더·예약 작업은 운영 의존성 · 위험 · 결정 필요 질문으로 꺼낸다
        assert!(rep.ops_dependencies.iter().any(|o| o.kind == "메일" && o.detail.starts_with("spring.mail.host=") && o.line == 4));
        assert!(rep.ops_dependencies.iter().any(|o| o.kind == "파일 경로" && o.name == "order.export.dir" && o.detail.contains("/var/legacy/export")));
        assert_eq!(rep.scheduled_jobs.len(), 1);
        assert_eq!((rep.scheduled_jobs[0].name.as_str(), rep.scheduled_jobs[0].when.as_str(), rep.scheduled_jobs[0].schedule.as_str()), ("exportDailyOrders", "매일 02:00", "0 0 2 * * *"));
        assert_eq!(rep.rebuild_risks.iter().filter(|r| r.category == "운영 의존성" && r.severity == "P1").count(), 3, "{:?}", rep.rebuild_risks);
        assert!(rep.open_questions.iter().any(|q| q.starts_with("목표 스택") && q.contains("MariaDB")), "{:?}", rep.open_questions);
        // 결정 질문은 고객이 보는 결정 사항 표로 간다: 메서드 이름·설정 키·원래 식 없이 번호(하나면 번호 없이)와 사람이 읽는 주기만
        assert!(rep.open_questions.contains(&"기존 예약 작업(매일 02:00)의 새 시스템 실행 방법을 정해야 합니다".to_string()), "{:?}", rep.open_questions);
        assert!(rep.open_questions.iter().any(|q| q.contains("메일")) && rep.open_questions.contains(&"기존 서버 폴더 설정의 새 위치(파일 저장소 등)를 정해야 합니다".to_string()), "{:?}", rep.open_questions);
        assert!(!rep.open_questions.iter().any(|q| q.contains("exportDailyOrders") || q.contains("order.export.dir") || q.contains("0 0 2")), "{:?}", rep.open_questions);
        // 레거시 스택과 지원 종료
        let boot = rep.stack.iter().find(|s| s.name == "Spring Boot").unwrap();
        assert_eq!((boot.version.as_str(), boot.support.as_str(), boot.file.as_str()), ("2.3.12.RELEASE", "지원 종료", "pom.xml"));
        assert!(rep.stack.iter().any(|s| s.kind == "언어" && s.name == "Java" && s.version == "1.8" && s.support == "확인 필요"));
        assert!(rep.stack.iter().any(|s| s.kind == "빌드 도구" && s.name == "Maven"));
        assert!(rep.stack.iter().any(|s| s.kind == "데이터베이스" && s.name == "MariaDB"));
        assert!(rep.stack.iter().any(|s| s.kind == "템플릿" && s.name == "Thymeleaf"));
        assert!(rep.rebuild_risks.iter().any(|r| r.severity == "P1" && r.category == "지원 종료 버전" && r.recommendation.contains("javax.*")));
        assert_eq!(rep.upgrade_items.iter().filter(|u| u.text == "javax.persistence").count(), 2);
        // 빈 시험 클래스는 '시험 있음'으로 세지 않는다
        assert_eq!((rep.test_files.len(), rep.test_cases, rep.empty_test_files.len()), (1, 0, 1));
        assert!(rep.rebuild_risks.iter().any(|r| r.severity == "P1" && r.category == "테스트 부재" && r.detail.contains("빈 시험 파일 1개")));
        // TODO·FIXME 는 개수와 상관없이 위치와 함께, 규칙 후보는 되풀이를 한 건으로
        assert_eq!(rep.debt_items.len(), 3);
        assert!(rep.debt_items.iter().any(|d| d.kind == "FIXME" && d.line == 10 && d.text.contains("상태 전이")));
        let discount = rep.rule_candidates.iter().find(|f| f.kind == "규칙 주석").unwrap();
        assert_eq!(discount.count, 30, "{discount:?}");
        assert!(discount.symbol.is_empty(), "한 줄짜리 메서드가 끝난 뒤의 주석은 그 메서드 것이 아니다: {discount:?}");
        assert!(rep.rule_candidates.iter().any(|f| f.kind == "물리 삭제" && f.symbol == "cancel"));
        assert!(rep.rule_candidates.iter().any(|f| f.kind == "상태 값" && f.text == "status: RECEIVED, PAID, SHIPPED, CANCELED"));
        assert!(rep.rule_candidates.iter().any(|f| f.kind == "예약 작업" && f.symbol == "exportDailyOrders"));
        // 화면: 꼬리(-page)를 낱말 경계에서 떼고, 머리 조각은 화면이 아니다
        let routes: BTreeSet<&str> = rep.screens.iter().map(|s| s.route.as_str()).collect();
        assert_eq!(routes, BTreeSet::from(["/admin/order-dashboard", "/customer-list", "/order-detail", "/order-list"]));
        assert!(rep.screens.iter().any(|s| s.route == "/admin/order-dashboard" && s.app_group == "admin" && s.title == "주문 현황"));
        // 도메인: 화면은 기존 도메인에 붙고 자식 테이블은 부모로(가짜 도메인 없음)
        let names: Vec<&str> = rep.domains.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["orders", "customers"], "{:?}", rep.domains);
        let orders = &rep.domains[0];
        assert_eq!((orders.label.as_str(), orders.endpoints, orders.entities, orders.screens), ("주문", 5, 2, 3));
        assert_eq!(rep.domains[1].label, "고객");
        // JPA 클래스 이름 + DDL 컬럼
        let item = rep.entities.iter().find(|e| e.table == "order_items").unwrap();
        assert_eq!(item.name, "OrderItem");
        assert_eq!(item.columns, ["id", "order_id", "quantity"]);
        // 동작 이름을 정할 처리 메서드
        assert_eq!(rep.endpoints.iter().find(|e| e.method == "DELETE").unwrap().handler, "cancel");
        assert_eq!(rep.endpoints.iter().find(|e| e.method == "PUT").unwrap().handler, "changeStatus");
        assert!(!rep.partial && rep.skipped.iter().all(|g| !g.affects_result), "{:?}", rep.skipped);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_named_scheduled_jobs_stay_separate_and_keep_the_cron_zone() {
        let dir = temp_dir("sched-same-name");
        write_tree(
            &dir,
            &[
                ("jobs/cleanup.js", "const cron = require('node-cron');\ncron.schedule('*/5 * * * *', () => purge());\ncron.schedule('0 3 * * *', () => vacuum());\n".into()),
                ("src/main/java/com/acme/jobs/ReportJob.java", "public class ReportJob {\n  @Scheduled(cron = \"0 0 6 * * *\", zone = \"UTC\")\n  public void run() { }\n}\n".into()),
                ("src/main/java/com/acme/jobs/StockJob.java", "public class StockJob {\n  @Scheduled(cron = \"0 0 1 * * *\")\n  public void run() { }\n}\n".into()),
                ("src/main/resources/application.properties", "spring.datasource.url=${DB_URL:jdbc:mysql://order:s3cret@db:3306/orders}\nreport.base=${REPORT_BASE:https://reports.example.com/base}\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        assert_eq!(rep.scheduled_jobs.len(), 4, "{:?}", rep.scheduled_jobs);
        // 이름이 평범한 설정(DB_URL)이라도 값에 든 비밀번호는 분석 결과(설계 원본의 내부 메모로 간다)에 남기지 않는다
        let env = |n: &str| rep.ops_dependencies.iter().find(|o| o.kind == "환경 변수" && o.name == n).map(|o| o.detail.clone()).unwrap_or_default();
        assert_eq!((env("DB_URL").as_str(), env("REPORT_BASE").as_str()), ("기본값 (값 숨김)", "기본값 https://reports.example.com/base"));
        assert!(!serde_json::to_string(&rep).unwrap().contains("s3cret"));
        // 이름이 같은 작업을 하나로 합치지 않는다(합치면 나머지 일정이 새 인프라에서 빠진다)
        let jobs: Vec<(&str, &str)> = rep.ops_dependencies.iter().filter(|o| o.kind == "예약 작업").map(|o| (o.name.as_str(), o.detail.as_str())).collect();
        assert_eq!(
            jobs,
            [("cleanup.cron 작업", "5분마다 (*/5 * * * *)"), ("cleanup.cron 작업 2", "매일 03:00 (0 3 * * *)"), ("ReportJob.run", "매일 06:00 (0 0 6 * * *, zone=UTC)"), ("StockJob.run", "매일 01:00 (0 0 1 * * *)")],
            "{jobs:?}"
        );
        // 새 인프라: 작업마다 일정 하나, 기존 코드가 정한 시간대(UTC)는 그대로
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("dup-jobs"));
        let schedules: Vec<(String, String, String)> = b
            .local_aws
            .resources
            .iter()
            .filter(|r| r.service == "scheduler")
            .map(|r| (r.config["job"].clone(), r.config["scheduleExpression"].clone(), r.config["timezone"].clone()))
            .collect();
        assert_eq!(schedules.len(), 4, "{schedules:?}");
        assert!(schedules.contains(&("ReportJob.run".into(), "cron(0 6 * * ? *)".into(), "UTC".into())) && schedules.contains(&("cleanup.cron 작업".into(), "cron(0/5 * * * ? *)".into(), "Asia/Seoul".into())), "{schedules:?}");
        assert!(b.ops_coverage.iter().filter(|c| c.kind == "예약 작업").all(|c| c.status == "대응") && b.ops_coverage.iter().filter(|c| c.kind == "예약 작업").count() == 4, "{:?}", b.ops_coverage);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scans_nested_infra_packages_jsp_and_mybatis_and_reports_what_it_skipped() {
        let dir = temp_dir("scan-scope");
        write_tree(
            &dir,
            &[
                ("pom.xml", "<project><dependencies><dependency><artifactId>mybatis-spring-boot-starter</artifactId></dependency></dependencies></project>".into()),
                ("src/main/java/com/acme/order/infra/web/InfraOrderController.java", "@RestController\n@RequestMapping(\"/api/infra-orders\")\npublic class InfraOrderController {\n  @PostMapping\n  public void place() {}\n}\n".into()),
                ("src/main/java/com/acme/order/design/DesignController.java", "@RestController\n@RequestMapping(\"/api/designs\")\npublic class DesignController {\n  @GetMapping\n  public void list() {}\n}\n".into()),
                ("src/main/webapp/WEB-INF/views/order/list.jsp", "<%@ page contentType=\"text/html\" %><html><head><title>주문 목록</title></head></html>".into()),
                ("src/main/webapp/WEB-INF/views/common/header.jsp", "<div>머리</div>".into()),
                ("src/main/resources/mapper/OrderMapper.xml", "<mapper namespace=\"x\">\n<select id=\"list\">SELECT * FROM orders o JOIN order_items i ON i.order_id = o.id</select>\n<insert id=\"add\">INSERT INTO orders (id, status) VALUES (#{id}, #{status})</insert>\n</mapper>\n".into()),
                ("infra/app.js", "app.get('/api/should-not-scan', h);".into()),
                ("module-a/pom.xml", "<project></project>".into()),
                ("module-a/target/classes/templates/stale-page.html", "<h1>빌드 산출물</h1>".into()),
                ("src/main/resources/static/js/vendor.min.js", "app.get('/api/min', h);".into()),
                ("legacy/Report.scala", "object Report".into()),
                ("src/main/java/com/acme/Big.java", "// big\n".repeat(80_000)),
                ("src/main/resources/application.properties", "spring.datasource.url=jdbc:oracle:thin:@db:1521:ORCL\n".into()),
            ],
        );
        let rep = analyze_codebase_with(&dir, ScanLimits { max_files: 50, max_file_bytes: 512 * 1024, max_depth: 16 });
        let eps: BTreeSet<(String, String)> = rep.endpoints.iter().map(|e| (e.method.clone(), e.path.clone())).collect();
        assert!(eps.contains(&("POST".into(), "/api/infra-orders".into())) && eps.contains(&("GET".into(), "/api/designs".into())), "{eps:?}");
        assert!(!eps.iter().any(|(_, p)| p == "/api/should-not-scan" || p == "/api/min"), "{eps:?}");
        assert_eq!(rep.screens.len(), 1, "{:?}", rep.screens);
        assert_eq!((rep.screens[0].route.as_str(), rep.screens[0].title.as_str()), ("/order/list", "주문 목록"));
        assert!(rep.languages.contains_key("JSP") && rep.languages.contains_key("SQL 매퍼(XML)"), "{:?}", rep.languages);
        let orders = rep.entities.iter().find(|e| e.table == "orders").unwrap();
        assert_eq!(orders.columns, ["id", "status"]);
        assert!(rep.entities.iter().any(|e| e.table == "order_items"));
        assert!(rep.stack.iter().any(|s| s.kind == "템플릿" && s.name == "JSP"));
        assert!(rep.integrations.contains(&"Oracle".to_string()));
        let reason = |needle: &str| rep.skipped.iter().find(|g| g.reason.contains(needle)).unwrap_or_else(|| panic!("{needle}: {:?}", rep.skipped));
        assert_eq!((reason("크기 상한(512KB)을 넘어").count, reason("크기 상한(512KB)을 넘어").affects_result), (1, true));
        assert_eq!(reason("크기 상한(512KB)을 넘어").examples, ["src/main/java/com/acme/Big.java"]);
        assert_eq!(reason(".scala").count, 1);
        let excluded = reason("빌드 산출물");
        assert!(!excluded.affects_result && excluded.examples.contains(&"infra/".to_string()) && excluded.examples.contains(&"module-a/target/".to_string()), "{excluded:?}");
        assert!(rep.partial);
        assert!(rep.debt_notes.iter().any(|n| n.starts_with("부분 분석")));

        // 파일 수 상한에 걸리면 건너뛴 수를 세고 부분 분석으로 알린다
        let capped = analyze_codebase_with(&dir, ScanLimits { max_files: 2, max_file_bytes: 512 * 1024, max_depth: 16 });
        let over = capped.skipped.iter().find(|g| g.reason.contains("파일 수 상한(2개)")).unwrap();
        assert!(over.count >= 5 && over.affects_result && capped.partial, "{over:?}");
        assert_eq!(capped.files_scanned, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn integration_signals_come_from_dependencies_and_imports_not_word_fragments() {
        let dir = temp_dir("no-false-signal");
        write_tree(
            &dir,
            &[
                ("src/app.js", "// this uses responses and processes, see classes\nconst sqsLike = 1; const toss = 'coin';\napp.get('/api/users', list);\n".into()),
                ("src/mail.js", "import nodemailer from 'nodemailer';\nimport { S3Client } from '@aws-sdk/client-s3';\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        assert_eq!(rep.integrations, vec!["S3/파일 저장소".to_string(), "이메일/SMTP/SES".to_string()]);
        assert!(rep.ops_dependencies.iter().any(|o| o.kind == "메일" && o.file == "src/mail.js" && o.line == 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_screens_actions_and_schedules_in_plain_korean() {
        assert_eq!(strip_screen_suffix("order-list-page"), "order-list");
        assert_eq!(strip_screen_suffix("OrderListPage"), "OrderList");
        assert_eq!(strip_screen_suffix("customer_view"), "customer");
        assert_eq!(strip_screen_suffix("homepage"), "homepage");
        assert_eq!(strip_screen_suffix("preview"), "preview");
        assert_eq!(describe_endpoint_kr("PUT", "/api/orders/{id}/status", "changeStatus"), "주문 상태 변경");
        assert_eq!(describe_endpoint_kr("DELETE", "/api/orders/{id}", "cancel"), "주문 취소");
        assert_eq!(describe_endpoint_kr("GET", "/api/customers", "list"), "고객 목록 조회");
        assert_eq!(describe_endpoint_kr("GET", "/articles/{slug}/comments", ""), "게시글 댓글 목록 조회");
        assert_eq!(describe_endpoint_kr("GET", "/api/admin/audit-logs", ""), "관리자 감사 기록 목록 조회");
        assert_eq!(describe_endpoint_kr("GET", "/api/health", ""), "서비스 상태 점검 조회");
        assert_eq!(kr_label("cart").as_deref(), Some("장바구니"));
        assert_eq!(kr_label("orders").as_deref(), Some("주문"));
        assert_eq!(kr_label("order_items").as_deref(), Some("주문 품목"));
        assert_eq!(kr_label("zzz-unknown"), None);
        assert_eq!(describe_cron("0 0 2 * * *"), "매일 02:00");
        assert_eq!(describe_cron("0 30 9 * * MON-FRI"), "매주 평일 09:30");
        assert_eq!(describe_cron("*/5 * * * *"), "5분마다");
        assert_eq!(describe_cron("0 0 1 * *"), "매월 1일 00:00");
        assert!(!is_utility_endpoint("/api/orders/{id}/status") && is_utility_endpoint("/api/status") && is_utility_endpoint("/healthz"));
        assert_eq!(java_major("1.8"), Some(8));
        assert_eq!(java_major("VERSION_11"), Some(11));
        assert_eq!(java_major("${java.version}"), None);
        // 서버 폴더 설정 값(기본값이 든 자리표시자 포함)만 파일 경로로 본다
        assert_eq!(path_value("${EXPORT_DIR:/var/legacy/export}").as_deref(), Some("/var/legacy/export"));
        assert_eq!(path_value("./uploads").as_deref(), Some("./uploads"));
        assert_eq!(path_value("C:\\legacy\\export").as_deref(), Some("C:\\legacy\\export"));
        assert_eq!(path_value("/api"), None);
        assert_eq!(path_value("classpath:/templates/"), None);
        assert_eq!(path_value("jdbc:mariadb://localhost:3306/orders"), None);
        assert!(!is_dir_key("server.servlet.context-path") && is_dir_key("order.export.dir") && !is_dir_key("spring.mvc.static-path-pattern"));
    }

    #[test]
    fn draft_keeps_each_legacy_screen_marks_stack_as_proposal_and_keeps_source_paths_internal() {
        let dir = temp_dir("draft-legacy-order");
        legacy_order_fixture(&dir.join("asis"));
        let rep = analyze_codebase(&dir.join("asis"));
        let draft = synthesize_rebuild_design("주문 관리 리빌드", &rep, &DocExtractResult::default());
        let proj = dir.join("proj");
        for f in &draft.files {
            let full = proj.join(&f.path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, &f.content).unwrap();
        }
        let report = check::check(&proj.join("design"), check::Options { work: true });
        assert!(report.passed(), "{:#?}", report.errors);
        let model: Value = serde_json::from_str(&fs::read_to_string(proj.join("design/model.json")).unwrap()).unwrap();
        let screens = model["screens"].as_array().unwrap();
        // 분석한 화면 4개(관리자 1개)가 초안에 하나씩 있다. 고정된 두 칸 계획은 없다
        let titles: BTreeSet<&str> = screens.iter().map(|s| s["title"].as_str().unwrap()).collect();
        assert_eq!(titles, BTreeSet::from(["고객 목록", "주문 목록", "주문 상세", "주문 현황"]));
        assert!(screens.iter().any(|s| s["app"] == "admin" && s["title"] == "주문 현황" && !s["elements"].as_array().unwrap().is_empty()));
        // 앱마다 목록 화면이 먼저(시연은 첫 화면에서 시작한다)
        let order: Vec<&str> = screens.iter().map(|s| s["title"].as_str().unwrap()).collect();
        assert_eq!(order, ["고객 목록", "주문 목록", "주문 상세", "주문 현황"]);
        let detail = screens.iter().find(|s| s["title"] == "주문 상세").unwrap();
        let labels: Vec<&str> = detail["elements"].as_array().unwrap().iter().map(|e| e["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["주문 상세 조회", "주문 상태 변경", "주문 취소"]);
        // 회의용(내부 메모를 뺀) 원본에는 소스 경로·내부 낱말이 없고, 내부용에는 남는다
        let external = serde_json::to_string(&check::strip_internal(&model)).unwrap();
        for bad in ["src/main", "templates/", ".java", "역공학", "정적 분석", "asIsSource", "장바구니", "Customers"] {
            assert!(!external.contains(bad), "회의용 원본에 '{bad}'");
        }
        assert!(screens.iter().any(|s| s["internal"]["asIsSource"] == "src/main/resources/templates/order-list-page.html"));
        assert_eq!(model["interfaces"][0]["asIs"]["internal"]["file"], "src/main/java/com/acme/order/web/CustomerController.java");
        assert_eq!(model["requirements"][0]["source"], "기존 시스템 고객 기능");
        // 프로젝트 누출 검사 목록(feedev.json)에 리빌드 낱말과 소스 경로 식이 들어간다
        let cfg: Value = serde_json::from_str(&fs::read_to_string(proj.join("design/feedev.json")).unwrap()).unwrap();
        let leaks: Vec<&str> = cfg["leaks"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(leaks.contains(&"역공학") && leaks.contains(&"정적 분석") && leaks.contains(&SOURCE_PATH_LEAK));
        // 목표 스택은 제안으로 표시하고 확인 질문을 남긴다
        assert_eq!(model["infra"]["services"][0]["runtimeStatus"], "제안");
        assert_eq!(model["infra"]["services"][0]["legacyRuntime"], "Spring Boot 2.3.12.RELEASE · Java 1.8");
        assert_eq!(model["infra"]["datastores"][0]["legacyEngine"], "MariaDB");
        let rules = model["rules"].as_array().unwrap();
        let stack_rule = rules.iter().find(|r| r["id"] == "RL-SY-02").unwrap();
        assert!(stack_rule["status"] == "기본안" && stack_rule["ask"].as_str().unwrap().starts_with("목표 스택 확인"));
        assert!(model["resources"].as_array().unwrap().iter().any(|r| r["id"] == "db" && r["sub"] == "관계형 데이터베이스(확정 전)"));
        // 동작 조건은 규칙 후보마다(같은 문장을 되풀이하지 않는다)
        let an_rules: Vec<&str> = rules.iter().filter(|r| r["id"].as_str().unwrap().starts_with("RL-AN-")).map(|r| r["text"].as_str().unwrap()).collect();
        assert_eq!(an_rules.len(), BTreeSet::from_iter(an_rules.iter()).len());
        assert!(an_rules.iter().any(|t| t.contains("물리 삭제")) && an_rules.iter().any(|t| t.contains("RECEIVED, PAID")), "{an_rules:?}");
        assert!(rules.iter().any(|r| r["id"] == "RL-SY-03" && r["text"].as_str().unwrap().contains("매일 02:00")));
        let cancel = model["screens"].as_array().unwrap().iter().flat_map(|s| s["elements"].as_array().unwrap()).find(|e| e["label"] == "주문 취소").unwrap();
        assert!(cancel["rules"].as_array().unwrap().iter().any(|r| r == "RL-AN-01"), "{cancel}");
        // 문서: 07 의 번호 칸, 01 의 결정 사항(목표 스택·예약 작업)
        let doc07 = fs::read_to_string(proj.join("design/docs/07-데이터-설계서.md")).unwrap();
        assert!(doc07.contains("| ENT-AN-01 |") && !doc07.contains("| 관련 항목 |"), "{doc07}");
        let doc01 = fs::read_to_string(proj.join("design/docs/01-설계-개요.md")).unwrap();
        assert!(doc01.contains("목표 스택(실행 환경·데이터베이스)") && doc01.contains("기존 기술 스택: Java 1.8"), "{doc01}");
        // 결정 사항 표(회의용 보기에 나감)에는 번호와 사람이 읽는 주기만 적고, 메서드 이름·설정 키·원래 식·위치는 4장의 내부 메모에만 둔다
        let meeting01 = crate::design::prose::strip_internal_blocks(&doc01, false);
        assert!(meeting01.contains("기존 예약 작업(매일 02:00)의 새 시스템 실행 방법을 정해야 합니다") && meeting01.contains("기존 서버 폴더 설정의 새 위치(파일 저장소 등)를 정해야 합니다"), "{meeting01}");
        for code in ["exportDailyOrders", "order.export.dir", "0 0 2 * * *", "OrderService"] {
            assert!(!meeting01.contains(code), "회의용 01 문서에 '{code}': {meeting01}");
        }
        assert!(doc01.contains("- 결정 사항의 기존 예약 작업: exportDailyOrders · src/main/java/com/acme/order/service/OrderService.java:"), "{doc01}");
        assert!(doc01.contains("- 결정 사항의 기존 서버 폴더 설정: order.export.dir · src/main/resources/application.properties:5"), "{doc01}");
        let doc02 = fs::read_to_string(proj.join("design/docs/02-요구사항-정의서.md")).unwrap();
        assert!(!doc02.contains("역공학"));
        // 시연 화면에는 API 경로를 넣지 않는다
        for f in draft.files.iter().filter(|f| f.path.starts_with("design/screens/")) {
            assert!(!f.content.contains("/api/"), "{}", f.path);
        }

        // 인프라: 실행 환경·DB 엔진을 제안으로, 옮길 운영 의존성(메일·예약 작업·서버 폴더·환경 변수·다른 DB 엔진)마다 대응 리소스·이관 계획
        let infra_bundle = crate::design::infra::generate_bundle_from_model(&model);
        let cov = |kind: &str| infra_bundle.ops_coverage.iter().find(|c| c.kind == kind).map(|c| c.status.clone()).unwrap_or_default();
        assert_eq!(cov("메일"), "대응");
        assert_eq!(cov("예약 작업"), "대응");
        assert_eq!(cov("파일 경로"), "대응");
        assert_eq!(cov("데이터베이스"), "대응");
        assert_eq!(cov("환경 변수"), "대응");
        assert!(infra_bundle.audit.passed && !infra_bundle.audit.summary.contains("빠짐"), "{}", infra_bundle.audit.summary);
        assert!(!infra_bundle.audit.findings.iter().any(|f| f.rule == "IAC-OPS-01") && infra_bundle.audit.findings.iter().any(|f| f.rule == "IAC-STACK-01") && infra_bundle.audit.findings.iter().any(|f| f.rule == "IAC-MIG-01"));
        assert!(infra_bundle.files.iter().any(|f| f.path == "infra/terraform/ops.tf" && f.content.contains("schedule_expression          = \"cron(0 2 * * ? *)\"")));
        assert!(infra_bundle.files.iter().any(|f| f.path == "infra/migration/README.md") && infra_bundle.files.iter().any(|f| f.path == "infra/migration/pgloader.load"));
        // 'AS-IS 동작 고정' 태스크의 맥락이 될 기존 시험·업무 규칙 후보는 내부 메모에 남는다
        assert_eq!(model["internal"]["legacyTests"]["emptyFiles"].as_array().map(Vec::len), Some(1), "{}", model["internal"]);
        assert!(model["internal"]["ruleCandidates"].as_array().is_some_and(|a| a.iter().any(|c| c["kind"] == "물리 삭제")), "{}", model["internal"]);
        let db = &infra_bundle.spec.datastores[0];
        assert_eq!((db.engine.as_str(), db.kind_status.as_str(), db.legacy_engine.as_str()), ("PostgreSQL 16", "제안", "MariaDB"));
        assert!(infra_bundle.files.iter().any(|f| f.path == "Dockerfile" && f.content.contains("확정 전 제안 값")));
        // 개발환경: 레거시 환경 변수 이름을 옮기고, DB 엔진이 다르면 알린다
        let dev = crate::design::devenv::generate_bundle_from_model(&model, false);
        let env = dev.files.iter().find(|f| f.path == ".env.example").unwrap();
        assert!(env.content.contains("\nSMTP_HOST=\n") && env.content.contains("DB_PASSWORD — 기존") && env.content.contains("비밀값"), "{}", env.content);
        assert!(dev.notes.iter().any(|n| n.contains("MariaDB") && n.contains("PostgreSQL")), "{:?}", dev.notes);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_legacy_screens_are_not_dropped_silently() {
        let dir = temp_dir("many-screens");
        let mut files: Vec<(&str, String)> = vec![("src/routes.js", "app.get('/api/orders', list);\napp.post('/api/orders', create);\n".into())];
        let names: Vec<String> = (1..=70).map(|n| format!("src/main/resources/templates/report-{n:02}-page.html")).collect();
        for n in &names {
            files.push((n.as_str(), "<h1>보고서</h1>".into()));
        }
        write_tree(&dir.join("asis"), &files);
        let rep = analyze_codebase(&dir.join("asis"));
        assert_eq!(rep.screens.len(), 70);
        let draft = synthesize_rebuild_design("보고서", &rep, &DocExtractResult::default());
        let proj = dir.join("proj");
        for f in &draft.files {
            let full = proj.join(&f.path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, &f.content).unwrap();
        }
        let report = check::check(&proj.join("design"), check::Options { work: true });
        assert!(report.passed(), "{:#?}", report.errors);
        let model: Value = serde_json::from_str(&fs::read_to_string(proj.join("design/model.json")).unwrap()).unwrap();
        let planned = model["planned"].as_array().unwrap();
        let rest = planned.iter().find(|p| p["title"].as_str().unwrap_or("").starts_with("나머지 기존 화면")).expect("남은 화면 묶음");
        let from_legacy = |v: &Value| v["internal"]["asIsSource"].as_str().is_some_and(|f| f.contains("report-"));
        let shown = model["screens"].as_array().unwrap().iter().filter(|v| from_legacy(v)).count() + planned.iter().filter(|v| from_legacy(v)).count();
        let counted: usize = rest["title"].as_str().unwrap().trim_start_matches("나머지 기존 화면 ").trim_end_matches("개").parse().unwrap();
        assert_eq!(shown + counted, 70, "화면 {shown}개 + 묶음 {counted}개");
        assert_eq!(rest["status"], "보류");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 초안 파일을 폴더에 쓰고 검사를 통과하는지 본 뒤 원본을 돌려준다
    fn write_checked(proj: &Path, draft: &SynthesizedDraft) -> Value {
        let _ = fs::remove_dir_all(proj.join("design"));
        for f in &draft.files {
            let full = proj.join(&f.path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, &f.content).unwrap();
        }
        let report = check::check(&proj.join("design"), check::Options { work: true });
        assert!(report.passed(), "{:#?}", report.errors);
        serde_json::from_str(&fs::read_to_string(proj.join("design/model.json")).unwrap()).unwrap()
    }

    #[test]
    fn every_legacy_api_becomes_an_interface_and_requirements_link_by_meaning_under_the_legacy_security_rules() {
        let dir = temp_dir("draft-links");
        legacy_order_fixture(&dir.join("asis"));
        let rep = analyze_codebase(&dir.join("asis"));
        let rfp = "# 요구사항\n- 고객 목록을 조회할 수 있어야 한다\n- 관리자는 주문 상태를 변경할 수 있어야 한다\n- 사용자는 주문을 취소할 수 있어야 한다\n- 시스템은 매월 정산 보고서를 메일로 보낸다\n";
        let ext = extract_from_document("rfp.md", rfp, 1);
        assert_eq!(ext.requirements.len(), 4);
        let draft = synthesize_rebuild_design("주문 관리 리빌드", &rep, &ext);
        let model = write_checked(&dir.join("proj"), &draft);
        let ifaces = model["interfaces"].as_array().unwrap();
        // 기존 API 7건이 모두 인터페이스로 옮겨진다(요구사항 수에 묶이지 않음)
        let as_is: BTreeSet<String> = ifaces.iter().filter_map(|i| i.get("asIs")).map(|a| format!("{} {}", a["method"].as_str().unwrap(), a["path"].as_str().unwrap())).collect();
        for want in ["GET /api/customers", "GET /api/customers/{id}", "GET /api/orders", "GET /api/orders/{id}", "POST /api/orders", "PUT /api/orders/{id}/status", "DELETE /api/orders/{id}"] {
            assert!(as_is.contains(want), "{want} 이 빠짐: {as_is:?}");
        }
        // 요구사항은 뜻(도메인·동작)이 맞는 API 에 이어진다(자리 순서가 아님)
        let reqs = model["requirements"].as_array().unwrap();
        let rq_of = |text: &str| reqs.iter().find(|r| r["text"].as_str().unwrap().contains(text)).unwrap_or_else(|| panic!("{text}: {reqs:?}"))["id"].as_str().unwrap().to_string();
        let fns_with = |rq: &str| model["functions"].as_array().unwrap().iter().filter(|f| f["requirements"].as_array().unwrap().iter().any(|r| r == rq)).map(|f| f["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let path_of = |fid: &str| ifaces.iter().find(|i| i["function"] == fid).map(|i| format!("{} {}", i["method"].as_str().unwrap(), i["path"].as_str().unwrap())).unwrap();
        assert_eq!(fns_with(&rq_of("주문 상태를 변경")).iter().map(|f| path_of(f)).collect::<Vec<_>>(), ["PUT /api/orders/{id}/status"]);
        assert_eq!(fns_with(&rq_of("주문을 취소")).iter().map(|f| path_of(f)).collect::<Vec<_>>(), ["DELETE /api/orders/{id}"]);
        assert_eq!(fns_with(&rq_of("고객 목록")).iter().map(|f| path_of(f)).collect::<Vec<_>>(), ["GET /api/customers"]);
        // 자료의 요구사항이 없는 API 는 API 에서 지은 요구사항을 받는다
        let detail_fn = ifaces.iter().find(|i| i["method"] == "GET" && i["path"] == "/api/orders/{id}").unwrap()["function"].as_str().unwrap().to_string();
        let detail_rq = model["functions"].as_array().unwrap().iter().find(|f| f["id"] == detail_fn.as_str()).unwrap()["requirements"][0].as_str().unwrap().to_string();
        assert_eq!(reqs.iter().find(|r| r["id"] == detail_rq.as_str()).unwrap()["source"], "기존 시스템 주문 기능");
        // 잇지 못한 요구사항은 새 API 자리(/api/new/…)와 '연결 확인 필요'
        let report_rq = rq_of("정산 보고서");
        let report_fns = fns_with(&report_rq);
        assert_eq!(report_fns.len(), 1);
        assert!(path_of(&report_fns[0]).contains("/api/new/"), "{}", path_of(&report_fns[0]));
        assert!(reqs.iter().find(|r| r["id"] == report_rq.as_str()).unwrap()["internal"]["note"].as_str().unwrap().contains("연결 확인 필요"));
        assert!(draft.warnings.iter().any(|w| w.contains("맞는 기존 API 를 찾지 못해")), "{:?}", draft.warnings);
        // 보안 설정(/api/** 인증 필요)대로: 공개 API 가 없고, 접근 기준 확인 질문도 필요 없다
        assert!(ifaces.iter().all(|i| i["contract"]["auth"] == "bearer"), "공개 API 가 생기면 안 됨");
        assert!(model["actions"].as_array().unwrap().iter().all(|a| !a["access"].as_str().unwrap().contains("공개")));
        assert!(!model["rules"].as_array().unwrap().iter().any(|r| r["name"] == "API 접근 기준 확인"));
        assert!(ifaces.iter().all(|i| i["internal"]["note"].as_str().unwrap().contains("/api/** 인증 필요")), "접근 기준의 근거가 내부 메모에 남아야 함");
        // 경로 값은 코드 선언(@PathVariable Long id)대로 숫자 타입과 숫자 예시(실호출이 'EX-001' 로 형식 오류가 나지 않게)
        let detail = ifaces.iter().find(|i| i["path"] == "/api/orders/{id}" && i["method"] == "GET").unwrap();
        assert_eq!((detail["contract"]["params"][0]["type"].as_str(), detail["contract"]["params"][0]["example"].as_i64()), (Some("integer"), Some(1)));
        // 번호 컬럼과 응답의 번호도 같은 숫자 형식(경로 값은 숫자인데 응답 id 가 uuid 이던 어긋남이 없게)
        let orders = model["entities"].as_array().unwrap().iter().find(|e| e["table"] == "orders").unwrap();
        let col_type = |name: &str| orders["columns"].as_array().unwrap().iter().find(|c| c["name"] == name).map(|c| c["type"].as_str().unwrap().to_string());
        assert_eq!((col_type("id").as_deref(), col_type("customer_id").as_deref()), (Some("bigint"), Some("bigint")));
        assert!(detail["contract"]["response"].as_array().unwrap().iter().any(|f| f["name"] == "id" && f["type"] == "bigint"), "{}", detail["contract"]["response"]);
        let spec = crate::design::spec::generate_bundle_from_model(&model);
        assert_eq!(spec.openapi_json["paths"]["/api/orders/{id}"]["get"]["parameters"][0]["example"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_security_rules_only_login_is_public_and_the_access_question_is_asked() {
        let dir = temp_dir("draft-auth-unknown");
        write_tree(&dir.join("asis"), &[("src/routes.js", "app.get('/api/articles', list);\napp.get('/api/articles/:slug', get);\napp.post('/api/users/login', login);\n".into())]);
        let rep = analyze_codebase(&dir.join("asis"));
        let draft = synthesize_rebuild_design("콘듀잇", &rep, &DocExtractResult::default());
        let model = write_checked(&dir.join("proj"), &draft);
        let auth_of = |path: &str| model["interfaces"].as_array().unwrap().iter().find(|i| i["path"] == path).unwrap()["contract"]["auth"].as_str().unwrap().to_string();
        // 첫 GET 이라고 공개가 되지 않는다. 로그인 경로만 공개
        assert_eq!(auth_of("/api/articles"), "bearer");
        assert_eq!(auth_of("/api/users/login"), "public");
        let rule = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "API 접근 기준 확인").expect("접근 기준 확인 조건");
        assert!(rule["status"] == "기본안" && rule["ask"].as_str().unwrap().contains("공개"), "{rule}");
        let list_act = model["actions"].as_array().unwrap().iter().find(|a| a["label"].as_str().unwrap().contains("목록")).unwrap();
        assert!(list_act["access"].as_str().unwrap().contains("접근 기준 확인 필요"), "{list_act}");
        assert!(draft.warnings.iter().any(|w| w.contains("접근 기준을 찾지 못한 API 2건")), "{:?}", draft.warnings);
        // 규칙에 맞추는 식: 맞는 경로 규칙을 쓰고, anyRequest() 의 나머지 요청 규칙(/**)은 맞는 경로 규칙이 없을 때만 쓴다
        let rules = vec![
            AccessRule { pattern: "/**".into(), access: "인증 필요".into(), any_request: true, ..Default::default() },
            AccessRule { pattern: "/api/public/**".into(), access: "공개".into(), ..Default::default() },
            AccessRule { pattern: "/api/admin/*".into(), method: "DELETE".into(), access: "역할 필요".into(), roles: vec!["ADMIN".into()], ..Default::default() },
        ];
        assert_eq!(decide_access(&rules, "GET", "/api/public/notices/{id}").0, ApiAccess::Public);
        assert_eq!(decide_access(&rules, "GET", "/api/orders").0, ApiAccess::Auth);
        assert_eq!(decide_access(&rules, "DELETE", "/api/admin/{id}").0, ApiAccess::Role(vec!["ADMIN".into()]));
        assert_eq!(decide_access(&rules, "GET", "/api/admin/{id}").0, ApiAccess::Auth);
        assert!(ant_match("/api/**", "/api") && ant_match("/api/orders/*", "/api/orders/{id}") && !ant_match("/api/orders/*", "/api/orders/{id}/status"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Spring Security 는 선언 차례대로 처음 맞는 규칙을 쓴다(가장 구체적인 규칙이 아니다). 앞의 넓은 규칙에 가려진 뒤 규칙 때문에
    /// 기존에 막혀 있던 API 가 공개로 설계되지 않고, 가려진 규칙이 있는 API 는 'API 접근 기준 확인' 조건에 들어간다
    #[test]
    fn access_follows_the_first_matching_security_rule_in_declaration_order() {
        let rule = |pattern: &str, method: &str, access: &str, roles: &[&str]| AccessRule { pattern: pattern.into(), method: method.into(), access: access.into(), roles: roles.iter().map(|r| r.to_string()).collect(), ..Default::default() };
        // 앞의 /api/** 인증 필요가 뒤의 GET /api/notices/** 공개를 가린다: 기존 시스템에서 이 API 는 인증이 필요하다
        let rules = vec![rule("/api/**", "", "인증 필요", &[]), rule("/api/notices/**", "GET", "공개", &[])];
        let (access, note, hidden) = decide_access(&rules, "GET", "/api/notices/{id}");
        assert_eq!((&access, hidden), (&ApiAccess::Auth, true), "{note}");
        assert!(note.contains("/api/** 인증 필요") && note.contains("GET /api/notices/** 공개"), "{note}");
        // 가려진 규칙이 닿지 않는 메서드는 그대로
        assert_eq!(decide_access(&rules, "POST", "/api/notices/{id}"), (ApiAccess::Auth, "접근 기준: 기존 보안 설정 /api/** 인증 필요".to_string(), false));
        // 반대: 앞의 GET /api/** 공개가 뒤의 /api/orders/** 역할 필요를 가린다. 어긋난 설정이라 공개로 두지 않는다
        let rules = vec![rule("/api/**", "GET", "공개", &[]), rule("/api/orders/**", "", "역할 필요", &["USER"])];
        let (access, note, hidden) = decide_access(&rules, "GET", "/api/orders/{id}");
        assert!(access == ApiAccess::Conditional && hidden && note.contains("공개로 두지 않음"), "{access:?} {note}");
        assert_eq!(decide_access(&rules, "GET", "/api/products").0, ApiAccess::Public);
        assert_eq!(decide_access(&rules, "DELETE", "/api/orders/{id}").0, ApiAccess::Role(vec!["USER".into()]));
        // 좁은 규칙을 먼저 적은 바른 설정에는 가려진 규칙이 없다
        let rules = vec![rule("/api/public/**", "", "공개", &[]), rule("/api/**", "", "인증 필요", &[])];
        assert_eq!((decide_access(&rules, "GET", "/api/public/notices/{id}").0, decide_access(&rules, "GET", "/api/public/notices/{id}").2), (ApiAccess::Public, false));
        assert_eq!(decide_access(&rules, "GET", "/api/orders").0, ApiAccess::Auth);
        // 직접 적은 /** 는 anyRequest() 와 달리 선언 차례의 규칙이라 뒤 규칙을 가린다
        let rules = vec![rule("/**", "", "공개", &[]), rule("/api/admin/**", "", "역할 필요", &["ADMIN"])];
        assert_eq!(decide_access(&rules, "GET", "/api/admin/{id}").0, ApiAccess::Conditional);
        // 먼저 맞는 규칙이 막아 둔 경로는 뒤 규칙이 열어 두어도 그대로 막는다(덜 막히게 설계하지 않는다)
        let rules = vec![rule("/api/admin/**", "", "거부", &[]), rule("/api/admin/health", "", "공개", &[])];
        assert_eq!(decide_access(&rules, "GET", "/api/admin/health").0, ApiAccess::Deny);
        assert_eq!(access_label(&ApiAccess::Deny, "사용자", true), "기존 시스템에서 막아 둔 경로(누구도 호출할 수 없음, 접근 기준 확인 필요)");
        // anyRequest() 는 선언 차례와 관계없이 맞는 경로 규칙이 없을 때만 쓴다
        let mut any = rule("/**", "", "거부", &[]);
        any.any_request = true;
        let rules = vec![any, rule("/api/**", "", "인증 필요", &[])];
        assert_eq!(decide_access(&rules, "GET", "/api/orders").0, ApiAccess::Auth);
        assert_eq!(decide_access(&rules, "GET", "/health").0, ApiAccess::Deny);
        // 선언 차례는 보안 설정 파일 하나 안에서만 뜻이 있다. 파일이 다르면 파일마다 고른 규칙 가운데 더 좁은 규칙을 기준으로 둔다.
        // 다만 다른 보안 설정의 처음 맞는 규칙이 접근을 달리 정하면 어느 설정이 이 요청을 맡는지 모르므로(설정 묶음이 맡는 경로는 읽지 않는다),
        // 더 좁은 공개 규칙이라도 공개로 두지 않고 확인 대상으로 둔다(예전 기대값은 공개·확인 없음이었다)
        let in_file = |mut r: AccessRule, file: &str| {
            r.file = file.into();
            r
        };
        let rules = vec![in_file(rule("/api/**", "", "인증 필요", &[]), "ApiSecurity.java"), in_file(rule("/api/notices/**", "GET", "공개", &[]), "NoticeSecurity.java")];
        let (access, note, hidden) = decide_access(&rules, "GET", "/api/notices/{id}");
        assert_eq!((&access, hidden), (&ApiAccess::Conditional, true), "{note}");
        assert!(note.contains("보안 설정끼리 이 요청의 접근이 어긋남") && note.contains("GET /api/notices/** 공개 (NoticeSecurity.java:0)을 기준으로") && note.contains("공개로 두지 않음"), "{note}");
        // 다른 설정의 규칙이 닿지 않는 메서드는 확인 없이 그대로
        assert_eq!(decide_access(&rules, "POST", "/api/notices/{id}"), (ApiAccess::Auth, "접근 기준: 기존 보안 설정 /api/** 인증 필요 (ApiSecurity.java:0)".to_string(), false));
        let rules = vec![in_file(rule("/api/**", "", "인증 필요", &[]), "ApiSecurity.java"), in_file(rule("/api/notices/**", "GET", "공개", &[]), "ApiSecurity.java")];
        assert!(decide_access(&rules, "GET", "/api/notices/{id}").2, "같은 파일 안에서는 앞 규칙이 가린다");

        // 분석 → 초안: 보안 설정의 차례를 그대로 읽고, 기존에 막혀 있던 공지 API 를 공개로 설계하지 않는다
        let dir = temp_dir("sec-first-match");
        write_tree(
            &dir.join("asis"),
            &[
                (
                    "src/main/java/com/acme/config/SecurityConfig.java",
                    "public class SecurityConfig extends WebSecurityConfigurerAdapter {\n  @Override protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests()\n      .antMatchers(\"/api/**\").authenticated()\n      .antMatchers(HttpMethod.GET, \"/api/notices/**\").permitAll()\n      .anyRequest().permitAll()\n      .and().formLogin().loginPage(\"/login\").permitAll();\n  }\n}\n".into(),
                ),
                (
                    "src/main/java/com/acme/web/NoticeController.java",
                    "@RestController\n@RequestMapping(\"/api/notices\")\npublic class NoticeController {\n  @GetMapping(\"/{id}\")\n  public Notice get(@PathVariable Long id) { return repo.findById(id).orElseThrow(); }\n  @PostMapping\n  public Notice create(@RequestBody Notice body) { return repo.save(body); }\n}\n".into(),
                ),
            ],
        );
        let rep = analyze_codebase(&dir.join("asis"));
        // 규칙은 Spring 이 견주는 차례(로그인 화면 → 경로 규칙의 선언 차례 → anyRequest 기본값)로 남는다
        let order: Vec<(&str, &str, &str, bool)> = rep.access_rules.iter().map(|r| (r.method.as_str(), r.pattern.as_str(), r.access.as_str(), r.any_request)).collect();
        assert_eq!(order, [("", "/login", "공개", false), ("", "/api/**", "인증 필요", false), ("GET", "/api/notices/**", "공개", false), ("", "/**", "공개", true)]);
        let draft = synthesize_rebuild_design("공지 관리", &rep, &DocExtractResult::default());
        let model = write_checked(&dir.join("proj"), &draft);
        let iface = |m: &str, p: &str| model["interfaces"].as_array().unwrap().iter().find(|i| i["method"] == m && i["path"] == p).cloned().unwrap_or_else(|| panic!("{m} {p}: {}", model["interfaces"]));
        let get = iface("GET", "/api/notices/{id}");
        assert_eq!(get["contract"]["auth"], "bearer", "기존에 인증이 필요하던 API 를 공개로 설계하면 안 됨");
        assert!(get["internal"]["note"].as_str().unwrap().contains("가려져"), "{}", get["internal"]);
        let act = model["actions"].as_array().unwrap().iter().find(|a| a["interface"] == get["id"]).unwrap();
        assert_eq!(act["access"], "인증된 사용자(접근 기준 확인 필요)");
        assert_eq!(iface("POST", "/api/notices")["contract"]["auth"], "bearer");
        let rule = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "API 접근 기준 확인").expect("접근 기준 확인 조건");
        assert!(rule["text"].as_str().unwrap().contains("가려져") && rule["ask"].as_str().unwrap().contains("가려진 규칙"), "{rule}");
        assert!(act["steps"].as_array().unwrap().iter().any(|s| s["rules"].as_array().is_some_and(|rs| rs.iter().any(|r| *r == rule["id"]))), "{act}");
        assert!(draft.warnings.iter().any(|w| w.contains("앞 규칙에 가려진") && w.contains("1건")), "{:?}", draft.warnings);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reanalysis_keeps_ids_of_the_same_api_screen_and_table_and_never_reuses_a_dropped_id() {
        let dir = temp_dir("draft-carry");
        legacy_order_fixture(&dir.join("asis"));
        let proj = dir.join("proj");
        let draft_a = synthesize_rebuild_design("주문 관리 리빌드", &analyze_codebase(&dir.join("asis")), &DocExtractResult::default());
        assert!(draft_a.carry.is_none());
        let model_a = write_checked(&proj, &draft_a);
        let ifs = |m: &Value| -> BTreeMap<String, Vec<String>> {
            m["interfaces"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    let id = i["id"].as_str().unwrap();
                    let act = m["actions"].as_array().unwrap().iter().find(|a| a["interface"] == id).unwrap()["id"].as_str().unwrap();
                    let ts = m["acceptance"].as_array().unwrap().iter().find(|t| t["interface"] == id).unwrap()["id"].as_str().unwrap();
                    let fid = i["function"].as_str().unwrap();
                    let rq = m["functions"].as_array().unwrap().iter().find(|f| f["id"] == fid).unwrap()["requirements"][0].as_str().unwrap();
                    (format!("{} {}", i["method"].as_str().unwrap(), i["path"].as_str().unwrap()), vec![id.to_string(), fid.to_string(), act.to_string(), ts.to_string(), rq.to_string()])
                })
                .collect()
        };
        let screens = |m: &Value| -> BTreeMap<String, (String, Vec<String>)> {
            m["screens"].as_array().unwrap().iter().map(|s| (s["internal"]["asIsSource"].as_str().unwrap().to_string(), (s["id"].as_str().unwrap().to_string(), s["elements"].as_array().unwrap().iter().map(|e| format!("{}={}", e["function"].as_str().unwrap(), e["id"].as_str().unwrap())).collect()))).collect()
        };
        let num = |id: &str| split_id(id).unwrap().1;

        // 컨트롤러 가운데에 API 하나를 더한다(자리 번호였다면 뒤의 번호가 모두 밀린다)
        let ctrl = dir.join("asis/src/main/java/com/acme/order/web/OrderController.java");
        let added = fs::read_to_string(&ctrl).unwrap().replace("  @PostMapping\n", "  @GetMapping(\"/{id}/items\")\n  public List<OrderItem> items(@PathVariable Long id) { return service.items(id); }\n  @PostMapping\n");
        fs::write(&ctrl, added).unwrap();
        let draft_b = synthesize_rebuild_design_with("주문 관리 리빌드", &analyze_codebase(&dir.join("asis")), &DocExtractResult::default(), Some(&model_a));
        let model_b = write_checked(&proj, &draft_b);
        let (a, b) = (ifs(&model_a), ifs(&model_b));
        for (k, ids) in &a {
            assert_eq!(b.get(k), Some(ids), "{k} 의 RQ·FN·IF·ACT·TS 번호가 바뀜");
        }
        let new_ids = &b["GET /api/orders/{id}/items"];
        let max_if = a.values().map(|v| num(&v[0])).max().unwrap();
        assert!(num(&new_ids[0]) > max_if, "새 API 는 다음 번호: {new_ids:?}");
        // 같은 원본 화면은 같은 화면 번호, 같은 기능의 화면 항목은 같은 항목 번호
        let (sa, sb) = (screens(&model_a), screens(&model_b));
        for (src, (id, els)) in &sa {
            let (id_b, els_b) = &sb[src];
            assert_eq!(id, id_b, "{src}");
            for el in els {
                assert!(els_b.contains(el), "{src}: {el} 이 바뀜 {els_b:?}");
            }
        }
        assert_eq!(model_a["entities"], model_b["entities"], "같은 테이블은 같은 엔티티 번호");
        let carry = draft_b.carry.clone().unwrap();
        assert!(carry.kept > 20 && carry.added >= 5 && carry.retired.is_empty(), "{carry:?}");
        assert!(draft_b.warnings.iter().any(|w| w.contains("번호를 이어받았습니다")));

        // 다음 분석에서 취소 API 가 없어지고 환불 API 가 생기면: 취소의 번호는 보류에 남고 환불은 그 번호를 받지 않는다
        let swapped = fs::read_to_string(&ctrl).unwrap().replace("  @DeleteMapping(\"/{id}\")\n  public void cancel(@PathVariable Long id) { service.cancel(id); }\n", "  @PostMapping(\"/{id}/refund\")\n  public Order refund(@PathVariable Long id) { return service.refund(id); }\n");
        fs::write(&ctrl, swapped).unwrap();
        let draft_c = synthesize_rebuild_design_with("주문 관리 리빌드", &analyze_codebase(&dir.join("asis")), &DocExtractResult::default(), Some(&model_b));
        let model_c = write_checked(&proj, &draft_c);
        let c = ifs(&model_c);
        let cancel_if = &b["DELETE /api/orders/{id}"][0];
        assert!(!c.values().any(|v| &v[0] == cancel_if));
        assert!(c["POST /api/orders/{id}/refund"].iter().all(|id| !b.values().flatten().any(|old| old == id)), "빠진 번호를 다시 쓰면 안 됨: {:?}", c["POST /api/orders/{id}/refund"]);
        let retired = model_c["planned"].as_array().unwrap().iter().find(|p| p["title"].as_str().unwrap().starts_with("다시 분석에서 빠진 기존 항목")).expect("빠진 항목 보류");
        assert_eq!(retired["status"], "보류");
        assert!(retired["internal"]["note"].as_str().unwrap().contains(cancel_if.as_str()), "{retired}");
        assert!(!retired["title"].as_str().unwrap().contains(cancel_if.as_str()), "회의용 글에는 번호를 쓰지 않는다");
        // 인터페이스뿐 아니라 그 기능·동작·시나리오·요구사항 번호도 기록해 다시 쓰지 않는다
        let retired_ids: Vec<&str> = model_c["internal"]["retiredIds"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        for id in &b["DELETE /api/orders/{id}"] {
            assert!(retired_ids.contains(&id.as_str()), "{id} 가 retiredIds 에 없음: {retired_ids:?}");
        }
        assert!(draft_c.carry.as_ref().unwrap().retired.iter().any(|r| r.starts_with(cancel_if.as_str())));
        // 그다음 초안에서도 빠진 번호를 다시 주지 않는다(원본의 retiredIds 를 기억한다)
        let again = fs::read_to_string(&ctrl).unwrap().replace("  @PostMapping(\"/{id}/refund\")\n", "  @PostMapping(\"/{id}/refund\")\n  public Order hold(@PathVariable Long id) { return null; }\n  @PostMapping(\"/{id}/hold\")\n");
        fs::write(&ctrl, again).unwrap();
        let draft_d = synthesize_rebuild_design_with("주문 관리 리빌드", &analyze_codebase(&dir.join("asis")), &DocExtractResult::default(), Some(&model_c));
        let model_d = write_checked(&proj, &draft_d);
        let d = ifs(&model_d);
        assert!(d.values().all(|v| &v[0] != cancel_if), "{d:?}");
        assert_eq!(&d["POST /api/orders/{id}/refund"], &c["POST /api/orders/{id}/refund"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 예전 초안(화면 원본 경로를 맨 위 `asIsSource` 에 적고 번호 열쇠가 없던 원본)을 이어받아도 같은 원본 화면은 같은 화면 번호를 받는다.
    /// 화면 이름을 손으로 고쳤어도 원본 경로로 찾는다
    #[test]
    fn reanalysis_keeps_screen_ids_of_an_old_draft_that_kept_the_source_at_the_top() {
        let dir = temp_dir("draft-carry-old-screen");
        legacy_order_fixture(&dir.join("asis"));
        let rep = analyze_codebase(&dir.join("asis"));
        let model_of = |d: &SynthesizedDraft| -> Value { serde_json::from_str(&d.files.iter().find(|f| f.path == "design/model.json").unwrap().content).unwrap() };
        let mut old = model_of(&synthesize_rebuild_design("주문 관리 리빌드", &rep, &DocExtractResult::default()));
        let mut want: BTreeMap<String, String> = BTreeMap::new();
        for sc in old["screens"].as_array_mut().unwrap() {
            let src = sc["internal"]["asIsSource"].as_str().unwrap_or("").to_string();
            if src.is_empty() {
                continue;
            }
            want.insert(src.clone(), sc["id"].as_str().unwrap().to_string());
            let obj = sc.as_object_mut().unwrap();
            obj.remove("internal");
            let title = format!("{} (고침)", obj["title"].as_str().unwrap());
            obj.insert("title".into(), json!(title));
            obj.insert("asIsSource".into(), json!(src));
        }
        assert!(want.len() >= 3, "{want:?}");
        let again = model_of(&synthesize_rebuild_design_with("주문 관리 리빌드", &rep, &DocExtractResult::default(), Some(&old)));
        let got: BTreeMap<String, String> = again["screens"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["internal"]["asIsSource"].as_str().filter(|src| want.contains_key(*src)).map(|src| (src.to_string(), s["id"].as_str().unwrap().to_string())))
            .collect();
        assert_eq!(got, want, "예전 초안의 화면 번호를 이어받지 못함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merging_reports_keeps_partial_flags_stack_and_locations() {
        let a = AsIsReport { partial: true, skipped: vec![SkippedGroup { reason: "x".into(), count: 1, examples: vec!["a".into()], affects_result: true }], stack: vec![StackItem { kind: "언어".into(), name: "Java".into(), version: "1.8".into(), ..Default::default() }], test_cases: 2, ..Default::default() };
        let b = AsIsReport { skipped: vec![SkippedGroup { reason: "x".into(), count: 2, examples: vec!["b".into()], affects_result: true }], ops_dependencies: vec![OpsDependency { kind: "메일".into(), name: "메일 발송".into(), ..Default::default() }], test_cases: 1, ..Default::default() };
        let m = merge_as_is_reports(vec![a, b]);
        assert!(m.partial);
        assert_eq!((m.skipped.len(), m.skipped[0].count, m.skipped[0].examples.len()), (1, 3, 2));
        assert_eq!((m.stack.len(), m.ops_dependencies.len(), m.test_cases), (1, 1, 3));
    }

    /// 여러 원천을 합칠 때 원천마다 하나뿐인 같은 이름의 예약 작업(run, 이름 없는 cron 작업)을 하나로 합치지 않는다.
    /// 한 원천 안에서와 같은 규칙(파일 이름 붙이기, 그래도 겹치면 번호)으로 이름을 갈라 새 인프라 일정과 대응표에 모두 남긴다. 같은 코드를 두 번 넣으면 하나다
    #[test]
    fn same_named_jobs_from_different_sources_all_reach_the_new_infra() {
        let dir = temp_dir("merge-same-job");
        write_tree(
            &dir.join("order"),
            &[
                ("src/main/java/com/acme/order/OrderExportJob.java", "public class OrderExportJob {\n  @Scheduled(cron = \"0 0 2 * * *\")\n  public void run() { }\n}\n".into()),
                ("jobs/cleanup.js", "const cron = require('node-cron');\ncron.schedule('*/5 * * * *', () => purge());\n".into()),
            ],
        );
        write_tree(
            &dir.join("settle"),
            &[
                ("src/main/java/com/acme/settle/SettlementJob.java", "public class SettlementJob {\n  @Scheduled(cron = \"0 30 3 * * *\")\n  public void run() { }\n}\n".into()),
                ("batch/jobs/cleanup.js", "const cron = require('node-cron');\ncron.schedule('0 4 * * *', () => vacuum());\n".into()),
            ],
        );
        let (order, settle) = (analyze_codebase(&dir.join("order")), analyze_codebase(&dir.join("settle")));
        // 원천마다 run·cron 작업이 하나뿐이라 한 원천 안에서는 이름을 가르지 않는다
        let names = |r: &AsIsReport| -> BTreeSet<String> { r.ops_dependencies.iter().filter(|o| o.kind == "예약 작업").map(|o| o.name.clone()).collect() };
        assert_eq!((names(&order), names(&settle)), (BTreeSet::from(["run".to_string(), "cron 작업".to_string()]), BTreeSet::from(["run".to_string(), "cron 작업".to_string()])));
        let merged = merge_as_is_reports(vec![order.clone(), settle.clone()]);
        let jobs: BTreeMap<&str, &str> = merged.ops_dependencies.iter().filter(|o| o.kind == "예약 작업").map(|o| (o.name.as_str(), o.detail.as_str())).collect();
        assert_eq!(
            jobs,
            BTreeMap::from([
                ("OrderExportJob.run", "매일 02:00 (0 0 2 * * *)"),
                ("SettlementJob.run", "매일 03:30 (0 30 3 * * *)"),
                ("cleanup.cron 작업", "5분마다 (*/5 * * * *)"),
                ("cleanup.cron 작업 2", "매일 04:00 (0 4 * * *)"),
            ]),
            "{:?}",
            merged.ops_dependencies
        );
        assert_eq!(merged.scheduled_jobs.len(), 4);
        // 새 인프라: 작업마다 일정 하나, 대응표에 모두 '대응'
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": merged.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        let schedules: BTreeMap<String, String> = b.local_aws.resources.iter().filter(|r| r.service == "scheduler").map(|r| (r.config["job"].clone(), r.config["scheduleExpression"].clone())).collect();
        assert_eq!(schedules.get("OrderExportJob.run").map(String::as_str), Some("cron(0 2 * * ? *)"), "{schedules:?}");
        assert_eq!(schedules.get("SettlementJob.run").map(String::as_str), Some("cron(30 3 * * ? *)"), "{schedules:?}");
        assert_eq!(schedules.len(), 4, "{schedules:?}");
        let ops_tf = b.files.iter().find(|f| f.path == "infra/terraform/ops.tf").unwrap();
        assert!(ops_tf.content.contains("cron(0 2 * * ? *)") && ops_tf.content.contains("cron(30 3 * * ? *)"), "{}", ops_tf.content);
        let cov: Vec<(&str, &str)> = b.ops_coverage.iter().filter(|c| c.kind == "예약 작업").map(|c| (c.name.as_str(), c.status.as_str())).collect();
        assert!(cov.len() == 4 && cov.iter().all(|(_, s)| *s == "대응"), "{cov:?}");
        // 결정 질문은 합친 결과로 다시 번호를 매긴다(번호가 겹치지 않고 코드 이름이 없다)
        let job_questions: Vec<&str> = merged.open_questions.iter().filter(|q| q.contains("예약 작업")).map(String::as_str).collect();
        assert_eq!(job_questions.len(), 3, "{job_questions:?}");
        for (k, q) in job_questions.iter().enumerate() {
            assert!(q.starts_with(&format!("기존 예약 작업 {}(", k + 1)) && !q.contains("run") && !q.contains("cron"), "{q}");
        }
        // 같은 코드를 두 번 넣으면(같은 파일·같은 이름) 하나다. 원천 하나만 합치면 그 원천 그대로다(서버는 원천이 하나여도 합친다)
        for parts in [vec![order.clone(), order.clone()], vec![order.clone()]] {
            let m = merge_as_is_reports(parts);
            assert_eq!((&m.ops_dependencies, &m.scheduled_jobs, &m.open_questions), (&order.ops_dependencies, &order.scheduled_jobs, &order.open_questions));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 설계 원본에 옮길 운영 의존성은 종류별 한도로 자른다: 앞 원천에 환경 변수가 많아도 뒤 원천의 예약 작업·메일이 밀려나지 않는다.
    /// 잘린 수는 초안 경고와 인프라의 옮길 운영 의존성(예약 작업은 '빠짐', 환경 변수는 메모)에 남는다
    #[test]
    fn ops_dependencies_are_limited_per_kind_and_the_cut_is_reported() {
        let env: Vec<OpsDependency> = (0..100).map(|i| OpsDependency { kind: "환경 변수".into(), name: format!("APP_VAR_{i:03}"), detail: "기본값 없음".into(), file: "config/application.properties".into(), line: i + 1 }).collect();
        let mut later: Vec<OpsDependency> = (0..45).map(|i| OpsDependency { kind: "예약 작업".into(), name: format!("job{i:02}"), detail: format!("매일 {:02}:00 (0 0 {} * * *)", i % 24, i % 24), file: format!("src/jobs/Job{i:02}.java"), line: 3 }).collect();
        later.push(OpsDependency { kind: "메일".into(), name: "메일 발송".into(), detail: "spring.mail.host=smtp.example.com".into(), file: "src/main/resources/application.properties".into(), line: 1 });
        let merged = merge_as_is_reports(vec![AsIsReport { ops_dependencies: env, ..Default::default() }, AsIsReport { ops_dependencies: later, ..Default::default() }]);
        assert_eq!(merged.ops_dependencies.len(), 146);
        let draft = synthesize_rebuild_design("운영 점검", &merged, &DocExtractResult::default());
        let dir = temp_dir("ops-limit");
        let model = write_checked(&dir.join("proj"), &draft);
        let deps = model["internal"]["opsDependencies"].as_array().unwrap();
        let count = |kind: &str| deps.iter().filter(|d| d["kind"] == kind).count();
        assert_eq!((count("예약 작업"), count("메일"), count("환경 변수")), (40, 1, 80));
        assert_eq!(model["internal"]["opsOmitted"], json!({ "예약 작업": 5, "환경 변수": 20 }));
        assert!(draft.warnings.iter().any(|w| w.contains("기존 예약 작업 45건 가운데 앞의 40건만") && w.contains("나머지 5건") && w.contains("빠짐")), "{:?}", draft.warnings);
        assert!(draft.warnings.iter().any(|w| w.contains("기존 환경 변수 100건 가운데 앞의 80건만") && w.contains("나머지 20건")), "{:?}", draft.warnings);
        let bundle = crate::design::infra::generate_bundle_from_model_for(&model, Some("ops"));
        let cut = bundle.ops_coverage.iter().find(|c| c.kind == "예약 작업" && c.name == "목록에 없는 예약 작업 5건").unwrap_or_else(|| panic!("{:?}", bundle.ops_coverage));
        assert_eq!(cut.status, "빠짐");
        assert!(bundle.audit.findings.iter().any(|f| f.rule == "IAC-OPS-01" && f.target == "목록에 없는 예약 작업 5건"), "{:?}", bundle.audit.findings);
        assert!(bundle.ops_coverage.iter().any(|c| c.kind == "환경 변수" && c.note.contains("옮기지 못한 환경 변수 20개")), "{:?}", bundle.ops_coverage);
        assert!(bundle.ops_coverage.iter().any(|c| c.kind == "메일" && c.status == "대응"), "{:?}", bundle.ops_coverage);
        // 한도 안이면 잘린 수를 남기지 않는다
        let small = draft_model(&synthesize_rebuild_design("운영 점검", &merge_as_is_reports(vec![AsIsReport { ops_dependencies: deps.iter().take(3).map(|d| serde_json::from_value(d.clone()).unwrap()).collect(), ..Default::default() }]), &DocExtractResult::default()));
        assert!(small["internal"].get("opsOmitted").is_none(), "{}", small["internal"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 01 설계 개요의 결정 사항 표(회의용 보기에 나감)에는 메서드 이름·설정 키·원래 일정 식이 나오지 않는다.
    /// 번호와 사람이 읽는 주기(모르면 '정해진 주기')만 적고, 번호가 가리키는 코드는 4장의 내부 메모에 둔다
    #[test]
    fn decision_questions_show_numbers_and_periods_not_code_names() {
        let dir = temp_dir("decision-names");
        write_tree(
            &dir.join("asis"),
            &[
                (
                    "src/main/java/com/acme/order/OrderBatch.java",
                    "public class OrderBatch {\n  private static final long ONE_MINUTE = 60_000L;\n  @Scheduled(fixedRate = ONE_MINUTE)\n  public void syncOrderStatus() { }\n  @Scheduled(cron = \"${batch.export.cron}\")\n  public void exportDailyOrders() { }\n  @Scheduled(cron = \"0 0 2 * * *\")\n  public void purgeOldCarts() { }\n}\n".into(),
                ),
                ("src/main/resources/application.properties", "order.export.dir=/data/export/orders\nreport.upload.dir=/data/upload/reports\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir.join("asis"));
        let jobs: Vec<&str> = rep.open_questions.iter().filter(|q| q.contains("예약 작업")).map(String::as_str).collect();
        assert_eq!(
            jobs,
            ["기존 예약 작업 1(정해진 주기)의 새 시스템 실행 방법을 정해야 합니다", "기존 예약 작업 2(정해진 주기)의 새 시스템 실행 방법을 정해야 합니다", "기존 예약 작업 3(매일 02:00)의 새 시스템 실행 방법을 정해야 합니다"],
            "{:?}",
            rep.open_questions
        );
        let folders: Vec<&str> = rep.open_questions.iter().filter(|q| q.contains("서버 폴더")).map(String::as_str).collect();
        assert_eq!(folders, ["기존 서버 폴더 설정 1의 새 위치(파일 저장소 등)를 정해야 합니다", "기존 서버 폴더 설정 2의 새 위치(파일 저장소 등)를 정해야 합니다"]);
        let code = ["syncOrderStatus", "ONE_MINUTE", "fixedRate", "exportDailyOrders", "batch.export", "${", "purgeOldCarts", "0 0 2", "order.export.dir", "report.upload.dir"];
        for q in &rep.open_questions {
            assert!(!code.iter().any(|c| q.contains(c)), "{q}");
        }
        let draft = synthesize_rebuild_design("주문", &rep, &DocExtractResult::default());
        let model = write_checked(&dir.join("proj"), &draft);
        let doc01 = fs::read_to_string(dir.join("proj/design/docs/01-설계-개요.md")).unwrap();
        let meeting = crate::design::prose::strip_internal_blocks(&doc01, false);
        assert!(meeting.contains("기존 예약 작업 1(정해진 주기)의 새 시스템 실행 방법을 정해야 합니다") && meeting.contains("기존 서버 폴더 설정 2의 새 위치"), "{meeting}");
        for c in code {
            assert!(!meeting.contains(c), "회의용 01 문서에 '{c}': {meeting}");
        }
        // 번호가 가리키는 코드(이름·위치·원래 식)는 내부 메모에 있다. 번호는 동작 조건 '기존 예약 작업 기준 N'과 같다
        assert!(doc01.contains("- 결정 사항의 기존 예약 작업 1: syncOrderStatus · src/main/java/com/acme/order/OrderBatch.java:3 · 일정 fixedRate=ONE_MINUTE"), "{doc01}");
        assert!(doc01.contains("- 결정 사항의 기존 예약 작업 2: exportDailyOrders · src/main/java/com/acme/order/OrderBatch.java:5 · 일정 ${batch.export.cron}"), "{doc01}");
        assert!(doc01.contains("- 결정 사항의 기존 서버 폴더 설정 2: report.upload.dir · src/main/resources/application.properties:2"), "{doc01}");
        let rule = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "기존 예약 작업 기준 1").unwrap_or_else(|| panic!("{}", model["rules"]));
        assert!(rule["internal"]["note"].as_str().unwrap().starts_with("syncOrderStatus"), "{rule}");
        // 예전에 저장한 분석(질문에 코드 이름이 든 것)으로 초안을 만들어도 결정 사항 표는 분석 결과로 다시 만든 질문을 쓴다
        let mut stored = rep.clone();
        stored.open_questions = vec!["예약 작업 'syncOrderStatus'(fixedRate=ONE_MINUTE)의 새 시스템 실행 방법을 정해야 합니다".into(), "서버 폴더 설정 'order.export.dir'의 새 위치(파일 저장소 등)를 정해야 합니다".into()];
        write_checked(&dir.join("proj"), &synthesize_rebuild_design("주문", &stored, &DocExtractResult::default()));
        let meeting = crate::design::prose::strip_internal_blocks(&fs::read_to_string(dir.join("proj/design/docs/01-설계-개요.md")).unwrap(), false);
        assert!(meeting.contains("기존 예약 작업 1(정해진 주기)") && !meeting.contains("syncOrderStatus") && !meeting.contains("order.export.dir"), "{meeting}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 고정 주기(fixedRate·fixedDelay)는 곱셈식·밑줄·L 접미사·문자열 꼴(숫자·ISO-8601)·timeUnit 까지 밀리초로 계산한다.
    /// 상수처럼 계산할 수 없는 값은 틀린 값으로 읽지 않고 주기를 비워 두며(새 인프라는 '확인 필요'와 바른 까닭), 1초보다 짧은 주기는 밀리초로 적는다
    #[test]
    fn fixed_periods_are_computed_and_constants_stay_unknown() {
        let dir = temp_dir("sched-fixed");
        let body = [
            "public class SyncJobs {",
            "  @Scheduled(fixedRate = 60 * 1000)",
            "  public void everyMinute() {}",
            "  @Scheduled(fixedDelay = 60_000L)",
            "  public void afterMinute() {}",
            "  @Scheduled(fixedRateString = \"PT5M\")",
            "  public void isoFive() {}",
            "  @Scheduled(fixedDelayString = \"30000\")",
            "  public void stringDelay() {}",
            "  @Scheduled(fixedRate = 5, timeUnit = TimeUnit.MINUTES)",
            "  public void unitFive() {}",
            "  @Scheduled(initialDelay = 10 * 1000, fixedRate = 2 * 60 * 1000)",
            "  public void twoMinutes() {}",
            "  @Scheduled(fixedRate = 500)",
            "  public void halfSecond() {}",
            "  @Scheduled(fixedRate = ONE_MINUTE)",
            "  public void constant() {}",
            "  @Scheduled(fixedRateString = \"${sync.rate}\")",
            "  public void configured() {}",
            "}",
        ]
        .join("\n");
        write_tree(&dir, &[("src/main/java/com/acme/jobs/SyncJobs.java", body)]);
        let rep = analyze_codebase(&dir);
        let jobs: Vec<(&str, &str, &str)> = rep.scheduled_jobs.iter().map(|j| (j.name.as_str(), j.schedule.as_str(), j.when.as_str())).collect();
        assert_eq!(
            jobs,
            [
                ("everyMinute", "fixedRate=60000", "1분마다"),
                ("afterMinute", "fixedDelay=60000", "끝난 뒤 1분마다"),
                ("isoFive", "fixedRate=300000", "5분마다"),
                ("stringDelay", "fixedDelay=30000", "끝난 뒤 30초마다"),
                ("unitFive", "fixedRate=300000", "5분마다"),
                ("twoMinutes", "fixedRate=120000, initialDelay=10000", "2분마다"),
                ("halfSecond", "fixedRate=500", "500밀리초마다"),
                ("constant", "fixedRate=ONE_MINUTE", ""),
                ("configured", "fixedRateString=${sync.rate}", ""),
            ]
        );
        // 동작 조건·결정 질문은 모르는 주기를 '정해진 주기'로 적는다(상수 이름을 주기로 쓰지 않는다)
        assert!(!rep.open_questions.iter().any(|q| q.contains("ONE_MINUTE")), "{:?}", rep.open_questions);
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        let schedule = |job: &str| -> (String, String, String) {
            let r = b.local_aws.resources.iter().find(|r| r.service == "scheduler" && r.config["job"] == job).unwrap_or_else(|| panic!("{job}: {:?}", b.local_aws.resources));
            let cfg = |k: &str| r.config.get(k).cloned().unwrap_or_default();
            (cfg("state"), cfg("scheduleExpression"), cfg("why"))
        };
        for (job, rate) in [("everyMinute", "rate(1 minute)"), ("isoFive", "rate(5 minutes)"), ("unitFive", "rate(5 minutes)"), ("twoMinutes", "rate(2 minutes)")] {
            assert_eq!(schedule(job).0, "ENABLED", "{job}: {:?}", schedule(job));
            assert_eq!(schedule(job).1, rate, "{job}");
        }
        let (state, _, why) = schedule("constant");
        assert!(state == "DISABLED" && why.contains("상수나 식으로 정한 주기(fixedRate=ONE_MINUTE)") && !why.contains("밀리초") && !why.contains("0초"), "{why}");
        let (state, _, why) = schedule("halfSecond");
        assert!(state == "DISABLED" && why.contains("500밀리초"), "{why}");
        assert!(schedule("configured").2.contains("설정값"), "{:?}", schedule("configured"));
        assert!(schedule("afterMinute").2.contains("끝난 뒤"), "{:?}", schedule("afterMinute"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Quartz 식의 요일 번호는 1=일요일 … 7=토요일이고, Spring·Unix 는 0·7=일요일, 1=월요일이다. Quartz 로 넘기는 식(CronScheduleBuilder·
    /// Quartz XML 설정·Quarkus)은 Quartz 번호로 읽어 설계의 주기 글과 새 인프라 일정이 같은 요일을 가리킨다. 요일 이름(MON 등)은 어디서나 같다
    #[test]
    fn quartz_weekdays_count_from_sunday_and_reach_the_same_day_in_new_infra() {
        assert_eq!(describe_cron("0 0 2 ? * 1 *"), "매주 일요일 02:00");
        assert_eq!(describe_cron("0 0 2 * * 1"), "매주 월요일 02:00");
        assert_eq!(describe_cron("0 0 2 * * 0"), "매주 일요일 02:00");
        assert_eq!(describe_cron("0 0 2 * * 7"), "매주 일요일 02:00");
        assert_eq!(describe_cron("0 0 9 ? * 2-6 *"), "매주 평일 09:00");
        assert_eq!(describe_cron("0 0 9 * * 1-5"), "매주 평일 09:00");
        assert_eq!(describe_cron("0 0 9 ? * 1,7 *"), "매주 주말 09:00");
        assert_eq!(describe_cron("0 0 9 * * SAT,SUN"), "매주 주말 09:00");
        assert_eq!(describe_cron("0 0 2 ? * MON *"), "매주 월요일 02:00");
        assert_eq!(describe_cron("0 30 6 ? * * *"), "매일 06:30");
        assert_eq!(describe_cron("0 0 2 ? * 1 2027"), "", "연을 정한 식은 풀지 않는다");
        // 6칸에 '?'와 숫자 요일이 함께 있으면 번호 체계가 모호해 풀지 않는다(새 인프라도 '확인 필요'). 요일 이름은 모호하지 않다
        assert_eq!(describe_cron("0 0 9 ? * 1-5"), "");
        assert!(crate::design::infra::to_eventbridge_schedule("0 0 9 ? * 1-5").is_err());
        assert_eq!(describe_cron("0 0 9 ? * MON-FRI"), "매주 평일 09:00");
        assert_eq!(describe_cron("0 0 2 1 * ?"), "매월 1일 02:00");
        let dir = temp_dir("sched-quartz-dow");
        write_tree(
            &dir,
            &[
                (
                    "src/main/java/com/acme/jobs/QuartzConfig.java",
                    "public class QuartzConfig {\n  public Trigger weekly() { return TriggerBuilder.newTrigger().withSchedule(CronScheduleBuilder.cronSchedule(\"0 0 2 ? * 1\")).build(); }\n}\n".into(),
                ),
                ("src/main/java/com/acme/jobs/SpringJobs.java", "public class SpringJobs {\n  @Scheduled(cron = \"0 0 2 * * 1\")\n  public void mondayReport() {}\n}\n".into()),
                ("src/main/java/com/acme/jobs/QuarkusJobs.java", "import io.quarkus.scheduler.Scheduled;\npublic class QuarkusJobs {\n  @Scheduled(cron = \"0 0 4 ? * 7\")\n  public void saturdayCleanup() {}\n}\n".into()),
                (
                    "src/main/resources/quartz-context.xml",
                    "<beans>\n  <bean id=\"settleTrigger\" class=\"org.springframework.scheduling.quartz.CronTriggerFactoryBean\">\n    <property name=\"jobDetail\" ref=\"settleJob\"/>\n    <property name=\"cronExpression\" value=\"0 30 3 ? * 2-6\"/>\n  </bean>\n</beans>\n".into(),
                ),
                (
                    "src/main/resources/quartz_jobs.xml",
                    "<job-scheduling-data>\n  <schedule>\n    <trigger>\n      <cron>\n        <name>archiveTrigger</name>\n        <job-name>archiveJob</job-name>\n        <cron-expression>0 0 5 ? * 1,7</cron-expression>\n      </cron>\n    </trigger>\n  </schedule>\n</job-scheduling-data>\n".into(),
                ),
            ],
        );
        let rep = analyze_codebase(&dir);
        let jobs: BTreeMap<&str, (&str, &str)> = rep.scheduled_jobs.iter().map(|j| (j.name.as_str(), (j.schedule.as_str(), j.when.as_str()))).collect();
        assert_eq!(jobs.get("weekly"), Some(&("0 0 2 ? * 1 *", "매주 일요일 02:00")), "{jobs:?}");
        assert_eq!(jobs.get("mondayReport"), Some(&("0 0 2 * * 1", "매주 월요일 02:00")), "{jobs:?}");
        assert_eq!(jobs.get("saturdayCleanup"), Some(&("0 0 4 ? * 7 *", "매주 토요일 04:00")), "{jobs:?}");
        assert_eq!(jobs.get("settleTrigger"), Some(&("0 30 3 ? * 2-6 *", "매주 평일 03:30")), "{jobs:?}");
        assert_eq!(jobs.get("archiveTrigger"), Some(&("0 0 5 ? * 1,7 *", "매주 주말 05:00")), "{jobs:?}");
        // 새 인프라(EventBridge 의 요일 이름)도 같은 요일을 가리킨다
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        let schedules: BTreeMap<String, String> = b.local_aws.resources.iter().filter(|r| r.service == "scheduler").map(|r| (r.config["job"].clone(), r.config["scheduleExpression"].clone())).collect();
        assert_eq!(schedules.get("weekly").map(String::as_str), Some("cron(0 2 ? * SUN *)"), "{schedules:?}");
        assert_eq!(schedules.get("mondayReport").map(String::as_str), Some("cron(0 2 ? * MON *)"), "{schedules:?}");
        assert_eq!(schedules.get("saturdayCleanup").map(String::as_str), Some("cron(0 4 ? * SAT *)"), "{schedules:?}");
        assert_eq!(schedules.get("settleTrigger").map(String::as_str), Some("cron(30 3 ? * MON-FRI *)"), "{schedules:?}");
        assert_eq!(schedules.get("archiveTrigger").map(String::as_str), Some("cron(0 5 ? * SUN,SAT *)"), "{schedules:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 접근 규칙의 겹침은 보안 설정 파일 하나 안에서만 거른다. 다른 파일·원천에 같은 '/api/** 인증 필요'가 먼저 있어도
    /// 이 파일의 앞 규칙이 빠지지 않아, 그 규칙에 가려진 공개 규칙이 공개로 설계되지 않는다(파일 차례와 관계없이 'API 접근 기준 확인'에 들어간다)
    #[test]
    fn access_rules_are_deduplicated_only_within_one_security_file() {
        const API_SEC: &str = "public class ApiSecurity extends WebSecurityConfigurerAdapter {\n  protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests()\n      .antMatchers(\"/api/**\").authenticated();\n  }\n}\n";
        const NOTICE_SEC: &str = "public class NoticeSecurity extends WebSecurityConfigurerAdapter {\n  protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests()\n      .antMatchers(\"/api/**\").authenticated()\n      .antMatchers(HttpMethod.GET, \"/api/notices/**\").permitAll();\n  }\n}\n";
        const NOTICE_CTRL: &str = "@RestController\n@RequestMapping(\"/api/notices\")\npublic class NoticeController {\n  @GetMapping(\"/{id}\")\n  public Notice get(@PathVariable Long id) { return repo.findById(id).orElseThrow(); }\n  @PostMapping\n  public Notice create(@RequestBody Notice body) { return repo.save(body); }\n}\n";
        let dir = temp_dir("sec-per-file");
        // 저장소 하나에 보안 설정 파일 둘
        write_tree(&dir.join("one"), &[("src/main/java/com/acme/a/ApiSecurity.java", API_SEC.into()), ("src/main/java/com/acme/b/NoticeSecurity.java", NOTICE_SEC.into()), ("src/main/java/com/acme/web/NoticeController.java", NOTICE_CTRL.into())]);
        // 원천 둘: 주문 저장소의 보안 설정 + 공지 저장소
        write_tree(&dir.join("order"), &[("src/main/java/com/acme/order/OrderSecurity.java", API_SEC.into())]);
        write_tree(&dir.join("notice"), &[("src/main/java/com/acme/notice/NoticeSecurity.java", NOTICE_SEC.into()), ("src/main/java/com/acme/notice/NoticeController.java", NOTICE_CTRL.into())]);
        let one = analyze_codebase(&dir.join("one"));
        let merged = merge_as_is_reports(vec![analyze_codebase(&dir.join("order")), analyze_codebase(&dir.join("notice"))]);
        let rules_in = |rep: &AsIsReport, file: &str| -> Vec<(String, String, String)> { rep.access_rules.iter().filter(|r| r.file.ends_with(file)).map(|r| (r.method.clone(), r.pattern.clone(), r.access.clone())).collect() };
        let notice_rules = vec![(String::new(), "/api/**".to_string(), "인증 필요".to_string()), ("GET".to_string(), "/api/notices/**".to_string(), "공개".to_string())];
        assert_eq!(rules_in(&one, "NoticeSecurity.java"), notice_rules, "{:?}", one.access_rules);
        assert_eq!(rules_in(&merged, "NoticeSecurity.java"), notice_rules, "{:?}", merged.access_rules);
        for (what, rep) in [("보안 설정 파일 둘", &one), ("원천 둘", &merged)] {
            let (access, note, hidden) = decide_access(&rep.access_rules, "GET", "/api/notices/{id}");
            assert!(access == ApiAccess::Auth && hidden && note.contains("가려져"), "{what}: {access:?} {note}");
            let draft = synthesize_rebuild_design("공지 관리", rep, &DocExtractResult::default());
            let model = write_checked(&dir.join("proj"), &draft);
            let iface = |m: &str, p: &str| model["interfaces"].as_array().unwrap().iter().find(|i| i["method"] == m && i["path"] == p).cloned().unwrap_or_else(|| panic!("{what} {m} {p}: {}", model["interfaces"]));
            let get = iface("GET", "/api/notices/{id}");
            assert_eq!(get["contract"]["auth"], "bearer", "{what}: 기존에 인증이 필요하던 API 를 공개로 설계하면 안 됨");
            let act = model["actions"].as_array().unwrap().iter().find(|a| a["interface"] == get["id"]).unwrap();
            assert_eq!(act["access"], "인증된 사용자(접근 기준 확인 필요)", "{what}");
            let rule = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "API 접근 기준 확인").unwrap_or_else(|| panic!("{what}: {}", model["rules"]));
            assert!(act["steps"].as_array().unwrap().iter().any(|s| s["rules"].as_array().is_some_and(|rs| rs.contains(&rule["id"]))), "{what}: {act}");
            assert!(draft.warnings.iter().any(|w| w.contains("앞 규칙에 가려진") && w.contains("1건")), "{what}: {:?}", draft.warnings);
            // 가려진 규칙이 닿지 않는 메서드는 확인 없이 인증 필요
            assert_eq!(iface("POST", "/api/notices")["contract"]["auth"], "bearer", "{what}");
            // 보안 설계서에는 파일마다 같은 규칙이 있어도 한 번만 적는다
            let doc09 = fs::read_to_string(dir.join("proj/design/docs/09-보안-권한-설계서.md")).unwrap();
            assert_eq!(doc09.matches("/api/** 인증 필요").count(), 1, "{what}: {doc09}");
        }
        // 파일 차례가 바뀌어도 같다(가려진 규칙이 고르지 않은 파일에 있어도 확인한다)
        let mut reversed = one.access_rules.clone();
        reversed.sort_by_key(|r| !r.file.ends_with("NoticeSecurity.java"));
        let (access, note, hidden) = decide_access(&reversed, "GET", "/api/notices/{id}");
        assert!(access == ApiAccess::Auth && hidden && note.contains("가려져"), "{access:?} {note}");
        // 같은 코드를 두 번 넣으면 규칙은 하나씩이고, 같은 파일의 같은 경로라도 역할이 다르면 따로 남는다
        assert_eq!(merge_as_is_reports(vec![one.clone(), one.clone()]).access_rules, one.access_rules);
        let admin = |role: &str| AsIsReport {
            access_rules: vec![AccessRule { pattern: "/api/admin/**".into(), access: "역할 필요".into(), roles: vec![role.into()], file: "src/main/java/com/acme/config/SecurityConfig.java".into(), line: 7, ..Default::default() }],
            ..Default::default()
        };
        let roles: Vec<String> = merge_as_is_reports(vec![admin("ADMIN"), admin("OPS"), admin("ADMIN")]).access_rules.iter().map(|r| r.roles.join(",")).collect();
        assert_eq!(roles, ["ADMIN", "OPS"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// @Scheduled 인자는 괄호 짝을 세어 닫는 괄호까지 읽는다. 괄호로 묶은 곱셈식 주기(`(2 * 60) * 1000`)를 중간에서 잘라
    /// 틀린 주기(120밀리초)로 읽지 않는다. 괄호 짝이 맞지 않는 값(잘린 값)은 계산하지 않는다(모르는 주기)
    #[test]
    fn parenthesized_fixed_periods_are_read_to_the_closing_parenthesis() {
        let dir = temp_dir("sched-paren");
        let body = [
            "public class Jobs {",
            "  @Scheduled(fixedRate = (2 * 60) * 1000)",
            "  public void twoMinutes() {}",
            "  @Scheduled(fixedDelay = (5 * 60) * 1000L)",
            "  public void fiveMinutesAfter() {}",
            "  @Scheduled(initialDelay = (10 * 1000), fixedRate = ((3 * 60) * 1000))",
            "  public void threeMinutes() {}",
            "  @Scheduled(",
            "      fixedRate = 60 * 1000 /* 1분 (60초 */,",
            "      timeUnit = TimeUnit.MILLISECONDS)",
            "  public void commented() {}",
            "  @Scheduled(cron = \"0 0 2,14 * * *\", zone = \"Asia/Seoul\")",
            "  public void twiceDaily() {}",
            "}",
        ]
        .join("\n");
        write_tree(&dir, &[("src/main/java/com/acme/jobs/Jobs.java", body)]);
        let rep = analyze_codebase(&dir);
        let jobs: Vec<(&str, &str, &str, usize)> = rep.scheduled_jobs.iter().map(|j| (j.name.as_str(), j.schedule.as_str(), j.when.as_str(), j.line)).collect();
        assert_eq!(
            jobs,
            [
                ("twoMinutes", "fixedRate=120000", "2분마다", 2),
                ("fiveMinutesAfter", "fixedDelay=300000", "끝난 뒤 5분마다", 4),
                ("threeMinutes", "fixedRate=180000, initialDelay=10000", "3분마다", 6),
                ("commented", "fixedRate=60000", "1분마다", 8),
                ("twiceDaily", "0 0 2,14 * * *, zone=Asia/Seoul", "", 12),
            ]
        );
        assert!(rep.open_questions.iter().any(|q| q == "기존 예약 작업 1(2분마다)의 새 시스템 실행 방법을 정해야 합니다"), "{:?}", rep.open_questions);
        assert!(!rep.open_questions.iter().any(|q| q.contains("밀리초")), "{:?}", rep.open_questions);
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        let schedule = |job: &str| -> (String, String, String) {
            let r = b.local_aws.resources.iter().find(|r| r.service == "scheduler" && r.config["job"] == job).unwrap_or_else(|| panic!("{job}: {:?}", b.local_aws.resources));
            let cfg = |k: &str| r.config.get(k).cloned().unwrap_or_default();
            (cfg("state"), cfg("scheduleExpression"), cfg("why"))
        };
        for (job, rate) in [("twoMinutes", "rate(2 minutes)"), ("threeMinutes", "rate(3 minutes)"), ("commented", "rate(1 minute)")] {
            assert_eq!((schedule(job).0.as_str(), schedule(job).1.as_str()), ("ENABLED", rate), "{job}: {:?}", schedule(job));
        }
        assert!(schedule("fiveMinutesAfter").2.contains("끝난 뒤") && !schedule("fiveMinutesAfter").2.contains("밀리초"), "{:?}", schedule("fiveMinutesAfter"));
        // 잘린 값(괄호 짝이 맞지 않음)은 계산하지 않는다
        use crate::design::infra::period_ms;
        assert_eq!(period_ms("(2 * 60) * 1000", None), Some(120_000));
        assert_eq!(period_ms("((2 * 60)) * (1000)", None), Some(120_000));
        for cut in ["(2 * 60", "2 * 60)", ")2 * 60(", "(5 * 60) * (1000", "((2 * 60) * 1000"] {
            assert_eq!(period_ms(cut, None), None, "{cut}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 병합할 때 같은 상대 경로·같은 이름의 예약 작업이라도 일정이 다르면 다른 작업이다(다른 저장소가 같은 경로에 같은 이름의 작업을 둠).
    /// 둘 다 남기고 이름을 갈라 새 인프라 일정과 대응표에 모두 넣는다. 같은 코드를 두 번 넣으면(일정까지 같음) 지금처럼 하나다
    #[test]
    fn same_path_jobs_with_different_schedules_from_two_sources_are_both_kept() {
        let dir = temp_dir("merge-same-path-job");
        let job = |cron: &str| format!("public class CleanupJob {{\n  @Scheduled(cron = \"{cron}\")\n  public void run() {{ }}\n}}\n");
        let node = |cron: &str| format!("const cron = require('node-cron');\ncron.schedule('{cron}', () => purge());\n");
        write_tree(&dir.join("a"), &[("jobs/cleanup.js", node("*/5 * * * *")), ("src/main/java/com/acme/batch/CleanupJob.java", job("0 0 1 * * *"))]);
        write_tree(&dir.join("b"), &[("jobs/cleanup.js", node("0 4 * * *")), ("src/main/java/com/acme/batch/CleanupJob.java", job("0 0 4 * * *"))]);
        let (a, b) = (analyze_codebase(&dir.join("a")), analyze_codebase(&dir.join("b")));
        let merged = merge_as_is_reports(vec![a.clone(), b.clone()]);
        let jobs: BTreeSet<(&str, &str, &str)> = merged.scheduled_jobs.iter().map(|j| (j.file.as_str(), j.name.as_str(), j.schedule.as_str())).collect();
        assert_eq!(
            jobs,
            BTreeSet::from([
                ("jobs/cleanup.js", "cron 작업", "*/5 * * * *"),
                ("jobs/cleanup.js", "cron 작업", "0 4 * * *"),
                ("src/main/java/com/acme/batch/CleanupJob.java", "run", "0 0 1 * * *"),
                ("src/main/java/com/acme/batch/CleanupJob.java", "run", "0 0 4 * * *"),
            ])
        );
        let ops: BTreeMap<&str, &str> = merged.ops_dependencies.iter().filter(|o| o.kind == "예약 작업").map(|o| (o.name.as_str(), o.detail.as_str())).collect();
        assert_eq!(
            ops,
            BTreeMap::from([
                ("cleanup.cron 작업", "5분마다 (*/5 * * * *)"),
                ("cleanup.cron 작업 2", "매일 04:00 (0 4 * * *)"),
                ("CleanupJob.run", "매일 01:00 (0 0 1 * * *)"),
                ("CleanupJob.run 2", "매일 04:00 (0 0 4 * * *)"),
            ]),
            "{:?}",
            merged.ops_dependencies
        );
        // 새 인프라: 작업마다 일정 하나, 대응표에 모두 '대응'
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": merged.ops_dependencies } });
        let bundle = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        let schedules: BTreeMap<String, String> = bundle.local_aws.resources.iter().filter(|r| r.service == "scheduler").map(|r| (r.config["job"].clone(), r.config["scheduleExpression"].clone())).collect();
        assert_eq!(
            schedules,
            BTreeMap::from([
                ("cleanup.cron 작업".to_string(), "cron(0/5 * * * ? *)".to_string()),
                ("cleanup.cron 작업 2".to_string(), "cron(0 4 * * ? *)".to_string()),
                ("CleanupJob.run".to_string(), "cron(0 1 * * ? *)".to_string()),
                ("CleanupJob.run 2".to_string(), "cron(0 4 * * ? *)".to_string()),
            ])
        );
        let ops_tf = bundle.files.iter().find(|f| f.path == "infra/terraform/ops.tf").unwrap();
        assert!(["cron(0/5 * * * ? *)", "cron(0 4 * * ? *)", "cron(0 1 * * ? *)"].iter().all(|e| ops_tf.content.contains(e)), "{}", ops_tf.content);
        let cov: Vec<(&str, &str)> = bundle.ops_coverage.iter().filter(|c| c.kind == "예약 작업").map(|c| (c.name.as_str(), c.status.as_str())).collect();
        assert!(cov.len() == 4 && cov.iter().all(|(_, s)| *s == "대응"), "{cov:?}");
        // 같은 코드를 두 번 넣으면(같은 경로·이름·일정) 하나다
        let twice = merge_as_is_reports(vec![a.clone(), a.clone()]);
        assert_eq!((&twice.scheduled_jobs, &twice.ops_dependencies), (&a.scheduled_jobs, &a.ops_dependencies));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 고치기 전에 저장한 분석은 접근 규칙을 경로 규칙 → 나머지 요청 '/**'(표시 없음) → 로그인 화면 차례로 남겼다.
    /// 그런 분석으로 초안을 만들어도 차례를 바로잡아 로그인 화면을 공개로 두고, 엉뚱한 '가려진 규칙' 확인을 내지 않는다(다시 분석한 것과 같다).
    /// 새 분석은 바로잡지 않는다: 직접 적은 '/**' 뒤에 가려진 공개 규칙을 로그인 화면으로 잘못 보고 열지 않는다
    #[test]
    fn analysis_saved_in_the_old_rule_order_keeps_the_login_page_public() {
        let dir = temp_dir("sec-old-order");
        let security = "public class SecurityConfig extends WebSecurityConfigurerAdapter {\n  protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests()\n      .antMatchers(\"/api/**\").authenticated()\n      .anyRequest().authenticated()\n      .and().formLogin().loginPage(\"/login\").permitAll();\n  }\n}\n";
        write_tree(
            &dir.join("asis"),
            &[
                ("src/main/java/com/acme/config/SecurityConfig.java", security.into()),
                ("src/main/java/com/acme/web/LoginController.java", "@RestController\npublic class LoginController {\n  @PostMapping(\"/login\")\n  public Token login(@RequestBody Login body) { return auth.login(body); }\n}\n".into()),
                ("src/main/java/com/acme/web/OrderController.java", "@RestController\n@RequestMapping(\"/api/orders\")\npublic class OrderController {\n  @GetMapping\n  public List<Order> list() { return repo.findAll(); }\n}\n".into()),
            ],
        );
        let fresh = analyze_codebase(&dir.join("asis"));
        // 고치기 전의 저장 꼴: 차례 표시가 없고, 나머지 요청은 표시 없는 '/**', 로그인 화면은 맨 뒤
        let file = "src/main/java/com/acme/config/SecurityConfig.java";
        let mut stored = serde_json::to_value(&fresh).unwrap();
        let obj = stored.as_object_mut().unwrap();
        obj.remove("accessRulesOrdered");
        obj.insert(
            "accessRules".into(),
            json!([
                { "pattern": "/api/**", "method": "", "access": "인증 필요", "roles": [], "file": file, "line": 4 },
                { "pattern": "/**", "method": "", "access": "인증 필요", "roles": [], "file": file, "line": 5 },
                { "pattern": "/login", "method": "", "access": "공개", "roles": [], "file": file, "line": 6 }
            ]),
        );
        let old: AsIsReport = serde_json::from_value(stored).unwrap();
        let design = |rep: &AsIsReport| -> (BTreeMap<String, String>, Vec<String>) {
            let draft = synthesize_rebuild_design("주문", rep, &DocExtractResult::default());
            let model = write_checked(&dir.join("proj"), &draft);
            let auth = model["interfaces"].as_array().unwrap().iter().map(|i| (format!("{} {}", i["method"].as_str().unwrap(), i["path"].as_str().unwrap()), i["contract"]["auth"].as_str().unwrap().to_string())).collect();
            (auth, draft.warnings)
        };
        let (auth, warnings) = design(&old);
        assert_eq!(auth.get("POST /login").map(String::as_str), Some("public"), "{auth:?}");
        assert_eq!(auth.get("GET /api/orders").map(String::as_str), Some("bearer"), "{auth:?}");
        assert!(!warnings.iter().any(|w| w.contains("가려진")), "{warnings:?}");
        // 다시 분석한 것과 같은 설계가 나온다
        assert_eq!(auth, design(&fresh).0);
        // 병합(서버는 원천이 하나여도 합친다)도 차례를 바로잡아 남긴다
        let order: Vec<(&str, &str, bool)> = fresh.access_rules.iter().map(|r| (r.pattern.as_str(), r.access.as_str(), r.any_request)).collect();
        assert_eq!(order, [("/login", "공개", false), ("/api/**", "인증 필요", false), ("/**", "인증 필요", true)]);
        let merged = merge_as_is_reports(vec![old.clone()]);
        assert_eq!(merged.access_rules.iter().map(|r| (r.pattern.as_str(), r.access.as_str(), r.any_request)).collect::<Vec<_>>(), order);
        // 새 분석의 직접 적은 '/**' 뒤 공개 규칙은 가려진 규칙 그대로다(공개로 열지 않는다)
        write_tree(
            &dir.join("dead"),
            &[
                ("src/main/java/com/acme/config/SecurityConfig.java", "public class SecurityConfig extends WebSecurityConfigurerAdapter {\n  protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests()\n      .antMatchers(\"/**\").authenticated()\n      .antMatchers(\"/api/public/**\").permitAll();\n  }\n}\n".into()),
                ("src/main/java/com/acme/web/NoticeController.java", "@RestController\n@RequestMapping(\"/api/public/notices\")\npublic class NoticeController {\n  @GetMapping\n  public List<Notice> list() { return repo.findAll(); }\n}\n".into()),
            ],
        );
        let (auth, warnings) = design(&analyze_codebase(&dir.join("dead")));
        assert_eq!(auth.get("GET /api/public/notices").map(String::as_str), Some("bearer"), "{auth:?}");
        assert!(warnings.iter().any(|w| w.contains("앞 규칙에 가려진")), "{warnings:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 예전에 저장한 분석(차례 표시 없음)의 규칙 차례를 바로잡을 때, 직접 적은 '/**' 뒤의 죽은 공개 규칙(`/public/**`, `/health`)을 로그인 화면으로 보고
    /// 맨 앞으로 옮기지 않는다(공개로 열지 않는다). 로그인 화면 꼴 주소 하나만 뒤에 있을 때 옮기고, 예전 분석으로 만든 초안은 다시 분석하라고 알린다
    #[test]
    fn an_old_analysis_does_not_open_dead_public_rules_after_a_written_catch_all() {
        let file = "src/main/java/com/acme/config/SecurityConfig.java";
        let r = |pattern: &str, access: &str, line: usize| AccessRule { pattern: pattern.into(), access: access.into(), file: file.into(), line, ..Default::default() };
        let order_of = |rules: &[AccessRule]| -> Vec<String> { legacy_access_order(rules).into_iter().map(|x| format!("{}{}", x.pattern, if x.any_request { "(나머지)" } else { "" })).collect() };
        let dead = [
            vec![r("/**", "인증 필요", 4), r("/public/**", "공개", 5)],
            vec![r("/**", "인증 필요", 4), r("/public/**", "공개", 5), r("/login", "공개", 7)],
            vec![r("/**", "인증 필요", 4), r("/health", "공개", 5)],
        ];
        // 가를 수 없는 꼴은 바꾸지 않는다(죽은 공개 규칙은 앞 규칙에 가려진 규칙으로 남는다)
        for old in &dead {
            assert_eq!(order_of(old), old.iter().map(|x| x.pattern.clone()).collect::<Vec<_>>());
        }
        // 로그인 화면 꼴 주소 하나만 뒤에 있는 꼴은 바로잡는다
        assert_eq!(order_of(&[r("/api/**", "인증 필요", 4), r("/**", "인증 필요", 5), r("/login", "공개", 6)]), ["/login", "/api/**", "/**(나머지)"]);
        assert_eq!(order_of(&[r("/**", "인증 필요", 5), r("/member/loginForm", "공개", 6)]), ["/member/loginForm", "/**(나머지)"]);

        // 초안: 예전 꼴로 저장한 분석으로 만들어도 공개로 열리지 않고, 다시 분석하라는 경고가 나온다
        let dir = temp_dir("sec-old-dead");
        write_tree(
            &dir.join("asis"),
            &[
                (file, "public class SecurityConfig extends WebSecurityConfigurerAdapter {\n  protected void configure(HttpSecurity http) throws Exception {\n    http.authorizeRequests()\n      .antMatchers(\"/**\").authenticated()\n      .antMatchers(\"/public/**\", \"/health\").permitAll()\n      .and().formLogin().loginPage(\"/login\");\n  }\n}\n".into()),
                ("src/main/java/com/acme/web/NoticeController.java", "@RestController\n@RequestMapping(\"/public/notices\")\npublic class NoticeController {\n  @GetMapping\n  public List<Notice> list() { return repo.findAll(); }\n}\n".into()),
                ("src/main/java/com/acme/web/HealthController.java", "@RestController\npublic class HealthController {\n  @GetMapping(\"/health\")\n  public String health() { return \"ok\"; }\n}\n".into()),
                ("src/main/java/com/acme/web/LoginController.java", "@RestController\npublic class LoginController {\n  @PostMapping(\"/login\")\n  public Token login(@RequestBody Login body) { return auth.login(body); }\n}\n".into()),
            ],
        );
        let fresh = analyze_codebase(&dir.join("asis"));
        let design = |rep: &AsIsReport| -> (BTreeMap<String, String>, Vec<String>) {
            let draft = synthesize_rebuild_design("공지", rep, &DocExtractResult::default());
            let model = write_checked(&dir.join("proj"), &draft);
            let auth = model["interfaces"].as_array().unwrap().iter().map(|i| (format!("{} {}", i["method"].as_str().unwrap(), i["path"].as_str().unwrap()), i["contract"]["auth"].as_str().unwrap().to_string())).collect();
            (auth, draft.warnings)
        };
        let again = "예전에 저장한 분석이라 API 접근 기준이 정확하지 않을 수 있습니다. 기존 코드를 다시 분석하십시오";
        for old in &dead {
            let mut stored = serde_json::to_value(&fresh).unwrap();
            let obj = stored.as_object_mut().unwrap();
            obj.remove("accessRulesOrdered");
            obj.insert("accessRules".into(), serde_json::to_value(old).unwrap());
            let (auth, warnings) = design(&serde_json::from_value(stored).unwrap());
            for api in ["GET /public/notices", "GET /health", "POST /login"] {
                assert_eq!(auth.get(api).map(String::as_str), Some("bearer"), "{old:?}: {auth:?}");
            }
            assert!(warnings.iter().any(|w| w == again), "{warnings:?}");
        }
        // 새 분석(차례 표시 있음)은 경고가 없고, 직접 적은 '/**' 뒤의 공개 규칙은 그대로 가려진 규칙이다
        let (auth, warnings) = design(&fresh);
        assert_eq!((auth.get("GET /public/notices").map(String::as_str), auth.get("POST /login").map(String::as_str)), (Some("bearer"), Some("public")), "{auth:?}");
        assert!(!warnings.iter().any(|w| w.contains("예전에 저장한 분석")), "{warnings:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 보안 설정끼리(한 저장소의 여러 설정이든 여러 원천의 병합이든) 같은 요청에 처음 맞는 규칙이 접근을 달리 정하면, 어느 설정이 이 요청을 맡는지 모르므로
    /// 공개로 설계하지 않고 'API 접근 기준 확인'에 넣는다. 넓이가 같으면 더 엄한 규칙을 기준으로 두어 결과가 파일·원천 차례와 관계없다
    #[test]
    fn security_configs_that_disagree_on_a_request_never_open_it_to_the_public() {
        let rule = |file: &str, method: &str, pattern: &str, access: &str| AccessRule { pattern: pattern.into(), method: method.into(), access: access.into(), file: file.into(), line: 4, ..Default::default() };
        let any = |file: &str, access: &str| AccessRule { any_request: true, ..rule(file, "", "/**", access) };
        // 두 차례로 이어 붙여도 결과(접근·내부 메모·확인 표시)가 같다
        let both = |a: &[AccessRule], b: &[AccessRule], method: &str, path: &str| -> (ApiAccess, String, bool) {
            let ab = decide_access(&[a, b].concat(), method, path);
            assert_eq!(ab, decide_access(&[b, a].concat(), method, path), "차례에 따라 달라짐: {method} {path}");
            ab
        };
        let order_rules = [rule("order/OrderSecurity.java", "", "/api/**", "인증 필요")];
        // 넓이가 같은 '/api/** 공개'와 '/api/** 인증 필요': 더 엄한 규칙을 기준으로 두고 확인한다
        let (access, note, hidden) = both(&[rule("notice/NoticeSecurity.java", "", "/api/**", "공개")], &order_rules, "GET", "/api/orders/{id}");
        assert!(access == ApiAccess::Auth && hidden && note.contains("보안 설정끼리 이 요청의 접근이 어긋남") && note.contains("/api/** 공개 (notice/NoticeSecurity.java:4)"), "{access:?} {note}");
        // 메서드만 더 좁은 'GET /api/** 공개'는 그 규칙을 기준으로 두되 공개로 두지 않는다. 그 규칙이 닿지 않는 메서드는 그대로
        let catalog_rules = [rule("catalog/CatalogSecurity.java", "GET", "/api/**", "공개")];
        let (access, note, hidden) = both(&catalog_rules, &order_rules, "GET", "/api/orders/{id}");
        assert!(access == ApiAccess::Conditional && hidden && note.contains("공개로 두지 않음"), "{access:?} {note}");
        assert_eq!(both(&catalog_rules, &order_rules, "POST", "/api/orders"), (ApiAccess::Auth, "접근 기준: 기존 보안 설정 /api/** 인증 필요 (order/OrderSecurity.java:4)".to_string(), false));
        // 두 원천의 보안 설정이 같은 상대 경로면 한 파일처럼 이어진다. 경로·메서드까지 같은 규칙이 접근을 달리 정하면 어긋난 것으로 본다
        let same = "src/main/java/com/acme/config/SecurityConfig.java";
        let (access, _, hidden) = both(&[rule(same, "", "/api/**", "공개")], &[rule(same, "", "/api/**", "인증 필요")], "GET", "/api/orders/{id}");
        assert_eq!((access, hidden), (ApiAccess::Auth, true));
        // 나머지 요청 기본값끼리 어긋나도 같다
        let (access, _, hidden) = both(&[any("web/WebSecurity.java", "공개")], &[any("api/ApiSecurity.java", "인증 필요")], "GET", "/reports");
        assert_eq!((access, hidden), (ApiAccess::Auth, true));
        // 공개 경로 규칙과 다른 설정의 비공개 나머지 요청 기본값(anyRequest)도 어긋난 것으로 본다(그 설정이 이 요청을 맡으면 인증이 필요하다).
        // 예전에는 다른 설정의 기본값을 견주지 않아 공개였다. 로그인·가입·토큰 경로만 공개 그대로다(다른 설정의 기본값이 맡을 리 없다)
        let (auth_rules, order_any) = ([rule("auth/AuthSecurity.java", "", "/api/auth/**", "공개")], [any("order/OrderSecurity.java", "인증 필요")]);
        assert_eq!(both(&auth_rules, &order_any, "POST", "/api/auth/login").0, ApiAccess::Public);
        let (access, note, hidden) = both(&auth_rules, &order_any, "GET", "/api/auth/me");
        assert!(access == ApiAccess::Conditional && hidden && note.contains("나머지 요청 기본값 /** 인증 필요 (order/OrderSecurity.java:4)"), "{access:?} {note}");
        // 접근이 같으면 어긋나지 않는다
        assert!(!both(&order_rules, &[rule("pay/PaySecurity.java", "", "/api/**", "인증 필요")], "GET", "/api/orders/{id}").2);

        // 분석 → 병합 → 초안: 다른 저장소의 공개 규칙 때문에 주문 저장소의 인증 API 를 공개로 설계하지 않는다(두 차례 모두 같다)
        let dir = temp_dir("sec-conflict");
        let sec = |class: &str, chain: &str| format!("public class {class} extends WebSecurityConfigurerAdapter {{\n  protected void configure(HttpSecurity http) throws Exception {{\n    http.authorizeRequests()\n      {chain};\n  }}\n}}\n");
        let ctrl = |class: &str, base: &str| format!("@RestController\n@RequestMapping(\"{base}\")\npublic class {class} {{\n  @GetMapping(\"/{{id}}\")\n  public Object get(@PathVariable Long id) {{ return repo.findById(id).orElseThrow(); }}\n}}\n");
        let repo = |name: &str, files: &[(&str, String)]| {
            write_tree(&dir.join(name), files);
            analyze_codebase(&dir.join(name))
        };
        let cfg = "src/main/java/com/acme/config/SecurityConfig.java";
        let order = repo("order", &[("src/main/java/com/acme/order/OrderSecurity.java", sec("OrderSecurity", ".antMatchers(\"/api/**\").authenticated()")), ("src/main/java/com/acme/order/OrderController.java", ctrl("OrderController", "/api/orders"))]);
        let notice = repo("notice", &[("src/main/java/com/acme/notice/NoticeSecurity.java", sec("NoticeSecurity", ".antMatchers(\"/api/**\").permitAll()")), ("src/main/java/com/acme/notice/NoticeController.java", ctrl("NoticeController", "/api/notices"))]);
        let catalog = repo("catalog", &[("src/main/java/com/acme/catalog/CatalogSecurity.java", sec("CatalogSecurity", ".antMatchers(HttpMethod.GET, \"/api/**\").permitAll()"))]);
        let order_same = repo("order-same", &[(cfg, sec("SecurityConfig", ".antMatchers(\"/api/**\").authenticated()")), ("src/main/java/com/acme/order/OrderController.java", ctrl("OrderController", "/api/orders"))]);
        let notice_same = repo("notice-same", &[(cfg, sec("SecurityConfig", ".antMatchers(\"/api/**\").permitAll()"))]);
        // 저장소 하나에 보안 설정 둘: 공지 전용 설정의 더 좁은 공개 규칙도 다른 설정의 인증 규칙과 어긋나면 공개로 두지 않는다
        let one = repo(
            "one",
            &[
                ("src/main/java/com/acme/a/ApiSecurity.java", sec("ApiSecurity", ".antMatchers(\"/api/**\").authenticated()")),
                ("src/main/java/com/acme/b/NoticeSecurity.java", sec("NoticeSecurity", ".antMatchers(HttpMethod.GET, \"/api/notices/**\").permitAll()")),
                ("src/main/java/com/acme/web/NoticeController.java", ctrl("NoticeController", "/api/notices")),
            ],
        );
        // (GET 한 건의 인증 방식, 동작 접근, 'API 접근 기준 확인'에 이어졌는지, 경고)
        let design_get = |parts: Vec<AsIsReport>, path: &str| -> (String, String, bool, Vec<String>) {
            let draft = synthesize_rebuild_design("주문", &merge_as_is_reports(parts), &DocExtractResult::default());
            let model = write_checked(&dir.join("proj"), &draft);
            let get = model["interfaces"].as_array().unwrap().iter().find(|i| i["method"] == "GET" && i["path"] == path).cloned().unwrap_or_else(|| panic!("{}", model["interfaces"]));
            let act = model["actions"].as_array().unwrap().iter().find(|a| a["interface"] == get["id"]).cloned().unwrap();
            let checked = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "API 접근 기준 확인").is_some_and(|rule| act["steps"].as_array().unwrap().iter().any(|s| s["rules"].as_array().is_some_and(|rs| rs.contains(&rule["id"]))));
            (get["contract"]["auth"].as_str().unwrap().to_string(), act["access"].as_str().unwrap().to_string(), checked, draft.warnings)
        };
        // 주문 저장소만 분석하면 확인 없이 인증 필요
        let (auth, access, checked, _) = design_get(vec![order.clone()], "/api/orders/{id}");
        assert_eq!((auth.as_str(), access.as_str(), checked), ("bearer", "인증된 사용자", false));
        for (what, other, base, label) in [
            ("공지 저장소의 /api/** 공개", &notice, &order, "인증된 사용자(접근 기준 확인 필요)"),
            ("카탈로그 저장소의 GET /api/** 공개", &catalog, &order, "조건을 만족한 사용자(기존 접근 조건 확인 필요)"),
            ("같은 상대 경로의 보안 설정", &notice_same, &order_same, "인증된 사용자(접근 기준 확인 필요)"),
        ] {
            let ab = design_get(vec![other.clone(), base.clone()], "/api/orders/{id}");
            let ba = design_get(vec![base.clone(), other.clone()], "/api/orders/{id}");
            assert_eq!((ab.0.as_str(), ab.1.as_str(), ab.2), ("bearer", label, true), "{what}: 기존에 인증이 필요하던 API 를 공개로 설계하면 안 됨");
            assert_eq!((&ab.0, &ab.1, ab.2), (&ba.0, &ba.1, ba.2), "{what}: 원천 차례에 따라 달라짐");
            assert!(ab.3.iter().any(|w| w.contains("보안 설정끼리 접근 기준이 어긋나는 API")) && !ab.3.iter().any(|w| w.contains("앞 규칙에 가려진")), "{what}: {:?}", ab.3);
        }
        // 저장소 하나의 두 설정: 파일 차례를 뒤집어도 같다
        let mut reversed = one.clone();
        reversed.access_rules.reverse();
        for rep in [&one, &reversed] {
            let (auth, access, checked, warnings) = design_get(vec![rep.clone()], "/api/notices/{id}");
            assert_eq!((auth.as_str(), access.as_str(), checked), ("bearer", "조건을 만족한 사용자(기존 접근 조건 확인 필요)", true), "{:?}", rep.access_rules);
            assert!(warnings.iter().any(|w| w.contains("보안 설정끼리 접근 기준이 어긋나는 API 1건")), "{warnings:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 보안 설정 한 벌(체인 `chain` 은 4번째 줄)
    fn security_java(class: &str, chain: &str) -> String {
        format!("public class {class} extends WebSecurityConfigurerAdapter {{\n  protected void configure(HttpSecurity http) throws Exception {{\n    http.authorizeRequests()\n      {chain};\n  }}\n}}\n")
    }

    /// `{base}/{id}` GET 하나가 있는 컨트롤러
    fn get_by_id_java(class: &str, base: &str) -> String {
        format!("@RestController\n@RequestMapping(\"{base}\")\npublic class {class} {{\n  @GetMapping(\"/{{id}}\")\n  public Object get(@PathVariable Long id) {{ return repo.findById(id).orElseThrow(); }}\n}}\n")
    }

    /// 분석 결과로 만든 초안에서 API 한 건의 (인증 방식, 동작 접근, 'API 접근 기준 확인'에 이어졌는지, 경고, 내부 메모)
    fn drafted_api_access(proj: &Path, rep: &AsIsReport, method: &str, path: &str) -> (String, String, bool, Vec<String>, String) {
        let draft = synthesize_rebuild_design("주문", rep, &DocExtractResult::default());
        let model = write_checked(proj, &draft);
        let api = model["interfaces"].as_array().unwrap().iter().find(|i| i["method"] == method && i["path"] == path).cloned().unwrap_or_else(|| panic!("{method} {path}: {}", model["interfaces"]));
        let act = model["actions"].as_array().unwrap().iter().find(|a| a["interface"] == api["id"]).cloned().unwrap();
        let checked = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "API 접근 기준 확인").is_some_and(|rule| act["steps"].as_array().unwrap().iter().any(|s| s["rules"].as_array().is_some_and(|rs| rs.contains(&rule["id"]))));
        (api["contract"]["auth"].as_str().unwrap().to_string(), act["access"].as_str().unwrap().to_string(), checked, draft.warnings, api["internal"]["note"].as_str().unwrap_or("").to_string())
    }

    /// 분석 결과로 만든 초안의 회의용 글(내부 메모를 뺀 원본과 문서)
    fn meeting_text_of(proj: &Path, rep: &AsIsReport) -> String {
        let draft = synthesize_rebuild_design("주문", rep, &DocExtractResult::default());
        let model = write_checked(proj, &draft);
        let docs: Vec<String> = draft.files.iter().filter(|f| f.path.ends_with(".md")).map(|f| crate::design::prose::strip_internal_blocks(&f.content, false)).collect();
        format!("{}\n{}", serde_json::to_string(&check::strip_internal(&model)).unwrap(), docs.join("\n"))
    }

    /// 고른 규칙이 공개 경로 규칙인데 다른 보안 설정이 이 요청에 처음 맞는 규칙이 비공개 나머지 요청 기본값(anyRequest 인증·역할)이면,
    /// 어느 설정이 이 요청을 맡는지 모르므로 공개로 설계하지 않고 'API 접근 기준 확인'에 넣는다(파일·원천 차례와 관계없다).
    /// 로그인·가입·토큰 경로는 다른 설정의 기본값이 맡을 리 없으므로 공개 그대로다. 보안 설정이 하나뿐인 저장소는 지금과 같다
    #[test]
    fn a_public_path_rule_does_not_open_a_request_another_security_config_closes_by_default() {
        let rule = |file: &str, pattern: &str, access: &str| AccessRule { pattern: pattern.into(), access: access.into(), file: file.into(), line: 4, ..Default::default() };
        let any = |file: &str, access: &str, roles: &[&str]| AccessRule { any_request: true, line: 5, roles: roles.iter().map(|r| r.to_string()).collect(), ..rule(file, "/**", access) };
        // 두 차례로 이어 붙여도 결과(접근·내부 메모·확인 표시)가 같다
        let both = |a: &[AccessRule], b: &[AccessRule], method: &str, path: &str| -> (ApiAccess, String, bool) {
            let ab = decide_access(&[a, b].concat(), method, path);
            assert_eq!(ab, decide_access(&[b, a].concat(), method, path), "차례에 따라 달라짐: {method} {path}");
            ab
        };
        let notice = [rule("notice/NoticeSecurity.java", "/api/**", "공개")];
        let order = "order/OrderSecurity.java";
        for closed in [vec![any(order, "인증 필요", &[])], vec![rule(order, "/login", "공개"), any(order, "인증 필요", &[])], vec![any(order, "역할 필요", &["USER"])]] {
            let (access, note, hidden) = both(&notice, &closed, "GET", "/api/orders/{id}");
            assert!(access == ApiAccess::Conditional && hidden, "{closed:?}: {access:?} {note}");
            assert!(note.contains("보안 설정끼리 이 요청의 접근이 어긋남") && note.contains("다른 보안 설정은 나머지 요청 기본값 /** ") && note.contains("공개로 두지 않음"), "{note}");
            // 로그인·가입·토큰 경로는 공개 그대로
            for (method, path) in [("POST", "/api/auth/login"), ("POST", "/api/members/signup"), ("POST", "/api/token")] {
                assert_eq!(both(&notice, &closed, method, path), (ApiAccess::Public, "접근 기준: 기존 보안 설정 /api/** 공개 (notice/NoticeSecurity.java:4)".to_string(), false), "{method} {path}");
            }
        }
        // 다른 설정의 기본값도 공개면 어긋나지 않는다
        assert_eq!(both(&notice, &[any(order, "공개", &[])], "GET", "/api/orders/{id}").0, ApiAccess::Public);
        // 고른 경로 규칙이 공개가 아니면 지금처럼 그 규칙을 기준으로 두고 확인하지 않는다
        let admin = [AccessRule { roles: vec!["ADMIN".into()], ..rule("admin/AdminSecurity.java", "/api/admin/**", "역할 필요") }];
        assert_eq!(both(&admin, &[any(order, "인증 필요", &[])], "GET", "/api/admin/{id}"), (ApiAccess::Role(vec!["ADMIN".into()]), "접근 기준: 기존 보안 설정 /api/admin/** 역할 필요 (admin/AdminSecurity.java:4)".to_string(), false));
        // 보안 설정 하나 안의 경로 공개 규칙과 그 설정의 기본값은 어긋남이 아니다(Spring 이 견주는 차례 그대로)
        let web = [rule("web/WebSecurity.java", "/api/public/**", "공개"), any("web/WebSecurity.java", "인증 필요", &[])];
        assert_eq!(decide_access(&web, "GET", "/api/public/notices/{id}"), (ApiAccess::Public, "접근 기준: 기존 보안 설정 /api/public/** 공개 (web/WebSecurity.java:4)".to_string(), false));

        // 분석 → 병합 → 초안: 공지 저장소의 '/api/** 공개' 때문에 주문 저장소(나머지 요청 인증·역할)의 API 를 공개로 설계하지 않는다
        let dir = temp_dir("sec-any-request");
        let repo = |name: &str, files: &[(&str, String)]| {
            write_tree(&dir.join(name), files);
            analyze_codebase(&dir.join(name))
        };
        let proj = dir.join("proj");
        let notice = repo("notice", &[("src/main/java/com/acme/notice/NoticeSecurity.java", security_java("NoticeSecurity", ".antMatchers(\"/api/**\").permitAll()")), ("src/main/java/com/acme/notice/NoticeController.java", get_by_id_java("NoticeController", "/api/notices"))]);
        let chains = [(".antMatchers(\"/login\").permitAll()\n      .anyRequest().authenticated()", "인증된 사용자"), (".anyRequest().authenticated()", "인증된 사용자"), (".anyRequest().hasRole(\"USER\")", "USER 역할이 있는 사용자")];
        let mut orders = Vec::new();
        for (i, (chain, alone)) in chains.into_iter().enumerate() {
            let order = repo(&format!("order{i}"), &[("src/main/java/com/acme/order/OrderSecurity.java", security_java("OrderSecurity", chain)), ("src/main/java/com/acme/order/OrderController.java", get_by_id_java("OrderController", "/api/orders"))]);
            // 주문 저장소만 분석하면 확인 없이 인증·역할 필요
            let only = drafted_api_access(&proj, &merge_as_is_reports(vec![order.clone()]), "GET", "/api/orders/{id}");
            assert_eq!((only.0.as_str(), only.1.as_str(), only.2), ("bearer", alone, false), "{chain}");
            let ab = drafted_api_access(&proj, &merge_as_is_reports(vec![notice.clone(), order.clone()]), "GET", "/api/orders/{id}");
            let ba = drafted_api_access(&proj, &merge_as_is_reports(vec![order.clone(), notice.clone()]), "GET", "/api/orders/{id}");
            assert_eq!((ab.0.as_str(), ab.1.as_str(), ab.2), ("bearer", "조건을 만족한 사용자(기존 접근 조건 확인 필요)", true), "{chain}: 기존에 인증이 필요하던 API 를 공개로 설계하면 안 됨");
            assert_eq!((&ab.0, &ab.1, ab.2), (&ba.0, &ba.1, ba.2), "{chain}: 원천 차례에 따라 달라짐");
            assert!(ab.3.iter().any(|w| w.contains("보안 설정끼리 접근 기준이 어긋나는 API")) && !ab.3.iter().any(|w| w.contains("앞 규칙에 가려진")), "{chain}: {:?}", ab.3);
            orders.push(order);
        }
        // 회의용 원본·문서에는 내부 메모(설정 파일·나머지 요청 기본값)가 나가지 않는다
        let meeting = meeting_text_of(&proj, &merge_as_is_reports(vec![notice.clone(), orders[1].clone()]));
        for bad in ["나머지 요청 기본값", "보안 설정끼리 이 요청의 접근이 어긋남", ".java"] {
            assert!(!meeting.contains(bad), "회의용 글에 '{bad}'");
        }
        // 로그인 경로는 다른 저장소의 나머지 요청 인증과 합쳐도 공개이고, 같은 공개 규칙 아래의 다른 API 는 확인 대상이다
        let auth_ctrl = "@RestController\n@RequestMapping(\"/api/auth\")\npublic class AuthController {\n  @PostMapping(\"/login\")\n  public Token login(@RequestBody Login body) { return auth.login(body); }\n  @GetMapping(\"/me\")\n  public Object me() { return auth.me(); }\n}\n";
        let auth = repo("auth", &[("src/main/java/com/acme/auth/AuthSecurity.java", security_java("AuthSecurity", ".antMatchers(\"/api/auth/**\").permitAll()")), ("src/main/java/com/acme/auth/AuthController.java", auth_ctrl.into())]);
        for parts in [vec![auth.clone(), orders[1].clone()], vec![orders[1].clone(), auth.clone()]] {
            let merged = merge_as_is_reports(parts);
            let login = drafted_api_access(&proj, &merged, "POST", "/api/auth/login");
            assert_eq!((login.0.as_str(), login.1.as_str(), login.2), ("public", "누구나 호출 가능(공개 경로)", false), "{:?}", merged.access_rules);
            let me = drafted_api_access(&proj, &merged, "GET", "/api/auth/me");
            assert_eq!((me.0.as_str(), me.2), ("bearer", true), "{:?}", merged.access_rules);
            assert_eq!(drafted_api_access(&proj, &merged, "GET", "/api/orders/{id}").1, "인증된 사용자", "공개 규칙이 닿지 않는 API 는 그대로");
        }
        // 저장소 하나의 두 설정: 공지 전용 'GET /api/notices/** 공개'와 다른 설정의 나머지 요청 인증도 확인 대상이다(파일 차례와 관계없다)
        let one = repo(
            "one",
            &[
                ("src/main/java/com/acme/a/ApiSecurity.java", security_java("ApiSecurity", ".anyRequest().authenticated()")),
                ("src/main/java/com/acme/b/NoticeSecurity.java", security_java("NoticeSecurity", ".antMatchers(HttpMethod.GET, \"/api/notices/**\").permitAll()")),
                ("src/main/java/com/acme/web/NoticeController.java", get_by_id_java("NoticeController", "/api/notices")),
            ],
        );
        let mut reversed = one.clone();
        reversed.access_rules.reverse();
        for rep in [&one, &reversed] {
            let (auth, access, checked, warnings, _) = drafted_api_access(&proj, rep, "GET", "/api/notices/{id}");
            assert_eq!((auth.as_str(), access.as_str(), checked), ("bearer", "조건을 만족한 사용자(기존 접근 조건 확인 필요)", true), "{:?}", rep.access_rules);
            assert!(warnings.iter().any(|w| w.contains("보안 설정끼리 접근 기준이 어긋나는 API 1건")), "{warnings:?}");
        }
        // 보안 설정이 하나뿐인 저장소는 지금과 같다: 그 설정의 경로 공개 규칙은 공개, 나머지는 기본값(확인 없음)
        let single = repo(
            "single",
            &[
                ("src/main/java/com/acme/config/SecurityConfig.java", security_java("SecurityConfig", ".antMatchers(\"/api/public/**\").permitAll()\n      .anyRequest().authenticated()")),
                ("src/main/java/com/acme/web/NoticeController.java", get_by_id_java("NoticeController", "/api/public/notices")),
                ("src/main/java/com/acme/order/OrderController.java", get_by_id_java("OrderController", "/api/orders")),
            ],
        );
        for rep in [single.clone(), merge_as_is_reports(vec![single.clone()])] {
            let (auth, access, checked, warnings, _) = drafted_api_access(&proj, &rep, "GET", "/api/public/notices/{id}");
            assert_eq!((auth.as_str(), access.as_str(), checked), ("public", "누구나 호출 가능(공개 경로)", false));
            assert!(!warnings.iter().any(|w| w.contains("어긋나") || w.contains("가려진")), "{warnings:?}");
            assert_eq!(drafted_api_access(&proj, &rep, "GET", "/api/orders/{id}").1, "인증된 사용자");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 다른 보안 설정의 나머지 요청 기본값과 견주지 않는 예외는 인증 시작 경로(로그인·가입·토큰 발급)에만 둔다.
    /// 로그인 꼴 낱말로 끝나도 자원 하나에 딸린 업무 API(`/rooms/{id}/join`)나, 업무 동작에도 쓰는 낱말(join·register·token·refresh)이
    /// 계정·인증 경로가 아닌 곳에 붙은 API(`/rooms/join`)는 확인 대상이다. 파일·원천 차례와 관계없고, 보안 설정이 하나뿐인 저장소는 지금과 같다
    #[test]
    fn only_auth_entry_paths_skip_the_other_security_configs_default() {
        let rule = |file: &str, pattern: &str| AccessRule { pattern: pattern.into(), access: "공개".into(), file: file.into(), line: 4, ..Default::default() };
        let any = |file: &str| AccessRule { pattern: "/**".into(), access: "인증 필요".into(), file: file.into(), line: 5, any_request: true, ..Default::default() };
        // 두 차례로 이어 붙여도 결과(접근·내부 메모·확인 표시)가 같다
        let both = |a: &[AccessRule], b: &[AccessRule], path: &str| -> (ApiAccess, String, bool) {
            let ab = decide_access(&[a, b].concat(), "POST", path);
            assert_eq!(ab, decide_access(&[b, a].concat(), "POST", path), "차례에 따라 달라짐: {path}");
            ab
        };
        let notice = [rule("notice/NoticeSecurity.java", "/api/**"), rule("notice/NoticeSecurity.java", "/login")];
        let order = [any("order/OrderSecurity.java")];
        // 업무 API: 공개로 두지 않고 다른 설정의 나머지 요청 기본값과 어긋난 것으로 확인한다(같은 꼴의 leave 와 같다)
        let business = ["/api/rooms/{id}/join", "/api/events/{id}/register", "/api/payments/{id}/token", "/api/rooms/{id}/leave", "/api/rooms/join"];
        for path in business.iter().chain(&["/api/rooms/:id/join", "/api/lectures/register", "/api/push/token", "/api/cache/refresh", "/api/admin/members/register"]) {
            let (access, note, hidden) = both(&notice, &order, path);
            assert!(access == ApiAccess::Conditional && hidden, "{path}: {access:?} {note}");
            assert!(note.contains("다른 보안 설정은 나머지 요청 기본값 /** 인증 필요 (order/OrderSecurity.java:5)") && note.contains("공개로 두지 않음"), "{path}: {note}");
        }
        // 인증 시작 경로: 공개 그대로
        let entry = ["/api/auth/login", "/api/members/signup", "/api/token", "/login", "/api/members/join"];
        for path in entry.iter().chain(&["/api/oauth2/token", "/api/v1/auth/token/refresh", "/api/users/register", "/api/admin/login", "/api/auth/logout"]) {
            let (access, note, hidden) = both(&notice, &order, path);
            assert_eq!((&access, hidden), (&ApiAccess::Public, false), "{path}: {note}");
            assert!(note.starts_with("접근 기준: 기존 보안 설정 ") && note.contains("(notice/NoticeSecurity.java:4)"), "{path}: {note}");
        }
        // 경로 변수 꼴(`{id}`·`:id`·`<id>`)이 있거나, 업무 동작에도 쓰는 낱말이 계정·인증 경로 밖에 붙으면 인증 시작 경로가 아니다
        for (path, want) in [("/api/rooms/<int:id>/join", false), ("/api/auth/{provider}/login", false), ("/api/rooms/join", false), ("/api/orders/{id}", false), ("/member/join", true), ("/register", true), ("/api/v2/token", true), ("/rest/auth/refresh", true)] {
            assert_eq!(auth_entry_path(path), want, "{path}");
        }

        // 분석 → 병합 → 초안: 공지 저장소의 경로 공개 규칙('/api/**', '/login')과 모임 저장소의 나머지 요청 인증을 두 차례로 합친다
        let dir = temp_dir("sec-auth-entry");
        let repo = |name: &str, files: &[(&str, String)]| {
            write_tree(&dir.join(name), files);
            analyze_codebase(&dir.join(name))
        };
        let proj = dir.join("proj");
        let notice = repo("notice", &[("src/main/java/com/acme/notice/NoticeSecurity.java", security_java("NoticeSecurity", ".antMatchers(\"/api/**\", \"/login\").permitAll()"))]);
        let mappings: String = business.iter().chain(&entry).enumerate().map(|(i, p)| format!("  @PostMapping(\"{p}\")\n  public Object call{i}(@RequestBody Map<String, Object> body) {{ return service.call(body); }}\n")).collect();
        let club = repo(
            "club",
            &[
                ("src/main/java/com/acme/club/ClubSecurity.java", security_java("ClubSecurity", ".anyRequest().authenticated()")),
                ("src/main/java/com/acme/club/ClubController.java", format!("@RestController\npublic class ClubController {{\n{mappings}}}\n")),
            ],
        );
        // 초안의 POST API 마다 (인증 방식, 동작 접근, 'API 접근 기준 확인'에 이어졌는지)와 경고
        type Drafted = (BTreeMap<String, (String, String, bool)>, Vec<String>);
        let drafted = |rep: &AsIsReport| -> Drafted {
            let draft = synthesize_rebuild_design("모임", rep, &DocExtractResult::default());
            let model = write_checked(&proj, &draft);
            let check_rule = model["rules"].as_array().unwrap().iter().find(|r| r["name"] == "API 접근 기준 확인").map(|r| r["id"].clone());
            let apis = model["interfaces"].as_array().unwrap().iter().filter(|i| i["method"] == "POST").map(|api| {
                let act = model["actions"].as_array().unwrap().iter().find(|a| a["interface"] == api["id"]).unwrap();
                let checked = check_rule.as_ref().is_some_and(|id| act["steps"].as_array().unwrap().iter().any(|s| s["rules"].as_array().is_some_and(|rs| rs.contains(id))));
                (api["path"].as_str().unwrap().to_string(), (api["contract"]["auth"].as_str().unwrap().to_string(), act["access"].as_str().unwrap().to_string(), checked))
            });
            (apis.collect(), draft.warnings)
        };
        // 모임 저장소만 분석하면 모두 확인 없이 인증 필요
        let (only, _) = drafted(&merge_as_is_reports(vec![club.clone()]));
        assert_eq!(only.len(), business.len() + entry.len(), "{only:?}");
        assert!(only.values().all(|got| (got.0.as_str(), got.1.as_str(), got.2) == ("bearer", "인증된 사용자", false)), "{only:?}");
        let (ab, ab_warnings) = drafted(&merge_as_is_reports(vec![notice.clone(), club.clone()]));
        let (ba, ba_warnings) = drafted(&merge_as_is_reports(vec![club.clone(), notice.clone()]));
        assert_eq!(ab, ba, "원천 차례에 따라 달라짐");
        for path in business {
            let got = &ab[path];
            assert_eq!((got.0.as_str(), got.1.as_str(), got.2), ("bearer", "조건을 만족한 사용자(기존 접근 조건 확인 필요)", true), "{path}: 기존에 인증이 필요하던 업무 API 를 공개로 설계하면 안 됨");
        }
        for path in entry {
            let got = &ab[path];
            assert_eq!((got.0.as_str(), got.1.as_str(), got.2), ("public", "누구나 호출 가능(공개 경로)", false), "{path}");
        }
        for warnings in [&ab_warnings, &ba_warnings] {
            assert!(warnings.iter().any(|w| w.contains(&format!("보안 설정끼리 접근 기준이 어긋나는 API {}건", business.len()))), "{warnings:?}");
        }
        // 보안 설정이 하나뿐인 저장소는 지금과 같다: 그 설정의 경로 공개 규칙 아래 업무 API 도 공개, 확인 없음
        let single = repo(
            "single",
            &[
                ("src/main/java/com/acme/config/SecurityConfig.java", security_java("SecurityConfig", ".antMatchers(\"/api/**\").permitAll()\n      .anyRequest().authenticated()")),
                ("src/main/java/com/acme/club/ClubController.java", format!("@RestController\npublic class ClubController {{\n{mappings}}}\n")),
            ],
        );
        for rep in [single.clone(), merge_as_is_reports(vec![single.clone()])] {
            let (apis, warnings) = drafted(&rep);
            for path in business.iter().chain(&entry).filter(|p| p.starts_with("/api/")) {
                let got = &apis[*path];
                assert_eq!((got.0.as_str(), got.2), ("public", false), "{path}");
            }
            assert!(!warnings.iter().any(|w| w.contains("어긋나") || w.contains("가려진")), "{warnings:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 두 원천의 보안 설정이 같은 상대 경로에 있고 규칙이 다르면, 병합에서 한 파일의 선언 차례로 이어 붙이지 않고 다른 보안 설정으로 가른다.
    /// 넓이가 다른 규칙('GET /api/** 공개'와 '/api/** 인증 필요')이라도 원천 차례와 관계없이 같은 결과이고 공개로 두지 않는다.
    /// 가른 표시는 저장했다 다시 읽어도 남는다. 겹치지 않는 병합과 같은 원천을 두 번 넣은 병합은 지금과 같다
    #[test]
    fn same_path_security_configs_from_two_sources_stay_separate_when_merged() {
        let dir = temp_dir("sec-same-path");
        let repo = |name: &str, files: &[(&str, String)]| {
            write_tree(&dir.join(name), files);
            analyze_codebase(&dir.join(name))
        };
        let proj = dir.join("proj");
        let cfg = "src/main/java/com/acme/config/SecurityConfig.java";
        let catalog_same = repo("catalog-same", &[(cfg, security_java("SecurityConfig", ".antMatchers(HttpMethod.GET, \"/api/**\").permitAll()"))]);
        let order_same = repo("order-same", &[(cfg, security_java("SecurityConfig", ".antMatchers(\"/api/**\").authenticated()")), ("src/main/java/com/acme/order/OrderController.java", get_by_id_java("OrderController", "/api/orders"))]);
        let only = drafted_api_access(&proj, &merge_as_is_reports(vec![order_same.clone()]), "GET", "/api/orders/{id}");
        assert_eq!((only.0.as_str(), only.1.as_str(), only.2), ("bearer", "인증된 사용자", false));
        let ab_rep = merge_as_is_reports(vec![catalog_same.clone(), order_same.clone()]);
        let ab = drafted_api_access(&proj, &ab_rep, "GET", "/api/orders/{id}");
        let ba = drafted_api_access(&proj, &merge_as_is_reports(vec![order_same.clone(), catalog_same.clone()]), "GET", "/api/orders/{id}");
        assert_eq!((ab.0.as_str(), ab.1.as_str(), ab.2), ("bearer", "조건을 만족한 사용자(기존 접근 조건 확인 필요)", true), "기존에 인증이 필요하던 API 를 공개로 설계하면 안 됨: {:?}", ab_rep.access_rules);
        assert_eq!((&ab.0, &ab.1, ab.2), (&ba.0, &ba.1, ba.2), "원천 차례에 따라 달라짐");
        for got in [&ab, &ba] {
            assert!(got.3.iter().any(|w| w.contains("보안 설정끼리 접근 기준이 어긋나는 API 1건")) && !got.3.iter().any(|w| w.contains("앞 규칙에 가려진")), "{:?}", got.3);
            // 내부 메모에 어느 원천의 설정인지 남긴다
            assert!(got.4.contains("보안 설정끼리 이 요청의 접근이 어긋남") && got.4.contains(&format!("({cfg}:4, 2번째 분석 대상)")), "{}", got.4);
        }
        // 회의용 원본·문서에는 원천 표시·설정 파일이 나가지 않는다
        let meeting = meeting_text_of(&proj, &ab_rep);
        for bad in ["분석 대상", "보안 설정끼리 이 요청의 접근이 어긋남", ".java"] {
            assert!(!meeting.contains(bad), "회의용 글에 '{bad}'");
        }
        // 저장했다 다시 읽어도(JSON) 가른 표시가 남아 같은 설계가 나온다. 표시는 뒤 원천의 규칙에만 붙는다
        let stored_json = serde_json::to_value(&ab_rep).unwrap();
        let marked: Vec<(&str, &str)> = stored_json["accessRules"].as_array().unwrap().iter().filter(|r| r.get("origin").is_some()).map(|r| (r["pattern"].as_str().unwrap(), r["access"].as_str().unwrap())).collect();
        assert_eq!(marked, [("/api/**", "인증 필요")], "{}", stored_json["accessRules"]);
        let stored: AsIsReport = serde_json::from_value(stored_json).unwrap();
        assert_eq!(stored, ab_rep);
        let again = drafted_api_access(&proj, &stored, "GET", "/api/orders/{id}");
        assert_eq!((&again.0, &again.1, again.2, &again.4), (&ab.0, &ab.1, ab.2, &ab.4));
        // 반대쪽: 'A /api/public/** 공개, /api/** 인증'과 'B /api/** 공개'는 두 설정 모두 /api/public 을 공개로 두므로 원천 차례와 관계없이 공개다
        let a = repo("a-same", &[(cfg, security_java("SecurityConfig", ".antMatchers(\"/api/public/**\").permitAll()\n      .antMatchers(\"/api/**\").authenticated()")), ("src/main/java/com/acme/web/NoticeController.java", get_by_id_java("NoticeController", "/api/public/notices"))]);
        let b = repo("b-same", &[(cfg, security_java("SecurityConfig", ".antMatchers(\"/api/**\").permitAll()"))]);
        for parts in [vec![a.clone(), b.clone()], vec![b.clone(), a.clone()]] {
            let merged = merge_as_is_reports(parts);
            let got = drafted_api_access(&proj, &merged, "GET", "/api/public/notices/{id}");
            assert_eq!((got.0.as_str(), got.2), ("public", false), "{:?}", merged.access_rules);
        }
        // 겹치지 않는 병합(다른 경로의 보안 설정)은 지금처럼 규칙을 그대로 잇고, 같은 원천을 두 번 넣으면 규칙은 그대로다
        let catalog = repo("catalog", &[("src/main/java/com/acme/catalog/CatalogSecurity.java", security_java("CatalogSecurity", ".antMatchers(HttpMethod.GET, \"/api/**\").permitAll()"))]);
        assert_eq!(merge_as_is_reports(vec![catalog.clone(), order_same.clone()]).access_rules, [catalog.access_rules.clone(), order_same.access_rules.clone()].concat());
        assert_eq!(merge_as_is_reports(vec![order_same.clone(), order_same.clone()]).access_rules, order_same.access_rules);
        // 세 번째 원천이 첫 원천과 같은 코드면 더하지 않는다
        assert_eq!(merge_as_is_reports(vec![order_same.clone(), catalog_same.clone(), order_same.clone()]).access_rules, merge_as_is_reports(vec![order_same.clone(), catalog_same.clone()]).access_rules);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 시험용 의사 난수(선형 합동). 같은 씨앗이면 같은 차례
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }
    }

    /// 무작위 보안 설정 한 벌: 경로 규칙 0~3개(선언 차례)와, 반쯤은 나머지 요청 기본값
    fn random_security_config(rng: &mut Rng, file: &str) -> Vec<AccessRule> {
        const PATTERNS: [&str; 8] = ["/api/**", "/api/orders/**", "/api/orders/*", "/api/notices/**", "/api/auth/**", "/login", "/**", "/api/public/**"];
        const METHODS: [&str; 4] = ["", "", "GET", "POST"];
        let access = |rng: &mut Rng| -> (String, Vec<String>) {
            match rng.below(6) {
                0 | 1 => ("공개".into(), Vec::new()),
                2 => ("인증 필요".into(), Vec::new()),
                3 => ("역할 필요".into(), vec![["USER", "ADMIN"][rng.below(2)].to_string()]),
                4 => ("거부".into(), Vec::new()),
                _ => ("조건부".into(), Vec::new()),
            }
        };
        let mut rules = Vec::new();
        for line in 1..=rng.below(4) {
            let (access, roles) = access(rng);
            rules.push(AccessRule { pattern: PATTERNS[rng.below(PATTERNS.len())].into(), method: METHODS[rng.below(METHODS.len())].into(), access, roles, file: file.into(), line, ..Default::default() });
        }
        if rng.below(2) == 0 {
            let (access, roles) = access(rng);
            rules.push(AccessRule { pattern: "/**".into(), access, roles, file: file.into(), line: 9, any_request: true, ..Default::default() });
        }
        rules
    }

    /// 보안 설정 한 벌에서 이 요청에 처음 맞는 규칙(경로 규칙의 선언 차례, 없으면 나머지 요청 기본값)
    fn first_rule_for<'a>(config: &'a [AccessRule], method: &str, path: &str) -> Option<&'a AccessRule> {
        let fits = |r: &&AccessRule| (r.method.is_empty() || r.method == method) && ant_match(&r.pattern, path);
        config.iter().filter(|r| !r.any_request).find(fits).or_else(|| config.iter().filter(|r| r.any_request).find(fits))
    }

    /// 무작위 보안 설정 묶음에서: 설정(파일)의 차례를 바꾸거나 설정 사이에 규칙을 섞어 이어도, 같은 상대 경로에 설정을 둔 원천을 어느 차례로 합쳐도
    /// 접근 기준이 같다. 공개로 둔 요청은 어느 설정이 처음 맞는 규칙도 비공개가 아니다(인증 시작 경로의 다른 설정 기본값만 뺀다.
    /// 로그인 꼴 낱말로 끝나는 업무 API 는 빼지 않는다)
    #[test]
    fn access_decisions_do_not_depend_on_config_or_source_order() {
        const REQUESTS: [(&str, &str); 11] = [
            ("GET", "/api/orders/{id}"),
            ("POST", "/api/orders"),
            ("GET", "/api/notices/{id}"),
            ("POST", "/api/auth/login"),
            ("GET", "/api/auth/me"),
            ("GET", "/api/public/x"),
            ("GET", "/health"),
            ("POST", "/login"),
            ("POST", "/api/auth/token"),
            ("POST", "/api/orders/{id}/join"),
            ("POST", "/api/orders/join"),
        ];
        let orders_of = |n: usize| -> Vec<Vec<usize>> {
            match n {
                1 => vec![vec![0]],
                2 => vec![vec![0, 1], vec![1, 0]],
                _ => vec![vec![0, 1, 2], vec![0, 2, 1], vec![1, 0, 2], vec![1, 2, 0], vec![2, 0, 1], vec![2, 1, 0]],
            }
        };
        let closed_somewhere = |configs: &[Vec<AccessRule>], method: &str, path: &str| configs.iter().filter_map(|c| first_rule_for(c, method, path)).any(|f| f.access != "공개" && !(f.any_request && auth_entry_path(path)));
        let mut rng = Rng(0x5ec_2026_1208);
        // 보안 설정 파일 1~3개(저장소 하나 또는 경로가 다른 원천)
        let files = ["a/ASecurity.java", "b/BSecurity.java", "c/CSecurity.java"];
        for _ in 0..1500 {
            let n = 1 + rng.below(3);
            let configs: Vec<Vec<AccessRule>> = files[..n].iter().map(|f| random_security_config(&mut rng, f)).collect();
            let mut orders: Vec<Vec<AccessRule>> = orders_of(n).iter().map(|o| o.iter().flat_map(|&i| configs[i].clone()).collect()).collect();
            let (mut mixed, mut at) = (Vec::new(), vec![0; n]);
            loop {
                let left: Vec<usize> = (0..n).filter(|&i| at[i] < configs[i].len()).collect();
                if left.is_empty() {
                    break;
                }
                let i = left[rng.below(left.len())];
                mixed.push(configs[i][at[i]].clone());
                at[i] += 1;
            }
            orders.push(mixed);
            for (method, path) in REQUESTS {
                let want = decide_access(&orders[0], method, path);
                for rules in &orders[1..] {
                    assert_eq!(decide_access(rules, method, path), want, "차례에 따라 달라짐: {method} {path} {configs:?}");
                }
                assert!(want.0 != ApiAccess::Public || !closed_somewhere(&configs, method, path), "다른 설정이 막는 요청을 공개로 둠: {method} {path} {configs:?}");
            }
        }
        // 원천 2~3개를 합침: 보안 설정이 대개 같은 상대 경로에 있다
        for _ in 0..600 {
            let n = 2 + rng.below(2);
            let parts: Vec<AsIsReport> = (0..n)
                .map(|_| {
                    let file = if rng.below(4) == 0 { "src/main/java/com/acme/web/WebSecurity.java" } else { "src/main/java/com/acme/config/SecurityConfig.java" };
                    AsIsReport { access_rules: random_security_config(&mut rng, file), access_rules_ordered: true, ..Default::default() }
                })
                .collect();
            let configs: Vec<Vec<AccessRule>> = parts.iter().map(|p| p.access_rules.clone()).collect();
            let merged: Vec<AsIsReport> = orders_of(n).iter().map(|o| merge_as_is_reports(o.iter().map(|&i| parts[i].clone()).collect())).collect();
            for (method, path) in REQUESTS {
                let got: Vec<(ApiAccess, bool)> = merged.iter().map(|m| decide_access(&m.access_rules, method, path)).map(|(access, _, hidden)| (access, hidden)).collect();
                assert!(got.iter().all(|g| *g == got[0]), "원천 차례에 따라 달라짐: {method} {path} {got:?} {configs:?}");
                assert!(got[0].0 != ApiAccess::Public || !closed_somewhere(&configs, method, path), "다른 원천이 막는 요청을 공개로 둠: {method} {path} {configs:?}");
            }
        }
    }

    fn draft_model(draft: &SynthesizedDraft) -> Value {
        serde_json::from_str(&draft.files.iter().find(|f| f.path == "design/model.json").unwrap().content).unwrap()
    }

    /// 원본으로 만든 생성 파일(인프라 묶음·로컬 AWS·개발환경)을 한 글로 모은다. 인프라 PR 은 이 파일들에서 고른다
    fn generated_text(model: &Value, slug: &str) -> String {
        let infra_bundle = crate::design::infra::generate_bundle_from_model_for(model, Some(slug));
        let dev = crate::design::devenv::generate_bundle_from_model(model, false);
        infra_bundle.files.iter().chain(&infra_bundle.local_aws.files).chain(&dev.files).map(|f| format!("== {}\n{}\n", f.path, f.content)).collect()
    }

    /// 이름에 PASS·PW·PWD·AUTH 만 있는 환경 변수와, 비밀 꼴 설정 열쇠(spring.datasource.password 등)에 든 기존 기본 비밀번호는
    /// 분석 결과·설계 원본(내부 메모)·인프라 PR 파일·.env.example 어디에도 남지 않는다. 비밀이 아닌 환경 변수의 기본값도 생성 파일에는 옮기지 않는다
    #[test]
    fn legacy_default_passwords_stay_out_of_the_analysis_the_draft_and_generated_files() {
        let dir = temp_dir("short-secret-names");
        write_tree(
            &dir,
            &[
                ("pom.xml", "<project><dependencies><dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-mail</artifactId></dependency></dependencies></project>".into()),
                (
                    "src/main/resources/application.properties",
                    "spring.datasource.url=${DB_URL:jdbc:mariadb://localhost:3306/shop}\nspring.datasource.password=${DB_PASS:Sh0pP4ss2019}\nspring.mail.host=${SMTP_HOST:smtp.legacy-shop.example}\nspring.mail.password=${SMTP_PW:MailPw!2020}\nlegacy.report.password=${REPORT_P:Rp-2018x}\n".into(),
                ),
                ("src/main/resources/application.yml", "app:\n  mysql:\n    pwd: ${MYSQL_PWD:Pwd#2017}\n  partner:\n    auth: ${PARTNER_AUTH:Auth-2016}\n".into()),
                ("src/main/java/com/shop/config/MailConfig.java", "public class MailConfig {\n  @Value(\"${MAIL_PASS:Inline-2015}\") String pass;\n}\n".into()),
                ("src/main/java/com/shop/web/OrderController.java", "@RestController\n@RequestMapping(\"/api/orders\")\npublic class OrderController {\n  @GetMapping\n  public List<Order> list() { return null; }\n  @PostMapping\n  public Order create() { return null; }\n}\n".into()),
            ],
        );
        let secrets = ["Sh0pP4ss2019", "MailPw!2020", "Rp-2018x", "Pwd#2017", "Auth-2016", "Inline-2015"];
        let rep = analyze_codebase(&dir);
        let rep_json = serde_json::to_string(&rep).unwrap();
        for s in secrets {
            assert!(!rep_json.contains(s), "분석 결과에 '{s}'");
        }
        let env = |n: &str| rep.ops_dependencies.iter().find(|o| o.kind == "환경 변수" && o.name == n).map(|o| o.detail.clone()).unwrap_or_default();
        for n in ["DB_PASS", "SMTP_PW", "REPORT_P", "MYSQL_PWD", "PARTNER_AUTH", "MAIL_PASS"] {
            assert_eq!(env(n), "기본값 (값 숨김)", "{n}");
        }
        // 비밀이 아닌 기본값은 분석 화면(내부용)에는 그대로 보인다
        assert_eq!(env("SMTP_HOST"), "기본값 smtp.legacy-shop.example");
        let draft = synthesize_rebuild_design("쇼핑몰 리빌드", &rep, &DocExtractResult::default());
        let all_draft: String = draft.files.iter().map(|f| f.content.as_str()).collect();
        let model = draft_model(&draft);
        let generated = generated_text(&model, "shop");
        for s in secrets {
            assert!(!all_draft.contains(s), "초안(설계 원본 포함)에 '{s}'");
            assert!(!generated.contains(s), "생성 파일에 '{s}'");
        }
        assert!(!generated.contains("smtp.legacy-shop.example"), "비밀이 아닌 기존 기본값도 생성 파일에 옮기지 않는다");
        // 짧은 이름의 비밀값과 비밀 꼴 설정에 쓰인 환경 변수는 Secrets Manager 에 이름만 만든다
        let ops = crate::design::infra::generate_bundle_from_model_for(&model, Some("shop")).files.into_iter().find(|f| f.path == "infra/terraform/ops.tf").map(|f| f.content).unwrap();
        for n in ["db_pass", "smtp_pw", "report_p", "mysql_pwd", "partner_auth", "mail_pass"] {
            assert!(ops.contains(&format!("resource \"aws_secretsmanager_secret\" \"env_{n}\"")), "{n}\n{ops}");
        }
        assert!(ops.contains("resource \"aws_ssm_parameter\" \"env_smtp_host\"") && ops.contains("기존 환경 변수 SMTP_HOST(기존 기본값 있음, 값은 옮기지 않음)"), "{ops}");
        let env_example = crate::design::devenv::generate_bundle_from_model(&model, false).files.into_iter().find(|f| f.path == ".env.example").map(|f| f.content).unwrap();
        assert!(env_example.contains("# SMTP_PW — 기존 src/main/resources/application.properties:4 (비밀값: 실제 값을 커밋하지 마십시오)\nSMTP_PW=\n"), "{env_example}");
        // 한 기준(infra::is_secret_env)으로 가른다: 짧은 낱말은 이름을 나눈 낱말이거나 이름 끝일 때
        for name in ["DB_PASS", "SMTP_PW", "MYSQL_PWD", "ORACLE_PWD", "MAIL_PASS2", "dbPass", "DBPASS", "KEY_PASSPHRASE", "BASIC_AUTH", "partner.api.auth", "spring.datasource.password", "jwt.secret"] {
            assert!(crate::design::infra::is_secret_env(name), "{name}");
        }
        for name in ["SMTP_HOST", "DB_URL", "DB_USER", "EXPORT_DIR", "PASSENGER_LIMIT", "AUTHOR_NAME", "OAUTH_REDIRECT_URI", "spring.mail.host"] {
            assert!(!crate::design::infra::is_secret_env(name), "{name}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 열쇠가 겹치는 항목(한 파일의 여러 화면, 이름·문장이 같은 규칙, 이름이 같은 예약 작업)도
    /// 같은 분석으로 초안을 다시 만들면 같은 번호를 받고, 거짓 '다시 분석에서 빠진 기존 항목'이 생기지 않는다
    #[test]
    fn the_same_analysis_keeps_every_id_even_when_keys_collide() {
        let dir = temp_dir("carry-collide");
        write_tree(
            &dir,
            &[
                ("src/server/routes.js", "app.get('/api/orders', listOrders);\napp.get('/api/orders/:id', getOrder);\napp.get('/api/customers', listCustomers);\n".into()),
                ("src/App.tsx", "export default function App() {\n  return (<Routes>\n    <Route path=\"/orders\" element={<Orders/>} />\n    <Route path=\"/orders/:id\" element={<OrderDetail/>} />\n    <Route path=\"/customers\" element={<Customers/>} />\n  </Routes>);\n}\n".into()),
                ("src/main/java/com/acme/order/service/OrderService.java", "public class OrderService {\n  public void delete(Long id) {\n    orders.deleteById(id);\n  }\n  public void deleteItem(Long id) {\n    items.deleteById(id);\n  }\n}\n".into()),
                ("src/main/java/com/acme/jobs/StockJob.java", "public class StockJob {\n  @Scheduled(cron = \"0 0 1 * * *\")\n  public void run() { }\n}\n".into()),
                ("src/main/java/com/acme/jobs/ReportJob.java", "public class ReportJob {\n  @Scheduled(cron = \"0 0 6 * * *\")\n  public void run() { }\n}\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        assert_eq!(rep.screens.iter().filter(|s| s.file == "src/App.tsx").count(), 3, "{:?}", rep.screens);
        let d1 = synthesize_rebuild_design("주문 관리 리빌드", &rep, &DocExtractResult::default());
        let m1 = draft_model(&d1);
        let titles = |m: &Value| m["screens"].as_array().unwrap().iter().map(|s| format!("{}={}", s["title"].as_str().unwrap(), s["id"].as_str().unwrap())).collect::<Vec<_>>();
        assert_eq!(titles(&m1).len(), 3, "{:?}", titles(&m1));
        let deletes = m1["rules"].as_array().unwrap().iter().filter(|r| r["text"].as_str().unwrap_or("").contains("물리 삭제")).count();
        assert_eq!(deletes, 2, "이름·문장이 같은 물리 삭제 규칙 둘: {}", m1["rules"]);
        let d2 = synthesize_rebuild_design_with("주문 관리 리빌드", &rep, &DocExtractResult::default(), Some(&m1));
        let m2 = draft_model(&d2);
        let d3 = synthesize_rebuild_design_with("주문 관리 리빌드", &rep, &DocExtractResult::default(), Some(&m2));
        let m3 = draft_model(&d3);
        assert_eq!(titles(&m1), titles(&m2));
        assert_eq!(m1, m2, "같은 분석이면 원본이 그대로여야 한다(번호·보류 목록 포함)");
        assert_eq!(m2, m3);
        for d in [&d2, &d3] {
            let carry = d.carry.as_ref().unwrap();
            assert!(carry.added == 0 && carry.retired.is_empty(), "{carry:?}");
        }
        assert!(m3["internal"]["retiredIds"].as_array().unwrap().is_empty(), "{}", m3["internal"]["retiredIds"]);
        assert!(!m3["planned"].as_array().unwrap().iter().any(|p| p["title"].as_str().unwrap_or("").starts_with("다시 분석에서 빠진")));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 한 번 빠졌다가 다시 나타난 같은 API·화면은 옛 번호를 되찾는다(부분 분석으로 한 번 빠져도). 되찾은 번호는 retiredIds 에서 빠진다
    #[test]
    fn items_that_come_back_get_their_old_ids_again() {
        let dir = temp_dir("carry-return");
        legacy_order_fixture(&dir);
        let lists = |m: &Value| -> BTreeMap<String, String> {
            let mut out = BTreeMap::new();
            for i in m["interfaces"].as_array().unwrap() {
                out.insert(format!("IF {} {}", i["method"].as_str().unwrap(), i["path"].as_str().unwrap()), i["id"].as_str().unwrap().to_string());
            }
            for s in m["screens"].as_array().unwrap() {
                let els: Vec<&str> = s["elements"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
                out.insert(format!("UI {}", s["internal"]["asIsSource"].as_str().unwrap_or("")), format!("{} {}", s["id"].as_str().unwrap(), els.join(",")));
            }
            out
        };
        let v1 = draft_model(&synthesize_rebuild_design("주문 관리 리빌드", &analyze_codebase(&dir), &DocExtractResult::default()));
        let ctrl = dir.join("src/main/java/com/acme/order/web/CustomerController.java");
        let body = fs::read_to_string(&ctrl).unwrap();
        fs::remove_file(&ctrl).unwrap();
        let mut part = analyze_codebase(&dir);
        part.partial = true;
        let v2 = draft_model(&synthesize_rebuild_design_with("주문 관리 리빌드", &part, &DocExtractResult::default(), Some(&v1)));
        let customers_if = lists(&v1)["IF GET /api/customers"].clone();
        assert!(v2["internal"]["retiredIds"].as_array().unwrap().iter().any(|v| v == customers_if.as_str()), "{}", v2["internal"]["retiredIds"]);
        assert!(v2["internal"]["retiredKeys"].as_array().is_some_and(|a| a.iter().any(|k| k["id"] == customers_if.as_str() && k["key"] == "ep:GET /api/customers")), "{}", v2["internal"]["retiredKeys"]);
        fs::write(&ctrl, body).unwrap();
        let d3 = synthesize_rebuild_design_with("주문 관리 리빌드", &analyze_codebase(&dir), &DocExtractResult::default(), Some(&v2));
        let v3 = draft_model(&d3);
        assert_eq!(lists(&v1), lists(&v3), "돌아온 API·화면·화면 항목은 v1 의 번호를 다시 받는다");
        let retired_v3: Vec<&str> = v3["internal"]["retiredIds"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(!retired_v3.contains(&customers_if.as_str()), "되찾은 번호는 빠진 번호 목록에서 뺀다: {retired_v3:?}");
        assert!(!v3["internal"]["retiredKeys"].as_array().unwrap().iter().any(|k| k["id"] == customers_if.as_str()));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Next.js·Node + Prisma 레거시는 schema.prisma 의 datasource provider 로 DB 엔진을 밝힌다(이관 계획과 DB 운영 의존성이 빠지지 않게)
    #[test]
    fn prisma_datasource_provider_names_the_legacy_database() {
        let dir = temp_dir("prisma-provider");
        write_tree(
            &dir,
            &[
                ("package.json", r#"{"dependencies":{"next":"14.2.0","react":"18.3.0","@prisma/client":"5.20.0","next-auth":"4.24.0"}}"#.into()),
                ("prisma/schema.prisma", "generator client {\n  provider = \"prisma-client-js\"\n}\n\ndatasource db {\n  provider = \"mysql\"\n  url      = env(\"DATABASE_URL\")\n}\n\nmodel Order {\n  id     Int    @id @default(autoincrement())\n  status String\n}\n".into()),
                ("app/api/orders/route.ts", "export async function GET() { return Response.json([]); }\nexport async function POST() { return Response.json({}); }\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        assert_eq!(rep.integrations, ["MySQL"], "generator 의 provider(prisma-client-js)는 DB 가 아니다");
        assert!(rep.stack.iter().any(|s| s.kind == "데이터베이스" && s.name == "MySQL" && s.file == "prisma/schema.prisma" && s.line == 6), "{:?}", rep.stack);
        assert!(rep.ops_dependencies.iter().any(|o| o.kind == "데이터베이스" && o.name == "MySQL"), "{:?}", rep.ops_dependencies);
        assert!(rep.ops_dependencies.iter().any(|o| o.kind == "환경 변수" && o.name == "DATABASE_URL" && o.file == "prisma/schema.prisma" && o.line == 7));
        let model = draft_model(&synthesize_rebuild_design("주문", &rep, &DocExtractResult::default()));
        assert_eq!(model["infra"]["datastores"][0]["legacyEngine"], "MySQL");
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("next-shop"));
        assert!(b.files.iter().any(|f| f.path == "infra/migration/README.md" && f.content.starts_with("# 데이터 이관 계획: 기존 MySQL")), "{:?}", b.files.iter().map(|f| &f.path).collect::<Vec<_>>());
        assert_eq!(b.ops_coverage.iter().find(|c| c.kind == "데이터베이스").map(|c| c.status.as_str()), Some("대응"), "{:?}", b.ops_coverage);
        for (p, label) in [("postgresql", "PostgreSQL"), ("postgres", "PostgreSQL"), ("mysql", "MySQL"), ("sqlserver", "SQL Server"), ("mongodb", "MongoDB"), ("sqlite", "SQLite"), ("cockroachdb", "CockroachDB")] {
            assert_eq!(prisma_provider_label(p), Some(label), "{p}");
        }
        assert_eq!(prisma_provider_label("prisma-client-js"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 이름에 jwt 가 든 패키지(Flask-JWT-Extended 등)와 @jwt_required 같은 관용구를 JWT 인증 신호로 읽는다('인증 신호 없음' 오탐 없음)
    #[test]
    fn jwt_packages_and_decorators_count_as_auth_signals() {
        let dir = temp_dir("flask-jwt");
        write_tree(
            &dir,
            &[
                ("requirements.txt", "Flask==2.3.3\nFlask-JWT-Extended==4.6.0\npsycopg2-binary==2.9.9\n".into()),
                ("app.py", "from flask import Flask\nfrom flask_jwt_extended import jwt_required, JWTManager\napp = Flask(__name__)\n@app.post('/api/items')\n@jwt_required()\ndef create_item():\n    return {}\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        assert!(rep.endpoints.iter().any(|e| e.method == "POST" && e.path == "/api/items"), "{:?}", rep.endpoints);
        assert_eq!(rep.auth_signals, ["JWT"]);
        assert!(!rep.rebuild_risks.iter().any(|r| r.category == "인증/보안"), "{:?}", rep.rebuild_risks);
        // 의존성 이름 없이 관용구만 있어도 JWT 로 본다
        let only_code = temp_dir("flask-jwt-idiom");
        write_tree(&only_code, &[("app.py", "app = Flask(__name__)\n@app.post('/api/items')\n@jwt_required()\ndef create_item():\n    return {}\n".into())]);
        assert_eq!(analyze_codebase(&only_code).auth_signals, ["JWT"]);
        for spec in ["flask-jwt-extended", "flask_jwt_extended", "PyJWT", "djangorestframework-simplejwt", "fastapi-jwt-auth", "jsonwebtoken", "jose", "jose4j", "passport-jwt", "github.com/golang-jwt/jwt/v5", "io.jsonwebtoken:jjwt-api", "com.auth0:java-jwt", "@nestjs/jwt", "express-jwt"] {
            assert_eq!(auth_of(spec), Some("JWT"), "{spec}");
        }
        assert_eq!(auth_of("passport"), Some("Passport"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&only_code);
    }

    /// 같은 규칙이 한 곳 늘어나거나(같은 내용 n곳) 상태 값이 하나 늘어도 동작 조건 번호는 그대로다. 예전 꼴 열쇠(이름|글)로 저장된 원본도 이어받는다
    #[test]
    fn rule_ids_survive_more_repeats_and_new_status_values() {
        let dir = temp_dir("rule-key");
        let ctrl = |extra: &str| {
            format!("@RestController\n@RequestMapping(\"/api/orders\")\npublic class OrderController {{\n  @PostMapping\n  public Order create(@RequestBody Order o) {{\n    if (o.amount > 10000) {{ o.fee = 0; }}\n{extra}    return o;\n  }}\n  @GetMapping\n  public List<Order> list() {{ return null; }}\n}}\n")
        };
        let status = |vals: &str| format!("package com.acme.order.domain;\npublic enum OrderStatus {{ {vals} }}\n");
        let ctrl_path = "src/main/java/com/acme/order/web/OrderController.java";
        let enum_path = "src/main/java/com/acme/order/domain/OrderStatus.java";
        write_tree(&dir, &[(ctrl_path, ctrl("")), (enum_path, status("RECEIVED, PAID"))]);
        let v1 = draft_model(&synthesize_rebuild_design("주문", &analyze_codebase(&dir), &DocExtractResult::default()));
        write_tree(&dir, &[(ctrl_path, ctrl("    if (o.amount > 50000) { o.fee = 1; }\n")), (enum_path, status("RECEIVED, PAID, SHIPPED"))]);
        let rep2 = analyze_codebase(&dir);
        let d2 = synthesize_rebuild_design_with("주문", &rep2, &DocExtractResult::default(), Some(&v1));
        let v2 = draft_model(&d2);
        let rule = |m: &Value, part: &str| -> (String, String) {
            let r = m["rules"].as_array().unwrap().iter().find(|r| r["name"].as_str().unwrap().contains(part)).unwrap_or_else(|| panic!("{part}: {}", m["rules"]));
            (r["id"].as_str().unwrap().to_string(), r["text"].as_str().unwrap().to_string())
        };
        let (amount1, amount2) = (rule(&v1, "금액·비율 기준"), rule(&v2, "금액·비율 기준"));
        assert!(amount2.1.contains("같은 내용 2곳"), "{amount2:?}");
        assert_eq!(amount1.0, amount2.0, "같은 분기가 한 곳 늘어도 같은 번호");
        let (status1, status2) = (rule(&v1, "상태 값 기준"), rule(&v2, "상태 값 기준"));
        assert!(status2.1.contains("SHIPPED"), "{status2:?}");
        assert_eq!(status1.0, status2.0, "상태 값이 하나 늘어도 같은 번호");
        assert!(d2.carry.as_ref().unwrap().retired.is_empty(), "{:?}", d2.carry);
        // 예전 꼴 열쇠(rule:{이름}|{글}: 횟수·값 목록이 든 글)로 저장된 원본
        let mut old = v1.clone();
        for r in old["rules"].as_array_mut().unwrap() {
            let (name, text) = (r["name"].as_str().unwrap().to_string(), r["text"].as_str().unwrap().to_string());
            if r["internal"]["key"].as_str().is_some_and(|k| k.starts_with("rule")) && !r["id"].as_str().unwrap().starts_with("RL-SY") {
                r["internal"]["key"] = json!(format!("rule:{name}|{text}"));
            }
        }
        let v3 = draft_model(&synthesize_rebuild_design_with("주문", &rep2, &DocExtractResult::default(), Some(&old)));
        assert_eq!((rule(&v3, "금액·비율 기준").0, rule(&v3, "상태 값 기준").0), (amount1.0, status1.0));
        let _ = fs::remove_dir_all(&dir);
    }

    /// logging.file.path 같은 로그 폴더는 '서버 폴더'가 아니다(엉뚱한 버킷·결정 질문·위험이 생기지 않게)
    #[test]
    fn log_folders_are_not_server_folders() {
        let dir = temp_dir("log-folder");
        write_tree(
            &dir,
            &[
                (
                    "src/main/resources/application.properties",
                    "logging.file.path=/var/log/acme\nlogging.path=/var/log/acme-old\nlogging.file.name=/var/log/acme/app.log\napp.log.dir=/data/logs/acme\nserver.tomcat.accesslog.directory=/opt/tomcat/access\norder.export.dir=/var/legacy/export\ncatalog.export.dir=/var/legacy/catalog\n".into(),
                ),
                ("src/main/resources/application.yml", "logging:\n  file:\n    path: /srv/acme/logs\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        let folders: Vec<&str> = rep.ops_dependencies.iter().filter(|o| o.kind == "파일 경로").map(|o| o.name.as_str()).collect();
        assert_eq!(folders, ["order.export.dir", "catalog.export.dir"], "{:?}", rep.ops_dependencies);
        assert!(!rep.open_questions.iter().any(|q| q.contains("logging") || q.contains("log.dir") || q.contains("accesslog")), "{:?}", rep.open_questions);
        // 결정 질문도 서버 폴더 둘만(로그 폴더 없이) 번호로 묻는다
        let folder_questions: Vec<&str> = rep.open_questions.iter().filter(|q| q.contains("서버 폴더")).map(String::as_str).collect();
        assert_eq!(folder_questions, ["기존 서버 폴더 설정 1의 새 위치(파일 저장소 등)를 정해야 합니다", "기존 서버 폴더 설정 2의 새 위치(파일 저장소 등)를 정해야 합니다"]);
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        assert!(!b.files.iter().chain(&b.local_aws.files).any(|f| f.content.contains("logging") || f.content.contains("log-dir")), "로그 폴더로 버킷을 만들지 않는다");
        assert!(!is_dir_key("logging.file.path") && !is_dir_key("app.log-dir") && is_dir_key("catalog.export.dir") && is_dir_key("blog.upload.dir"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 여러 줄로 쓴 @Scheduled( … )도 예약 작업으로 읽는다. 예약 작업 신호는 있는데 일정을 읽지 못하면 '확인 필요'로 남긴다(말없이 빠지지 않게)
    #[test]
    fn reads_scheduled_annotations_written_over_several_lines() {
        let dir = temp_dir("sched-multiline");
        write_tree(
            &dir,
            &[(
                "src/main/java/com/acme/jobs/ExportJob.java",
                "public class ExportJob {\n  @Scheduled(\n      cron = \"0 0 2 * * *\",\n      zone = \"Asia/Seoul\")\n  public void exportDailyOrders() {}\n\n  @Scheduled(fixedRate = 60000)\n  public void heartbeat() {}\n}\n".into(),
            )],
        );
        let rep = analyze_codebase(&dir);
        let jobs: Vec<(&str, &str, &str, usize)> = rep.scheduled_jobs.iter().map(|j| (j.name.as_str(), j.schedule.as_str(), j.when.as_str(), j.line)).collect();
        assert_eq!(jobs, [("exportDailyOrders", "0 0 2 * * *, zone=Asia/Seoul", "매일 02:00", 2), ("heartbeat", "fixedRate=60000", "1분마다", 7)]);
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        assert!(b.ops_coverage.iter().any(|c| c.kind == "예약 작업" && c.name == "exportDailyOrders" && c.status == "대응"), "{:?}", b.ops_coverage);

        // 예약 작업 신호(Quartz)는 있는데 일정을 읽지 못함 → 운영 의존성 '확인 필요'와 감사 주의(IAC-OPS-02), 결정 질문
        let q = temp_dir("sched-unread");
        write_tree(
            &q,
            &[
                ("pom.xml", "<project>\n<dependencies>\n<dependency><groupId>org.quartz-scheduler</groupId><artifactId>quartz</artifactId></dependency>\n</dependencies>\n</project>\n".into()),
                ("src/main/java/com/acme/jobs/QuartzConfig.java", "public class QuartzConfig {\n  public Trigger trigger() { return TriggerBuilder.newTrigger().withSchedule(CronScheduleBuilder.cronSchedule(expr)).build(); }\n}\n".into()),
            ],
        );
        let rep = analyze_codebase(&q);
        assert!(rep.scheduled_jobs.is_empty() && rep.background_jobs.contains(&"주기 작업/Cron".to_string()), "{:?}", rep.background_jobs);
        let op = rep.ops_dependencies.iter().find(|o| o.kind == "예약 작업").unwrap_or_else(|| panic!("일정을 읽지 못한 예약 작업이 운영 의존성에 없음: {:?}", rep.ops_dependencies));
        assert_eq!((op.name.as_str(), op.file.as_str(), op.line), ("Quartz 예약 작업", "pom.xml", 3));
        assert!(rep.open_questions.iter().any(|x| x.contains("Quartz") && x.contains("일정")), "{:?}", rep.open_questions);
        let model = json!({ "meta": { "project": "x" }, "internal": { "opsDependencies": rep.ops_dependencies } });
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("acme"));
        assert!(b.ops_coverage.iter().any(|c| c.kind == "예약 작업" && c.status == "확인 필요"), "{:?}", b.ops_coverage);
        assert!(b.audit.findings.iter().any(|f| f.rule == "IAC-OPS-02"), "{:?}", b.audit.findings);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&q);
    }

    /// 메시지 큐·파일 저장소·캐시를 쓰는 Node 레거시를 분석 → 초안 → 인프라로 만들면, PR 로 올라가는 운영 Terraform 에
    /// SQS·S3·ElastiCache 가 실제로 있고 그것으로 '대응'을 센다(로컬 AWS 기본 큐·버킷으로 가리지 않는다)
    #[test]
    fn node_legacy_queue_storage_and_cache_get_operational_resources() {
        let dir = temp_dir("node-ops");
        write_tree(
            &dir,
            &[
                ("package.json", r#"{"dependencies":{"express":"4.19.0","kafkajs":"2.2.4","@aws-sdk/client-s3":"3.600.0","ioredis":"5.4.0","pg":"8.12.0"}}"#.into()),
                ("src/routes.js", "app.get('/api/orders', listOrders);\napp.post('/api/orders', createOrder);\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        let model = draft_model(&synthesize_rebuild_design("쇼핑몰 리빌드", &rep, &DocExtractResult::default()));
        let b = crate::design::infra::generate_bundle_from_model_for(&model, Some("shop"));
        let tf: String = b.files.iter().filter(|f| f.path.starts_with("infra/terraform/")).map(|f| format!("{}\n", f.content)).collect();
        for want in ["resource \"aws_sqs_queue\" \"message_queue\"", "resource \"aws_s3_bucket\" \"file_storage\"", "resource \"aws_elasticache_replication_group\" \"cache_redis\""] {
            assert!(tf.contains(want), "운영 Terraform 에 '{want}' 없음:\n{tf}");
        }
        assert!(!tf.contains("# 데이터저장소 cache-redis"), "{tf}");
        let cov = |kind: &str| b.ops_coverage.iter().find(|c| c.kind == kind).cloned().unwrap_or_else(|| panic!("{kind}: {:?}", b.ops_coverage));
        assert_eq!((cov("메시지 큐").status.as_str(), cov("메시지 큐").target.as_str()), ("대응", "SQS shop-local-messages"));
        assert_eq!((cov("파일 저장소").status.as_str(), cov("파일 저장소").target.as_str()), ("대응", "S3 버킷 shop-local-storage"));
        assert_eq!(cov("캐시").status, "대응");
        assert!(tf.contains("bucket = \"${var.project_name}-${var.env}-storage\""), "운영 버킷과 로컬 버킷이 같은 이름 뒷부분을 쓴다:\n{tf}");
        assert!(!b.audit.findings.iter().any(|f| f.rule == "IAC-OPS-01"), "{:?}", b.audit.findings);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 규칙 후보의 열쇠를 출처 꼴(`rulesrc:`)로 바꾼 뒤에도, 실제 초안의 기존 업무 규칙·예약 작업 동작 조건은
    /// 구현 태스크 맨 앞 'AS-IS 동작 고정'의 맥락과 대상 번호에 들어간다
    #[test]
    fn legacy_rules_of_a_real_draft_are_frozen_by_the_as_is_task() {
        let dir = temp_dir("freeze-rules");
        legacy_order_fixture(&dir);
        let model = draft_model(&synthesize_rebuild_design("주문 관리 리빌드", &analyze_codebase(&dir), &DocExtractResult::default()));
        let key_of = |r: &Value| r.pointer("/internal/key").and_then(Value::as_str).unwrap_or("").to_string();
        let rules = model["rules"].as_array().unwrap();
        let delete_rule = rules.iter().find(|r| key_of(r).starts_with("rulesrc:물리 삭제|")).unwrap_or_else(|| panic!("물리 삭제 규칙 후보: {}", model["rules"]));
        let job_rule = rules.iter().find(|r| key_of(r).starts_with("job:")).unwrap_or_else(|| panic!("예약 작업 규칙: {}", model["rules"]));
        let dag = crate::design::diff::build_task_dag(&crate::design::diff::semantic_diff("", None, "v0.1", &model), &model);
        let first = &dag[0];
        assert!(first.title.starts_with("AS-IS 동작 고정"), "{}", first.title);
        let frozen: Vec<&str> = first.context_slice["rules"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        for r in [delete_rule, job_rule] {
            let id = r["id"].as_str().unwrap();
            assert!(frozen.contains(&id) && first.refs.iter().any(|x| x == id), "{id}({}) 가 동작 고정에 없음: {frozen:?} {:?}", key_of(r), first.refs);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 변수 이름이 평범해도 비밀 꼴 자리(필드·매개변수·세터 이름, docker-compose 목록·셸 대입 열쇠, XML 속성)에 쓴 기존 기본값은
    /// 분석 결과·설계 원본에 남지 않는다. 낙타 꼴 설정 열쇠(`app.smtpPw`)도 같다. 비밀이 아닌 기본값은 분석에 그대로 보인다
    #[test]
    fn secret_fields_list_entries_and_xml_attributes_hide_legacy_defaults() {
        let dir = temp_dir("secret-places");
        write_tree(
            &dir,
            &[
                ("pom.xml", "<project><dependencies><dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-web</artifactId></dependency></dependencies></project>".into()),
                ("src/main/resources/application.properties", "app.smtpPw=${MAIL_X:SmtpPwX01}\nspring.mail.host=${MAIL_HOST:mail.legacy.example}\n".into()),
                (
                    "src/main/java/com/shop/config/MailConfig.java",
                    "package com.shop.config;\npublic class MailConfig {\n    @Value(\"${MAIL_P:JavaField01}\")\n    private String password;\n    @Value(\"${FTP_CODE:JavaSame01}\") private String ftpPassword;\n    @Value(\"${SMTP_X:AnnotOnly01}\")\n    @Nullable\n    private String mailPassword;\n    @Value(\"${SETTER_X:Setter01}\")\n    public void setSecretKey(String v) {}\n    @Value(\"${PLAIN_X:plain-host}\")\n    private String host;\n    public MailConfig(@Value(\"${API_T:CtorParam01}\") String apiToken, @Value(\"${HOST_X:ctor-host}\") String host) {}\n}\n".into(),
                ),
                ("src/main/kotlin/com/shop/Cfg.kt", "class Cfg(@Value(\"\\${KT_X:KotlinParam01}\") private val dbPw: String)\n".into()),
                ("docker-compose.yml", "services:\n  app:\n    image: shop:1\n    environment:\n      - SPRING_DATASOURCE_PASSWORD=${DB_P3:-ComposeList01}\n      - SPRING_MAIL_HOST=${MAIL_HOST3:-mail.local}\n".into()),
                ("src/main/resources/applicationContext.xml", "<beans>\n  <bean id=\"ds\" class=\"org.apache.commons.dbcp2.BasicDataSource\">\n    <property name=\"password\" value=\"${DB_PX:XmlProp01}\"/>\n  </bean>\n  <jdbc:embedded-database id=\"emb\" password=\"${DB_PY:XmlAttr02}\"/>\n</beans>\n".into()),
                (".env.example", "DB_PASSWORD=${DB_P4:-DotEnv01}\n".into()),
                ("Dockerfile", "FROM eclipse-temurin:17\nENV SPRING_DATASOURCE_PASSWORD=${DB_P5:-Docker01}\n".into()),
            ],
        );
        let secrets = ["SmtpPwX01", "JavaField01", "JavaSame01", "AnnotOnly01", "Setter01", "CtorParam01", "KotlinParam01", "ComposeList01", "XmlProp01", "XmlAttr02", "DotEnv01", "Docker01"];
        let rep = analyze_codebase(&dir);
        let env = |n: &str| rep.ops_dependencies.iter().find(|o| o.kind == "환경 변수" && o.name == n).map(|o| o.detail.clone()).unwrap_or_else(|| panic!("{n}: {:?}", rep.ops_dependencies));
        for n in ["MAIL_X", "MAIL_P", "FTP_CODE", "SMTP_X", "SETTER_X", "API_T", "KT_X", "DB_P3", "DB_PX", "DB_PY", "DB_P4", "DB_P5"] {
            assert_eq!(env(n), "기본값 (값 숨김)", "{n}");
        }
        for (n, shown) in [("PLAIN_X", "plain-host"), ("HOST_X", "ctor-host"), ("MAIL_HOST3", "mail.local"), ("MAIL_HOST", "mail.legacy.example")] {
            assert_eq!(env(n), format!("기본값 {shown}"), "비밀이 아닌 기본값은 분석에 보인다: {n}");
        }
        let rep_json = serde_json::to_string(&rep).unwrap();
        let draft = synthesize_rebuild_design("쇼핑몰 리빌드", &rep, &DocExtractResult::default());
        let all_draft: String = draft.files.iter().map(|f| f.content.as_str()).collect();
        let generated = generated_text(&draft_model(&draft), "shop");
        for s in secrets {
            assert!(!rep_json.contains(s) && !all_draft.contains(s) && !generated.contains(s), "'{s}' 가 분석·초안·생성 파일에 남음");
        }
        // 이름 찾기: 같은 줄의 선언, 애너테이션만 있는 줄 뒤의 선언(다른 애너테이션은 건너뜀), 세터, Kotlin
        assert_eq!(declared_name("\") private String password;", std::iter::empty()), Some("password".into()));
        assert_eq!(declared_name("\")", ["", "  @Nullable", "  private String apiKey;"].into_iter()), Some("apiKey".into()));
        assert_eq!(declared_name("\")", ["public void setPassword(String p) {}"].into_iter()), Some("setPassword".into()));
        assert_eq!(declared_name("\") // 메일 계정", ["private String mailPw;"].into_iter()), Some("mailPw".into()), "줄 끝 주석 뒤의 다음 줄 선언");
        assert_eq!(declared_name("\") lateinit var dbPw: String", std::iter::empty()), Some("dbPw".into()));
        assert_eq!(declared_name("/db\";", ["private String password;"].into_iter()), Some("db".into()), "문자열 안의 자리 표시는 다음 줄을 보지 않는다");
        // 국내 레거시에 흔한 줄임(PSWD·PSW)·붙여 쓴 끝말(SMTPPW)·passcode·salt 도 비밀 이름이다
        for name in ["DB_PSWD", "USER_PSW", "SMTPPW", "DOOR_PASSCODE", "HASH_SALT", "smtpPW"] {
            assert!(crate::design::infra::is_secret_env(name), "{name}");
        }
        for name in ["SALTSTACK_HOST", "PREVIEW_URL", "PASSENGER_LIMIT", "SPRING_MAIL_HOST"] {
            assert!(!crate::design::infra::is_secret_env(name), "{name}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 한 파일(App.tsx)에 화면이 여럿일 때 사이에 화면(경로)이 하나 늘어도 다른 화면·단계는 번호를 그대로 둔다(새 화면이 남의 번호를 가져가지 않는다).
    /// 원본에 남기는 열쇠는 예전과 같은 파일 열쇠(`asis:<파일>`)이고, 화면은 내부 메모의 '경로 추정'으로 가른다(다시 만들어도 원본이 바뀌지 않아 의미 Diff 에 '변경'이 생기지 않는다)
    #[test]
    fn a_route_added_between_routes_of_one_file_keeps_the_other_screen_ids() {
        let app = |routes: &[&str]| format!("export default function App() {{\n  return (<Routes>\n{}  </Routes>);\n}}\n", routes.iter().map(|r| format!("    <Route path=\"{r}\" element={{<X/>}} />\n")).collect::<String>());
        let server = "app.get('/api/orders', listOrders);\napp.get('/api/customers', listCustomers);\napp.get('/api/products', listProducts);\n".to_string();
        let dir = temp_dir("route-insert");
        write_tree(&dir, &[("server/routes.js", server.clone()), ("src/App.tsx", app(&["/orders", "/customers"]))]);
        let v1 = draft_model(&synthesize_rebuild_design("주문 관리", &analyze_codebase(&dir), &DocExtractResult::default()));
        let by_title = |m: &Value| -> BTreeMap<String, String> { m["screens"].as_array().unwrap().iter().map(|s| (s["title"].as_str().unwrap().to_string(), s["id"].as_str().unwrap().to_string())).collect() };
        let step_of = |m: &Value, screen: &str| -> String {
            m["processes"].as_array().unwrap().iter().flat_map(|p| p["steps"].as_array().unwrap()).find(|st| st["screen"] == screen).map(|st| st["id"].as_str().unwrap().to_string()).unwrap_or_default()
        };
        let (orders, customers) = (by_title(&v1)["주문 목록"].clone(), by_title(&v1)["고객 목록"].clone());
        let customers_step = step_of(&v1, &customers);
        write_tree(&dir, &[("src/App.tsx", app(&["/orders", "/products", "/customers"]))]);
        let rep2 = analyze_codebase(&dir);
        let check = |prev: &Value, label: &str| -> Value {
            let d = synthesize_rebuild_design_with("주문 관리", &rep2, &DocExtractResult::default(), Some(prev));
            let m = draft_model(&d);
            let t = by_title(&m);
            assert_eq!((t["주문 목록"].as_str(), t["고객 목록"].as_str()), (orders.as_str(), customers.as_str()), "{label}: {t:?}");
            assert!(t["상품 목록"] != orders && t["상품 목록"] != customers, "{label}: 새 화면이 다른 화면의 번호를 가져감 {t:?}");
            assert_eq!(step_of(&m, &customers), customers_step, "{label}: 단계 번호도 그대로");
            assert!(!d.carry.as_ref().unwrap().retired.iter().any(|r| r.contains("고객 목록") || r.contains("주문 목록")), "{label}: {:?}", d.carry);
            m
        };
        // 원본에 남기는 열쇠는 예전과 같은 파일 열쇠다(같은 화면은 다시 만들어도 원본이 그대로 → 의미 Diff 에 '변경' 없음)
        assert_eq!(v1["screens"].as_array().unwrap().iter().filter(|s| s["internal"]["key"] == "asis:src/App.tsx").count(), 2, "{}", v1["screens"]);
        let m2 = check(&v1, "파일 열쇠 + 메모의 경로");
        let diff = crate::design::diff::semantic_diff("v1", Some(&v1), "v2", &m2);
        assert!(!diff.entries.iter().any(|e| e.kind == "screen" && e.change == "modified" && (e.id == orders || e.id == customers)), "{:?}", diff.entries);
        // 화면을 가르는 열쇠(`asis:<파일>#<경로>`)가 원본에 이미 있어도 같다
        let mut routed = v1.clone();
        for s in routed["screens"].as_array_mut().unwrap() {
            let route = note_route(s["internal"]["note"].as_str().unwrap_or("")).unwrap_or_default();
            if s["internal"]["key"] == "asis:src/App.tsx" {
                s["internal"]["key"] = json!(format!("asis:src/App.tsx#{route}"));
            }
        }
        check(&routed, "경로를 붙인 열쇠");
        // 열쇠와 메모에서 꺼낸 경로
        assert_eq!(screen_source_keys("src/App.tsx", " /orders "), ("asis:src/App.tsx".to_string(), "asis:src/App.tsx#/orders".to_string()));
        assert_eq!(screen_source_keys("templates/a.html", ""), ("asis:templates/a.html".to_string(), String::new()));
        assert_eq!(note_route("AS-IS 원본 화면: src/App.tsx (경로 추정 /orders/:id) · 이름 확인 필요('Order'는 기존 코드의 이름)").as_deref(), Some("/orders/:id"));
        assert_eq!(note_route("AS-IS 원본 화면: a.html (경로 추정 /a)").as_deref(), Some("/a"));
        assert_eq!(note_route("기존 화면 파일 없음"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Prisma datasource 안의 주석 줄(예전 값 `// provider = "sqlite"`)은 DB 엔진이 아니다. 로그 위치 낱말을 붙여 쓴 열쇠도 서버 폴더가 아니다
    #[test]
    fn prisma_comment_lines_and_joined_log_words_are_not_signals() {
        let dir = temp_dir("prisma-comment");
        write_tree(
            &dir,
            &[
                ("package.json", r#"{"dependencies":{"next":"14.2.0","@prisma/client":"5.20.0"}}"#.into()),
                ("prisma/schema.prisma", "datasource db {\n  // provider = \"sqlite\"\n  // url = env(\"OLD_DB_URL\")\n  provider = \"postgresql\"\n  url      = env(\"DATABASE_URL\")\n}\n".into()),
            ],
        );
        let rep = analyze_codebase(&dir);
        assert_eq!(rep.integrations, ["PostgreSQL"], "{:?}", rep.integrations);
        assert!(rep.stack.iter().any(|s| s.kind == "데이터베이스" && s.name == "PostgreSQL" && s.line == 4), "{:?}", rep.stack);
        assert!(rep.env_vars.contains(&"DATABASE_URL".to_string()) && !rep.env_vars.contains(&"OLD_DB_URL".to_string()), "{:?}", rep.env_vars);
        for k in ["app.logfolder", "batch.logs-path", "app.logsdir", "server.tomcat.accesslog.directory", "logging.file.path"] {
            assert!(!is_dir_key(k), "{k}");
        }
        for k in ["app.login.upload.dir", "brand.logo.upload.dir", "catalog.export.dir", "blog.upload.dir", "order.export.dir"] {
            assert!(is_dir_key(k), "{k}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
