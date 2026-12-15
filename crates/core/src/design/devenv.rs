//! 개발환경(`devenv`) 표준 정의 생성기 및 로컬 런타임 점검기.
//! `model.json` 에서 `.devcontainer/devcontainer.json`, `docker-compose.dev.yml`, `.env.example`,
//! 예시 데이터 시드(`seed.sql`, 실제 개인정보 금지)를 생성한다.

use std::{collections::HashSet, fs, path::Path, process::Command};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    docs::{list, s},
    infra,
    spec::{self, SpecFile},
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTool {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevEnvBundle {
    pub project: String,
    pub files: Vec<SpecFile>,
    pub runtimes: Vec<RuntimeTool>,
    /// 개발환경이 레거시와 다른 점(예: 기존 DB 는 MariaDB 인데 드라이런은 PostgreSQL 로만 함)
    #[serde(default)]
    pub notes: Vec<String>,
}

/// 버전 줄을 고른다. `java -version` 처럼 표준 오류로 찍는 도구도 있고, `gradle --version` 처럼 빈 줄·줄긋기로 시작하는 도구도 있다
fn version_line(stdout: &[u8], stderr: &[u8]) -> String {
    let pick = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.chars().all(|ch| ch == '-' || ch == '='))
            .map(|l| l.chars().take(80).collect::<String>())
    };
    pick(stdout).or_else(|| pick(stderr)).unwrap_or_default()
}

fn detect_tool(id: &str, label: &str, bin: &str, args: &[&str]) -> RuntimeTool {
    // macOS 의 /usr/bin/java 는 JDK 가 없으면 설치 안내 창을 띄울 수 있다. JDK 가 있는지 먼저 묻는다
    if bin == "java" && cfg!(target_os = "macos") && !Command::new("/usr/libexec/java_home").output().is_ok_and(|o| o.status.success()) {
        return RuntimeTool { id: id.into(), label: label.into(), available: false, version: String::new() };
    }
    let out = Command::new(bin).args(args).output();
    match out {
        Ok(o) if o.status.success() => RuntimeTool { id: id.into(), label: label.into(), available: true, version: version_line(&o.stdout, &o.stderr) },
        _ => RuntimeTool { id: id.into(), label: label.into(), available: false, version: String::new() },
    }
}

/// 점검할 도구: (id, 이름표, 실행 파일, 버전 인자). 레거시 Java 빌드에 쓰는 JDK·Maven·Gradle 을 포함한다
pub const RUNTIME_PROBES: &[(&str, &str, &str, &[&str])] = &[
    ("docker", "Docker (컨테이너 샌드박스)", "docker", &["--version"]),
    ("git", "Git (Worktree 격리)", "git", &["--version"]),
    ("node", "Node.js", "node", &["--version"]),
    ("python3", "Python 3", "python3", &["--version"]),
    ("cargo", "Rust / Cargo", "cargo", &["--version"]),
    ("psql", "PostgreSQL CLI", "psql", &["--version"]),
    ("java", "Java (JDK)", "java", &["-version"]),
    ("mvn", "Maven", "mvn", &["-v"]),
    ("gradle", "Gradle", "gradle", &["--version"]),
];

/// 이 컴퓨터의 개발 런타임·샌드박스 도구 가용성을 점검한다
pub fn detect_local_runtimes() -> Vec<RuntimeTool> {
    RUNTIME_PROBES.iter().map(|(id, label, bin, args)| detect_tool(id, label, bin, args)).collect()
}

fn is_person_table(table: &str) -> bool {
    let low = table.to_ascii_lowercase();
    ["user", "member", "patient", "doctor", "staff", "author", "account", "profile", "customer", "admin"]
        .iter()
        .any(|k| low.contains(k))
}

fn render_seed_sql(model: &Value) -> String {
    let mut lines = vec![
        "-- 개발환경 예시 시드 데이터 (실제 개인정보 금지: 예시·시험·가상 값만 사용)".to_string(),
        String::new(),
    ];
    let mut seen_tables: HashSet<String> = HashSet::new();
    for ent in spec::topo_sort_entities(list(model, "entities")) {
        let raw_table = if !s(ent, "table").is_empty() { s(ent, "table") } else { s(ent, "name") };
        if raw_table.is_empty() {
            continue;
        }
        let safe_table = spec::safe_ident(raw_table);
        if !seen_tables.insert(safe_table.clone()) {
            continue;
        }
        let table = spec::quote_ident(raw_table);
        let person_table = is_person_table(&safe_table);
        let cols = list(ent, "columns");
        if cols.is_empty() {
            continue;
        }
        let mut names = Vec::new();
        let mut vals = Vec::new();
        let mut seen_cols: HashSet<String> = HashSet::new();
        for c in cols {
            let raw_cname = s(c, "name");
            if raw_cname.is_empty() {
                continue;
            }
            let safe_col = spec::safe_ident(raw_cname);
            if !seen_cols.insert(safe_col.clone()) {
                continue;
            }
            let cname = spec::quote_ident(raw_cname);
            let ctype = s(c, "type").to_ascii_lowercase();
            let low = safe_col.to_ascii_lowercase();
            let val = if ctype == "uuid" {
                "'00000000-0000-4000-8000-000000000001'".to_string()
            } else if matches!(ctype.as_str(), "int" | "integer" | "bigint" | "smallint" | "i32" | "i64") {
                "1".to_string()
            } else if matches!(ctype.as_str(), "number" | "float" | "double" | "numeric" | "decimal") {
                "1.0".to_string()
            } else if matches!(ctype.as_str(), "bool" | "boolean") {
                "true".to_string()
            } else if ctype == "date" {
                "'2026-01-01'".to_string()
            } else if matches!(ctype.as_str(), "timestamptz" | "timestamp" | "datetime") {
                "now()".to_string()
            } else if matches!(ctype.as_str(), "json" | "jsonb" | "object") {
                "'{}'::jsonb".to_string()
            } else if matches!(ctype.as_str(), "string[]" | "text[]" | "array") {
                "ARRAY['예시']".to_string()
            } else if low.contains("email") {
                "'example@demo.example'".to_string()
            } else if low.contains("phone") || low.contains("tel") {
                "'010-0000-0001'".to_string()
            } else if low == "username" || low == "user_name" || low == "full_name" || (person_table && low.contains("name")) {
                "'김예시'".to_string()
            } else if low.contains("name") {
                format!("'예시-{safe_table}-1'")
            } else if low.contains("slug") {
                "'sample-item-1'".to_string()
            } else {
                format!("'예시-{}'", safe_col.replace('\'', "''"))
            };
            names.push(cname);
            vals.push(val);
        }
        if !names.is_empty() {
            lines.push(format!("INSERT INTO {table} ({}) VALUES ({}) ON CONFLICT DO NOTHING;", names.join(", "), vals.join(", ")));
        }
    }
    if lines.len() == 2 {
        lines.push("-- model.json 에 entities 정의를 추가하면 예시 시드 INSERT 문이 자동 생성됩니다.".into());
    }
    lines.push(String::new());
    lines.join("\n")
}

fn env_value(raw: &str) -> String {
    let single_line = raw.replace(['\r', '\n'], " ");
    if single_line.contains([' ', '\t', '#', '"', '\'']) {
        format!("\"{}\"", single_line.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        single_line
    }
}

pub fn generate_bundle_from_model(model: &Value, probe_runtimes: bool) -> DevEnvBundle {
    let project = model.pointer("/meta/project").and_then(Value::as_str).unwrap_or("FEEDEV 프로젝트").to_string();
    let infra_spec = infra::derive_infra_spec(model);
    let ports: Vec<u16> = infra_spec.services.iter().map(|sv| sv.port).collect();

    let runtime = infra_spec.services.first().map(|s| s.runtime.to_ascii_lowercase()).unwrap_or_default();
    let (dev_image, remote_user, extensions): (&str, &str, Vec<&str>) = if runtime.contains("python") {
        ("mcr.microsoft.com/devcontainers/python:3.12", "vscode", vec!["ms-python.python"])
    } else if runtime.contains("rust") {
        ("mcr.microsoft.com/devcontainers/rust:1", "vscode", vec!["rust-lang.rust-analyzer"])
    } else if runtime.contains("go") {
        ("mcr.microsoft.com/devcontainers/go:1.23", "vscode", vec!["golang.go"])
    } else {
        ("mcr.microsoft.com/devcontainers/javascript-node:24", "node", vec!["dbaeumer.vscode-eslint", "esbenp.prettier-vscode"])
    };

    let devcontainer = json!({
        "name": format!("{project} Dev Container"),
        "dockerComposeFile": "../docker-compose.dev.yml",
        "service": "workspace",
        "workspaceFolder": "/workspace",
        "forwardPorts": ports,
        "remoteUser": remote_user,
        "postCreateCommand": "echo 'FEEDEV 개발환경 준비 완료'",
        "customizations": {
            "vscode": {
                "extensions": extensions
            }
        }
    });

    // 기존 시스템이 메일을 보냈으면 로컬 확인용 메일함(Mailpit)을, DB 엔진이 바뀌면 이관 원본 DB(선택: migration 프로필)를 둔다
    let mail = infra::has_mail_dependency(model);
    let migration = infra::migration_plan(model, &infra_spec);
    let mail_env = if mail { "\n      MAIL_SMTP_HOST: mail\n      MAIL_SMTP_PORT: \"1025\"" } else { "" };
    let mut extra_services = String::new();
    if mail {
        extra_services.push_str(
            "  # 로컬 확인용 메일함(Mailpit): 새 시스템이 보낸 메일은 밖으로 나가지 않고 http://127.0.0.1:8025 에 모입니다\n  mail:\n    image: axllent/mailpit:v1.20.0\n    ports:\n      - \"127.0.0.1:1025:1025\"\n      - \"127.0.0.1:8025:8025\"\n",
        );
    }
    if let Some(m) = &migration {
        extra_services.push_str(&infra::legacy_db_compose(m));
    }
    let compose_dev = format!(
        r#"services:
  workspace:
    image: {dev_image}
    volumes:
      - .:/workspace:cached
    command: sleep infinity
    depends_on:
      db:
        condition: service_healthy
    environment:
      DATABASE_URL: postgres://dev:dev-local-only@db:5432/app_dev{mail_env}
  db:
    image: postgres:16-alpine
    environment:
      POSTGRES_DB: app_dev
      POSTGRES_USER: dev
      POSTGRES_PASSWORD: dev-local-only
    ports:
      - "127.0.0.1:5432:5432"
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U dev -d app_dev"]
      interval: 5s
      retries: 10
{extra_services}"#
    );

    let mut env_lines = vec![
        format!("# {} 로컬 개발환경 변수 예시 (실제 비밀값을 커밋하지 마십시오)", project.replace(['\r', '\n'], " ")),
        "NODE_ENV=development".to_string(),
        "PORT=8080".to_string(),
        "DATABASE_URL=postgres://dev:dev-local-only@127.0.0.1:5432/app_dev".to_string(),
        "JWT_SECRET=local-dev-placeholder-do-not-use-in-prod".to_string(),
        "AWS_ENDPOINT_URL=http://127.0.0.1:4566".to_string(),
        "AWS_REGION=ap-northeast-2".to_string(),
        "AWS_ACCESS_KEY_ID=test".to_string(),
        "AWS_SECRET_ACCESS_KEY=test".to_string(),
    ];
    for st in list(model, "settings") {
        let key: String = s(st, "key")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
            .collect();
        let key = key.trim_matches('_');
        if !key.is_empty() {
            let val = match st.get("value") {
                Some(Value::String(v)) => v.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            env_lines.push(format!("APP_{key}={}", env_value(&val)));
        }
    }
    // 레거시 시스템이 쓰던 환경 변수(분석 결과). 이름과 처음 나온 곳만 옮기고 값은 비운다
    let legacy_env: Vec<&Value> = model
        .pointer("/internal/opsDependencies")
        .and_then(Value::as_array)
        .map(|deps| deps.iter().filter(|d| s(d, "kind") == "환경 변수").collect())
        .unwrap_or_default();
    let mut seen_env: HashSet<String> = env_lines.iter().filter_map(|l| l.split_once('=').map(|(k, _)| k.to_string())).collect();
    let mut legacy_lines = Vec::new();
    for dep in legacy_env {
        let name = s(dep, "name");
        if name.is_empty() || !name.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_') || !seen_env.insert(name.to_string()) {
            continue;
        }
        let place = if s(dep, "file").is_empty() { String::new() } else { format!("{}:{}", s(dep, "file"), dep.get("line").and_then(Value::as_u64).unwrap_or(0)) };
        // 인프라(SSM·Secrets Manager)와 같은 기준으로 비밀값을 가른다
        let secret = infra::is_secret_env_dependency(name, s(dep, "detail"));
        // 기존 기본값은 옮기지 않는다(.env.example 은 저장소에 올라간다). 기본값이 있었는지만 알린다
        let hint = if secret { "비밀값: 실제 값을 커밋하지 마십시오".to_string() } else { infra::shareable_hint(s(dep, "detail")).replace(['\r', '\n'], " ") };
        legacy_lines.push(format!("# {name} — 기존 {place}{}", if hint.is_empty() { String::new() } else { format!(" ({hint})") }));
        legacy_lines.push(format!("{name}="));
    }
    if !legacy_lines.is_empty() {
        env_lines.push(String::new());
        env_lines.push("# ---- 기존 시스템이 쓰던 환경 변수(새 시스템에서 쓸지 확인하십시오. 값은 비워 두었습니다)".into());
        env_lines.extend(legacy_lines);
    }
    if mail {
        env_lines.push(String::new());
        env_lines.push("# ---- 로컬 확인용 메일함(Mailpit, docker-compose.dev.yml 의 mail): 보낸 메일은 http://127.0.0.1:8025 에서 봅니다".into());
        env_lines.push("MAIL_SMTP_HOST=127.0.0.1".into());
        env_lines.push("MAIL_SMTP_PORT=1025".into());
    }
    if let Some(m) = &migration {
        env_lines.push(String::new());
        env_lines.push(format!("# ---- 데이터 이관 연습(기존 {} → 새 PostgreSQL). 차례는 {} 에 있습니다", m.legacy, infra::MIGRATION_README_PATH));
        let legacy_url = match m.family {
            infra::LegacyDbFamily::MySql => "mysql://legacy:legacy-local-only@127.0.0.1:3306/legacy",
            infra::LegacyDbFamily::SqlServer => "mssql://sa:Legacy-local-only1@127.0.0.1:1433/legacy",
            _ => "",
        };
        if !legacy_url.is_empty() {
            env_lines.push(format!("LEGACY_DB_URL={legacy_url}"));
        }
        env_lines.push("NEW_DB_URL=postgresql://dev:dev-local-only@127.0.0.1:5432/app_dev".into());
    }
    env_lines.push(String::new());

    let files = vec![
        SpecFile { path: ".devcontainer/devcontainer.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&devcontainer).unwrap_or_default()) },
        SpecFile { path: "docker-compose.dev.yml".into(), content: compose_dev.into() },
        SpecFile { path: ".env.example".into(), content: env_lines.join("\n") },
        SpecFile { path: "scripts/seed.sql".into(), content: render_seed_sql(model) },
    ];
    let runtimes = if probe_runtimes { detect_local_runtimes() } else { Vec::new() };
    DevEnvBundle { project, files, runtimes, notes: devenv_notes(model, &infra_spec) }
}

/// 개발환경이 레거시와 다른 점을 알린다(DB 엔진, 제안 단계의 실행 환경, 레거시 빌드 도구)
fn devenv_notes(model: &Value, spec: &infra::InfraSpec) -> Vec<String> {
    let stack = model.pointer("/internal/legacyStack").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mut notes = Vec::new();
    let legacy_dbs: Vec<&str> = stack.iter().filter(|it| s(it, "kind") == "데이터베이스" && s(it, "note").is_empty()).map(|it| s(it, "name")).filter(|n| *n != "PostgreSQL").collect();
    if !legacy_dbs.is_empty() {
        let plan = if infra::migration_plan(model, spec).is_some() {
            format!(". 이관 연습은 {} 의 차례대로 하고, 이관 원본 DB 는 docker-compose.dev.yml 의 migration 프로필로 띄웁니다", infra::MIGRATION_README_PATH)
        } else {
            String::new()
        };
        notes.push(format!("기존 시스템 DB 는 {} 입니다. 개발환경과 DB 드라이런은 PostgreSQL 로만 합니다. 엔진을 바꿀지는 '목표 스택 확인' 질문에서 정하십시오{plan}", legacy_dbs.join(", ")));
    }
    if infra::has_mail_dependency(model) {
        notes.push("기존 시스템이 메일을 보냅니다. 개발환경에 로컬 확인용 메일함(Mailpit)을 두었습니다: 보낸 메일은 http://127.0.0.1:8025 에서 봅니다".into());
    }
    if let Some(sv) = spec.services.iter().find(|sv| sv.runtime_status == "제안") {
        notes.push(format!("실행 환경({})은 확정 전 제안 값입니다{}", sv.runtime, if sv.legacy_runtime.is_empty() { String::new() } else { format!("(기존: {})", sv.legacy_runtime) }));
    }
    let tools: Vec<&str> = stack.iter().filter(|it| s(it, "kind") == "빌드 도구").map(|it| s(it, "name")).filter(|n| matches!(*n, "Maven" | "Gradle")).collect();
    if !tools.is_empty() {
        notes.push(format!("기존 코드의 빌드 도구는 {} 입니다. 기존 코드를 돌려 보려면 이 컴퓨터에 JDK·{} 설치가 필요합니다", tools.join(", "), tools.join("·")));
    }
    notes
}

pub fn generate_bundle(base: &Path, probe_runtimes: bool) -> Result<DevEnvBundle, String> {
    let text = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string())?;
    let model: Value = serde_json::from_str(&text).map_err(|e| format!("원본을 읽지 못했습니다: {e}"))?;
    Ok(generate_bundle_from_model(&model, probe_runtimes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_devcontainer_and_fake_only_seed_sql() {
        let model = json!({
            "meta": { "project": "Conduit" },
            "entities": [
                { "id": "ENT-02", "name": "Tag", "table": "tags", "columns": [{ "name": "id", "type": "uuid", "pk": true }, { "name": "name", "type": "string" }] },
                { "id": "ENT-01", "name": "User", "table": "users", "columns": [
                    { "name": "id", "type": "uuid", "pk": true },
                    { "name": "email", "type": "email" },
                    { "name": "phone", "type": "string" },
                    { "name": "name", "type": "string" }
                ]}
            ],
            "settings": [{ "key": "page.limit", "value": "20" }]
        });
        let b = generate_bundle_from_model(&model, false);
        assert_eq!(b.files.len(), 4);
        let seed = &b.files[3].content;
        assert!(seed.contains("example@demo.example") && seed.contains("010-0000-0001") && seed.contains("김예시"), "{seed}");
        assert!(seed.contains("'예시-tags-1'") && !seed.contains("INTO tags (id, name) VALUES ('00000000-0000-4000-8000-000000000001', '김예시')"), "{seed}");
        assert!(b.files[2].content.contains("APP_PAGE_LIMIT=20"));
        assert!(b.notes.iter().any(|n| n.contains("제안")), "{:?}", b.notes);
    }

    #[test]
    fn probes_jdk_maven_gradle_and_reads_versions_from_stdout_or_stderr() {
        let ids: Vec<&str> = RUNTIME_PROBES.iter().map(|p| p.0).collect();
        assert!(ids.contains(&"java") && ids.contains(&"mvn") && ids.contains(&"gradle"), "{ids:?}");
        // java -version 은 표준 오류로, gradle --version 은 빈 줄·줄긋기 뒤에 찍는다
        assert_eq!(version_line(b"", b"openjdk version \"21.0.5\" 2024-10-15 LTS\nOpenJDK Runtime"), "openjdk version \"21.0.5\" 2024-10-15 LTS");
        assert_eq!(version_line(b"\n------------------------------------------------------------\nGradle 8.10\n", b""), "Gradle 8.10");
        assert_eq!(version_line(b"Apache Maven 3.9.9\n", b""), "Apache Maven 3.9.9");
    }

    #[test]
    fn carries_legacy_env_names_into_env_example_and_flags_a_different_database() {
        let model = json!({
            "meta": { "project": "주문" },
            "infra": { "services": [{ "id": "core-api", "runtime": "node:24-alpine", "runtimeStatus": "제안", "legacyRuntime": "Spring Boot 2.3.12.RELEASE · Java 1.8" }] },
            "internal": {
                "legacyStack": [{ "kind": "데이터베이스", "name": "MariaDB" }, { "kind": "빌드 도구", "name": "Maven" }],
                "opsDependencies": [
                    { "kind": "환경 변수", "name": "SMTP_HOST", "detail": "기본값 smtp.example.com", "file": "src/main/resources/application.properties", "line": 4 },
                    { "kind": "환경 변수", "name": "DB_PASSWORD", "detail": "기본값 없음", "file": "src/main/resources/application.properties", "line": 3 },
                    { "kind": "메일", "name": "메일 발송" }
                ]
            }
        });
        let b = generate_bundle_from_model(&model, false);
        let env = &b.files[2].content;
        // 기존 기본값은 비밀값이 아니어도 옮기지 않고, 있었는지만 알린다(.env.example 은 저장소에 올라간다)
        assert!(env.contains("\nSMTP_HOST=\n") && env.contains("# SMTP_HOST — 기존 src/main/resources/application.properties:4 (기존 기본값 있음, 값은 옮기지 않음)") && !env.contains("smtp.example.com"), "{env}");
        assert!(env.contains("# DB_PASSWORD — 기존 src/main/resources/application.properties:3 (비밀값"), "{env}");
        assert!(b.notes.iter().any(|n| n.contains("MariaDB") && n.contains("PostgreSQL")), "{:?}", b.notes);
        assert!(b.notes.iter().any(|n| n.contains("Maven")), "{:?}", b.notes);
    }

    #[test]
    fn adds_a_local_mailbox_and_an_optional_legacy_database_for_migration() {
        let model = json!({
            "meta": { "project": "주문" },
            "infra": { "datastores": [{ "id": "main-db", "kind": "postgres", "kindStatus": "제안", "legacyEngine": "MariaDB" }] },
            "entities": [{ "id": "ENT-01", "name": "Order", "table": "orders", "columns": [{ "name": "id", "type": "bigint", "pk": true }] }],
            "internal": {
                "legacyStack": [{ "kind": "데이터베이스", "name": "MariaDB" }],
                "opsDependencies": [
                    { "kind": "메일", "name": "메일 발송", "detail": "spring.mail.host=${SMTP_HOST}" },
                    { "kind": "환경 변수", "name": "SMTP_HOST", "detail": "기본값 없음", "file": "src/main/resources/application.properties", "line": 4 },
                    { "kind": "환경 변수", "name": "DB_URL", "detail": "기본값 jdbc:mariadb://legacy:s3cret@10.0.0.5:3306/orders", "file": "src/main/resources/application.properties", "line": 1 }
                ]
            }
        });
        let b = generate_bundle_from_model(&model, false);
        assert_eq!(b.files.len(), 4);
        let compose = &b.files[1].content;
        // 로컬 확인용 메일함: 새 시스템이 보낸 메일이 밖으로 나가지 않고 모인다
        assert!(compose.contains("  mail:\n    image: axllent/mailpit:v1.20.0") && compose.contains("\"127.0.0.1:8025:8025\"") && compose.contains("      MAIL_SMTP_HOST: mail\n      MAIL_SMTP_PORT: \"1025\"\n  db:"), "{compose}");
        // 이관 원본 DB 와 옮겨 싣기 도구는 migration 프로필에만(평소 docker compose up 에는 뜨지 않음)
        assert!(compose.contains("  legacy-db:\n    image: mariadb:10.11\n    profiles: [\"migration\"]") && compose.contains("  pgloader:\n    image: dimitri/pgloader:latest\n    profiles: [\"migration\"]"), "{compose}");
        assert!(compose.contains("LEGACY_DB_URL: mysql://legacy:legacy-local-only@legacy-db:3306/legacy") && compose.contains("- ./infra/migration:/migration:ro"), "{compose}");
        assert!(compose.contains("\"127.0.0.1:3306:3306\"") && !compose.contains("0.0.0.0"), "포트는 이 컴퓨터에만 연다");
        let env = &b.files[2].content;
        assert!(env.contains("\nMAIL_SMTP_HOST=127.0.0.1\nMAIL_SMTP_PORT=1025\n") && env.contains("\nLEGACY_DB_URL=mysql://legacy:legacy-local-only@127.0.0.1:3306/legacy\n") && env.contains("\nNEW_DB_URL=postgresql://dev:dev-local-only@127.0.0.1:5432/app_dev\n"), "{env}");
        assert!(env.contains("\nSMTP_HOST=\n"), "기존 환경 변수 이름은 그대로 옮긴다: {env}");
        // 기본값에 접속 정보(사용자:비밀번호@)가 든 변수는 비밀값으로 다루고 값은 옮기지 않는다(저장소에 올라가는 파일)
        assert!(env.contains("# DB_URL — 기존 src/main/resources/application.properties:1 (비밀값: 실제 값을 커밋하지 마십시오)\nDB_URL=\n") && !env.contains("s3cret"), "{env}");
        assert!(env.contains("# SMTP_HOST — 기존 src/main/resources/application.properties:4 (기본값 없음)\nSMTP_HOST=\n"), "{env}");
        assert!(b.notes.iter().any(|n| n.contains("MariaDB") && n.contains("infra/migration/README.md") && n.contains("migration 프로필")), "{:?}", b.notes);
        assert!(b.notes.iter().any(|n| n.contains("Mailpit") && n.contains("http://127.0.0.1:8025")), "{:?}", b.notes);

        // 운영 의존성이 없으면 compose 는 예전 그대로(작업 공간 + DB)
        let plain = generate_bundle_from_model(&json!({ "meta": { "project": "x" } }), false);
        let plain_compose = &plain.files[1].content;
        assert!(!plain_compose.contains("mail:") && !plain_compose.contains("legacy-db") && plain_compose.ends_with("      retries: 10\n"), "{plain_compose}");
        assert!(!plain.files[2].content.contains("MAIL_SMTP_HOST") && !plain.files[2].content.contains("LEGACY_DB_URL"));
    }
}
