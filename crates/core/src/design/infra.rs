//! 인프라(IaC) 자동 생성기 및 보안·설계 Drift 정적 감사기.
//! `model.json` 의 `infra` 명세(없으면 `services`, `resources`, `interfaces` 에서 유도)로부터
//! Terraform(AWS), Kubernetes 매니페스트, Docker Compose 구성을 생성하고,
//! 시크릿 노출·DB 공개·암호화 누락·root 컨테이너·설계 대비 서비스 Drift 를 점검한다.

use std::{
    collections::BTreeSet,
    fs,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    docs::{list, s},
    spec::SpecFile,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraService {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub port: u16,
    pub public: bool,
    #[serde(default)]
    pub egress_restricted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraDatastore {
    pub id: String,
    pub name: String,
    /// `postgres` · `redis` · `s3` · `queue`
    pub kind: String,
    pub encrypted: bool,
    pub private_only: bool,
    pub backup_days: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraSpec {
    pub project_slug: String,
    pub cloud: String,
    pub region: String,
    pub services: Vec<InfraService>,
    pub datastores: Vec<InfraDatastore>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraAuditFinding {
    /// `P0` · `P1` · `P2`
    pub severity: String,
    pub rule: String,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraAuditReport {
    pub passed: bool,
    pub summary: String,
    pub findings: Vec<InfraAuditFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InfraBundle {
    pub spec: InfraSpec,
    pub files: Vec<SpecFile>,
    pub audit: InfraAuditReport,
}

fn slugify(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let trimmed = out.trim_matches('-');
    let mut dedup = String::new();
    let mut prev = false;
    for ch in trimmed.chars() {
        if ch == '-' {
            if !prev {
                dedup.push('-');
            }
            prev = true;
        } else {
            dedup.push(ch);
            prev = false;
        }
    }
    if dedup.is_empty() { "app".into() } else { dedup }
}

fn hcl_escape(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "$${")
        .replace("%{", "%%{")
}

fn tf_ident(slug: &str) -> String {
    let base = slug.replace('-', "_");
    if base.is_empty() {
        "r_item".into()
    } else if base.as_bytes()[0].is_ascii_digit() {
        format!("r_{base}")
    } else {
        base
    }
}

fn dedup_slug(raw: &str, seen: &mut BTreeSet<String>) -> String {
    let base = slugify(raw);
    if seen.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}-{n}");
        if seen.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn clamp_port(raw: Option<u64>, fallback: u16) -> u16 {
    match raw {
        Some(p) if (1..=65535).contains(&p) => p as u16,
        _ => fallback,
    }
}

/// `model.json` 에서 인프라 명세를 추출하거나 기존 `services`/`interfaces` 에서 유도한다
pub fn derive_infra_spec(model: &Value) -> InfraSpec {
    let project = model.pointer("/meta/project").and_then(Value::as_str).unwrap_or("feedev-app");
    let project_slug = slugify(project);
    let infra = model.get("infra");
    let cloud = infra.and_then(|v| v.get("cloud")).and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("aws").to_string();
    let raw_region = infra.and_then(|v| v.get("region")).and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("ap-northeast-2");
    let region: String = raw_region.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let region = if region.is_empty() { "ap-northeast-2".into() } else { region };

    let mut services = Vec::new();
    let mut seen_svc = BTreeSet::new();
    if let Some(svcs) = infra.and_then(|v| v.get("services")).and_then(Value::as_array) {
        for (idx, sv) in svcs.iter().enumerate() {
            let id = dedup_slug(s(sv, "id"), &mut seen_svc);
            services.push(InfraService {
                id: id.clone(),
                name: if s(sv, "name").is_empty() { id } else { s(sv, "name").to_string() },
                runtime: if s(sv, "runtime").is_empty() { "node:24-alpine".into() } else { s(sv, "runtime").to_string() },
                port: clamp_port(sv.get("port").and_then(Value::as_u64), 8080 + idx as u16),
                public: sv.get("public").and_then(Value::as_bool).unwrap_or(idx == 0),
                egress_restricted: sv.get("egressRestricted").and_then(Value::as_bool).unwrap_or(false),
            });
        }
    } else {
        // model.json 의 services 또는 interfaces[*].service 에서 자동 유도
        for sv in list(model, "services") {
            let kind = s(sv, "kind");
            if kind.is_empty() || kind == "service" {
                let raw_id = s(sv, "id").trim_start_matches("svc:");
                let id = dedup_slug(raw_id, &mut seen_svc);
                let idx = services.len();
                let label = if s(sv, "label").is_empty() { id.clone() } else { s(sv, "label").to_string() };
                services.push(InfraService { id, name: label, runtime: "node:24-alpine".into(), port: 8080 + idx as u16, public: idx == 0, egress_restricted: false });
            }
        }
        if services.is_empty() {
            for iface in list(model, "interfaces") {
                let svc = s(iface, "service");
                if !svc.is_empty() {
                    let base = slugify(svc);
                    if seen_svc.insert(base.clone()) {
                        let idx = services.len();
                        services.push(InfraService { id: base, name: svc.into(), runtime: "node:24-alpine".into(), port: 8080 + idx as u16, public: idx == 0, egress_restricted: false });
                    }
                }
            }
        }
        if services.is_empty() {
            services.push(InfraService { id: "api".into(), name: "애플리케이션 API".into(), runtime: "node:24-alpine".into(), port: 8080, public: true, egress_restricted: false });
        }
    }

    let mut datastores = Vec::new();
    let mut seen_ds = BTreeSet::new();
    if let Some(ds_list) = infra.and_then(|v| v.get("datastores")).and_then(Value::as_array) {
        for ds in ds_list {
            let id = dedup_slug(s(ds, "id"), &mut seen_ds);
            datastores.push(InfraDatastore {
                id: id.clone(),
                name: if s(ds, "name").is_empty() { id } else { s(ds, "name").to_string() },
                kind: if s(ds, "kind").is_empty() { "postgres".into() } else { s(ds, "kind").to_string() },
                encrypted: ds.get("encrypted").and_then(Value::as_bool).unwrap_or(true),
                private_only: ds.get("privateOnly").and_then(Value::as_bool).unwrap_or(true),
                backup_days: ds.get("backupDays").and_then(Value::as_u64).unwrap_or(14).min(3650) as u32,
            });
        }
    } else {
        for sv in list(model, "resources") {
            if s(sv, "group") == "데이터" || s(sv, "kind") == "data" {
                let raw = s(sv, "id");
                let low = raw.to_ascii_lowercase();
                let kind = if low.contains("redis") || low.contains("cache") {
                    "redis"
                } else if low.contains("s3") || low.contains("storage") || low.contains("file") || low.contains("obj") {
                    "s3"
                } else {
                    "postgres"
                };
                let id = dedup_slug(raw.trim_start_matches("db:").trim_start_matches("store:"), &mut seen_ds);
                datastores.push(InfraDatastore {
                    id,
                    name: if s(sv, "label").is_empty() { raw.into() } else { s(sv, "label").into() },
                    kind: kind.into(),
                    encrypted: true,
                    private_only: true,
                    backup_days: 14,
                });
            }
        }
        if datastores.is_empty() {
            datastores.push(InfraDatastore { id: "main-db".into(), name: "주 데이터베이스".into(), kind: "postgres".into(), encrypted: true, private_only: true, backup_days: 14 });
        }
    }

    InfraSpec { project_slug, cloud, region, services, datastores }
}

fn render_terraform_main(spec: &InfraSpec) -> String {
    let mut lines = vec![
        format!("# {} 인프라 정의 (FEEDEV model.json 기반 자동 생성)", spec.project_slug),
        "terraform {".into(),
        "  required_version = \">= 1.6.0\"".into(),
        "  required_providers {".into(),
        "    aws = { source = \"hashicorp/aws\", version = \"~> 5.0\" }".into(),
        "  }".into(),
        "}".into(),
        String::new(),
        "provider \"aws\" {".into(),
        "  region = var.aws_region".into(),
        "}".into(),
        String::new(),
        "resource \"aws_vpc\" \"main\" {".into(),
        "  cidr_block           = var.vpc_cidr".into(),
        "  enable_dns_hostnames = true".into(),
        "  tags                 = { Name = \"${var.project_name}-${var.env}-vpc\" }".into(),
        "}".into(),
        String::new(),
        "resource \"aws_subnet\" \"private_a\" {".into(),
        "  vpc_id            = aws_vpc.main.id".into(),
        "  cidr_block        = cidrsubnet(var.vpc_cidr, 8, 1)".into(),
        "  availability_zone = \"${var.aws_region}a\"".into(),
        "  tags              = { Name = \"${var.project_name}-${var.env}-private-a\" }".into(),
        "}".into(),
        String::new(),
        "resource \"aws_subnet\" \"private_b\" {".into(),
        "  vpc_id            = aws_vpc.main.id".into(),
        "  cidr_block        = cidrsubnet(var.vpc_cidr, 8, 2)".into(),
        "  availability_zone = \"${var.aws_region}c\"".into(),
        "  tags              = { Name = \"${var.project_name}-${var.env}-private-b\" }".into(),
        "}".into(),
        String::new(),
        "resource \"aws_db_subnet_group\" \"main\" {".into(),
        "  name       = \"${var.project_name}-${var.env}-db-subnets\"".into(),
        "  subnet_ids = [aws_subnet.private_a.id, aws_subnet.private_b.id]".into(),
        "}".into(),
        String::new(),
        "resource \"aws_security_group\" \"db\" {".into(),
        "  name        = \"${var.project_name}-${var.env}-db-sg\"".into(),
        "  description = \"사설 서브넷 데이터베이스 최소 권한 보안 그룹\"".into(),
        "  vpc_id      = aws_vpc.main.id".into(),
        "  ingress {".into(),
        "    from_port   = 5432".into(),
        "    to_port     = 5432".into(),
        "    protocol    = \"tcp\"".into(),
        "    cidr_blocks = [var.vpc_cidr]".into(),
        "  }".into(),
        "}".into(),
        String::new(),
        "resource \"aws_kms_key\" \"data\" {".into(),
        "  description         = \"${var.project_name} 저장 데이터 암호화 키\"".into(),
        "  enable_key_rotation = true".into(),
        "}".into(),
        String::new(),
    ];

    for ds in &spec.datastores {
        let tf_id = tf_ident(&ds.id);
        match ds.kind.as_str() {
            "postgres" => {
                lines.extend([
                    format!("resource \"aws_db_instance\" \"{tf_id}\" {{"),
                    format!("  identifier                  = \"${{var.project_name}}-${{var.env}}-{}\"", ds.id),
                    "  engine                      = \"postgres\"".into(),
                    "  engine_version              = \"16\"".into(),
                    "  instance_class              = var.db_instance_class".into(),
                    "  allocated_storage           = 20".into(),
                    format!("  storage_encrypted           = {}", ds.encrypted),
                    "  kms_key_id                  = aws_kms_key.data.arn".into(),
                    format!("  publicly_accessible         = {}", !ds.private_only),
                    "  db_subnet_group_name        = aws_db_subnet_group.main.name".into(),
                    "  vpc_security_group_ids      = [aws_security_group.db.id]".into(),
                    format!("  backup_retention_period     = {}", ds.backup_days),
                    "  username                    = var.db_username".into(),
                    "  manage_master_user_password = true".into(),
                    "  skip_final_snapshot         = var.env == \"dev\"".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "s3" => {
                lines.extend([
                    format!("resource \"aws_s3_bucket\" \"{tf_id}\" {{"),
                    format!("  bucket = \"${{var.project_name}}-${{var.env}}-{}\"", ds.id),
                    "}".into(),
                    format!("resource \"aws_s3_bucket_public_access_block\" \"{tf_id}\" {{"),
                    format!("  bucket                  = aws_s3_bucket.{tf_id}.id"),
                    "  block_public_acls       = true".into(),
                    "  block_public_policy     = true".into(),
                    "  ignore_public_acls      = true".into(),
                    "  restrict_public_buckets = true".into(),
                    "}".into(),
                    format!("resource \"aws_s3_bucket_server_side_encryption_configuration\" \"{tf_id}\" {{"),
                    format!("  bucket = aws_s3_bucket.{tf_id}.id"),
                    "  rule {".into(),
                    "    apply_server_side_encryption_by_default {".into(),
                    "      sse_algorithm     = \"aws:kms\"".into(),
                    "      kms_master_key_id = aws_kms_key.data.arn".into(),
                    "    }".into(),
                    "  }".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            _ => {
                lines.push(format!("# 데이터저장소 {} ({}) — 사설 서브넷 전용", ds.id, ds.kind));
                lines.push(String::new());
            }
        }
    }

    for sv in &spec.services {
        let tf_id = tf_ident(&sv.id);
        let safe_name = hcl_escape(&sv.name);
        lines.extend([
            format!("# 서비스: {} (포트 {}, 공개={})", sv.name.replace(['\r', '\n'], " "), sv.port, sv.public),
            format!("resource \"aws_security_group\" \"svc_{tf_id}\" {{"),
            format!("  name        = \"${{var.project_name}}-${{var.env}}-{}-sg\"", sv.id),
            format!("  description = \"{safe_name} 최소 권한 보안 그룹\""),
            "  vpc_id      = aws_vpc.main.id".into(),
            "  ingress {".into(),
            format!("    from_port   = {}", sv.port),
            format!("    to_port     = {}", sv.port),
            "    protocol    = \"tcp\"".into(),
            format!("    cidr_blocks = {}", if sv.public { "[\"0.0.0.0/0\"]" } else { "[var.vpc_cidr]" }),
            "  }".into(),
            "  egress {".into(),
            "    from_port   = 5432".into(),
            "    to_port     = 5432".into(),
            "    protocol    = \"tcp\"".into(),
            "    cidr_blocks = [var.vpc_cidr]".into(),
            "  }".into(),
        ]);
        if sv.egress_restricted {
            lines.extend([
                "  # 외부 인터넷 송신 차단(사설 VPC 내부 통신만 허용)".into(),
                "  egress {".into(),
                "    from_port   = 0".into(),
                "    to_port     = 0".into(),
                "    protocol    = \"-1\"".into(),
                "    cidr_blocks = [var.vpc_cidr]".into(),
                "  }".into(),
            ]);
        } else {
            lines.extend([
                "  egress {".into(),
                "    from_port   = 443".into(),
                "    to_port     = 443".into(),
                "    protocol    = \"tcp\"".into(),
                "    cidr_blocks = [\"0.0.0.0/0\"]".into(),
                "  }".into(),
            ]);
        }
        lines.extend(["}".into(), String::new()]);
    }
    lines.join("\n")
}

fn render_terraform_vars(spec: &InfraSpec) -> String {
    format!(
        r#"variable "project_name" {{
  type    = string
  default = "{}"
}}
variable "env" {{
  type    = string
  default = "dev"
}}
variable "aws_region" {{
  type    = string
  default = "{}"
}}
variable "vpc_cidr" {{
  type    = string
  default = "10.20.0.0/16"
}}
variable "db_instance_class" {{
  type    = string
  default = "db.t4g.micro"
}}
variable "db_username" {{
  type    = string
  default = "appuser"
}}
"#,
        spec.project_slug, spec.region
    )
}

fn render_k8s_manifest(spec: &InfraSpec) -> String {
    let mut docs = Vec::new();
    for sv in &spec.services {
        docs.push(format!(
            r#"apiVersion: apps/v1
kind: Deployment
metadata:
  name: {id}
  labels:
    app.kubernetes.io/name: {id}
    app.kubernetes.io/part-of: {proj}
spec:
  replicas: 2
  selector:
    matchLabels:
      app: {id}
  template:
    metadata:
      labels:
        app: {id}
    spec:
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
      containers:
        - name: {id}
          image: ghcr.io/example/{proj}-{id}:latest
          ports:
            - containerPort: {port}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
          resources:
            requests:
              cpu: "100m"
              memory: "128Mi"
            limits:
              cpu: "500m"
              memory: "512Mi"
          readinessProbe:
            httpGet:
              path: /health
              port: {port}
            initialDelaySeconds: 5
          livenessProbe:
            httpGet:
              path: /health
              port: {port}
            initialDelaySeconds: 15
---
apiVersion: v1
kind: Service
metadata:
  name: {id}
spec:
  selector:
    app: {id}
  ports:
    - port: 80
      targetPort: {port}
"#,
            id = sv.id,
            proj = spec.project_slug,
            port = sv.port
        ));
    }
    docs.join("---\n")
}

fn render_docker_compose(spec: &InfraSpec) -> String {
    let mut lines = vec!["services:".to_string()];
    let mut pg_idx = 0u16;
    let mut redis_idx = 0u16;
    let mut first_pg_host: Option<String> = None;
    for ds in &spec.datastores {
        match ds.kind.as_str() {
            "postgres" => {
                if first_pg_host.is_none() {
                    first_pg_host = Some(ds.id.clone());
                }
                let host_port = 5432 + pg_idx;
                pg_idx += 1;
                lines.extend([
                    format!("  {}:", ds.id),
                    "    image: postgres:16-alpine".into(),
                    "    environment:".into(),
                    "      POSTGRES_DB: ${POSTGRES_DB:-app}".into(),
                    "      POSTGRES_USER: ${POSTGRES_USER:-app}".into(),
                    "      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:-dev-only-change-me}".into(),
                    "    ports:".into(),
                    format!("      - \"127.0.0.1:{host_port}:5432\""),
                    "    healthcheck:".into(),
                    "      test: [\"CMD-SHELL\", \"pg_isready -U $${POSTGRES_USER:-app} -d $${POSTGRES_DB:-app}\"]".into(),
                    "      interval: 5s".into(),
                    "      retries: 10".into(),
                ]);
            }
            "redis" => {
                let host_port = 6379 + redis_idx;
                redis_idx += 1;
                lines.extend([
                    format!("  {}:", ds.id),
                    "    image: redis:7-alpine".into(),
                    "    ports:".into(),
                    format!("      - \"127.0.0.1:{host_port}:6379\""),
                ]);
            }
            _ => {}
        }
    }
    let has_pg = first_pg_host.is_some();
    let db_host = first_pg_host.unwrap_or_else(|| "main-db".into());
    for sv in &spec.services {
        lines.extend([
            format!("  {}:", sv.id),
            "    build: .".into(),
            format!("    ports:\n      - \"127.0.0.1:{}:{}\"", sv.port, sv.port),
            "    environment:".into(),
            format!("      PORT: \"{}\"", sv.port),
            format!("      DATABASE_URL: ${{DATABASE_URL:-postgres://app:dev-only-change-me@{db_host}:5432/app}}"),
        ]);
        if has_pg {
            lines.extend([
                "    depends_on:".into(),
                format!("      {db_host}:"),
                "        condition: service_healthy".into(),
            ]);
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn render_starter_dockerfile(spec: &InfraSpec) -> String {
    let runtime = spec.services.first().map(|s| s.runtime.as_str()).unwrap_or("node:24-alpine");
    let port = spec.services.first().map(|s| s.port).unwrap_or(8080);
    format!(
        "# {} 표준 비루트 컨테이너 이미지 (FEEDEV 자동 생성)\n\
         FROM {runtime}\n\
         WORKDIR /app\n\
         RUN addgroup -S app 2>/dev/null || groupadd -r app; \\\n\
             adduser -S -u 10001 -G app app 2>/dev/null || useradd -r -u 10001 -g app app\n\
         COPY . .\n\
         USER 10001\n\
         EXPOSE {port}\n\
         CMD [\"node\", \"src/server.mjs\"]\n",
        spec.project_slug
    )
}

/// 생성된 IaC 와 설계 명세의 보안 정책·Drift 를 정적 감사한다
pub fn audit_infra(spec: &InfraSpec, files: &[SpecFile]) -> InfraAuditReport {
    let mut findings = Vec::new();
    for ds in &spec.datastores {
        if !ds.encrypted {
            findings.push(InfraAuditFinding {
                severity: "P0".into(),
                rule: "IAC-ENC-01".into(),
                target: ds.id.clone(),
                message: "데이터저장소 저장 암호화(encrypted)가 꺼져 있습니다".into(),
            });
        }
        if !ds.private_only {
            findings.push(InfraAuditFinding {
                severity: "P0".into(),
                rule: "IAC-NET-01".into(),
                target: ds.id.clone(),
                message: "데이터저장소가 외부 공개(privateOnly=false)로 설정되어 있습니다".into(),
            });
        }
        if ds.kind == "postgres" && ds.backup_days < 7 {
            findings.push(InfraAuditFinding {
                severity: "P1".into(),
                rule: "IAC-BKP-01".into(),
                target: ds.id.clone(),
                message: format!("DB 백업 보관 기간이 7일 미만입니다({}일)", ds.backup_days),
            });
        }
    }
    for f in files {
        let low = f.content.to_ascii_lowercase();
        if f.content.contains("-----BEGIN") || f.content.contains("AKIA") || low.contains("password = \"") && !f.path.ends_with(".yml") {
            findings.push(InfraAuditFinding {
                severity: "P0".into(),
                rule: "IAC-SEC-01".into(),
                target: f.path.clone(),
                message: "IaC 파일에 하드코딩된 비밀값이 감지되었습니다".into(),
            });
        }
        if f.path.ends_with("deployment.yaml") && (!f.content.contains("runAsNonRoot: true") || !f.content.contains("readinessProbe:")) {
            findings.push(InfraAuditFinding {
                severity: "P1".into(),
                rule: "IAC-K8S-01".into(),
                target: f.path.clone(),
                message: "Kubernetes Deployment 에 비루트 실행 또는 readinessProbe 가 누락되었습니다".into(),
            });
        }
    }
    // 설계 서비스가 Terraform 보안 그룹과 K8s Deployment 에 모두 반영됐는지 Drift 확인
    let tf_main = files.iter().find(|f| f.path.ends_with("main.tf")).map(|f| f.content.as_str()).unwrap_or("");
    let k8s = files.iter().find(|f| f.path.ends_with("deployment.yaml")).map(|f| f.content.as_str()).unwrap_or("");
    for sv in &spec.services {
        let tf_id = tf_ident(&sv.id);
        if !tf_main.contains(&format!("svc_{tf_id}")) || !k8s.contains(&format!("name: {}", sv.id)) {
            findings.push(InfraAuditFinding {
                severity: "P1".into(),
                rule: "IAC-DRIFT-01".into(),
                target: sv.id.clone(),
                message: "설계 서비스가 생성된 IaC 산출물에 반영되지 않았습니다".into(),
            });
        }
    }
    let blockers = findings.iter().filter(|f| f.severity == "P0").count();
    let passed = blockers == 0;
    let summary = if findings.is_empty() {
        format!("IaC 보안·Drift 감사 통과 (서비스 {}개 · 데이터저장소 {}개)", spec.services.len(), spec.datastores.len())
    } else if passed {
        format!("IaC 감사 통과(주의 {}건)", findings.len())
    } else {
        format!("IaC 감사 실패: 차단(P0) {}건 · 전체 {}건", blockers, findings.len())
    };
    InfraAuditReport { passed, summary, findings }
}

pub fn generate_bundle_from_model(model: &Value) -> InfraBundle {
    let spec = derive_infra_spec(model);
    let files = vec![
        SpecFile { path: "infra/terraform/main.tf".into(), content: render_terraform_main(&spec) },
        SpecFile { path: "infra/terraform/variables.tf".into(), content: render_terraform_vars(&spec) },
        SpecFile { path: "infra/k8s/deployment.yaml".into(), content: render_k8s_manifest(&spec) },
        SpecFile { path: "docker-compose.yml".into(), content: render_docker_compose(&spec) },
        SpecFile { path: "Dockerfile".into(), content: render_starter_dockerfile(&spec) },
    ];
    let audit = audit_infra(&spec, &files);
    InfraBundle { spec, files, audit }
}

pub fn generate_bundle(base: &Path) -> Result<InfraBundle, String> {
    let text = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string())?;
    let model: Value = serde_json::from_str(&text).map_err(|e| format!("원본을 읽지 못했습니다: {e}"))?;
    Ok(generate_bundle_from_model(&model))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn generates_iac_and_catches_insecure_datastore_config() {
        let safe_model = json!({
            "meta": { "project": "Conduit" },
            "infra": {
                "cloud": "aws",
                "region": "ap-northeast-2",
                "services": [{ "id": "conduit-api", "name": "Conduit API", "runtime": "node:24-alpine", "port": 8080, "public": true }],
                "datastores": [{ "id": "main-db", "name": "Postgres", "kind": "postgres", "encrypted": true, "privateOnly": true, "backupDays": 14 }]
            }
        });
        let ok = generate_bundle_from_model(&safe_model);
        assert!(ok.audit.passed && ok.audit.findings.is_empty(), "{:?}", ok.audit);
        assert_eq!(ok.files.len(), 5);
        assert!(ok.files[0].content.contains("db_subnet_group_name"));
        assert!(!ok.files[0].content.contains("from_port = 443 to_port = 443"));

        let unsafe_model = json!({
            "meta": { "project": "Unsafe" },
            "infra": {
                "services": [{ "id": "api", "port": 8080 }],
                "datastores": [{ "id": "db", "kind": "postgres", "encrypted": false, "privateOnly": false, "backupDays": 1 }]
            }
        });
        let bad = generate_bundle_from_model(&unsafe_model);
        assert!(!bad.audit.passed && bad.audit.findings.len() >= 3, "{:?}", bad.audit);
    }
}
