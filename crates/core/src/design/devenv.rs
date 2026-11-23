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
}

fn detect_tool(id: &str, label: &str, bin: &str, args: &[&str]) -> RuntimeTool {
    let out = Command::new(bin).args(args).output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let ver: String = text.lines().next().unwrap_or("").trim().chars().take(80).collect();
            RuntimeTool { id: id.into(), label: label.into(), available: true, version: ver }
        }
        _ => RuntimeTool { id: id.into(), label: label.into(), available: false, version: String::new() },
    }
}

/// 이 컴퓨터의 개발 런타임·샌드박스 도구 가용성을 점검한다
pub fn detect_local_runtimes() -> Vec<RuntimeTool> {
    vec![
        detect_tool("docker", "Docker (컨테이너 샌드박스)", "docker", &["--version"]),
        detect_tool("git", "Git (Worktree 격리)", "git", &["--version"]),
        detect_tool("node", "Node.js", "node", &["--version"]),
        detect_tool("python3", "Python 3", "python3", &["--version"]),
        detect_tool("cargo", "Rust / Cargo", "cargo", &["--version"]),
        detect_tool("psql", "PostgreSQL CLI", "psql", &["--version"]),
    ]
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
      DATABASE_URL: postgres://dev:dev-local-only@db:5432/app_dev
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
"#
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
    env_lines.push(String::new());

    let files = vec![
        SpecFile { path: ".devcontainer/devcontainer.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&devcontainer).unwrap_or_default()) },
        SpecFile { path: "docker-compose.dev.yml".into(), content: compose_dev.into() },
        SpecFile { path: ".env.example".into(), content: env_lines.join("\n") },
        SpecFile { path: "scripts/seed.sql".into(), content: render_seed_sql(model) },
    ];
    let runtimes = if probe_runtimes { detect_local_runtimes() } else { Vec::new() };
    DevEnvBundle { project, files, runtimes }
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
    }
}
