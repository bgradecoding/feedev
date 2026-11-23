//! 인프라(IaC) 자동 생성기 및 보안·설계 Drift 정적 감사기.
//! `model.json` 의 `infra` 명세(없으면 `services`, `resources`, `interfaces` 에서 유도)로부터
//! Terraform(AWS), Kubernetes 매니페스트, Docker Compose 구성을 생성하고,
//! 시크릿 노출·DB 공개·암호화 누락·root 컨테이너·설계 대비 서비스 Drift 를 점검한다.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    devenv::RuntimeTool,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LocalAwsResource {
    /// `s3` · `sqs` · `sns` · `secretsmanager` · `ssm` · `kms` · `logs` · `events` · `ses` · `dynamodb` · `ecr`
    pub service: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAwsBundle {
    pub endpoint: String,
    pub region: String,
    pub services: Vec<String>,
    pub resources: Vec<LocalAwsResource>,
    pub env_vars: BTreeMap<String, String>,
    pub files: Vec<SpecFile>,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalAwsActionRequest {
    /// 대상 설계 버전(비우면 `work`)
    pub version: String,
    /// 로컬 AWS 에뮬레이터 주소(비우면 `http://127.0.0.1:4566`, 루프백만 허용)
    pub endpoint: String,
    /// 외부 LocalStack 이 꺼져 있으면 내장 AWS 에뮬레이터를 자동 기동할지 여부
    pub use_builtin_emulator: bool,
    /// 정리 시 내장 에뮬레이터 프로세스까지 중지할지 여부
    pub stop_emulator: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionedAwsItem {
    pub service: String,
    pub name: String,
    pub arn_or_url: String,
    /// `ready` · `created` · `exists` · `missing` · `error`
    pub status: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AwsSmokeCheck {
    pub service: String,
    pub operation: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalAwsStatus {
    pub running: bool,
    /// `builtin` · `localstack` · `external` · `stopped`
    pub mode: String,
    pub endpoint: String,
    pub region: String,
    pub healthy: bool,
    pub services: BTreeMap<String, String>,
    pub provisioned: Vec<ProvisionedAwsItem>,
    pub smoke_checks: Vec<AwsSmokeCheck>,
    pub env_vars: BTreeMap<String, String>,
    pub summary: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AwsBucketSnapshot {
    pub name: String,
    pub object_count: usize,
    pub sample_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AwsQueueSnapshot {
    pub name: String,
    pub message_count: usize,
    pub sample_bodies: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AwsEmailSnapshot {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub body_preview: String,
    pub sent_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AwsLogGroupSnapshot {
    pub name: String,
    pub event_count: usize,
    pub recent_events: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AwsParamSnapshot {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AwsSecretSnapshot {
    pub name: String,
    pub description: String,
    pub has_value: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalAwsInspectorSnapshot {
    pub running: bool,
    pub mode: String,
    pub endpoint: String,
    pub buckets: Vec<AwsBucketSnapshot>,
    pub queues: Vec<AwsQueueSnapshot>,
    pub topics: Vec<String>,
    pub secrets: Vec<AwsSecretSnapshot>,
    pub parameters: Vec<AwsParamSnapshot>,
    pub log_groups: Vec<AwsLogGroupSnapshot>,
    pub sent_emails: Vec<AwsEmailSnapshot>,
    pub dynamodb_tables: BTreeMap<String, usize>,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalAwsTestEventRequest {
    pub version: String,
    pub endpoint: String,
    /// `s3` · `sqs` · `ses` · `logs` · `all`
    pub kind: String,
    pub payload: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InfraBundle {
    pub spec: InfraSpec,
    pub files: Vec<SpecFile>,
    pub audit: InfraAuditReport,
    #[serde(default)]
    pub local_aws: LocalAwsBundle,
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

pub const DEFAULT_LOCAL_AWS_ENDPOINT: &str = "http://127.0.0.1:4566";

/// 로컬 AWS 에뮬레이터 주소는 반드시 이 컴퓨터의 루프백(`127.0.0.1` · `localhost`) `http://` 만 허용한다.
/// 실수로 운영 AWS 나 사내 다른 서버로 요청이 나가는 것을 막는다.
pub fn clean_local_aws_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let s = if trimmed.is_empty() { DEFAULT_LOCAL_AWS_ENDPOINT } else { trimmed };
    let rest = s.strip_prefix("http://").ok_or_else(|| "로컬 AWS 에뮬레이터 주소는 http://127.0.0.1:<포트> 또는 http://localhost:<포트> 여야 합니다".to_string())?;
    if rest.contains(['/', '?', '#', '@', ' ']) {
        return Err("에뮬레이터 주소에는 호스트와 포트만 적으십시오. 예: http://127.0.0.1:4566".into());
    }
    let (host, port_str) = rest.split_once(':').unwrap_or((rest, "4566"));
    if !matches!(host, "127.0.0.1" | "localhost") {
        return Err("로컬 AWS 에뮬레이터는 이 컴퓨터(127.0.0.1 / localhost) 주소만 허용합니다".into());
    }
    let port: u16 = port_str.parse().map_err(|_| "포트 번호가 올바르지 않습니다".to_string())?;
    if port < 1024 {
        return Err("에뮬레이터 포트는 1024 이상이어야 합니다".into());
    }
    Ok(format!("http://{host}:{port}"))
}

fn probe_tool(id: &str, label: &str, bin: &str, args: &[&str]) -> RuntimeTool {
    match Command::new(bin).args(args).output() {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let ver: String = text.lines().next().unwrap_or("").trim().chars().take(80).collect();
            RuntimeTool { id: id.into(), label: label.into(), available: true, version: ver }
        }
        _ => RuntimeTool { id: id.into(), label: label.into(), available: false, version: String::new() },
    }
}

/// 이 컴퓨터에서 로컬 AWS 인프라 프로비저닝에 쓸 수 있는 도구(내장 에뮬레이터 · Docker · LocalStack · Terraform/OpenTofu · AWS CLI)를 점검한다.
pub fn detect_local_aws_tools() -> Vec<RuntimeTool> {
    let docker_cli = probe_tool("docker", "Docker CLI", "docker", &["--version"]);
    let docker_daemon_ok = docker_cli.available && Command::new("docker").arg("info").output().is_ok_and(|o| o.status.success());
    let docker = RuntimeTool {
        id: "docker".into(),
        label: "Docker (LocalStack 컨테이너)".into(),
        available: docker_daemon_ok,
        version: if docker_daemon_ok {
            docker_cli.version
        } else if docker_cli.available {
            format!("{} (데몬 중지됨 — Docker Desktop 실행 필요)", docker_cli.version)
        } else {
            String::new()
        },
    };
    vec![
        RuntimeTool {
            id: "builtin".into(),
            label: "FEEDEV 내장 AWS 에뮬레이터".into(),
            available: true,
            version: "설치 불필요 · S3/SQS/SNS/Secrets/SSM/KMS/Logs/Events/SES/DynamoDB/ECR/STS".into(),
        },
        docker,
        probe_tool("localstack", "LocalStack CLI", "localstack", &["--version"]),
        probe_tool("terraform", "Terraform", "terraform", &["version"]),
        probe_tool("tofu", "OpenTofu", "tofu", &["version"]),
        probe_tool("aws", "AWS CLI", "aws", &["--version"]),
        probe_tool("awslocal", "awslocal CLI", "awslocal", &["--version"]),
    ]
}

fn sh_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn env_key(raw: &str) -> String {
    let k: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    let trimmed = k.trim_matches('_');
    if trimmed.is_empty() { "ITEM".into() } else { trimmed.to_string() }
}

/// `model.json` 과 `InfraSpec` 에서 로컬 AWS 에뮬레이터(LocalStack · 내장 에뮬레이터)용 리소스 계획과 실행 파일 묶음을 생성한다.
pub fn derive_local_aws_bundle(model: &Value, spec: &InfraSpec) -> LocalAwsBundle {
    let endpoint = DEFAULT_LOCAL_AWS_ENDPOINT.to_string();
    let region = spec.region.clone();
    let slug = &spec.project_slug;

    let mut resources: Vec<LocalAwsResource> = Vec::new();
    let mut svc_set: BTreeSet<String> = BTreeSet::new();
    svc_set.insert("sts".into());
    let mut env_vars: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_res: BTreeSet<(String, String)> = BTreeSet::new();

    let mut push_res = |service: &str, name: String, description: String, config: BTreeMap<String, String>| {
        if seen_res.insert((service.to_string(), name.clone())) {
            svc_set.insert(service.to_string());
            resources.push(LocalAwsResource { service: service.to_string(), name, description, config });
        }
    };

    // 기본 인증·엔드포인트 환경변수(LocalStack / 내장 에뮬레이터 공용, 실 운영 키 금지)
    env_vars.insert("AWS_ENDPOINT_URL".into(), endpoint.clone());
    env_vars.insert("AWS_ENDPOINT_URL_S3".into(), endpoint.clone());
    env_vars.insert("AWS_REGION".into(), region.clone());
    env_vars.insert("AWS_DEFAULT_REGION".into(), region.clone());
    env_vars.insert("AWS_ACCESS_KEY_ID".into(), "test".into());
    env_vars.insert("AWS_SECRET_ACCESS_KEY".into(), "test".into());
    env_vars.insert("S3_FORCE_PATH_STYLE".into(), "true".into());

    // 1. KMS 데이터 암호화 키
    let kms_alias = format!("alias/{slug}-local-data");
    let mut kms_cfg = BTreeMap::new();
    kms_cfg.insert("alias".into(), kms_alias.clone());
    push_res("kms", format!("{slug}-local-data-key"), "저장 데이터 암호화용 로컬 KMS 키".into(), kms_cfg);

    // 2. model.resources 와 spec.datastores 에서 S3 / SQS / SNS / EventBridge / SES / DynamoDB 유도
    let mut has_s3 = false;
    let mut has_sqs = false;
    let mut has_events = false;
    let mut has_ses = false;
    let mut has_pg = false;
    let mut has_redis = false;

    for ds in &spec.datastores {
        match ds.kind.as_str() {
            "postgres" => has_pg = true,
            "redis" => has_redis = true,
            "s3" => {
                has_s3 = true;
                let bucket = format!("{slug}-local-{}", ds.id);
                env_vars.insert(format!("S3_BUCKET_{}", env_key(&ds.id)), bucket.clone());
                let mut cfg = BTreeMap::new();
                cfg.insert("encrypted".into(), ds.encrypted.to_string());
                push_res("s3", bucket, format!("{} 로컬 S3 버킷", ds.name), cfg);
            }
            "queue" => {
                has_sqs = true;
                let q = format!("{slug}-local-{}", ds.id);
                let dlq = format!("{q}-dlq");
                env_vars.insert(format!("SQS_QUEUE_URL_{}", env_key(&ds.id)), format!("{endpoint}/000000000000/{q}"));
                push_res("sqs", dlq, format!("{} 실패 재처리 DLQ", ds.name), BTreeMap::new());
                let mut cfg = BTreeMap::new();
                cfg.insert("dlq".into(), format!("{q}-dlq"));
                push_res("sqs", q, format!("{} 비동기 작업 큐", ds.name), cfg);
            }
            _ => {}
        }
    }

    for res in list(model, "resources") {
        let rid = s(res, "id");
        let label = s(res, "label");
        let sub = s(res, "sub");
        let combined = format!("{rid} {label} {sub}").to_ascii_lowercase();
        let clean_id = slugify(rid.trim_start_matches("db:").trim_start_matches("store:"));

        if combined.contains("s3") || combined.contains("storage") || combined.contains("bucket") || combined.contains("객체 저장") || combined.contains("파일 저장") {
            has_s3 = true;
            let bucket = format!("{slug}-local-{clean_id}");
            env_vars.entry(format!("S3_BUCKET_{}", env_key(&clean_id))).or_insert_with(|| bucket.clone());
            push_res("s3", bucket, format!("{} 로컬 S3 버킷", if label.is_empty() { rid } else { label }), BTreeMap::new());
        }
        if combined.contains("sqs") || combined.contains("queue") || combined.contains("bull") || combined.contains("작업 큐") || combined.contains("비동기") {
            has_sqs = true;
            let q = format!("{slug}-local-{clean_id}");
            env_vars.entry(format!("SQS_QUEUE_URL_{}", env_key(&clean_id))).or_insert_with(|| format!("{endpoint}/000000000000/{q}"));
            push_res("sqs", format!("{q}-dlq"), format!("{} DLQ", if label.is_empty() { rid } else { label }), BTreeMap::new());
            let mut cfg = BTreeMap::new();
            cfg.insert("dlq".into(), format!("{q}-dlq"));
            push_res("sqs", q, format!("{} 비동기 메시지 큐", if label.is_empty() { rid } else { label }), cfg);
        }
        if combined.contains("event") || combined.contains("sns") || combined.contains("webhook") || combined.contains("알림") {
            has_events = true;
        }
        if combined.contains("ses") || combined.contains("mail") || combined.contains("smtp") || combined.contains("메일") {
            has_ses = true;
        }
        if combined.contains("dynamo") || combined.contains("nosql") {
            let tbl = format!("{slug}-local-{clean_id}");
            env_vars.entry(format!("DYNAMODB_TABLE_{}", env_key(&clean_id))).or_insert_with(|| tbl.clone());
            push_res("dynamodb", tbl, format!("{} 로컬 DynamoDB 테이블", if label.is_empty() { rid } else { label }), BTreeMap::new());
        }
        if combined.contains("redis") || combined.contains("캐시") {
            has_redis = true;
        }
        if combined.contains("rds") || combined.contains("postgres") || combined.contains("데이터베이스") {
            has_pg = true;
        }
    }

    // 모든 리빌드 프로젝트가 최소 1개 로컬 S3 버킷과 비동기 작업 큐를 바로 테스트할 수 있게 기본 제공
    if !has_s3 {
        let bucket = format!("{slug}-local-assets");
        env_vars.insert("S3_BUCKET_ASSETS".into(), bucket.clone());
        push_res("s3", bucket, "로컬 파일·산출물 저장용 기본 S3 버킷".into(), BTreeMap::new());
    }
    if !has_sqs {
        let q = format!("{slug}-local-jobs");
        env_vars.insert("SQS_QUEUE_URL_JOBS".into(), format!("{endpoint}/000000000000/{q}"));
        push_res("sqs", format!("{q}-dlq"), "로컬 비동기 작업 실패 DLQ".into(), BTreeMap::new());
        let mut cfg = BTreeMap::new();
        cfg.insert("dlq".into(), format!("{q}-dlq"));
        push_res("sqs", q, "로컬 비동기 작업 처리 SQS 큐".into(), cfg);
    }
    if has_events {
        let topic = format!("{slug}-local-events");
        env_vars.insert("SNS_TOPIC_EVENTS".into(), format!("arn:aws:sns:{region}:000000000000:{topic}"));
        push_res("sns", topic, "도메인 이벤트 발행 SNS 토픽".into(), BTreeMap::new());
        push_res("events", format!("{slug}-local-event-rule"), "도메인 이벤트 라우팅 EventBridge 규칙".into(), BTreeMap::new());
    }
    if has_ses {
        let addr = format!("no-reply@{slug}.local.test");
        env_vars.insert("SES_FROM_EMAIL".into(), addr.clone());
        push_res("ses", addr, "로컬 이메일 발송 검증 발신자(SES)".into(), BTreeMap::new());
    }

    // 3. Secrets Manager (로컬 개발 전용 더미 값)
    let mut app_sec_cfg = BTreeMap::new();
    app_sec_cfg.insert("secretString".into(), format!(r#"{{"jwtSecret":"local-dev-jwt-secret-{slug}","env":"local"}}"#));
    let app_secret = format!("{slug}/local/app-secret");
    env_vars.insert("AWS_SECRET_APP".into(), app_secret.clone());
    push_res("secretsmanager", app_secret, "애플리케이션 JWT·서명 비밀값(로컬 전용)".into(), app_sec_cfg);

    if has_pg {
        let db_url = format!("postgres://app:dev-local-only@127.0.0.1:5432/{}", slug.replace('-', "_"));
        env_vars.insert("DATABASE_URL".into(), db_url.clone());
        let mut db_sec_cfg = BTreeMap::new();
        db_sec_cfg.insert("secretString".into(), format!(r#"{{"username":"app","password":"dev-local-only","host":"127.0.0.1","port":5432,"database":"{}","url":"{db_url}"}}"#, slug.replace('-', "_")));
        let db_secret = format!("{slug}/local/db-credentials");
        env_vars.insert("AWS_SECRET_DB".into(), db_secret.clone());
        push_res("secretsmanager", db_secret, "로컬 PostgreSQL 접속 정보(Secrets Manager)".into(), db_sec_cfg);
    }
    if has_redis {
        env_vars.insert("REDIS_URL".into(), "redis://127.0.0.1:6379".into());
    }

    // 4. SSM Parameter Store (기본 + model.settings 반영)
    let mut reg_cfg = BTreeMap::new();
    reg_cfg.insert("value".into(), region.clone());
    push_res("ssm", format!("/{slug}/local/region"), "배포 리전 파라미터".into(), reg_cfg);
    for st in list(model, "settings").iter().take(12) {
        let raw_k = s(st, "key");
        if raw_k.is_empty() {
            continue;
        }
        let clean_k = slugify(raw_k);
        let val = match st.get("value") {
            Some(Value::String(v)) => v.clone(),
            Some(other) => other.to_string(),
            None => "default".into(),
        };
        let mut p_cfg = BTreeMap::new();
        p_cfg.insert("value".into(), val);
        push_res("ssm", format!("/{slug}/local/{clean_k}"), format!("설계 설정값({raw_k})"), p_cfg);
    }

    // 5. 서비스별 CloudWatch Log Group & ECR Repository
    for sv in &spec.services {
        push_res("logs", format!("/feedev/{slug}/{}", sv.id), format!("{} 서비스 로그 그룹", sv.name), BTreeMap::new());
        push_res("ecr", format!("{slug}-{}", sv.id), format!("{} 컨테이너 이미지 저장소(ECR)", sv.name), BTreeMap::new());
    }

    let services: Vec<String> = svc_set.into_iter().collect();

    // 6. 실행 가능한 로컬 AWS 파일 묶음 6종 생성
    let compose = render_local_aws_compose(spec, &services, has_pg, has_redis);
    let provider_tf = render_localstack_provider_tf(&region, &endpoint);
    let local_tf = render_localstack_resources_tf(spec, &resources);
    let init_sh = render_local_aws_init_sh(&region, &endpoint, &resources);
    let provision_sh = render_local_aws_provision_sh(slug, &endpoint);
    let env_file = render_local_aws_env(slug, &env_vars);

    let files = vec![
        SpecFile { path: "infra/local-aws/docker-compose.local-aws.yml".into(), content: compose },
        SpecFile { path: "infra/local-aws/provider.localstack.tf".into(), content: provider_tf },
        SpecFile { path: "infra/local-aws/local.tf".into(), content: local_tf },
        SpecFile { path: "infra/local-aws/init-aws.sh".into(), content: init_sh },
        SpecFile { path: "infra/local-aws/provision.sh".into(), content: provision_sh },
        SpecFile { path: "infra/local-aws/.env.local-aws".into(), content: env_file },
    ];
    let summary = format!("로컬 AWS 에뮬레이터 구성 완료: 서비스 {}종({}) · 리소스 {}개", services.len(), services.join(", "), resources.len());
    LocalAwsBundle { endpoint, region, services, resources, env_vars, files, summary }
}

fn render_local_aws_compose(spec: &InfraSpec, services: &[String], has_pg: bool, has_redis: bool) -> String {
    let svc_csv = services.join(",");
    let db_name = spec.project_slug.replace('-', "_");
    let mut lines = vec![
        format!("# {} 로컬 AWS 에뮬레이터 스택 (LocalStack + 로컬 데이터저장소)", spec.project_slug),
        "services:".into(),
        "  localstack:".into(),
        "    image: localstack/localstack:3.8".into(),
        "    ports:".into(),
        "      - \"127.0.0.1:4566:4566\"".into(),
        "    environment:".into(),
        format!("      SERVICES: {svc_csv}"),
        format!("      DEFAULT_REGION: {}", spec.region),
        "      DEBUG: \"0\"".into(),
        "      PERSISTENCE: \"1\"".into(),
        "    volumes:".into(),
        "      - ./init-aws.sh:/etc/localstack/init/ready.d/01-init-aws.sh:ro".into(),
        "      - localstack-data:/var/lib/localstack".into(),
        "    healthcheck:".into(),
        "      test: [\"CMD\", \"curl\", \"-sf\", \"http://localhost:4566/_localstack/health\"]".into(),
        "      interval: 5s".into(),
        "      timeout: 5s".into(),
        "      retries: 20".into(),
    ];
    if has_pg {
        lines.extend([
            "  postgres:".into(),
            "    image: postgres:16-alpine".into(),
            "    environment:".into(),
            format!("      POSTGRES_DB: {db_name}"),
            "      POSTGRES_USER: app".into(),
            "      POSTGRES_PASSWORD: dev-local-only".into(),
            "    ports:".into(),
            "      - \"127.0.0.1:5432:5432\"".into(),
            "    healthcheck:".into(),
            format!("      test: [\"CMD-SHELL\", \"pg_isready -U app -d {db_name}\"]"),
            "      interval: 5s".into(),
            "      retries: 10".into(),
        ]);
    }
    if has_redis {
        lines.extend([
            "  redis:".into(),
            "    image: redis:7-alpine".into(),
            "    ports:".into(),
            "      - \"127.0.0.1:6379:6379\"".into(),
        ]);
    }
    lines.extend(["volumes:".into(), "  localstack-data: {}".into(), String::new()]);
    lines.join("\n")
}

fn render_localstack_provider_tf(region: &str, endpoint: &str) -> String {
    format!(
        r#"# LocalStack / 로컬 AWS 에뮬레이터용 Terraform·OpenTofu 프로바이더
terraform {{
  required_version = ">= 1.6.0"
  required_providers {{
    aws = {{ source = "hashicorp/aws", version = "~> 5.0" }}
  }}
}}

variable "aws_region" {{
  type    = string
  default = "{region}"
}}

variable "localstack_endpoint" {{
  type    = string
  default = "{endpoint}"
}}

provider "aws" {{
  region                      = var.aws_region
  access_key                  = "test"
  secret_key                  = "test"
  skip_credentials_validation = true
  skip_metadata_api_check     = true
  skip_requesting_account_id  = true
  s3_use_path_style           = true

  endpoints {{
    s3             = var.localstack_endpoint
    sqs            = var.localstack_endpoint
    sns            = var.localstack_endpoint
    kms            = var.localstack_endpoint
    secretsmanager = var.localstack_endpoint
    ssm            = var.localstack_endpoint
    cloudwatchlogs = var.localstack_endpoint
    cloudwatchevents = var.localstack_endpoint
    ses            = var.localstack_endpoint
    dynamodb       = var.localstack_endpoint
    ecr            = var.localstack_endpoint
    sts            = var.localstack_endpoint
    iam            = var.localstack_endpoint
  }}
}}
"#
    )
}

fn render_localstack_resources_tf(spec: &InfraSpec, resources: &[LocalAwsResource]) -> String {
    let mut lines = vec![format!("# {} 로컬 AWS 에뮬레이터 리소스 정의 (Terraform / OpenTofu / tflocal 공용)", spec.project_slug), String::new()];
    let mut seen_tf = BTreeSet::new();
    let mut uniq = |prefix: &str, name: &str| -> String {
        let base = format!("{prefix}_{}", tf_ident(&slugify(name)));
        if seen_tf.insert(base.clone()) {
            return base;
        }
        let mut n = 2usize;
        loop {
            let cand = format!("{base}_{n}");
            if seen_tf.insert(cand.clone()) {
                return cand;
            }
            n += 1;
        }
    };
    for r in resources {
        let id = uniq(&r.service, &r.name);
        let safe_name = hcl_escape(&r.name);
        let safe_desc = hcl_escape(&r.description);
        match r.service.as_str() {
            "kms" => {
                lines.extend([
                    format!("resource \"aws_kms_key\" \"{id}\" {{"),
                    format!("  description         = \"{safe_desc}\""),
                    "  enable_key_rotation = true".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "s3" => {
                lines.extend([
                    format!("resource \"aws_s3_bucket\" \"{id}\" {{"),
                    format!("  bucket        = \"{safe_name}\""),
                    "  force_destroy = true".into(),
                    "}".into(),
                    format!("resource \"aws_s3_bucket_public_access_block\" \"{id}\" {{"),
                    format!("  bucket                  = aws_s3_bucket.{id}.id"),
                    "  block_public_acls       = true".into(),
                    "  block_public_policy     = true".into(),
                    "  ignore_public_acls      = true".into(),
                    "  restrict_public_buckets = true".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "sqs" => {
                lines.extend([
                    format!("resource \"aws_sqs_queue\" \"{id}\" {{"),
                    format!("  name                       = \"{safe_name}\""),
                    "  visibility_timeout_seconds = 30".into(),
                    "  message_retention_seconds  = 86400".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "sns" => {
                lines.extend([
                    format!("resource \"aws_sns_topic\" \"{id}\" {{"),
                    format!("  name = \"{safe_name}\""),
                    "}".into(),
                    String::new(),
                ]);
            }
            "events" => {
                lines.extend([
                    format!("resource \"aws_cloudwatch_event_rule\" \"{id}\" {{"),
                    format!("  name          = \"{safe_name}\""),
                    format!("  description   = \"{safe_desc}\""),
                    "  event_pattern = jsonencode({ source = [\"feedev.local\"] })".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "secretsmanager" => {
                let sec_val = hcl_escape(r.config.get("secretString").map(String::as_str).unwrap_or(r#"{"env":"local"}"#));
                lines.extend([
                    format!("resource \"aws_secretsmanager_secret\" \"{id}\" {{"),
                    format!("  name                    = \"{safe_name}\""),
                    format!("  description             = \"{safe_desc}\""),
                    "  recovery_window_in_days = 0".into(),
                    "}".into(),
                    format!("resource \"aws_secretsmanager_secret_version\" \"{id}\" {{"),
                    format!("  secret_id     = aws_secretsmanager_secret.{id}.id"),
                    format!("  secret_string = \"{sec_val}\""),
                    "}".into(),
                    String::new(),
                ]);
            }
            "ssm" => {
                let val = hcl_escape(r.config.get("value").map(String::as_str).unwrap_or("local"));
                lines.extend([
                    format!("resource \"aws_ssm_parameter\" \"{id}\" {{"),
                    format!("  name  = \"{safe_name}\""),
                    "  type  = \"String\"".into(),
                    format!("  value = \"{val}\""),
                    "}".into(),
                    String::new(),
                ]);
            }
            "logs" => {
                lines.extend([
                    format!("resource \"aws_cloudwatch_log_group\" \"{id}\" {{"),
                    format!("  name              = \"{safe_name}\""),
                    "  retention_in_days = 7".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "ecr" => {
                lines.extend([
                    format!("resource \"aws_ecr_repository\" \"{id}\" {{"),
                    format!("  name         = \"{safe_name}\""),
                    "  force_delete = true".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            "ses" => {
                lines.extend([
                    format!("resource \"aws_ses_email_identity\" \"{id}\" {{"),
                    format!("  email = \"{safe_name}\""),
                    "}".into(),
                    String::new(),
                ]);
            }
            "dynamodb" => {
                lines.extend([
                    format!("resource \"aws_dynamodb_table\" \"{id}\" {{"),
                    format!("  name         = \"{safe_name}\""),
                    "  billing_mode = \"PAY_PER_REQUEST\"".into(),
                    "  hash_key     = \"pk\"".into(),
                    "  attribute { name = \"pk\" type = \"S\" }".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
            _ => {}
        }
    }
    lines.join("\n")
}

fn render_local_aws_init_sh(region: &str, endpoint: &str, resources: &[LocalAwsResource]) -> String {
    let mut lines = vec![
        "#!/bin/sh".into(),
        "# LocalStack 부팅 시(/etc/localstack/init/ready.d/) 또는 호스트에서 로컬 AWS 리소스를 멱등 생성한다.".into(),
        "set -eu".into(),
        format!("export AWS_DEFAULT_REGION=\"${{AWS_DEFAULT_REGION:-{region}}}\""),
        "export AWS_ACCESS_KEY_ID=\"${AWS_ACCESS_KEY_ID:-test}\"".into(),
        "export AWS_SECRET_ACCESS_KEY=\"${AWS_SECRET_ACCESS_KEY:-test}\"".into(),
        format!("ENDPOINT=\"${{AWS_ENDPOINT_URL:-{endpoint}}}\""),
        "if command -v awslocal >/dev/null 2>&1; then".into(),
        "  AWS=\"awslocal\"".into(),
        "else".into(),
        "  AWS=\"aws --endpoint-url=$ENDPOINT\"".into(),
        "fi".into(),
        String::new(),
    ];
    for r in resources {
        let q = sh_quote(&r.name);
        match r.service.as_str() {
            "s3" => lines.push(format!("$AWS s3api create-bucket --bucket {q} >/dev/null 2>&1 || true")),
            "sqs" => lines.push(format!("$AWS sqs create-queue --queue-name {q} >/dev/null 2>&1 || true")),
            "sns" => lines.push(format!("$AWS sns create-topic --name {q} >/dev/null 2>&1 || true")),
            "events" => lines.push(format!("$AWS events put-rule --name {q} --event-pattern '{{\"source\":[\"feedev.local\"]}}' >/dev/null 2>&1 || true")),
            "kms" => lines.push(format!("$AWS kms create-key --description {} >/dev/null 2>&1 || true", sh_quote(&r.description))),
            "secretsmanager" => {
                let sv = sh_quote(r.config.get("secretString").map(String::as_str).unwrap_or(r#"{"env":"local"}"#));
                lines.push(format!("$AWS secretsmanager create-secret --name {q} --secret-string {sv} >/dev/null 2>&1 || $AWS secretsmanager put-secret-value --secret-id {q} --secret-string {sv} >/dev/null 2>&1 || true"));
            }
            "ssm" => {
                let pv = sh_quote(r.config.get("value").map(String::as_str).unwrap_or("local"));
                lines.push(format!("$AWS ssm put-parameter --name {q} --type String --value {pv} --overwrite >/dev/null 2>&1 || true"));
            }
            "logs" => lines.push(format!("$AWS logs create-log-group --log-group-name {q} >/dev/null 2>&1 || true")),
            "ecr" => lines.push(format!("$AWS ecr create-repository --repository-name {q} >/dev/null 2>&1 || true")),
            "ses" => lines.push(format!("$AWS ses verify-email-identity --email-address {q} >/dev/null 2>&1 || true")),
            "dynamodb" => lines.push(format!("$AWS dynamodb create-table --table-name {q} --attribute-definitions AttributeName=pk,AttributeType=S --key-schema AttributeName=pk,KeyType=HASH --billing-mode PAY_PER_REQUEST >/dev/null 2>&1 || true")),
            _ => {}
        }
    }
    lines.push("echo '로컬 AWS 리소스 초기화 완료'".into());
    lines.push(String::new());
    lines.join("\n")
}

fn render_local_aws_provision_sh(slug: &str, endpoint: &str) -> String {
    format!(
        r#"#!/bin/sh
# {slug} 로컬 AWS 에뮬레이터 인프라 제어 스크립트
# 사용법: ./provision.sh up | apply | status | destroy
set -eu
DIR=$(cd "$(dirname "$0")" && pwd)
CMD="${{1:-up}}"
ENDPOINT="${{AWS_ENDPOINT_URL:-{endpoint}}}"

wait_health() {{
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    if curl -sf "$ENDPOINT/_localstack/health" >/dev/null 2>&1; then
      echo "AWS 에뮬레이터 준비 완료: $ENDPOINT"
      return 0
    fi
    sleep 1
  done
  echo "오류: $ENDPOINT 에뮬레이터가 응답하지 않습니다" >&2
  return 1
}}

case "$CMD" in
  up)
    docker compose -f "$DIR/docker-compose.local-aws.yml" up -d
    wait_health
    ;;
  apply)
    wait_health
    if command -v tofu >/dev/null 2>&1; then
      (cd "$DIR" && tofu init -input=false && tofu apply -auto-approve -input=false)
    elif command -v terraform >/dev/null 2>&1; then
      (cd "$DIR" && terraform init -input=false && terraform apply -auto-approve -input=false)
    else
      sh "$DIR/init-aws.sh"
    fi
    ;;
  status)
    curl -s "$ENDPOINT/_localstack/health" && echo ""
    ;;
  destroy)
    docker compose -f "$DIR/docker-compose.local-aws.yml" down -v
    ;;
  *)
    echo "사용법: $0 up | apply | status | destroy" >&2
    exit 1
    ;;
esac
"#
    )
}

fn render_local_aws_env(slug: &str, env_vars: &BTreeMap<String, String>) -> String {
    let mut lines = vec![format!("# {slug} 로컬 AWS 에뮬레이터 접속 변수 (로컬 개발·시험 전용)")];
    for (k, v) in env_vars {
        lines.push(format!("{k}={v}"));
    }
    lines.push(String::new());
    lines.join("\n")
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
    let local_aws = derive_local_aws_bundle(model, &spec);
    InfraBundle { spec, files, audit, local_aws }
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

    #[test]
    fn derives_local_aws_emulator_bundle_and_blocks_non_loopback_endpoints() {
        let model = json!({
            "meta": { "project": "OrderHub" },
            "services": [
                { "id": "core-api", "label": "핵심 API" },
                { "id": "worker", "label": "정산 워커" }
            ],
            "resources": [
                { "id": "rds", "label": "PostgreSQL", "group": "데이터" },
                { "id": "s3", "label": "문서 저장소", "group": "데이터" },
                { "id": "sqs", "label": "정산 큐", "group": "연계" },
                { "id": "ses", "label": "메일 발송", "group": "연계" },
                { "id": "events", "label": "도메인 이벤트", "group": "연계" }
            ],
            "settings": [{ "key": "retry.max", "value": "3" }]
        });
        let b = generate_bundle_from_model(&model);
        assert_eq!(b.local_aws.files.len(), 6);
        assert!(b.local_aws.resources.iter().any(|r| r.service == "s3"));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "sqs" && r.name.ends_with("-dlq")));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "secretsmanager"));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "ssm" && r.name.contains("retry-max")));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "ses"));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "events"));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "logs"));
        assert!(b.local_aws.resources.iter().any(|r| r.service == "ecr"));
        let compose = b.local_aws.files.iter().find(|f| f.path.ends_with("docker-compose.local-aws.yml")).unwrap();
        assert!(compose.content.contains("localstack/localstack:3.8") && compose.content.contains("127.0.0.1:4566:4566"));
        let prov = b.local_aws.files.iter().find(|f| f.path.ends_with("provider.localstack.tf")).unwrap();
        assert!(prov.content.contains("s3_use_path_style           = true"));

        assert_eq!(clean_local_aws_endpoint("").unwrap(), "http://127.0.0.1:4566");
        assert_eq!(clean_local_aws_endpoint("http://localhost:4567/").unwrap(), "http://localhost:4567");
        assert!(clean_local_aws_endpoint("https://s3.amazonaws.com").is_err());
        assert!(clean_local_aws_endpoint("http://10.0.0.5:4566").is_err());
        assert!(clean_local_aws_endpoint("http://127.0.0.1:80").is_err());
    }
}
