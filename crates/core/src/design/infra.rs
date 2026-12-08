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
use serde_json::{Value, json};

use super::{
    devenv::RuntimeTool,
    docs::{list, s},
    spec::{self, SpecFile},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraService {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub port: u16,
    pub public: bool,
    #[serde(default)]
    pub egress_restricted: bool,
    /// 실행 환경이 정해진 값인지: `제안`(확정 전) · 빈 값(원본에 적힌 값)
    #[serde(default)]
    pub runtime_status: String,
    /// 레거시 시스템의 실행 환경(예: `Spring Boot 2.3.12.RELEASE · Java 1.8`)
    #[serde(default)]
    pub legacy_runtime: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraDatastore {
    pub id: String,
    pub name: String,
    /// `postgres` · `redis` · `s3` · `queue`
    pub kind: String,
    pub encrypted: bool,
    pub private_only: bool,
    pub backup_days: u32,
    /// 사람이 읽는 엔진 이름과 버전(예: `PostgreSQL 16`)
    #[serde(default)]
    pub engine: String,
    /// 엔진이 정해진 값인지: `제안`(확정 전) · 빈 값
    #[serde(default)]
    pub kind_status: String,
    /// 레거시 시스템의 DB 엔진(예: `MariaDB`)
    #[serde(default)]
    pub legacy_engine: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InfraSpec {
    pub project_slug: String,
    pub cloud: String,
    pub region: String,
    pub services: Vec<InfraService>,
    pub datastores: Vec<InfraDatastore>,
    /// 목표 스택이 정해졌는지: `제안`(확정 전) · 빈 값
    #[serde(default)]
    pub status: String,
    /// 레거시 스택 요약(예: `기존 시스템: Java 1.8 · Spring Boot 2.3.12.RELEASE · MariaDB`)
    #[serde(default)]
    pub basis: String,
    /// 남은 확인 질문(예: `목표 스택 확인 필요: …`)
    #[serde(default)]
    pub ask: String,
}

/// 레거시 운영 의존성 한 건이 새 인프라에 대응하는지
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpsCoverage {
    /// `메일` · `예약 작업` · `파일 경로` · `환경 변수` · `데이터베이스` · `메시지 큐` · `캐시` · `파일 저장소` · `결제` 등
    pub kind: String,
    pub name: String,
    /// 레거시 코드 위치(파일:줄)
    pub location: String,
    /// `대응` · `빠짐` · `확인 필요`
    pub status: String,
    /// 대응하는 새 인프라 리소스(있을 때)
    pub target: String,
    pub note: String,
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
    /// 리소스 이름 앞에 붙인 프로젝트 이름(서버가 아는 프로젝트 주소). 같은 에뮬레이터를 여러 프로젝트가 함께 쓸 때 서로의 리소스를 가린다
    #[serde(default)]
    pub project_slug: String,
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
    /// `s3` · `sqs` · `ses` · `logs` · `scheduler`(예약 작업 일정이 보낼 작업을 지금 작업 큐로 보냄) · `all`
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
    /// 분석에서 찾은 레거시 운영 의존성(메일·예약 작업·파일 경로·환경 변수·DB 등)이 새 인프라에 대응하는지. 원본 `internal.opsDependencies` 에서 읽는다
    #[serde(default)]
    pub ops_coverage: Vec<OpsCoverage>,
    /// 이 묶음을 만든 설계 기준(`work` 또는 버전 번호). 서버가 채운다
    #[serde(default)]
    pub version: String,
    /// 그 설계 폴더의 내용 해시(버전의 treeHash 와 같은 방식). 보이는 파일·내보내는 파일·로컬 AWS 적용이 같은 기준인지 견줄 때 쓴다
    #[serde(default)]
    pub tree_hash: String,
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

/// AWS 설명 칸(보안 그룹 등 ASCII 만 받는 곳)에 넣을 번호. 영문·숫자·`.`·`_`·`-` 만 남긴다(남는 것이 없으면 app)
fn aws_ascii_id(id: &str) -> String {
    let kept: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')).collect();
    if kept.is_empty() { "app".into() } else { kept }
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
    derive_infra_spec_for(model, None)
}

/// 리소스 이름의 바탕을 정한다. 서버가 아는 프로젝트 주소(`order-git`)가 있으면 그것을 쓴다.
/// 원본의 프로젝트 이름(`주문 관리 리빌드`)은 영문이 아니면 모두 `app` 이 되어 다른 프로젝트와 겹친다
fn resource_slug(model: &Value, project_slug: Option<&str>) -> String {
    if let Some(given) = project_slug.map(str::trim).filter(|s| !s.is_empty()) {
        let s = slugify(given);
        if s != "app" || given.eq_ignore_ascii_case("app") {
            return s.chars().take(40).collect::<String>().trim_end_matches('-').to_string();
        }
    }
    let project = model.pointer("/meta/project").and_then(Value::as_str).unwrap_or("feedev-app");
    // 서버의 프로젝트 주소와 같이 40자까지(리소스 이름 한도 64자 안에 뒷부분이 들게)
    slugify(project).chars().take(40).collect::<String>().trim_end_matches('-').to_string()
}

/// `derive_infra_spec` 와 같고, 리소스 이름 바탕에 서버의 프로젝트 주소를 쓴다
pub fn derive_infra_spec_for(model: &Value, project_slug: Option<&str>) -> InfraSpec {
    let project_slug = resource_slug(model, project_slug);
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
                // 원본에 실행 환경이 없어 기본값을 넣은 것도 제안이다
                runtime_status: if s(sv, "runtime").is_empty() { "제안".into() } else { s(sv, "runtimeStatus").to_string() },
                legacy_runtime: s(sv, "legacyRuntime").to_string(),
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
                services.push(InfraService { id, name: label, runtime: "node:24-alpine".into(), port: 8080 + idx as u16, public: idx == 0, runtime_status: "제안".into(), ..Default::default() });
            }
        }
        if services.is_empty() {
            for iface in list(model, "interfaces") {
                let svc = s(iface, "service");
                if !svc.is_empty() {
                    let base = slugify(svc);
                    if seen_svc.insert(base.clone()) {
                        let idx = services.len();
                        services.push(InfraService { id: base, name: svc.into(), runtime: "node:24-alpine".into(), port: 8080 + idx as u16, public: idx == 0, runtime_status: "제안".into(), ..Default::default() });
                    }
                }
            }
        }
        if services.is_empty() {
            services.push(InfraService { id: "api".into(), name: "애플리케이션 API".into(), runtime: "node:24-alpine".into(), port: 8080, public: true, runtime_status: "제안".into(), ..Default::default() });
        }
    }

    let mut datastores = Vec::new();
    let mut seen_ds = BTreeSet::new();
    if let Some(ds_list) = infra.and_then(|v| v.get("datastores")).and_then(Value::as_array) {
        for ds in ds_list {
            let id = dedup_slug(s(ds, "id"), &mut seen_ds);
            let kind = if s(ds, "kind").is_empty() { "postgres".to_string() } else { s(ds, "kind").to_string() };
            datastores.push(InfraDatastore {
                id: id.clone(),
                name: if s(ds, "name").is_empty() { id } else { s(ds, "name").to_string() },
                engine: engine_label(&kind),
                encrypted: ds.get("encrypted").and_then(Value::as_bool).unwrap_or(true),
                private_only: ds.get("privateOnly").and_then(Value::as_bool).unwrap_or(true),
                backup_days: ds.get("backupDays").and_then(Value::as_u64).unwrap_or(14).min(3650) as u32,
                kind_status: if s(ds, "kind").is_empty() { "제안".into() } else { s(ds, "kindStatus").to_string() },
                legacy_engine: s(ds, "legacyEngine").to_string(),
                kind,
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
                    engine: engine_label(kind),
                    encrypted: true,
                    private_only: true,
                    backup_days: 14,
                    kind_status: if kind == "postgres" { "제안".into() } else { String::new() },
                    legacy_engine: String::new(),
                });
            }
        }
        if datastores.is_empty() {
            datastores.push(InfraDatastore {
                id: "main-db".into(),
                name: "주 데이터베이스".into(),
                kind: "postgres".into(),
                engine: engine_label("postgres"),
                encrypted: true,
                private_only: true,
                backup_days: 14,
                kind_status: "제안".into(),
                legacy_engine: String::new(),
            });
        }
    }

    InfraSpec {
        project_slug,
        cloud,
        region,
        services,
        datastores,
        status: infra.map(|v| s(v, "status").to_string()).unwrap_or_default(),
        basis: infra.map(|v| s(v, "basis").to_string()).unwrap_or_default(),
        ask: infra.map(|v| s(v, "ask").to_string()).unwrap_or_default(),
    }
}

/// 데이터저장소 종류 → 사람이 읽는 엔진 이름(생성하는 Terraform·Compose 의 버전과 같다)
fn engine_label(kind: &str) -> String {
    match kind {
        "postgres" => "PostgreSQL 16".into(),
        "redis" => "Redis 7".into(),
        "s3" => "S3".into(),
        "queue" => "SQS".into(),
        other => other.to_string(),
    }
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
        // 보안 그룹 설명은 AWS 가 ASCII 만 받는다(한글이면 apply 가 'Character sets beyond ASCII are not supported' 로 실패한다)
        "  description = \"Private subnet database, least privilege\"".into(),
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
            // 캐시: ElastiCache(Redis). 사설 서브넷 전용, 저장·전송 암호화
            "redis" => {
                let rg_id = format!("${{var.project_name}}-${{var.env}}-{}", ds.id);
                lines.extend([
                    format!("resource \"aws_elasticache_subnet_group\" \"{tf_id}\" {{"),
                    format!("  name       = \"${{var.project_name}}-${{var.env}}-{}-subnets\"", ds.id),
                    "  subnet_ids = [aws_subnet.private_a.id, aws_subnet.private_b.id]".into(),
                    "}".into(),
                    String::new(),
                    format!("resource \"aws_security_group\" \"cache_{tf_id}\" {{"),
                    format!("  name        = \"${{var.project_name}}-${{var.env}}-{}-sg\"", ds.id),
                    "  description = \"Private subnet cache, least privilege\"".into(),
                    "  vpc_id      = aws_vpc.main.id".into(),
                    "  ingress {".into(),
                    "    from_port   = 6379".into(),
                    "    to_port     = 6379".into(),
                    "    protocol    = \"tcp\"".into(),
                    "    cidr_blocks = [var.vpc_cidr]".into(),
                    "  }".into(),
                    "}".into(),
                    String::new(),
                    format!("resource \"aws_elasticache_replication_group\" \"{tf_id}\" {{"),
                    // 복제 그룹 이름은 40자까지다(긴 프로젝트 주소는 자르고 끝의 '-' 를 뗀다)
                    format!("  replication_group_id       = trimsuffix(substr(\"{rg_id}\", 0, 40), \"-\")"),
                    format!("  description                = \"{} cache (Redis)\"", aws_ascii_id(&ds.id)),
                    "  engine                     = \"redis\"".into(),
                    "  engine_version             = \"7.1\"".into(),
                    "  node_type                  = \"cache.t4g.micro\"".into(),
                    "  num_cache_clusters         = 1".into(),
                    "  port                       = 6379".into(),
                    format!("  subnet_group_name          = aws_elasticache_subnet_group.{tf_id}.name"),
                    format!("  security_group_ids         = [aws_security_group.cache_{tf_id}.id]"),
                    format!("  at_rest_encryption_enabled = {}", ds.encrypted),
                ]);
                // 저장 암호화 키는 저장 암호화를 켰을 때만 줄 수 있다(꺼 두면 감사가 P0 로 막는다)
                if ds.encrypted {
                    lines.push("  kms_key_id                 = aws_kms_key.data.arn".into());
                }
                lines.extend([
                    "  transit_encryption_enabled = true".into(),
                    format!("  snapshot_retention_limit   = {}", ds.backup_days.min(35)),
                    "}".into(),
                    String::new(),
                ]);
            }
            // 메시지 큐: SQS 작업 큐 + 실패 재처리 큐(KMS 암호화)
            "queue" => {
                lines.extend([
                    format!("resource \"aws_sqs_queue\" \"{tf_id}_dlq\" {{"),
                    format!("  name              = \"${{var.project_name}}-${{var.env}}-{}-dlq\"", ds.id),
                    "  kms_master_key_id = aws_kms_key.data.id".into(),
                    "}".into(),
                    String::new(),
                    format!("resource \"aws_sqs_queue\" \"{tf_id}\" {{"),
                    format!("  name              = \"${{var.project_name}}-${{var.env}}-{}\"", ds.id),
                    "  kms_master_key_id = aws_kms_key.data.id".into(),
                    format!("  redrive_policy    = jsonencode({{ deadLetterTargetArn = aws_sqs_queue.{tf_id}_dlq.arn, maxReceiveCount = 5 }})"),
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

    let has_cache = spec.datastores.iter().any(|ds| ds.kind == "redis");
    for sv in &spec.services {
        let tf_id = tf_ident(&sv.id);
        lines.extend([
            format!("# 서비스: {} (포트 {}, 공개={})", sv.name.replace(['\r', '\n'], " "), sv.port, sv.public),
            format!("resource \"aws_security_group\" \"svc_{tf_id}\" {{"),
            format!("  name        = \"${{var.project_name}}-${{var.env}}-{}-sg\"", sv.id),
            format!("  description = \"{} service, least privilege\"", aws_ascii_id(&sv.id)),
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
        if has_cache {
            // 사설 서브넷의 캐시(ElastiCache Redis)로 나가는 길
            lines.extend([
                "  egress {".into(),
                "    from_port   = 6379".into(),
                "    to_port     = 6379".into(),
                "    protocol    = \"tcp\"".into(),
                "    cidr_blocks = [var.vpc_cidr]".into(),
                "  }".into(),
            ]);
        }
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
    let proposal = match spec.services.first() {
        Some(sv) if sv.runtime_status == "제안" && !sv.legacy_runtime.is_empty() => format!("# 실행 환경은 확정 전 제안 값입니다(기존: {}). 목표 스택을 정한 뒤 바꾸십시오\n", sv.legacy_runtime.replace(['\r', '\n'], " ")),
        Some(sv) if sv.runtime_status == "제안" => "# 실행 환경은 확정 전 제안 값입니다. 목표 스택을 정한 뒤 바꾸십시오\n".to_string(),
        _ => String::new(),
    };
    format!(
        "# {} 표준 비루트 컨테이너 이미지 (FEEDEV 자동 생성)\n\
         {proposal}\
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
            version: "설치 불필요 · S3/SQS/SNS/Secrets/SSM/KMS/Logs/Events/Scheduler/SES/DynamoDB/ECR/STS".into(),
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
    // 분석에서 찾은 레거시 운영 의존성(메일·예약 작업·서버 폴더·환경 변수·메시지 큐·파일 저장소)마다 대응 리소스를 둔다
    let plan = plan_ops(model, spec);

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

    // 기존 파일 저장소를 대신할 버킷(운영 버킷은 ops.tf). 원본 resources 의 파일 저장소 연계와 이름이 같으면 그 버킷을 쓴다
    let storage_key = plan.storage.as_ref().map(|(_, key)| key.clone());
    let mut storage_bucket: Option<String> = None;
    for res in list(model, "resources") {
        let rid = s(res, "id");
        let label = s(res, "label");
        let combined = resource_words(res);
        let clean_id = resource_clean_id(res);

        if is_storage_resource(res) {
            has_s3 = true;
            let bucket = format!("{slug}-local-{clean_id}");
            env_vars.entry(format!("S3_BUCKET_{}", env_key(&clean_id))).or_insert_with(|| bucket.clone());
            let mut cfg = BTreeMap::new();
            if storage_bucket.is_none() && storage_key.as_deref() == Some(clean_id.as_str()) {
                cfg.insert("legacyKind".into(), "파일 저장소".into());
                storage_bucket = Some(bucket.clone());
            }
            push_res("s3", bucket, format!("{} 로컬 S3 버킷", if label.is_empty() { rid } else { label }), cfg);
        }
        if is_queue_resource(res) {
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

    // 기존 메시지 큐·파일 저장소를 대신할 큐·버킷(운영 리소스는 ops.tf). 이것이 있으면 아래 기본 버킷·큐를 겹쳐 만들지 않는다
    if let Some(key) = storage_key.filter(|_| storage_bucket.is_none()) {
        has_s3 = true;
        let bucket = bounded_name(&format!("{slug}-local-{key}"), BUCKET_NAME_MAX);
        env_vars.entry(format!("S3_BUCKET_{}", env_key(&key))).or_insert_with(|| bucket.clone());
        let mut cfg = BTreeMap::new();
        cfg.insert("legacyKind".into(), "파일 저장소".into());
        push_res("s3", bucket, "기존 파일 저장소를 대신하는 S3 버킷".into(), cfg);
    }
    if plan.queue.is_some() {
        has_sqs = true;
        let q = format!("{slug}-local-messages");
        let dlq = format!("{q}-dlq");
        env_vars.insert("SQS_QUEUE_URL_MESSAGES".into(), format!("{endpoint}/000000000000/{q}"));
        push_res("sqs", dlq.clone(), "기존 메시지 큐 대신 쓰는 큐의 실패 재처리 DLQ".into(), BTreeMap::new());
        let mut cfg = BTreeMap::new();
        cfg.insert("dlq".into(), dlq);
        cfg.insert("legacyKind".into(), "메시지 큐".into());
        push_res("sqs", q, "기존 메시지 큐(Kafka·RabbitMQ 등)를 대신하는 SQS 큐".into(), cfg);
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
    // 기존 시스템이 메일을 보냈으면 SES 발신자를 둔다(원본 resources 에 메일 연계가 없어도)
    if plan.mail {
        has_ses = true;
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

    // 4-1. 옮길 운영 의존성: 서버 폴더 → S3 버킷 · 예약 작업 → EventBridge Scheduler(+작업 큐) · 환경 변수 → SSM·Secrets(비밀값은 이름만)
    for f in &plan.folders {
        let bucket = bounded_name(&format!("{slug}-local-{}", f.key), 63);
        env_vars.entry(format!("S3_BUCKET_{}", env_key(&f.key))).or_insert_with(|| bucket.clone());
        let mut cfg = BTreeMap::new();
        cfg.insert("purpose".into(), "folder".into());
        cfg.insert("legacyKey".into(), f.legacy_key.clone());
        push_res("s3", bucket, format!("기존 서버 폴더({})를 대신하는 S3 버킷", f.legacy_key), cfg);
    }
    if !plan.schedules.is_empty() {
        let q = format!("{slug}-local-scheduled-jobs");
        let dlq = format!("{q}-dlq");
        env_vars.insert("SQS_QUEUE_URL_SCHEDULED_JOBS".into(), format!("{endpoint}/000000000000/{q}"));
        push_res("sqs", dlq.clone(), "예약 작업 실패 DLQ".into(), BTreeMap::new());
        let mut q_cfg = BTreeMap::new();
        q_cfg.insert("dlq".into(), dlq);
        push_res("sqs", q.clone(), "예약 작업 일정이 보내는 작업 큐(새 시스템의 작업 처리기가 받는다)".into(), q_cfg);
        let queue_arn = format!("arn:aws:sqs:{region}:000000000000:{q}");
        let role_arn = format!("arn:aws:iam::000000000000:role/{}", bounded_name(&format!("{slug}-local-scheduler"), 64));
        for p in &plan.schedules {
            let mut cfg = BTreeMap::new();
            match &p.expression {
                Ok(expr) => {
                    cfg.insert("scheduleExpression".into(), expr.clone());
                    cfg.insert("state".into(), "ENABLED".into());
                }
                Err(why) => {
                    // 옮기지 못한 일정은 자리만 만들고 꺼 둔다(사람이 일정을 정한 뒤 켠다)
                    cfg.insert("scheduleExpression".into(), PLACEHOLDER_SCHEDULE.into());
                    cfg.insert("state".into(), "DISABLED".into());
                    cfg.insert("why".into(), why.clone());
                }
            }
            cfg.insert("timezone".into(), p.timezone.clone());
            cfg.insert("targetArn".into(), queue_arn.clone());
            cfg.insert("roleArn".into(), role_arn.clone());
            cfg.insert("input".into(), json!({ "job": p.job }).to_string());
            cfg.insert("job".into(), p.job.clone());
            cfg.insert("legacy".into(), p.legacy.clone());
            push_res("scheduler", bounded_name(&format!("{slug}-local-{}", p.key), 64), format!("기존 예약 작업 {} 일정", p.job), cfg);
        }
    }
    for e in &plan.env {
        let mut cfg = BTreeMap::new();
        cfg.insert("legacyEnv".into(), e.name.clone());
        if e.secret {
            cfg.insert("nameOnly".into(), "true".into());
            push_res("secretsmanager", format!("{slug}/local/env/{}", e.name), format!("기존 환경 변수 {}(비밀값: 이름만 만듦)", e.name), cfg);
        } else {
            cfg.insert("value".into(), local_env_value(&e.hint));
            push_res("ssm", format!("/{slug}/local/env/{}", e.name), format!("기존 환경 변수 {}", e.name), cfg);
        }
    }
    if !plan.env.is_empty() {
        env_vars.insert("SSM_ENV_PREFIX".into(), format!("/{slug}/local/env/"));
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
    LocalAwsBundle { endpoint, region, services, resources, env_vars, files, summary, project_slug: slug.clone() }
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
    scheduler      = var.localstack_endpoint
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
                lines.extend([
                    format!("resource \"aws_secretsmanager_secret\" \"{id}\" {{"),
                    format!("  name                    = \"{safe_name}\""),
                    format!("  description             = \"{safe_desc}\""),
                    "  recovery_window_in_days = 0".into(),
                    "}".into(),
                ]);
                // 기존 비밀값(환경 변수)은 이름만 만들고 값은 넣지 않는다
                if !is_name_only(r) {
                    let sec_val = hcl_escape(r.config.get("secretString").map(String::as_str).unwrap_or(r#"{"env":"local"}"#));
                    lines.extend([
                        format!("resource \"aws_secretsmanager_secret_version\" \"{id}\" {{"),
                        format!("  secret_id     = aws_secretsmanager_secret.{id}.id"),
                        format!("  secret_string = \"{sec_val}\""),
                        "}".into(),
                    ]);
                }
                lines.push(String::new());
            }
            "scheduler" => {
                let cfg = |k: &str| hcl_escape(r.config.get(k).map(String::as_str).unwrap_or(""));
                lines.extend([
                    format!("resource \"aws_scheduler_schedule\" \"{id}\" {{"),
                    format!("  name                         = \"{safe_name}\""),
                    format!("  description                  = \"{safe_desc}\""),
                    format!("  schedule_expression          = \"{}\"", cfg("scheduleExpression")),
                    format!("  schedule_expression_timezone = \"{}\"", cfg("timezone")),
                    format!("  state                        = \"{}\"", cfg("state")),
                    "  flexible_time_window {".into(),
                    "    mode = \"OFF\"".into(),
                    "  }".into(),
                    "  target {".into(),
                    format!("    arn      = \"{}\"", cfg("targetArn")),
                    format!("    role_arn = \"{}\"", cfg("roleArn")),
                    format!("    input    = \"{}\"", cfg("input")),
                    "  }".into(),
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
            "secretsmanager" if is_name_only(r) => {
                lines.push(format!("$AWS secretsmanager create-secret --name {q} --description {} >/dev/null 2>&1 || true", sh_quote(&r.description)));
            }
            "secretsmanager" => {
                let sv = sh_quote(r.config.get("secretString").map(String::as_str).unwrap_or(r#"{"env":"local"}"#));
                lines.push(format!("$AWS secretsmanager create-secret --name {q} --secret-string {sv} >/dev/null 2>&1 || $AWS secretsmanager put-secret-value --secret-id {q} --secret-string {sv} >/dev/null 2>&1 || true"));
            }
            "scheduler" => {
                let cfg = |k: &str| r.config.get(k).cloned().unwrap_or_default();
                let target = json!({ "Arn": cfg("targetArn"), "RoleArn": cfg("roleArn"), "Input": cfg("input") }).to_string();
                let args = format!(
                    "--name {q} --schedule-expression {} --schedule-expression-timezone {} --flexible-time-window Mode=OFF --state {} --target {}",
                    sh_quote(&cfg("scheduleExpression")),
                    sh_quote(&cfg("timezone")),
                    sh_quote(&cfg("state")),
                    sh_quote(&target)
                );
                lines.push(format!("$AWS scheduler create-schedule {args} >/dev/null 2>&1 || $AWS scheduler update-schedule {args} >/dev/null 2>&1 || true"));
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

// ---- 옮길 운영 의존성 → 새 인프라 리소스 계획 ------------------------------------

/// 예약 작업의 기본 시간대. 기존 서버 시간대로 가정한다(다르면 ops.tf 의 schedule_timezone 을 바꾼다)
pub const DEFAULT_SCHEDULE_TIMEZONE: &str = "Asia/Seoul";
/// 기존 일정을 옮기지 못했을 때 자리만 잡는 식(그 일정은 꺼 둔다)
const PLACEHOLDER_SCHEDULE: &str = "rate(1 day)";
/// 운영 의존성 대응 리소스를 담는 Terraform 파일
pub const OPS_TF_PATH: &str = "infra/terraform/ops.tf";
/// 데이터 이관 계획(차례·확인 목록·되돌리기)
pub const MIGRATION_README_PATH: &str = "infra/migration/README.md";
const MAX_SCHEDULES: usize = 20;
const MAX_FOLDERS: usize = 10;
const MAX_ENV: usize = 60;
const EMBEDDED_DBS: [&str; 4] = ["H2", "HSQLDB", "Derby", "SQLite"];
/// EventBridge 일정 이름 한도(64자)와 S3 버킷 이름 한도(63자). 리소스 이름은 `{프로젝트 주소}-local-{뒷부분}` 이다
const SCHEDULE_NAME_MAX: usize = 64;
const BUCKET_NAME_MAX: usize = 63;

/// 예약 작업 하나를 옮길 새 일정(EventBridge Scheduler)
#[derive(Debug, Clone, PartialEq)]
struct SchedulePlan {
    /// 기존 작업 이름(예: `exportDailyOrders`)
    job: String,
    /// 리소스 이름 뒷부분(예: `export-daily-orders`)
    key: String,
    /// 기존 일정(cron 식·주기. 식이 없으면 사람이 읽는 주기)
    legacy: String,
    /// EventBridge 일정 식(`cron(…)`·`rate(…)`). 옮기지 못했으면 그 까닭
    expression: Result<String, String>,
    /// 일정 시간대: 기존 코드에 정한 시간대(`zone`)가 있으면 그것, 없으면 기본 시간대
    timezone: String,
}

/// 서버 폴더 하나를 대신할 S3 버킷
#[derive(Debug, Clone, PartialEq)]
struct FolderPlan {
    /// 기존 설정 열쇠(예: `order.export.dir`)
    legacy_key: String,
    key: String,
}

/// 기존 환경 변수 하나(일반 값은 SSM 매개변수, 비밀값은 Secrets Manager 에 이름만)
#[derive(Debug, Clone, PartialEq)]
struct EnvPlan {
    name: String,
    secret: bool,
    /// 분석이 남긴 설명(예: `기본값 smtp.example.com`)
    hint: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct OpsPlan {
    mail: bool,
    schedules: Vec<SchedulePlan>,
    folders: Vec<FolderPlan>,
    env: Vec<EnvPlan>,
    /// 기존 메시지 큐(Kafka·RabbitMQ·SQS 등)를 대신할 운영 SQS 큐. 설계의 데이터저장소에 queue 가 없을 때만 ops.tf 에 만든다. 값은 기존 이름
    queue: Option<String>,
    /// 기존 파일 저장소(S3·MinIO 등)를 대신할 운영 S3 버킷. 설계의 데이터저장소에 s3 가 없을 때만 ops.tf 에 만든다. (기존 이름, 버킷 이름 뒷부분)
    storage: Option<(String, String)>,
}

impl OpsPlan {
    fn is_empty(&self) -> bool {
        !self.mail && self.schedules.is_empty() && self.folders.is_empty() && self.env.is_empty() && self.queue.is_none() && self.storage.is_none()
    }
}

/// 원본 resources 한 칸을 낱말 하나로(이름·이름표·부제, 소문자)
fn resource_words(res: &Value) -> String {
    format!("{} {} {}", s(res, "id"), s(res, "label"), s(res, "sub")).to_ascii_lowercase()
}

/// 로컬 AWS 리소스 이름 뒷부분에 쓰는 resources 의 번호(`db:`·`store:` 앞말을 뗀다)
fn resource_clean_id(res: &Value) -> String {
    slugify(s(res, "id").trim_start_matches("db:").trim_start_matches("store:"))
}

/// 파일 저장소(S3 버킷)로 만들 resources 인지
fn is_storage_resource(res: &Value) -> bool {
    let w = resource_words(res);
    w.contains("s3") || w.contains("storage") || w.contains("bucket") || w.contains("객체 저장") || w.contains("파일 저장")
}

/// 메시지 큐(SQS)로 만들 resources 인지
fn is_queue_resource(res: &Value) -> bool {
    let w = resource_words(res);
    w.contains("sqs") || w.contains("queue") || w.contains("bull") || w.contains("작업 큐") || w.contains("비동기")
}

fn ops_deps(model: &Value) -> &[Value] {
    model.pointer("/internal/opsDependencies").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// 원본에 메일을 보내던 운영 의존성이 있는지(개발환경의 로컬 메일함도 이것으로 정한다)
pub(crate) fn has_mail_dependency(model: &Value) -> bool {
    ops_deps(model).iter().any(|d| s(d, "kind") == "메일")
}

/// 비밀값으로 다룰 이름인지(환경 변수 이름 `DB_PASS`·설정 열쇠 `spring.datasource.password` 모두). 값을 옮기지 않고 이름만 둔다.
/// 분석의 값 표시·인프라(SSM·Secrets Manager)·개발환경(.env.example)이 모두 이 한 기준을 쓴다.
/// 긴 낱말(password·secret·token·key 등)은 어디에 있어도, 짧은 낱말(PASS·PW·PWD·AUTH 등)은 이름을 나눈 한 낱말이거나 이름 끝(`DBPASS`)일 때 비밀값이다
pub(crate) fn is_secret_env(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if ["password", "passwd", "passphrase", "passcode", "secret", "token", "key", "credential", "private"].iter().any(|w| low.contains(w)) {
        return true;
    }
    // 이름을 낱말로 나눈다: DB_PASS · smtp.pw · mysql-pwd · dbPass(끝의 숫자는 뗀다: MAIL_PASS2)
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() {
            words.push(std::mem::take(&mut cur));
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        cur.push(ch.to_ascii_lowercase());
    }
    words.push(cur);
    // psw·pswd 는 국내 레거시에 흔한 줄임(USER_PSWD), salt 는 해시 소금값
    const SHORT: [&str; 11] = ["pass", "pw", "pwd", "psw", "pswd", "pin", "auth", "cred", "creds", "otp", "salt"];
    words.iter().map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit())).any(|w| SHORT.contains(&w)) || ["pass", "pwd", "pw", "pswd"].iter().any(|s| low.ends_with(s))
}

/// 분석에서 찾은 환경 변수(운영 의존성)를 비밀값으로 다룰지. 이름이 비밀값 같거나, 분석이 기본값을 감췄거나(비밀 꼴 설정에 쓰임),
/// 기본값에 접속 정보(`사용자:비밀번호@`)가 들어 있으면(감추기 전에 만든 예전 원본) 비밀값이다.
/// 인프라(Secrets Manager 에 이름만)와 개발환경(.env.example 의 비밀값 안내)이 같은 기준을 쓴다
pub(crate) fn is_secret_env_dependency(name: &str, detail: &str) -> bool {
    is_secret_env(name) || detail.contains("(값 숨김)") || looks_like_credential(detail)
}

fn valid_env_name(name: &str) -> bool {
    name.len() <= 100 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

/// 이름을 붙임표 이름으로 바꾼다(예: `exportDailyOrders` → `export-daily-orders`, `order.export.dir` → `order-export-dir`). 영문·숫자가 없으면 빈 값
fn kebab(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for ch in raw.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower = false;
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_lower = true;
        } else {
            out.push('-');
            prev_lower = false;
        }
    }
    if out.chars().any(|c| c.is_ascii_alphanumeric()) { slugify(&out) } else { String::new() }
}

/// 길이를 넘으면 자르고 끝의 구분 글자를 뗀다
fn bounded_name(raw: &str, max: usize) -> String {
    let cut: String = raw.chars().take(max).collect();
    cut.trim_end_matches(['-', '.', '_', '/']).to_string()
}

/// 리소스 이름 뒷부분: 비면 `{fallback}-{n}`, 겹치면 `-2`·`-3` 을 붙인다. 붙인 뒤에도 `max` 자를 넘지 않는다
/// (넘는 이름을 나중에 자르면 서로 다른 작업·폴더가 같은 이름이 되어 하나가 빠진다)
fn unique_key(base: &str, fallback: &str, n: usize, seen: &mut BTreeSet<String>, max: usize) -> String {
    let mut b = bounded_name(base, max);
    if b.is_empty() {
        b = bounded_name(&format!("{fallback}-{n}"), max);
    }
    let mut cand = b.clone();
    let mut k = 2;
    while !seen.insert(cand.clone()) {
        let suffix = format!("-{k}");
        cand = format!("{}{suffix}", bounded_name(&b, max.saturating_sub(suffix.len())));
        k += 1;
    }
    cand
}

/// 리소스 이름 뒷부분에 쓸 수 있는 길이: `{slug}-local-{뒷부분}` 이 한도 안에 들게 한다(운영 이름 `{slug}-{env}-{뒷부분}` 도 env 가 5자까지면 든다)
fn key_budget(slug: &str, name_max: usize, wanted: usize) -> usize {
    name_max.saturating_sub(slug.len() + "-local-".len()).max(8).min(wanted)
}

/// Terraform 이름(겹치면 `_2`·`_3`)
fn tf_unique(base: &str, seen: &mut BTreeSet<String>) -> String {
    let base = tf_ident(base);
    let mut cand = base.clone();
    let mut n = 2;
    while !seen.insert(cand.clone()) {
        cand = format!("{base}_{n}");
        n += 1;
    }
    cand
}

/// 한 줄로 줄인 글(Terraform 주석·설명에 넣는다)
fn flat(raw: &str, max: usize) -> String {
    raw.replace(['\r', '\n'], " ").trim().chars().take(max).collect()
}

/// 설정 열쇠에서 폴더를 뜻하는 끝말을 뗀 이름(예: `order.export.dir` → `order-export`)
fn folder_key(raw: &str) -> String {
    let k = kebab(raw);
    let mut words: Vec<&str> = k.split('-').filter(|w| !w.is_empty()).collect();
    while words.len() > 1 && words.last().is_some_and(|w| matches!(*w, "dir" | "dirs" | "directory" | "path" | "folder" | "location" | "root")) {
        words.pop();
    }
    words.join("-")
}

/// 값에 접속 정보(`사용자:비밀번호@호스트`)나 비밀값으로 보이는 것이 들어 있는지.
/// 이름이 비밀값 같지 않은 설정(`DB_URL` 등)의 값에 든 비밀번호를 거른다(분석의 값 표시와 생성 파일이 같은 기준을 쓴다)
pub(crate) fn looks_like_credential(value: &str) -> bool {
    if let Some((_, rest)) = value.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.rsplit_once('@').is_some_and(|(user, _)| user.contains(':')) {
            return true;
        }
    }
    // Oracle thin 꼴: jdbc:oracle:thin:사용자/비밀번호@호스트
    if let Some(at) = value.find('@')
        && value.to_ascii_lowercase().contains(":thin:")
        && value[..at].contains('/')
    {
        return true;
    }
    let low = value.to_ascii_lowercase();
    ["password=", "passwd=", "pwd=", "secret=", "token=", "-----begin"].iter().any(|w| low.contains(w)) || value.contains("AKIA")
}

/// 분석이 남긴 기본값 설명을 생성 파일(Terraform 설명·.env.example 주석)에 옮겨도 되는 글로 바꾼다.
/// 생성 파일은 개발 코드 저장소에 올라가므로 기존 기본값은 비밀값이 아니어도 옮기지 않고, 기본값이 있었는지만 알린다
/// (이름·값 꼴만으로는 비밀번호를 다 가리지 못한다. 값은 분석 화면과 기존 코드 위치에서 본다)
pub(crate) fn shareable_hint(hint: &str) -> String {
    match hint.trim().strip_prefix("기본값").map(str::trim) {
        Some("") | Some("없음") => "기본값 없음".into(),
        Some(_) => "기존 기본값 있음, 값은 옮기지 않음".into(),
        // 분석이 아닌 곳에서 온 설명은 값이 들었을 수 있어 옮기지 않는다
        None => String::new(),
    }
}

/// 로컬 확인용 SSM 매개변수 값. 기존 기본값은 옮기지 않고 자리 값으로 둔다(이 파일도 개발 코드 저장소에 올라간다.
/// 기존 운영 주소·계정을 로컬에서 그대로 쓰지 않게 한다)
fn local_env_value(_hint: &str) -> String {
    "CHANGE_ME".into()
}

/// 값 없이 이름만 만든 비밀값인지
fn is_name_only(r: &LocalAwsResource) -> bool {
    r.config.get("nameOnly").is_some_and(|v| v == "true")
}

/// 원본의 운영 의존성으로 새 리소스 계획을 세운다(같은 원본이면 늘 같은 계획).
/// 리소스 이름 뒷부분은 `{slug}-local-{뒷부분}` 이 AWS 이름 한도 안에 들도록 줄인다.
/// 메시지 큐·파일 저장소는 설계의 데이터저장소(main.tf 가 만든다)에 없을 때만 ops.tf 에 운영 리소스를 둔다
fn plan_ops(model: &Value, spec: &InfraSpec) -> OpsPlan {
    let slug = spec.project_slug.as_str();
    let mut plan = OpsPlan::default();
    let mut storage_name: Option<String> = None;
    let (mut seen_jobs, mut seen_folders, mut seen_env) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let (job_max, folder_max) = (key_budget(slug, SCHEDULE_NAME_MAX, 24), key_budget(slug, BUCKET_NAME_MAX, 20));
    for dep in ops_deps(model) {
        let (kind, name, detail) = (s(dep, "kind"), s(dep, "name"), s(dep, "detail"));
        match kind {
            "메일" => plan.mail = true,
            "예약 작업" if plan.schedules.len() < MAX_SCHEDULES && !plan.schedules.iter().any(|p| p.job == name) => {
                let key = unique_key(&kebab(name), "job", plan.schedules.len() + 1, &mut seen_jobs, job_max);
                let (legacy, expression, timezone) = legacy_schedule(detail);
                plan.schedules.push(SchedulePlan { job: name.to_string(), key, legacy, expression, timezone });
            }
            "파일 경로" if plan.folders.len() < MAX_FOLDERS && !plan.folders.iter().any(|f| f.legacy_key == name) => {
                let key = unique_key(&folder_key(name), "files", plan.folders.len() + 1, &mut seen_folders, folder_max);
                plan.folders.push(FolderPlan { legacy_key: name.to_string(), key });
            }
            "환경 변수" if plan.env.len() < MAX_ENV && valid_env_name(name) && seen_env.insert(name.to_string()) => {
                plan.env.push(EnvPlan { name: name.to_string(), secret: is_secret_env_dependency(name, detail), hint: detail.to_string() });
            }
            "메시지 큐" if plan.queue.is_none() && !spec.datastores.iter().any(|d| d.kind == "queue") => plan.queue = Some(name.to_string()),
            "파일 저장소" if storage_name.is_none() && !spec.datastores.iter().any(|d| d.kind == "s3") => storage_name = Some(name.to_string()),
            _ => {}
        }
    }
    // 파일 저장소 버킷 이름 뒷부분: 원본에 파일 저장소 연계(resources)가 있으면 그 이름(로컬 버킷과 같은 이름), 없으면 files
    if let Some(name) = storage_name {
        let from_resource = list(model, "resources").iter().find(|r| is_storage_resource(r)).map(resource_clean_id).filter(|k| !k.is_empty() && k.len() <= folder_max && !seen_folders.contains(k));
        let key = from_resource.unwrap_or_else(|| unique_key("files", "files", 1, &mut seen_folders, folder_max));
        plan.storage = Some((name, key));
    }
    plan
}

/// 분석이 기존 식 뒤에 붙인 시간대를 뗀다: `0 0 2 * * *, zone=UTC` → (`0 0 2 * * *`, `UTC`)
fn split_zone(raw: &str) -> (&str, Option<&str>) {
    match raw.rsplit_once(", zone=") {
        Some((expr, zone)) => (expr.trim(), Some(zone.trim().trim_matches('"').trim())),
        None => (raw, None),
    }
}

/// EventBridge 가 받는 시간대 이름(IANA 이름: `Asia/Seoul`, `America/New_York`, `Etc/GMT-9`, `UTC`)인지.
/// Java 가 받는 `GMT+9`·`+09:00` 같은 꼴은 EventBridge 에서 거절되므로 이름으로 바꾸게 한다
fn plain_timezone(zone: &str) -> bool {
    (zone.contains('/') || matches!(zone, "UTC" | "GMT")) && zone.len() <= 50 && zone.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
}

/// 분석이 남긴 예약 작업 설명(`매일 02:00 (0 0 2 * * *)`)에서 기존 일정을 꺼내 EventBridge 식과 시간대로 옮긴다.
/// 괄호 안의 기존 식이 없으면 사람이 읽는 주기(`매일 02:00`)로 옮긴다. 기존 식에 시간대(`, zone=UTC`)가 붙어 있으면 그 시간대를 쓴다
fn legacy_schedule(detail: &str) -> (String, Result<String, String>, String) {
    let detail = detail.trim();
    let default_tz = || DEFAULT_SCHEDULE_TIMEZONE.to_string();
    if let Some(rest) = detail.strip_suffix(')')
        && let Some(i) = rest.rfind(" (")
    {
        let raw = rest[i + 2..].trim();
        if !raw.is_empty() {
            let (expr, zone) = split_zone(raw);
            return match zone {
                None => (raw.to_string(), to_eventbridge_schedule(raw), default_tz()),
                Some(z) if plain_timezone(z) => (raw.to_string(), to_eventbridge_schedule(expr), z.to_string()),
                Some(z) if z.contains("${") || z.contains("#{") => (raw.to_string(), Err(format!("시간대({z})를 설정값으로 정한 일정이라 실제 시간대를 확인해야 합니다")), default_tz()),
                Some(z) => (raw.to_string(), Err(format!("기존 시간대({z})를 EventBridge 시간대 이름(예: Asia/Seoul, UTC)으로 바꿔 정해야 합니다")), default_tz()),
            };
        }
    }
    if detail.is_empty() {
        return (String::new(), Err("기존 일정을 분석에서 찾지 못했습니다".into()), default_tz());
    }
    (detail.to_string(), schedule_from_when(detail), default_tz())
}

fn dow_of_kr(day: &str) -> Option<&'static str> {
    Some(match day {
        "일요일" => "SUN",
        "월요일" => "MON",
        "화요일" => "TUE",
        "수요일" => "WED",
        "목요일" => "THU",
        "금요일" => "FRI",
        "토요일" => "SAT",
        _ => return None,
    })
}

fn rate_of_minutes(n: u64) -> String {
    let (v, unit) = if n % 1440 == 0 {
        (n / 1440, "day")
    } else if n % 60 == 0 {
        (n / 60, "hour")
    } else {
        (n, "minute")
    };
    if v == 1 { format!("rate(1 {unit})") } else { format!("rate({v} {unit}s)") }
}

/// 사람이 읽는 주기(분석의 `describe_cron`·`describe_fixed` 가 쓴 말)를 EventBridge 식으로 옮긴다
fn schedule_from_when(when: &str) -> Result<String, String> {
    let w = when.trim();
    let hm = |t: &str| -> Option<(u32, u32)> {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some((h, m))
    };
    if let Some((h, m)) = w.strip_prefix("매일 ").and_then(hm) {
        return Ok(format!("cron({m} {h} * * ? *)"));
    }
    if let Some((day, t)) = w.strip_prefix("매주 ").and_then(|r| r.split_once(' '))
        && let (Some(d), Some((h, m))) = (dow_of_kr(day), hm(t))
    {
        return Ok(format!("cron({m} {h} ? * {d} *)"));
    }
    if let Some((day, t)) = w.strip_prefix("매월 ").and_then(|r| r.split_once("일 "))
        && let (Ok(d), Some((h, m))) = (day.parse::<u32>(), hm(t))
        && (1..=31).contains(&d)
    {
        return Ok(format!("cron({m} {h} {d} * ? *)"));
    }
    if let Some(m) = w.strip_prefix("매시 ").and_then(|t| t.strip_suffix('분')).and_then(|t| t.parse::<u32>().ok()).filter(|m| *m < 60) {
        return Ok(format!("cron({m} * * * ? *)"));
    }
    if w.starts_with("끝난 뒤") {
        return Err(format!("앞 실행이 끝난 뒤 쉬는 주기({w})는 일정 식으로 옮길 수 없습니다. 고정 주기로 바꿀지 정하십시오"));
    }
    if let Some(n) = w.strip_suffix("분마다").and_then(|t| t.parse::<u64>().ok()).filter(|n| *n > 0) {
        return Ok(rate_of_minutes(n));
    }
    if w.ends_with("초마다") {
        return Err(format!("1분보다 짧은 주기({w})는 EventBridge 일정으로 옮길 수 없습니다"));
    }
    Err(format!("기존 일정({w})을 읽지 못했습니다"))
}

/// cron 한 칸을 검사한다: `*`·`5`·`1-5`·`*/15`·`0/15`·`1,15,30` 꼴이고 값은 [lo, hi]
fn cron_field(field: &str, lo: u32, hi: u32, label: &str) -> Result<(), String> {
    let bad = || format!("{label} 칸 '{field}'을 EventBridge 식으로 옮길 수 없습니다");
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, st)) => (r, Some(st)),
            None => (part, None),
        };
        if let Some(st) = step
            && !st.parse::<u32>().is_ok_and(|v| v >= 1 && v <= hi.max(1))
        {
            return Err(bad());
        }
        if range == "*" {
            continue;
        }
        let (a, b) = range.split_once('-').unwrap_or((range, range));
        let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>()) else { return Err(bad()) };
        if a < lo || b > hi || a > b {
            return Err(bad());
        }
    }
    Ok(())
}

fn month_field(field: &str) -> Result<String, String> {
    const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
    let up = field.to_ascii_uppercase();
    if matches!(up.as_str(), "*" | "?") {
        return Ok("*".into());
    }
    let mut probe = up.clone();
    for (i, n) in MONTHS.iter().enumerate() {
        probe = probe.replace(n, &(i + 1).to_string());
    }
    cron_field(&probe, 1, 12, "월")?;
    Ok(up)
}

/// 요일 칸을 EventBridge 요일 이름(SUN~SAT)으로 옮긴다. Spring·Unix 는 0·7=일요일, Quartz(7칸)는 1=일요일
fn dow_field(field: &str, quartz: bool, has_question: bool) -> Result<String, String> {
    const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    let bad = || format!("요일 칸 '{field}'을 EventBridge 식으로 옮길 수 없습니다");
    let up = field.to_ascii_uppercase();
    let mut numeric = false;
    let idx = |t: &str, numeric: &mut bool| -> Option<usize> {
        if let Some(i) = DAYS.iter().position(|d| *d == t) {
            return Some(i);
        }
        let n: usize = t.parse().ok()?;
        *numeric = true;
        if quartz { (1..=7).contains(&n).then(|| n - 1) } else { (n <= 7).then_some(n % 7) }
    };
    let mut out = Vec::new();
    for part in up.split(',') {
        if part.contains(['/', '#']) {
            return Err(bad());
        }
        match part.split_once('-') {
            Some((a, b)) => {
                let (Some(ia), Some(ib)) = (idx(a, &mut numeric), idx(b, &mut numeric)) else { return Err(bad()) };
                if ia <= ib {
                    out.push(format!("{}-{}", DAYS[ia], DAYS[ib]));
                } else {
                    // 일요일을 넘는 범위(예: Spring 1-7)는 하루씩 적는다
                    let mut i = ia;
                    loop {
                        out.push(DAYS[i].to_string());
                        if i == ib {
                            break;
                        }
                        i = (i + 1) % 7;
                    }
                }
            }
            None => {
                let Some(i) = idx(part, &mut numeric) else { return Err(bad()) };
                out.push(DAYS[i].to_string());
            }
        }
    }
    if numeric && !quartz && has_question {
        return Err(format!("요일 번호({field})가 Spring(0=일요일)과 Quartz(1=일요일) 가운데 어느 쪽인지 확인해야 합니다"));
    }
    Ok(out.join(","))
}

/// 기존 예약 작업 일정을 EventBridge 일정 식 `cron(분 시 일 월 요일 연)`·`rate(…)` 으로 옮긴다.
/// 받는 꼴: Spring `@Scheduled` cron 6칸(`초 분 시 일 월 요일`), Unix cron 5칸, Quartz 7칸(연 포함), `@daily` 같은 줄임말, `fixedRate=60000`.
/// 뜻이 바뀌는 것(초 단위, fixedDelay, 날짜와 요일을 함께 정함, 설정값 자리표시자)은 옮기지 않고 까닭을 돌려준다.
/// 분석이 붙인 시간대(`, zone=UTC`)는 식이 아니므로 떼고 본다(시간대는 `legacy_schedule` 이 따로 옮긴다)
pub fn to_eventbridge_schedule(raw: &str) -> Result<String, String> {
    let s = split_zone(raw.trim()).0.trim().trim_matches('"').trim();
    if s.is_empty() {
        return Err("일정 식이 비어 있습니다".into());
    }
    if s == "-" {
        return Err("꺼 둔 예약 작업입니다(cron = \"-\")".into());
    }
    if s.contains("${") || s.contains("#{") {
        return Err(format!("설정값({s})으로 정한 일정이라 실제 값을 확인해야 합니다"));
    }
    if let Some((attr, value)) = s.split(',').next().and_then(|p| p.split_once('=')) {
        let (attr, value) = (attr.trim(), value.trim().trim_matches('"'));
        let norm = attr.replace('-', "").to_ascii_lowercase();
        if norm == "cron" {
            return to_eventbridge_schedule(value);
        }
        if norm.starts_with("fixeddelay") {
            return Err(format!("앞 실행이 끝난 뒤 쉬는 방식({attr}={value})은 일정 식으로 옮길 수 없습니다. 고정 주기(rate)로 바꿀지 정하십시오"));
        }
        if !norm.starts_with("fixedrate") {
            return Err(format!("일정 설정({attr}={value})을 읽지 못했습니다"));
        }
        // 함께 적힌 단위(timeUnit=MINUTES 등)는 숫자 값에 곱한다
        let unit = s.split(',').filter_map(|p| p.split_once('=')).find(|(k, _)| k.trim().replace('-', "").eq_ignore_ascii_case("timeunit")).map(|(_, v)| v.trim().trim_matches('"'));
        let Some(ms) = period_ms(value, unit) else {
            return Err(format!("상수나 식으로 정한 주기({attr}={value})라 실제 값을 알 수 없습니다. 기존 코드에서 값을 확인해 일정을 정하십시오"));
        };
        if ms < 60_000 || ms % 60_000 != 0 {
            let gap = if ms % 1000 == 0 { format!("{}초", ms / 1000) } else { format!("{ms}밀리초") };
            let unit_hint = if unit.is_none() { ". 기존 주기의 단위(timeUnit)도 확인하십시오" } else { "" };
            return Err(format!("분 단위가 아닌 주기({gap})는 EventBridge 일정(1분 단위)으로 옮길 수 없습니다{unit_hint}"));
        }
        return Ok(rate_of_minutes(ms / 60_000));
    }
    if let Some(m) = s.strip_prefix('@') {
        return match m.to_ascii_lowercase().as_str() {
            "yearly" | "annually" => Ok("cron(0 0 1 1 ? *)".into()),
            "monthly" => Ok("cron(0 0 1 * ? *)".into()),
            "weekly" => Ok("cron(0 0 ? * SUN *)".into()),
            "daily" | "midnight" => Ok("cron(0 0 * * ? *)".into()),
            "hourly" => Ok("cron(0 * * * ? *)".into()),
            _ => Err(format!("줄임말 일정({s})은 EventBridge 일정으로 옮길 수 없습니다")),
        };
    }
    let f: Vec<&str> = s.split_whitespace().collect();
    let (sec, min, hour, dom, mon, dow, year, quartz) = match f.len() {
        5 => ("0", f[0], f[1], f[2], f[3], f[4], "*", false),
        6 => (f[0], f[1], f[2], f[3], f[4], f[5], "*", false),
        7 => (f[0], f[1], f[2], f[3], f[4], f[5], f[6], true),
        n => return Err(format!("cron 식의 칸 수({n}칸)가 맞지 않습니다")),
    };
    if !matches!(sec, "0" | "00") {
        return Err(format!("초 단위 일정(초 칸 '{sec}')은 EventBridge 에 없습니다. 분 단위로 바꿀지 정하십시오"));
    }
    cron_field(min, 0, 59, "분")?;
    cron_field(hour, 0, 23, "시")?;
    let dom_any = matches!(dom, "*" | "?");
    if !dom_any {
        cron_field(dom, 1, 31, "일")?;
    }
    let mon = month_field(mon)?;
    let dow_named = if matches!(dow, "*" | "?") { None } else { Some(dow_field(dow, quartz, s.contains('?'))?) };
    let (dom_out, dow_out) = match (dom_any, dow_named) {
        (true, None) => ("*".to_string(), "?".to_string()),
        (false, None) => (dom.to_string(), "?".to_string()),
        (true, Some(d)) => ("?".to_string(), d),
        (false, Some(_)) => return Err(format!("날짜({dom})와 요일({dow})을 함께 정한 일정은 EventBridge 에서 둘 가운데 하나만 정할 수 있습니다")),
    };
    let year = if matches!(year, "*" | "?") {
        "*".to_string()
    } else {
        cron_field(year, 1970, 2199, "연")?;
        year.to_string()
    };
    let (min, hour, dom_out, mon) = (step_from(min, 0), step_from(hour, 0), step_from(&dom_out, 1), step_from(&mon, 1));
    Ok(format!("cron({min} {hour} {dom_out} {mon} {dow_out} {year})"))
}

/// 기존 코드의 고정 주기 값을 밀리초로 계산한다: `60000` · `60_000` · `60000L` · 정수 곱셈식 `60 * 1000` ·
/// ISO-8601 기간 `PT5M`(Spring 의 fixedRateString 등) · 단위가 붙은 짧은 꼴 `5m`·`500ms`.
/// `time_unit`(`TimeUnit.MINUTES` 등)은 숫자 값에만 곱한다. 상수·메서드 호출·설정값처럼 계산할 수 없으면 None.
/// 괄호 짝이 맞지 않는 값(중간에 잘린 `(2 * 60` 등)도 None 이다(틀린 숫자로 계산하지 않는다)
pub(crate) fn period_ms(raw: &str, time_unit: Option<&str>) -> Option<u64> {
    let v = raw.trim().trim_matches('"').trim();
    if v.is_empty() {
        return None;
    }
    let mut depth: i32 = 0;
    for ch in v.chars() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return None,
            ')' => depth -= 1,
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    if v.starts_with(['P', 'p']) {
        return iso_duration_ms(v);
    }
    if let Some(ms) = short_duration_ms(v) {
        return Some(ms);
    }
    let mut n: u64 = 1;
    for part in v.split('*') {
        let t = part.trim().trim_matches(['(', ')']).trim().trim_end_matches(['L', 'l']).replace('_', "");
        if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        n = n.checked_mul(t.parse().ok()?)?;
    }
    let unit = time_unit.map(|u| u.trim().trim_matches('"').rsplit('.').next().unwrap_or("").to_ascii_uppercase());
    match unit.as_deref() {
        None | Some("MILLISECONDS") => Some(n),
        Some("SECONDS") => n.checked_mul(1000),
        Some("MINUTES") => n.checked_mul(60_000),
        Some("HOURS") => n.checked_mul(3_600_000),
        Some("DAYS") => n.checked_mul(86_400_000),
        Some("MICROSECONDS") => n.is_multiple_of(1000).then_some(n / 1000),
        Some("NANOSECONDS") => n.is_multiple_of(1_000_000).then_some(n / 1_000_000),
        _ => None,
    }
}

/// ISO-8601 기간(`PT5M`, `PT1H30M`, `PT0.5S`, `P1D`)을 밀리초로. Java `Duration.parse` 처럼 날짜 쪽은 일(D)만 받는다
fn iso_duration_ms(v: &str) -> Option<u64> {
    let up = v.to_ascii_uppercase();
    let body = up.strip_prefix('P')?;
    let (date, time) = match body.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (body, None),
    };
    let mut ms: u64 = 0;
    let mut any = false;
    if !date.is_empty() {
        let days: u64 = date.strip_suffix('D')?.parse().ok()?;
        ms = ms.checked_add(days.checked_mul(86_400_000)?)?;
        any = true;
    }
    let mut rest = time.unwrap_or("");
    if time.is_some_and(str::is_empty) {
        return None;
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let unit = rest[end..].chars().next()?;
        let num = &rest[..end];
        let part = match unit {
            'H' => num.parse::<u64>().ok()?.checked_mul(3_600_000)?,
            'M' => num.parse::<u64>().ok()?.checked_mul(60_000)?,
            'S' => {
                let (whole, frac) = num.split_once('.').unwrap_or((num, ""));
                if frac.len() > 3 || !frac.bytes().all(|b| b.is_ascii_digit()) || (whole.is_empty() && frac.is_empty()) {
                    return None;
                }
                let whole: u64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
                let frac: u64 = if frac.is_empty() { 0 } else { format!("{frac:0<3}").parse().ok()? };
                whole.checked_mul(1000)?.checked_add(frac)?
            }
            _ => return None,
        };
        ms = ms.checked_add(part)?;
        any = true;
        rest = &rest[end + unit.len_utf8()..];
    }
    any.then_some(ms)
}

/// 단위가 붙은 짧은 꼴(`500ms`·`30s`·`5m`·`1h`·`1d`, Spring 6.1 의 단순 기간 꼴)을 밀리초로
fn short_duration_ms(v: &str) -> Option<u64> {
    let low = v.to_ascii_lowercase();
    let end = low.find(|c: char| !c.is_ascii_digit())?;
    if end == 0 {
        return None;
    }
    let n: u64 = low[..end].parse().ok()?;
    match &low[end..] {
        "ms" => Some(n),
        "s" => n.checked_mul(1000),
        "m" => n.checked_mul(60_000),
        "h" => n.checked_mul(3_600_000),
        "d" => n.checked_mul(86_400_000),
        _ => None,
    }
}

/// `*/15`(Unix·Spring 의 '처음부터 15마다')를 EventBridge 설명서의 꼴(`0/15`, 일·월은 `1/15`)로 적는다. 뜻은 같다
fn step_from(field: &str, first: u32) -> String {
    field.split(',').map(|p| p.strip_prefix("*/").map_or_else(|| p.to_string(), |st| format!("{first}/{st}"))).collect::<Vec<_>>().join(",")
}

/// 운영 의존성 대응 리소스(운영 Terraform). 대응할 것이 없으면 None
fn render_terraform_ops(spec: &InfraSpec, plan: &OpsPlan) -> Option<String> {
    if plan.is_empty() {
        return None;
    }
    let mut l: Vec<String> = vec![
        format!("# {} 기존 시스템 운영 의존성 대응 리소스 (FEEDEV 자동 생성)", spec.project_slug),
        "# 분석에서 찾은 메일·예약 작업·서버 폴더·메시지 큐·파일 저장소·환경 변수를 새 인프라 리소스로 옮긴다. 주소·값·일정은 운영 전에 확인하십시오".into(),
        String::new(),
    ];
    if plan.mail {
        l.extend([
            "# ---- 메일: SES(기존 시스템이 보내던 메일)".to_string(),
            "variable \"mail_from\" {".into(),
            "  type        = string".into(),
            "  description = \"메일 보낸이 주소. 운영 도메인의 주소로 바꾸십시오\"".into(),
            format!("  default     = \"no-reply@{}.example.com\"", spec.project_slug),
            "}".into(),
            String::new(),
            "resource \"aws_ses_email_identity\" \"mail_from\" {".into(),
            "  email = var.mail_from".into(),
            "}".into(),
            String::new(),
            "# 기존 SMTP 설정을 대신할 SES SMTP 주소(SMTP 인증 정보는 IAM 에서 따로 만들어 Secrets Manager 에 둔다)".into(),
            "resource \"aws_ssm_parameter\" \"mail_smtp_host\" {".into(),
            "  name  = \"/${var.project_name}/${var.env}/mail/smtp-host\"".into(),
            "  type  = \"String\"".into(),
            "  value = \"email-smtp.${var.aws_region}.amazonaws.com\"".into(),
            "}".into(),
            String::new(),
        ]);
    }
    if !plan.schedules.is_empty() {
        l.extend([
            "# ---- 예약 작업: EventBridge Scheduler → SQS 작업 큐(새 시스템의 작업 처리기가 job 이름을 받아 실행한다)".to_string(),
            "variable \"schedule_timezone\" {".into(),
            "  type        = string".into(),
            "  description = \"예약 작업 시간대(기존 서버 시간대와 같게 두십시오)\"".into(),
            format!("  default     = \"{DEFAULT_SCHEDULE_TIMEZONE}\""),
            "}".into(),
            String::new(),
            "resource \"aws_sqs_queue\" \"scheduled_jobs_dlq\" {".into(),
            "  name              = \"${var.project_name}-${var.env}-scheduled-jobs-dlq\"".into(),
            "  kms_master_key_id = aws_kms_key.data.id".into(),
            "}".into(),
            String::new(),
            "resource \"aws_sqs_queue\" \"scheduled_jobs\" {".into(),
            "  name              = \"${var.project_name}-${var.env}-scheduled-jobs\"".into(),
            "  kms_master_key_id = aws_kms_key.data.id".into(),
            "  redrive_policy    = jsonencode({ deadLetterTargetArn = aws_sqs_queue.scheduled_jobs_dlq.arn, maxReceiveCount = 5 })".into(),
            "}".into(),
            String::new(),
            "resource \"aws_iam_role\" \"scheduler\" {".into(),
            "  name = \"${var.project_name}-${var.env}-scheduler\"".into(),
            "  assume_role_policy = jsonencode({".into(),
            "    Version   = \"2012-10-17\"".into(),
            "    Statement = [{ Effect = \"Allow\", Principal = { Service = \"scheduler.amazonaws.com\" }, Action = \"sts:AssumeRole\" }]".into(),
            "  })".into(),
            "}".into(),
            String::new(),
            "resource \"aws_iam_role_policy\" \"scheduler_send\" {".into(),
            "  name = \"send-scheduled-jobs\"".into(),
            "  role = aws_iam_role.scheduler.id".into(),
            "  policy = jsonencode({".into(),
            "    Version = \"2012-10-17\"".into(),
            "    Statement = [".into(),
            "      { Effect = \"Allow\", Action = [\"sqs:SendMessage\"], Resource = [aws_sqs_queue.scheduled_jobs.arn, aws_sqs_queue.scheduled_jobs_dlq.arn] },".into(),
            "      { Effect = \"Allow\", Action = [\"kms:GenerateDataKey\", \"kms:Decrypt\"], Resource = aws_kms_key.data.arn }".into(),
            "    ]".into(),
            "  })".into(),
            "}".into(),
            String::new(),
        ]);
        let mut seen = BTreeSet::new();
        for p in &plan.schedules {
            let id = tf_unique(&format!("job_{}", p.key), &mut seen);
            let job = flat(&p.job, 120);
            let legacy = flat(&p.legacy, 120);
            let (expr, state) = match &p.expression {
                Ok(e) => {
                    l.push(format!("# 기존 예약 작업 {job}: {legacy}"));
                    (e.as_str(), "ENABLED")
                }
                Err(why) => {
                    let was = if legacy.is_empty() { String::new() } else { format!("({legacy})") };
                    l.push(format!("# 확인 필요: 기존 예약 작업 {job}의 일정{was}을 옮기지 못했습니다 — {}. 일정을 정한 뒤 state 를 ENABLED 로 바꾸십시오", flat(why, 200)));
                    (PLACEHOLDER_SCHEDULE, "DISABLED")
                }
            };
            // 기존 코드가 시간대를 정했으면(zone) 그 시간대를 그대로 쓴다. 아니면 기본 시간대 변수
            let timezone = if p.timezone == DEFAULT_SCHEDULE_TIMEZONE {
                "var.schedule_timezone".to_string()
            } else {
                l.push(format!("# 시간대: 기존 코드가 정한 {}(zone)", hcl_escape(&p.timezone)));
                format!("\"{}\"", hcl_escape(&p.timezone))
            };
            l.extend([
                format!("resource \"aws_scheduler_schedule\" \"{id}\" {{"),
                format!("  name                         = \"${{var.project_name}}-${{var.env}}-{}\"", p.key),
                format!("  description                  = \"기존 예약 작업 {}\"", hcl_escape(&job)),
                format!("  schedule_expression          = \"{expr}\""),
                format!("  schedule_expression_timezone = {timezone}"),
                format!("  state                        = \"{state}\""),
                String::new(),
                "  flexible_time_window {".into(),
                "    mode = \"OFF\"".into(),
                "  }".into(),
                String::new(),
                "  target {".into(),
                "    arn      = aws_sqs_queue.scheduled_jobs.arn".into(),
                "    role_arn = aws_iam_role.scheduler.arn".into(),
                format!("    input    = jsonencode({{ job = \"{}\" }})", hcl_escape(&p.job)),
                String::new(),
                "    retry_policy {".into(),
                "      maximum_retry_attempts = 3".into(),
                "    }".into(),
                String::new(),
                "    dead_letter_config {".into(),
                "      arn = aws_sqs_queue.scheduled_jobs_dlq.arn".into(),
                "    }".into(),
                "  }".into(),
                "}".into(),
                String::new(),
            ]);
        }
    }
    let mut seen_folders = BTreeSet::new();
    for f in &plan.folders {
        let id = tf_unique(&format!("folder_{}", f.key), &mut seen_folders);
        l.extend([
            format!("# ---- 서버 폴더: S3 버킷(기존 {} 대신)", flat(&f.legacy_key, 120)),
            format!("resource \"aws_s3_bucket\" \"{id}\" {{"),
            format!("  bucket = \"${{var.project_name}}-${{var.env}}-{}\"", f.key),
            "}".into(),
            String::new(),
            format!("resource \"aws_s3_bucket_public_access_block\" \"{id}\" {{"),
            format!("  bucket                  = aws_s3_bucket.{id}.id"),
            "  block_public_acls       = true".into(),
            "  block_public_policy     = true".into(),
            "  ignore_public_acls      = true".into(),
            "  restrict_public_buckets = true".into(),
            "}".into(),
            String::new(),
            format!("resource \"aws_s3_bucket_server_side_encryption_configuration\" \"{id}\" {{"),
            format!("  bucket = aws_s3_bucket.{id}.id"),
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
    if let Some(legacy) = &plan.queue {
        l.extend([
            format!("# ---- 메시지 큐: SQS 작업 큐 + 실패 재처리 큐(기존 {} 대신). 기존 메시지 큐에서 SQS 로 바꿀지 확인하십시오", flat(legacy, 120)),
            "resource \"aws_sqs_queue\" \"message_queue_dlq\" {".into(),
            "  name              = \"${var.project_name}-${var.env}-messages-dlq\"".into(),
            "  kms_master_key_id = aws_kms_key.data.id".into(),
            "}".into(),
            String::new(),
            "resource \"aws_sqs_queue\" \"message_queue\" {".into(),
            "  name              = \"${var.project_name}-${var.env}-messages\"".into(),
            "  kms_master_key_id = aws_kms_key.data.id".into(),
            "  redrive_policy    = jsonencode({ deadLetterTargetArn = aws_sqs_queue.message_queue_dlq.arn, maxReceiveCount = 5 })".into(),
            "}".into(),
            String::new(),
        ]);
    }
    if let Some((legacy, key)) = &plan.storage {
        l.extend([
            format!("# ---- 파일 저장소: S3 버킷(기존 {} 대신). 공개 접근을 막고 저장 데이터를 암호화한다", flat(legacy, 120)),
            "resource \"aws_s3_bucket\" \"file_storage\" {".into(),
            format!("  bucket = \"${{var.project_name}}-${{var.env}}-{key}\""),
            "}".into(),
            String::new(),
            "resource \"aws_s3_bucket_public_access_block\" \"file_storage\" {".into(),
            "  bucket                  = aws_s3_bucket.file_storage.id".into(),
            "  block_public_acls       = true".into(),
            "  block_public_policy     = true".into(),
            "  ignore_public_acls      = true".into(),
            "  restrict_public_buckets = true".into(),
            "}".into(),
            String::new(),
            "resource \"aws_s3_bucket_server_side_encryption_configuration\" \"file_storage\" {".into(),
            "  bucket = aws_s3_bucket.file_storage.id".into(),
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
    if !plan.env.is_empty() {
        l.extend([
            "# ---- 환경 변수: SSM 매개변수(일반 값) · Secrets Manager(비밀값은 이름만 만들고 값은 운영에서 넣는다)".to_string(),
            "# 일반 값은 CHANGE_ME 로 두었습니다. 운영 값을 넣은 뒤에는 Terraform 이 값을 되돌리지 않습니다(ignore_changes)".into(),
            String::new(),
        ]);
        let mut seen = BTreeSet::new();
        for e in &plan.env {
            let id = tf_unique(&format!("env_{}", e.name.to_ascii_lowercase()), &mut seen);
            if e.secret {
                l.extend([
                    format!("resource \"aws_secretsmanager_secret\" \"{id}\" {{"),
                    format!("  name                    = \"${{var.project_name}}/${{var.env}}/env/{}\"", e.name),
                    format!("  description             = \"기존 환경 변수 {}(비밀값: 값은 운영에서 넣으십시오)\"", e.name),
                    "  kms_key_id              = aws_kms_key.data.arn".into(),
                    "  recovery_window_in_days = 7".into(),
                    "}".into(),
                    String::new(),
                ]);
            } else {
                // 기존 기본값은 옮기지 않고 있었는지만 설명에 남긴다. 이 파일은 개발 코드 저장소에 올라간다
                let hint = hcl_escape(&flat(&shareable_hint(&e.hint), 160));
                l.extend([
                    format!("resource \"aws_ssm_parameter\" \"{id}\" {{"),
                    format!("  name        = \"/${{var.project_name}}/${{var.env}}/env/{}\"", e.name),
                    format!("  description = \"기존 환경 변수 {}{}\"", e.name, if hint.is_empty() { String::new() } else { format!("({hint})") }),
                    "  type        = \"String\"".into(),
                    "  value       = \"CHANGE_ME\"".into(),
                    String::new(),
                    "  lifecycle {".into(),
                    "    ignore_changes = [value]".into(),
                    "  }".into(),
                    "}".into(),
                    String::new(),
                ]);
            }
        }
    }
    Some(l.join("\n"))
}

// ---- DB 엔진이 바뀔 때의 데이터 이관 계획 ------------------------------------------

/// 데이터 이관 원본 DB 의 갈래(갈래마다 이관 도구가 다르다)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyDbFamily {
    /// MySQL·MariaDB: pgloader
    MySql,
    /// SQL Server: pgloader
    SqlServer,
    /// Oracle·Tibero: ora2pg
    Oracle,
    /// 그 밖(CUBRID·Altibase·DB2·MongoDB 등): 표마다 CSV 로 내보내 싣는다
    Other,
}

/// 옮길 표 하나(새 설계의 표)
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MigrationTable {
    /// PostgreSQL 표 이름(새 DDL 과 같은 이름)
    pub name: String,
    /// 설계의 데이터 이름(예: `Order`)
    pub label: String,
    pub columns: Vec<String>,
}

/// 기존 DB 엔진이 새 PostgreSQL 과 다를 때의 이관 계획
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MigrationPlan {
    /// 기존 DB 엔진(예: `MariaDB`)
    pub legacy: String,
    pub family: LegacyDbFamily,
    /// 이관 대상 데이터저장소(예: `main-db`)
    pub target_id: String,
    /// 예: `PostgreSQL 16`
    pub target_engine: String,
    /// 새 엔진이 확정 전 제안 값인지
    pub target_proposed: bool,
    /// 옮길 표(참조 순서: 참조되는 표가 먼저)
    pub tables: Vec<MigrationTable>,
    /// PostgreSQL 예약어와 겹치는 표·열 이름
    pub reserved: Vec<String>,
}

/// 원본의 기존 DB 엔진이 새 PostgreSQL 과 다르면 이관 계획을 세운다(내장형 DB·같은 PostgreSQL 은 옮기지 않는다)
pub(crate) fn migration_plan(model: &Value, spec: &InfraSpec) -> Option<MigrationPlan> {
    let target = spec.datastores.iter().find(|d| d.kind == "postgres")?;
    let mut names: Vec<String> = target.legacy_engine.split(',').map(|n| n.trim().to_string()).collect();
    let stack = model.pointer("/internal/legacyStack").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    names.extend(stack.iter().filter(|it| s(it, "kind") == "데이터베이스" && s(it, "note").is_empty()).map(|it| s(it, "name").to_string()));
    names.extend(ops_deps(model).iter().filter(|d| s(d, "kind") == "데이터베이스").map(|d| s(d, "name").to_string()));
    let legacy = names.into_iter().find(|n| !n.is_empty() && n != "PostgreSQL" && !EMBEDDED_DBS.contains(&n.as_str()))?;
    let family = match legacy.as_str() {
        "MySQL" | "MariaDB" => LegacyDbFamily::MySql,
        "SQL Server" => LegacyDbFamily::SqlServer,
        "Oracle" | "Tibero" => LegacyDbFamily::Oracle,
        _ => LegacyDbFamily::Other,
    };
    let mut tables = Vec::new();
    let mut seen = BTreeSet::new();
    let mut reserved = BTreeSet::new();
    for ent in spec::topo_sort_entities(list(model, "entities")) {
        let raw = if s(ent, "table").is_empty() { s(ent, "name") } else { s(ent, "table") };
        if raw.is_empty() {
            continue;
        }
        let name = spec::safe_ident(raw);
        if !seen.insert(name.clone()) {
            continue;
        }
        if spec::quote_ident(raw).starts_with('"') {
            reserved.insert(name.clone());
        }
        let mut columns = Vec::new();
        for c in list(ent, "columns") {
            let cn = s(c, "name");
            if cn.is_empty() {
                continue;
            }
            let ident = spec::safe_ident(cn);
            if spec::quote_ident(cn).starts_with('"') {
                reserved.insert(ident.clone());
            }
            if !columns.contains(&ident) {
                columns.push(ident);
            }
        }
        tables.push(MigrationTable { name, label: s(ent, "name").to_string(), columns });
    }
    Some(MigrationPlan {
        legacy,
        family,
        target_id: target.id.clone(),
        target_engine: target.engine.clone(),
        target_proposed: target.kind_status == "제안",
        tables,
        reserved: reserved.into_iter().collect(),
    })
}

/// SQL 이름 목록 → `ARRAY['a', 'b']`(비면 빈 글 배열)
fn sql_name_array(m: &MigrationPlan) -> String {
    if m.tables.is_empty() { "ARRAY[]::text[]".into() } else { format!("ARRAY[{}]", m.tables.iter().map(|t| format!("'{}'", t.name)).collect::<Vec<_>>().join(", ")) }
}

fn target_label(m: &MigrationPlan) -> String {
    format!("{}{}", m.target_engine, if m.target_proposed { "(제안)" } else { "" })
}

fn render_migration_readme(spec: &InfraSpec, m: &MigrationPlan) -> String {
    use LegacyDbFamily::*;
    let target = target_label(m);
    let tool = match m.family {
        MySql | SqlServer => "pgloader(infra/migration/pgloader.load)",
        Oracle => "ora2pg(infra/migration/ora2pg.conf)",
        Other => "표마다 CSV 내보내기 + psql(infra/migration/load-csv.sql)",
    };
    let tables = if m.tables.is_empty() {
        "설계에 표가 아직 없습니다".to_string()
    } else {
        m.tables.iter().map(|t| if t.label.is_empty() || t.label == t.name { t.name.clone() } else { format!("{}({})", t.name, t.label) }).collect::<Vec<_>>().join(", ")
    };
    let reserved = if m.reserved.is_empty() { "지금 설계에는 없음".to_string() } else { m.reserved.join(", ") };
    let compose = "docker compose -f docker-compose.dev.yml --profile migration";
    let mut l: Vec<String> = vec![
        format!("# 데이터 이관 계획: 기존 {} → 새 {target}", m.legacy),
        String::new(),
        format!("{} 의 설계 원본과 분석한 기존 시스템으로 FEEDEV 가 만든 초안입니다. 운영 이관 전에 연습 환경에서 끝까지 돌려 보고 고치십시오.", spec.project_slug),
        String::new(),
        format!("- 기존 DB: {} (분석에서 찾음)", m.legacy),
        format!("- 새 DB: {} · {target}{}", m.target_id, if m.target_proposed { " — 목표 스택을 정한 뒤 확정하십시오" } else { "" }),
        format!("- 옮길 표 {}개(참조되는 표가 먼저): {tables}", m.tables.len()),
        format!("- 도구: {tool} → transform.sql(새 표로 옮김) → verify.sql(행 수 대조)"),
        String::new(),
        "## 차례".into(),
        String::new(),
    ];
    match m.family {
        MySql => l.extend([
            format!("1. 연습 환경을 띄웁니다: `{compose} up -d db legacy-db`"),
            "   - 기존 DB 덤프(.sql)를 `infra/migration/legacy-dump/` 에 두면 legacy-db 가 처음 뜰 때 싣습니다. 실제 개인정보가 든 덤프는 가린 뒤 쓰십시오.".to_string(),
        ]),
        SqlServer => l.extend([
            format!("1. 연습 환경을 띄웁니다: `MSSQL_ACCEPT_EULA=Y {compose} up -d db legacy-db` (SQL Server 사용권에 동의할 때만 Y)"),
            "   - 기존 DB 백업을 legacy-db 에 복원하고 DB 이름을 `legacy` 로 둡니다. 실제 개인정보가 든 백업은 가린 뒤 쓰십시오.".to_string(),
        ]),
        // Tibero 는 개발환경에 이관 원본 DB(legacy-db)를 두지 않는다(legacy_db_compose). 기존 DB 에 바로 붙는다
        Oracle if m.legacy == "Tibero" => l.extend([
            format!("1. 기존 {} 에 이 컴퓨터에서 접속할 수 있게 합니다(연습용 사본은 개발환경에 넣지 않았습니다). 운영 DB 가 아닌 사본이나 점검용 계정을 쓰십시오.", m.legacy),
            "   - Tibero 는 Oracle 호환입니다. ora2pg 로 붙지 않으면 표마다 CSV(첫 줄 열 이름, UTF-8)로 내보내 psql `\\copy` 로 legacy 스키마에 싣습니다.".to_string(),
        ]),
        Oracle => l.extend([
            format!("1. 기존 {} 에 접속할 수 있게 합니다. 연습용 사본은 `{compose} up -d db legacy-db`(Oracle Free)로 띄워 덤프를 복원합니다.", m.legacy),
            "   - 실제 개인정보가 든 덤프는 가린 뒤 쓰십시오.".to_string(),
        ]),
        Other => l.extend([
            format!("1. 기존 {} 에서 표마다 CSV(첫 줄 열 이름, UTF-8)로 내보내 `infra/migration/export/<표>.csv` 로 둡니다. 실제 개인정보는 가린 뒤 쓰십시오.", m.legacy),
        ]),
    }
    l.push("2. 새 표를 만듭니다: 구현 계약의 `schema.sql` 을 새 DB 에 적용합니다. `psql \"$NEW_DB_URL\" -v ON_ERROR_STOP=1 -f schema.sql`".into());
    match m.family {
        MySql | SqlServer => l.push(format!("3. 기존 자료를 싣습니다: `{compose} run --rm pgloader` — 기존 표가 새 DB 의 `legacy` 스키마에 그대로 들어갑니다(새 표는 건드리지 않음).")),
        Oracle => l.push("3. 기존 자료를 싣습니다: ora2pg 를 이 컴퓨터에 설치한 뒤 `ora2pg -c infra/migration/ora2pg.conf -t TABLE -o legacy-tables.sql` · `ora2pg -c infra/migration/ora2pg.conf -t COPY -o legacy-data.sql` 를 만들고 차례로 `psql \"$NEW_DB_URL\" -f` 로 싣습니다(새 DB 의 `legacy` 스키마).".into()),
        Other => l.push("3. 기존 자료를 싣습니다: `psql \"$NEW_DB_URL\" -v ON_ERROR_STOP=1 -f infra/migration/load-csv.sql` — CSV 를 새 DB 의 `legacy` 스키마에 싣습니다.".into()),
    }
    l.extend([
        "4. 새 표로 옮깁니다: `psql \"$NEW_DB_URL\" -v ON_ERROR_STOP=1 -f infra/migration/transform.sql` — 이름이 같은 열만 옮깁니다. 이름이 바뀐 열은 transform.sql 끝의 표별 메모를 보고 고치십시오.".to_string(),
        "5. 확인합니다: `psql \"$NEW_DB_URL\" -f infra/migration/verify.sql` 로 표마다 행 수를 견주고, 아래 확인 목록을 하나씩 지웁니다.".into(),
        "6. 운영 이관: 점검 공지 → 기존 시스템 쓰기 멈춤 → 마지막 덤프 → 3~5 되풀이 → 앱 연결(DATABASE_URL)을 새 DB 로 바꿈 → 주요 화면 확인. 멈춤 시간을 줄여야 하면 AWS DMS(변경분 복제)를 검토하십시오.".into(),
        String::new(),
        "## 확인 목록".into(),
        String::new(),
    ]);
    let (types, ids, case, dates, charset) = match m.family {
        MySql => (
            "`TINYINT(1)`→`boolean`, `DATETIME`→`timestamp`, `INT UNSIGNED`→`bigint`, `DOUBLE`→`double precision`, `ENUM`·`SET`→`text`(+CHECK), `JSON`→`jsonb`, `BLOB`→`bytea` 로 바뀐 열이 새 설계의 타입과 맞는지",
            "`AUTO_INCREMENT` 로 매기던 번호를 `GENERATED … AS IDENTITY` 로 옮기고, 옮긴 뒤 번호 생성기가 가장 큰 번호 다음부터 매기는지(transform.sql 끝의 번호 맞추기)",
            "표·열 이름은 소문자로 바뀝니다. 기존 문자열 비교는 대소문자를 가리지 않았습니다(`*_ci`). 검색·중복 검사를 `lower()`·`ILIKE`·`citext` 로 바꿨는지",
            "`0000-00-00` 날짜는 NULL 이 됩니다. 시간대 없는 `DATETIME` 을 한국 표준시로 읽는지(transform.sql 의 SET TIME ZONE), `ON UPDATE CURRENT_TIMESTAMP` 를 트리거나 새 코드로 옮겼는지",
            "기존 `utf8`(3바이트)·`latin1`·`euckr` 자료가 UTF-8 로 깨지지 않고 옮겨졌는지(한글·이모지 표본 확인)",
        ),
        SqlServer => (
            "`BIT`→`boolean`, `NVARCHAR`→`varchar`·`text`, `DATETIME2`→`timestamp`, `DATETIMEOFFSET`→`timestamptz`, `UNIQUEIDENTIFIER`→`uuid`, `MONEY`→`numeric`, `VARBINARY`→`bytea` 로 바뀐 열이 새 설계의 타입과 맞는지",
            "`IDENTITY(1,1)` 번호를 `GENERATED … AS IDENTITY` 로 옮기고, 옮긴 뒤 번호 생성기가 가장 큰 번호 다음부터 매기는지(transform.sql 끝의 번호 맞추기)",
            "기본 정렬 규칙(`*_CI_AS`)은 대소문자를 가리지 않았습니다. 표·열 이름은 소문자로 바뀝니다. 검색·중복 검사를 `lower()`·`ILIKE`·`citext` 로 바꿨는지",
            "`DATETIME`(1/300초) 정밀도와 `GETDATE()`→`now()`, 시간대 없는 값을 한국 표준시로 읽는지(transform.sql 의 SET TIME ZONE)",
            "코드 페이지(949 등) `VARCHAR` 자료가 UTF-8 로 깨지지 않고 옮겨졌는지(한글 표본 확인)",
        ),
        Oracle => (
            "`NUMBER(p,s)`→`numeric`·`integer`·`bigint`, `VARCHAR2`→`varchar`, `DATE`(시각 포함)→`timestamp`, `CLOB`→`text`, `BLOB`→`bytea`, `RAW(16)`→`uuid` 로 바뀐 열이 새 설계의 타입과 맞는지",
            "시퀀스·트리거로 매기던 번호를 `GENERATED … AS IDENTITY` 로 옮기고(AUTO_INCREMENT 와 같은 역할), 옮긴 뒤 번호 생성기가 가장 큰 번호 다음부터 매기는지",
            "따옴표 없는 이름은 기존에 대문자, 새 DB 에서 소문자입니다. 빈 문자열('')을 NULL 로 다루던 코드와 대소문자 비교를 맞췄는지",
            "`DATE` 는 시각까지 담습니다. `SYSDATE`→`now()`, 시간대 없는 값을 한국 표준시로 읽는지(transform.sql 의 SET TIME ZONE)",
            "`KO16MSWIN949`·`KO16KSC5601` 자료가 UTF-8 로 깨지지 않고 옮겨졌는지(한글 표본 확인)",
        ),
        Other => (
            "기존 타입이 새 설계의 타입(정수·소수·글·날짜·참거짓·uuid·jsonb)으로 맞게 바뀌었는지. 문서형 DB 면 배열·중첩 필드를 jsonb 나 따로 둔 표로 옮겼는지",
            "기존 번호 매기기(AUTO_INCREMENT·시퀀스)를 `GENERATED … AS IDENTITY` 로 옮기고, 옮긴 뒤 번호 생성기가 가장 큰 번호 다음부터 매기는지",
            "표·열 이름은 소문자로 바뀝니다. 기존의 대소문자 비교 방식과 새 검색·중복 검사가 같은지",
            "날짜·시각 형식과 시간대(한국 표준시로 읽음, transform.sql 의 SET TIME ZONE)가 맞는지",
            "EUC-KR·CP949 자료가 UTF-8 로 깨지지 않고 옮겨졌는지(한글 표본 확인)",
        ),
    };
    l.extend([
        format!("- [ ] 자료형: {types}"),
        format!("- [ ] AUTO_INCREMENT→IDENTITY: {ids}"),
        format!("- [ ] 대소문자: {case}"),
        format!("- [ ] 날짜: {dates}"),
        format!("- [ ] 문자 집합: {charset}"),
        format!("- [ ] 예약어: PostgreSQL 예약어와 겹치는 이름({reserved})은 따옴표로 감싸 씁니다. 새 코드의 SQL 도 맞췄는지"),
        "- [ ] 행 수: verify.sql 의 기존·새 행 수가 표마다 같은지".into(),
        "- [ ] 업무 확인: 주요 화면·보고서의 결과가 기존 시스템과 같은지(설계 검토의 나란히 비교 결과 참고)".into(),
        String::new(),
        "## 되돌리기".into(),
        String::new(),
        "- 이관하는 동안 기존 DB 는 읽기만 합니다(지우거나 고치지 않음).".into(),
    ]);
    if !m.tables.is_empty() {
        let names: Vec<String> = m.tables.iter().map(|t| spec::quote_ident(&t.name)).collect();
        l.push(format!("- 연습을 다시 하려면 새 표를 비우고 3단계부터 합니다: `TRUNCATE {} RESTART IDENTITY CASCADE;`", names.join(", ")));
    }
    l.extend([
        "- 운영 전환 직전에 기존 DB 백업과 새 DB 스냅샷을 남깁니다.".to_string(),
        "- 전환 뒤 문제가 생기면 앱 연결(DATABASE_URL)을 기존 DB 로 되돌립니다. 전환 뒤 새 DB 에 들어온 자료를 기존 DB 로 옮길 방법(내보내기 또는 역방향 복제)은 전환 전에 정해 둡니다.".into(),
        String::new(),
    ]);
    l.join("\n")
}

const PGLOADER_MYSQL: &str = "-- @SLUG@ 기존 @ENGINE@ → 새 PostgreSQL: 기존 자료를 새 DB 의 legacy 스키마에 싣는 설정 초안(pgloader, FEEDEV 자동 생성)
-- 새 표로 옮기는 일은 transform.sql 이 한다
-- 접속 정보는 환경 변수로 넣는다(이 파일에 비밀번호를 적지 않는다)
--   LEGACY_DB_URL  예: mysql://사용자:비밀번호@호스트:3306/기존DB
--   LEGACY_DB_NAME 기존 DB 이름(legacy 스키마로 이름을 바꿀 원래 스키마)
--   NEW_DB_URL     예: postgresql://사용자:비밀번호@호스트:5432/새DB
-- 로컬 연습: docker compose -f docker-compose.dev.yml --profile migration run --rm pgloader
LOAD DATABASE
     FROM {{LEGACY_DB_URL}}
     INTO {{NEW_DB_URL}}

WITH include drop, create tables, create no indexes, no foreign keys, downcase identifiers

SET work_mem to '16MB', maintenance_work_mem to '256MB'

CAST type datetime to timestamp drop default drop not null using zero-dates-to-null,
     type date drop not null drop default using zero-dates-to-null

ALTER SCHEMA '{{LEGACY_DB_NAME}}' RENAME TO 'legacy';
";

const PGLOADER_MSSQL: &str = "-- @SLUG@ 기존 SQL Server → 새 PostgreSQL: 기존 자료를 새 DB 의 legacy 스키마에 싣는 설정 초안(pgloader, FEEDEV 자동 생성)
-- 새 표로 옮기는 일은 transform.sql 이 한다
-- 접속 정보는 환경 변수로 넣는다(이 파일에 비밀번호를 적지 않는다)
--   LEGACY_DB_URL  예: mssql://사용자:비밀번호@호스트:1433/기존DB
--   NEW_DB_URL     예: postgresql://사용자:비밀번호@호스트:5432/새DB
-- 로컬 연습: docker compose -f docker-compose.dev.yml --profile migration run --rm pgloader
LOAD DATABASE
     FROM {{LEGACY_DB_URL}}
     INTO {{NEW_DB_URL}}

WITH include drop, create tables, create no indexes, no foreign keys, downcase identifiers

ALTER SCHEMA 'dbo' RENAME TO 'legacy';
";

fn render_ora2pg(spec: &InfraSpec, m: &MigrationPlan) -> String {
    let pg_version: String = m.target_engine.chars().filter(char::is_ascii_digit).collect();
    let pg_version = if pg_version.is_empty() { "16".to_string() } else { pg_version };
    [
        format!("# {} 기존 {} → 새 PostgreSQL 이관 설정 초안(ora2pg, FEEDEV 자동 생성)", spec.project_slug, m.legacy),
        "# 실행 전에 접속 정보를 채우십시오. 실제 비밀번호는 이 파일에 커밋하지 말고 실행할 때만 넣으십시오".into(),
        "# 표 구조: ora2pg -c infra/migration/ora2pg.conf -t TABLE -o legacy-tables.sql".into(),
        "# 자료:    ora2pg -c infra/migration/ora2pg.conf -t COPY -o legacy-data.sql".into(),
        "ORACLE_DSN      dbi:Oracle:host=기존DB호스트;sid=ORCL;port=1521".into(),
        "ORACLE_USER     기존DB사용자".into(),
        "ORACLE_PWD      실행할때채움".into(),
        "SCHEMA          기존스키마".into(),
        "EXPORT_SCHEMA   1".into(),
        "CREATE_SCHEMA   1".into(),
        "PG_SCHEMA       legacy".into(),
        format!("PG_VERSION      {pg_version}"),
        "TYPE            TABLE".into(),
        "DATA_LIMIT      10000".into(),
        "NLS_LANG        AMERICAN_AMERICA.AL32UTF8".into(),
        "CLIENT_ENCODING UTF8".into(),
        String::new(),
    ]
    .join("\n")
}

fn render_load_csv(spec: &InfraSpec, m: &MigrationPlan) -> String {
    let mut l = vec![
        format!("-- {} 기존 {} → 새 PostgreSQL: 표마다 CSV 로 내보낸 자료를 legacy 스키마에 싣는 초안(psql, FEEDEV 자동 생성)", spec.project_slug, m.legacy),
        "-- 1) 기존 DB 에서 표마다 CSV(첫 줄 열 이름, UTF-8, 열 차례는 아래 \\copy 의 열 목록과 같게)로 내보내 infra/migration/export/<표>.csv 로 둔다".into(),
        "-- 2) 새 표를 만든 뒤(schema.sql) 저장소 맨 위 폴더에서: psql \"$NEW_DB_URL\" -v ON_ERROR_STOP=1 -f infra/migration/load-csv.sql".into(),
        "CREATE SCHEMA IF NOT EXISTS legacy;".into(),
    ];
    for t in &m.tables {
        let q = spec::quote_ident(&t.name);
        let cols: Vec<String> = t.columns.iter().map(|c| spec::quote_ident(c)).collect();
        l.push(format!("CREATE TABLE IF NOT EXISTS legacy.{q} (LIKE public.{q} INCLUDING DEFAULTS);"));
        let col_list = if cols.is_empty() { String::new() } else { format!(" ({})", cols.join(", ")) };
        l.push(format!("\\copy legacy.{q}{col_list} FROM 'infra/migration/export/{}.csv' WITH (FORMAT csv, HEADER true, ENCODING 'UTF8')", t.name));
    }
    l.push(String::new());
    l.join("\n")
}

fn render_transform_sql(spec: &InfraSpec, m: &MigrationPlan) -> String {
    let mut l = vec![
        format!("-- {} 기존 자료(legacy 스키마) → 새 표(public) 옮기기 초안 (FEEDEV 자동 생성)", spec.project_slug),
        "-- 새 표와 이름이 같은 열만 옮긴다. 이름이 바뀐 열·새로 생긴 열·값 바꾸기는 끝의 표별 메모를 보고 직접 고치십시오".into(),
        "-- 쓰는 법: psql \"$NEW_DB_URL\" -v ON_ERROR_STOP=1 -f infra/migration/transform.sql".into(),
        format!("SET TIME ZONE '{DEFAULT_SCHEDULE_TIMEZONE}'; -- 시간대 없는 기존 날짜·시각을 한국 표준시로 읽는다"),
        "BEGIN;".into(),
        String::new(),
        "DO $$".into(),
        "DECLARE".into(),
        "  t text;".into(),
        "  cols text;".into(),
        "BEGIN".into(),
        format!("  FOREACH t IN ARRAY {} LOOP", sql_name_array(m)),
        "    IF to_regclass(format('legacy.%I', t)) IS NULL THEN".into(),
        "      RAISE NOTICE '% : 기존 자료에 이 표가 없습니다(이름이 바뀌었으면 직접 옮기십시오)', t;".into(),
        "      CONTINUE;".into(),
        "    END IF;".into(),
        "    SELECT string_agg(format('%I', c.column_name), ', ' ORDER BY c.ordinal_position) INTO cols".into(),
        "      FROM information_schema.columns c".into(),
        "      JOIN information_schema.columns o ON o.table_schema = 'legacy' AND o.table_name = c.table_name AND o.column_name = c.column_name".into(),
        "     WHERE c.table_schema = 'public' AND c.table_name = t;".into(),
        "    IF cols IS NULL THEN".into(),
        "      RAISE NOTICE '% : 이름이 같은 열이 없습니다', t;".into(),
        "      CONTINUE;".into(),
        "    END IF;".into(),
        "    -- 기존 번호를 그대로 옮긴다(GENERATED ALWAYS AS IDENTITY 열도 OVERRIDING SYSTEM VALUE 로 기존 값을 넣는다)".into(),
        "    EXECUTE format('INSERT INTO public.%I (%s) OVERRIDING SYSTEM VALUE SELECT %s FROM legacy.%I', t, cols, cols, t);".into(),
        "    RAISE NOTICE '% : 옮긴 열 %', t, cols;".into(),
        "  END LOOP;".into(),
        "END $$;".into(),
        String::new(),
        "-- 번호 생성기 맞추기(AUTO_INCREMENT → IDENTITY): 옮긴 가장 큰 번호 다음부터 매긴다".into(),
        "DO $$".into(),
        "DECLARE".into(),
        "  r record;".into(),
        "BEGIN".into(),
        "  FOR r IN SELECT c.table_name, c.column_name FROM information_schema.columns c".into(),
        "            WHERE c.table_schema = 'public' AND (c.is_identity = 'YES' OR c.column_default LIKE 'nextval(%')".into(),
        "  LOOP".into(),
        "    EXECUTE format('SELECT setval(pg_get_serial_sequence(%L, %L), COALESCE((SELECT max(%I) FROM public.%I), 0) + 1, false)',".into(),
        "                   format('public.%I', r.table_name), r.column_name, r.column_name, r.table_name);".into(),
        "  END LOOP;".into(),
        "END $$;".into(),
        String::new(),
        "COMMIT;".into(),
        String::new(),
        "-- 표별 메모(새 설계의 열). 기존 열 이름이 다르면 위 자동 옮기기 대신 직접 옮기십시오:".into(),
    ];
    for t in &m.tables {
        let label = if t.label.is_empty() || t.label == t.name { String::new() } else { format!("({})", flat(&t.label, 60)) };
        l.push(format!("--   {}{label}: {}", t.name, if t.columns.is_empty() { "열 정보 없음".to_string() } else { t.columns.join(", ") }));
    }
    l.push(String::new());
    l.join("\n")
}

fn render_verify_sql(spec: &InfraSpec, m: &MigrationPlan) -> String {
    [
        format!("-- {} 이관 확인: 표마다 기존(legacy)·새(public) 행 수를 견준다 (FEEDEV 자동 생성)", spec.project_slug),
        "-- 쓰는 법: psql \"$NEW_DB_URL\" -f infra/migration/verify.sql".into(),
        "DO $$".into(),
        "DECLARE".into(),
        "  t text;".into(),
        "  old_n bigint;".into(),
        "  new_n bigint;".into(),
        "BEGIN".into(),
        format!("  FOREACH t IN ARRAY {} LOOP", sql_name_array(m)),
        "    IF to_regclass(format('legacy.%I', t)) IS NULL OR to_regclass(format('public.%I', t)) IS NULL THEN".into(),
        "      RAISE NOTICE '% : 기존 또는 새 표가 없어 견주지 못했습니다', t;".into(),
        "      CONTINUE;".into(),
        "    END IF;".into(),
        "    EXECUTE format('SELECT count(*) FROM legacy.%I', t) INTO old_n;".into(),
        "    EXECUTE format('SELECT count(*) FROM public.%I', t) INTO new_n;".into(),
        "    RAISE NOTICE '% : 기존 % · 새 % · %', t, old_n, new_n, CASE WHEN old_n = new_n THEN '같음' ELSE '다름(확인 필요)' END;".into(),
        "  END LOOP;".into(),
        "END $$;".into(),
        String::new(),
    ]
    .join("\n")
}

/// 이관 계획 파일 묶음(계획·도구 설정·새 표로 옮기기·행 수 확인)
fn render_migration_files(spec: &InfraSpec, m: &MigrationPlan) -> Vec<SpecFile> {
    let mut files = vec![SpecFile { path: MIGRATION_README_PATH.into(), content: render_migration_readme(spec, m) }];
    match m.family {
        LegacyDbFamily::MySql => files.push(SpecFile { path: "infra/migration/pgloader.load".into(), content: PGLOADER_MYSQL.replace("@SLUG@", &spec.project_slug).replace("@ENGINE@", &m.legacy) }),
        LegacyDbFamily::SqlServer => files.push(SpecFile { path: "infra/migration/pgloader.load".into(), content: PGLOADER_MSSQL.replace("@SLUG@", &spec.project_slug) }),
        LegacyDbFamily::Oracle => files.push(SpecFile { path: "infra/migration/ora2pg.conf".into(), content: render_ora2pg(spec, m) }),
        LegacyDbFamily::Other => files.push(SpecFile { path: "infra/migration/load-csv.sql".into(), content: render_load_csv(spec, m) }),
    }
    files.push(SpecFile { path: "infra/migration/transform.sql".into(), content: render_transform_sql(spec, m) });
    files.push(SpecFile { path: "infra/migration/verify.sql".into(), content: render_verify_sql(spec, m) });
    files
}

/// 개발환경 compose 에 넣을 이관 원본 DB(`legacy-db`)와 옮겨 싣기 도구(`pgloader`). `migration` 프로필이라 평소에는 뜨지 않는다
pub(crate) fn legacy_db_compose(m: &MigrationPlan) -> String {
    let head = format!(
        "  # 이관 원본(기존 {}): 이관 연습 때만 띄웁니다. docker compose -f docker-compose.dev.yml --profile migration up -d db legacy-db\n  # 차례와 확인 목록은 {MIGRATION_README_PATH} 에 있습니다\n",
        m.legacy
    );
    let pgloader = |legacy_url: &str, legacy_name: &str, wait: &str| {
        format!(
            "  # 기존 자료를 새 DB 의 legacy 스키마로 싣기: docker compose -f docker-compose.dev.yml --profile migration run --rm pgloader\n  pgloader:\n    image: dimitri/pgloader:latest\n    profiles: [\"migration\"]\n    depends_on:\n      legacy-db:\n        condition: {wait}\n      db:\n        condition: service_healthy\n    environment:\n      LEGACY_DB_URL: {legacy_url}\n      LEGACY_DB_NAME: {legacy_name}\n      NEW_DB_URL: postgresql://dev:dev-local-only@db:5432/app_dev\n    volumes:\n      - ./infra/migration:/migration:ro\n    command: [\"pgloader\", \"/migration/pgloader.load\"]\n"
        )
    };
    match m.family {
        LegacyDbFamily::MySql if m.legacy == "MariaDB" => format!(
            "{head}  legacy-db:\n    image: mariadb:10.11\n    profiles: [\"migration\"]\n    environment:\n      MARIADB_DATABASE: legacy\n      MARIADB_USER: legacy\n      MARIADB_PASSWORD: legacy-local-only\n      MARIADB_ROOT_PASSWORD: legacy-root-local-only\n    ports:\n      - \"127.0.0.1:3306:3306\"\n    volumes:\n      - ./infra/migration/legacy-dump:/docker-entrypoint-initdb.d:ro\n    healthcheck:\n      test: [\"CMD\", \"healthcheck.sh\", \"--connect\", \"--innodb_initialized\"]\n      interval: 5s\n      retries: 30\n{}",
            pgloader("mysql://legacy:legacy-local-only@legacy-db:3306/legacy", "legacy", "service_healthy")
        ),
        LegacyDbFamily::MySql => format!(
            "{head}  legacy-db:\n    image: mysql:8.0\n    profiles: [\"migration\"]\n    command: [\"--default-authentication-plugin=mysql_native_password\"]\n    environment:\n      MYSQL_DATABASE: legacy\n      MYSQL_USER: legacy\n      MYSQL_PASSWORD: legacy-local-only\n      MYSQL_ROOT_PASSWORD: legacy-root-local-only\n    ports:\n      - \"127.0.0.1:3306:3306\"\n    volumes:\n      - ./infra/migration/legacy-dump:/docker-entrypoint-initdb.d:ro\n    healthcheck:\n      test: [\"CMD\", \"mysqladmin\", \"ping\", \"-h\", \"127.0.0.1\", \"-uroot\", \"-plegacy-root-local-only\"]\n      interval: 5s\n      retries: 30\n{}",
            pgloader("mysql://legacy:legacy-local-only@legacy-db:3306/legacy", "legacy", "service_healthy")
        ),
        LegacyDbFamily::SqlServer => format!(
            "{head}  legacy-db:\n    image: mcr.microsoft.com/mssql/server:2022-latest\n    profiles: [\"migration\"]\n    environment:\n      # SQL Server 사용권 동의는 직접 정합니다(MSSQL_ACCEPT_EULA=Y)\n      ACCEPT_EULA: \"${{MSSQL_ACCEPT_EULA:-N}}\"\n      MSSQL_SA_PASSWORD: \"${{MSSQL_SA_PASSWORD:-Legacy-local-only1}}\"\n    ports:\n      - \"127.0.0.1:1433:1433\"\n{}",
            // legacy-db 의 sa 비밀번호를 MSSQL_SA_PASSWORD 로 바꿨으면 pgloader 도 같은 값으로 붙는다
            pgloader("mssql://sa:${MSSQL_SA_PASSWORD:-Legacy-local-only1}@legacy-db:1433/legacy", "dbo", "service_started")
        ),
        LegacyDbFamily::Oracle if m.legacy == "Oracle" => format!(
            "{head}  # Oracle Free 이미지입니다. 사용 조건을 확인한 뒤 쓰십시오. 자료 싣기는 ora2pg 를 이 컴퓨터에서 돌립니다\n  legacy-db:\n    image: container-registry.oracle.com/database/free:latest\n    profiles: [\"migration\"]\n    environment:\n      ORACLE_PWD: legacy-local-only\n    ports:\n      - \"127.0.0.1:1521:1521\"\n"
        ),
        _ => format!("  # 이관 원본(기존 {})은 개발환경에 넣지 않았습니다. {MIGRATION_README_PATH} 의 차례대로 기존 DB 에서 자료를 내보내 싣습니다\n", m.legacy),
    }
}

/// 원본 `internal.opsDependencies`(분석에서 찾은 레거시 운영 의존성)가 새 인프라 리소스에 대응하는지 본다.
/// 메일은 SES, 예약 작업은 EventBridge Scheduler, 서버 폴더는 S3 버킷, 환경 변수는 SSM·Secrets Manager, 다른 DB 엔진은 이관 계획으로 대응한다.
/// 메시지 큐·파일 저장소·캐시는 운영 Terraform(인프라 PR 로 올라가는 main.tf·ops.tf)에 실제 리소스가 있을 때만 대응이다(로컬 AWS 의 기본 버킷·큐로는 대응이 아니다).
/// 대응이 없으면 `빠짐`, 사람이 정해야 하면(옮기지 못한 일정 등) `확인 필요`로 둔다
pub fn ops_coverage(model: &Value, spec: &InfraSpec, local_aws: &LocalAwsBundle) -> Vec<OpsCoverage> {
    let deps = ops_deps(model);
    // 운영 ops.tf 에 만드는 것(같은 원본이면 늘 같은 계획)
    let plan = plan_ops(model, spec);
    let slug = local_aws.project_slug.as_str();
    let local_queue = || local_aws.resources.iter().any(|r| r.service == "sqs" && !r.name.ends_with("-dlq"));
    let resource = |svc: &str| local_aws.resources.iter().find(|r| r.service == svc);
    let by_config = |svc: &str, key: &str, value: &str| local_aws.resources.iter().find(|r| r.service == svc && r.config.get(key).is_some_and(|v| v == value));
    let main_db = spec.datastores.iter().find(|d| d.kind == "postgres");
    let migration = migration_plan(model, spec);
    let job_queue = local_aws.resources.iter().find(|r| r.service == "sqs" && r.name.ends_with("-scheduled-jobs")).map(|r| r.name.clone()).unwrap_or_default();
    let mut out: Vec<OpsCoverage> = Vec::new();
    let mut env_names: Vec<String> = Vec::new();
    let mut env_loc = String::new();
    for dep in deps {
        let kind = s(dep, "kind");
        let name = s(dep, "name");
        let location = if s(dep, "file").is_empty() { String::new() } else { format!("{}:{}", s(dep, "file"), dep.get("line").and_then(Value::as_u64).unwrap_or(0)) };
        let mut item = OpsCoverage { kind: kind.into(), name: name.into(), location: location.clone(), ..Default::default() };
        match kind {
            "환경 변수" => {
                if env_names.is_empty() {
                    env_loc = location;
                }
                if !env_names.iter().any(|n| n == name) {
                    env_names.push(name.to_string());
                }
                continue;
            }
            "메일" => match resource("ses") {
                Some(r) => {
                    item.status = "대응".into();
                    item.target = format!("SES 발신자 {}", r.name);
                    item.note = format!("운영 SES 보낸이(mail_from)와 SMTP 주소 매개변수는 {OPS_TF_PATH}, 보낸 메일을 보는 로컬 메일함은 개발환경에 있습니다. 보낸이 주소를 운영 도메인으로 바꾸십시오");
                }
                None => {
                    item.status = "빠짐".into();
                    item.note = "메일을 보낼 리소스(SES 등)가 새 인프라에 없습니다".into();
                }
            },
            "예약 작업" => match by_config("scheduler", "job", name) {
                Some(r) => {
                    let cfg = |k: &str| r.config.get(k).cloned().unwrap_or_default();
                    let legacy = cfg("legacy");
                    if cfg("state") == "ENABLED" {
                        let expr = cfg("scheduleExpression");
                        item.status = "대응".into();
                        item.target = format!("EventBridge Scheduler {} · {expr}", r.name);
                        item.note = format!(
                            "기존 일정 {legacy} → {expr}(시간대 {}). 새 시스템의 작업 처리기가 작업 큐 {job_queue} 에서 job={name} 메시지를 받아 실행하게 하십시오. 운영 리소스는 {OPS_TF_PATH}",
                            cfg("timezone")
                        );
                    } else {
                        item.status = "확인 필요".into();
                        item.target = format!("EventBridge Scheduler {}(꺼 둠)", r.name);
                        let was = if legacy.is_empty() { "기존 일정".to_string() } else { format!("기존 일정 '{legacy}'") };
                        item.note = format!("{was}을 옮기지 못해 꺼 둔 일정만 만들었습니다: {}. {OPS_TF_PATH} 에서 일정을 정한 뒤 켜십시오", cfg("why"));
                    }
                }
                None => {
                    item.status = "빠짐".into();
                    item.note = format!("일정 실행 리소스(EventBridge Scheduler)가 새 인프라에 없습니다({}). 예약 작업이 많아 {MAX_SCHEDULES}개까지만 만들었습니다", s(dep, "detail"));
                }
            },
            "파일 경로" => match by_config("s3", "legacyKey", name) {
                Some(r) => {
                    item.status = "대응".into();
                    item.target = format!("S3 버킷 {}", r.name);
                    item.note = format!("기존 서버 폴더({name}) 대신 이 버킷에 읽고 쓰도록 새 코드를 바꾸십시오. 운영 버킷은 {OPS_TF_PATH}");
                }
                None => {
                    item.status = "빠짐".into();
                    item.note = format!("서버 폴더를 대신할 파일 저장소가 없습니다(서버 폴더가 많아 {MAX_FOLDERS}개까지만 버킷을 만들었습니다)");
                }
            },
            "데이터베이스" => {
                let engine = main_db.map(|d| d.engine.clone()).unwrap_or_default();
                if name == "PostgreSQL" && main_db.is_some() {
                    item.status = "대응".into();
                    item.target = main_db.map(|d| format!("{} ({})", d.id, d.engine)).unwrap_or_default();
                } else if EMBEDDED_DBS.contains(&name) {
                    item.status = "확인 필요".into();
                    item.note = "내장형 DB 입니다(시험·개발용일 수 있음)".into();
                } else if let (Some(m), Some(d)) = (migration.as_ref().filter(|m| m.legacy == name), main_db) {
                    item.status = "대응".into();
                    item.target = format!("{} ({}) · 이관 계획 {MIGRATION_README_PATH}", d.id, d.engine);
                    item.note = format!(
                        "기존 {name} 자료를 새 {}로 옮깁니다. 이관 계획의 차례와 확인 목록(자료형·번호 생성·대소문자·날짜·문자 집합·예약어)을 따르십시오{}",
                        target_label(m),
                        if m.target_proposed { ". 목표 엔진은 확정 전 제안 값입니다" } else { "" }
                    );
                } else {
                    item.status = "확인 필요".into();
                    item.target = main_db.map(|d| format!("{} ({})", d.id, d.engine)).unwrap_or_default();
                    item.note = if engine.is_empty() { format!("기존 {name}에 대응하는 데이터베이스가 없습니다") } else { format!("기존 {name}에서 새 {engine}(제안)으로 바꾸면 이관 계획이 필요합니다") };
                }
            }
            // 설계의 redis 저장소를 main.tf 가 ElastiCache 로 만든다. 로컬의 Redis 컨테이너만 있는 것은 대응이 아니다
            "캐시" => match spec.datastores.iter().find(|d| d.kind == "redis") {
                Some(d) => {
                    item.status = "대응".into();
                    item.target = format!("{} ({})", d.id, d.engine);
                    item.note = format!("운영은 infra/terraform/main.tf 의 ElastiCache(Redis, 사설 서브넷·저장·전송 암호화), 로컬은 Redis 컨테이너(REDIS_URL)입니다. 기존 {name}의 쓰임(세션·캐시)을 새 코드에서 확인하십시오");
                }
                None => {
                    item.status = "빠짐".into();
                    let local = if local_aws.env_vars.contains_key("REDIS_URL") { " 로컬 AWS 에만 Redis 컨테이너가 있습니다." } else { "" };
                    item.note = format!("새 설계의 인프라 데이터저장소에 캐시가 없어 운영 인프라에 캐시가 없습니다.{local} 계속 쓰려면 설계의 인프라 데이터저장소에 캐시(redis)를 더하십시오. 운영 Terraform 에 ElastiCache 가 생깁니다");
                }
            },
            // 설계의 queue 저장소는 main.tf, 그 밖에는 ops.tf 의 SQS 작업 큐(+실패 재처리 큐). 대상은 같은 일을 하는 로컬 큐(DLQ 가 아닌 작업 큐)다
            "메시지 큐" => {
                let designed = spec.datastores.iter().find(|d| d.kind == "queue");
                let replaced = by_config("sqs", "legacyKind", "메시지 큐").filter(|_| plan.queue.is_some());
                match (designed, replaced) {
                    (Some(d), _) => {
                        item.status = "대응".into();
                        item.target = format!("SQS {slug}-local-{}", d.id);
                        item.note = format!("운영 큐는 infra/terraform/main.tf(실패 재처리 큐 포함)입니다. 기존 {name}에서 SQS로 바꿀지 확인하십시오");
                    }
                    (None, Some(r)) => {
                        item.status = "대응".into();
                        item.target = format!("SQS {}", r.name);
                        item.note = format!("운영 큐는 {OPS_TF_PATH} 의 작업 큐·실패 재처리 큐입니다. 기존 {name}에서 SQS로 바꿀지 확인하십시오");
                    }
                    (None, None) => {
                        item.status = "빠짐".into();
                        item.note = if local_queue() { "운영 인프라에 메시지 큐가 없습니다. 로컬 AWS 에만 큐가 있습니다".into() } else { "메시지 큐가 새 인프라에 없습니다".into() };
                    }
                }
            }
            // 설계의 s3 저장소는 main.tf, 그 밖에는 ops.tf 의 S3 버킷. 로컬 AWS 의 기본 버킷(assets)은 대응이 아니다
            "파일 저장소" => {
                let designed = spec.datastores.iter().find(|d| d.kind == "s3");
                let replaced = by_config("s3", "legacyKind", "파일 저장소").zip(plan.storage.as_ref());
                match (designed, replaced) {
                    (Some(d), _) => {
                        item.status = "대응".into();
                        item.target = format!("S3 버킷 {slug}-local-{}", d.id);
                        item.note = "운영 버킷은 infra/terraform/main.tf 입니다. 기존 파일을 옮길지 정하십시오".into();
                    }
                    (None, Some((r, (_, key)))) => {
                        item.status = "대응".into();
                        item.target = format!("S3 버킷 {}", r.name);
                        item.note = format!("운영 버킷은 {OPS_TF_PATH} 의 {{프로젝트}}-{{환경}}-{key} 입니다. 기존 파일을 옮길지 정하십시오");
                    }
                    (None, None) => {
                        item.status = "빠짐".into();
                        item.note = if resource("s3").is_some() { "운영 인프라에 파일 저장소가 없습니다. 로컬 AWS 에만 버킷이 있습니다".into() } else { "파일 저장소가 새 인프라에 없습니다".into() };
                    }
                }
            }
            _ => {
                item.status = "확인 필요".into();
                item.note = "외부 서비스·별도 구성 요소라 인프라 생성기가 만들지 않습니다. 계약·키·구성을 확인하십시오".into();
            }
        }
        out.push(item);
    }
    // 분석에서 찾았지만 너무 많아 설계 원본에 옮기지 못한 것(종류별 한도를 넘은 수)도 말없이 빠지지 않게 남긴다
    let omitted: Vec<(String, u64)> = model
        .pointer("/internal/opsOmitted")
        .and_then(Value::as_object)
        .map(|m| m.iter().filter_map(|(k, v)| v.as_u64().filter(|n| *n > 0).map(|n| (k.clone(), n))).collect())
        .unwrap_or_default();
    for (kind, n) in omitted.iter().filter(|(k, _)| k != "환경 변수") {
        out.push(OpsCoverage {
            kind: kind.clone(),
            name: format!("목록에 없는 {kind} {n}건"),
            status: "빠짐".into(),
            note: format!("분석에서 찾았지만 너무 많아 설계 원본에 옮기지 못한 {kind} {n}건입니다. 기존 코드에서 찾아 새 인프라에 더하십시오"),
            ..Default::default()
        });
    }
    let env_omitted = omitted.iter().find(|(k, _)| k == "환경 변수").map_or(0, |(_, n)| *n);
    if !env_names.is_empty() {
        let shown: Vec<String> = env_names.iter().take(12).cloned().collect();
        let more = if env_names.len() > shown.len() { format!(" 외 {}개", env_names.len() - shown.len()) } else { String::new() };
        let params = local_aws.resources.iter().filter(|r| r.service == "ssm" && r.config.contains_key("legacyEnv")).count();
        let secrets = local_aws.resources.iter().filter(|r| r.service == "secretsmanager" && r.config.contains_key("legacyEnv")).count();
        let left = env_names.len().saturating_sub(params + secrets);
        let left_note = if left > 0 { format!(" 이름 꼴이 맞지 않거나 너무 많아 {left}개는 만들지 않았습니다.") } else { String::new() };
        let omitted_note = if env_omitted > 0 { format!(" 너무 많아 설계 원본에 옮기지 못한 환경 변수 {env_omitted}개가 더 있습니다(기존 코드에서 찾아 옮기십시오).") } else { String::new() };
        let slug = &local_aws.project_slug;
        let mut item = OpsCoverage { kind: "환경 변수".into(), name: format!("환경 변수 {}개", env_names.len()), location: env_loc, ..Default::default() };
        if params + secrets > 0 {
            let mut parts = Vec::new();
            if params > 0 {
                parts.push(format!("SSM 매개변수 /{slug}/local/env/ {params}개"));
            }
            if secrets > 0 {
                parts.push(format!("Secrets Manager {slug}/local/env/ {secrets}개(이름만)"));
            }
            item.status = "대응".into();
            item.target = parts.join(" · ");
            let secret_note = if secrets > 0 { format!(" 비밀값 {secrets}개는 값 없이 이름만 만들었습니다(값은 운영에서 넣으십시오).") } else { String::new() };
            item.note = format!("{}{more}.{secret_note}{left_note}{omitted_note} 운영 리소스는 {OPS_TF_PATH}, 이름은 개발환경 .env.example 에도 옮겼습니다", shown.join(", "));
        } else {
            item.status = "확인 필요".into();
            item.target = ".env.example".into();
            item.note = format!("{}{more}.{omitted_note} 개발환경 .env.example 에 이름을 옮겼습니다. 운영 값과 비밀값은 Secrets Manager·SSM 으로 옮길지 정하십시오", shown.join(", "));
        }
        out.push(item);
    }
    out
}

/// 감사 요약을 다시 쓴다(주의·빠짐을 '통과'에 가리지 않게)
fn audit_summary(spec: &InfraSpec, findings: &[InfraAuditFinding], missing: usize) -> String {
    let blockers = findings.iter().filter(|f| f.severity == "P0").count();
    let gap = if missing > 0 { format!(" · 옮길 운영 의존성 빠짐 {missing}건") } else { String::new() };
    if findings.is_empty() {
        format!("IaC 보안·Drift 감사 통과 (서비스 {}개 · 데이터저장소 {}개)", spec.services.len(), spec.datastores.len())
    } else if blockers == 0 {
        format!("IaC 감사 통과(주의 {}건){gap}", findings.len())
    } else {
        format!("IaC 감사 실패: 차단(P0) {}건 · 전체 {}건{gap}", blockers, findings.len())
    }
}

pub fn generate_bundle_from_model(model: &Value) -> InfraBundle {
    generate_bundle_from_model_for(model, None)
}

/// 리소스 이름 바탕에 서버의 프로젝트 주소를 쓰는 인프라 묶음(서버가 부른다)
pub fn generate_bundle_from_model_for(model: &Value, project_slug: Option<&str>) -> InfraBundle {
    let spec = derive_infra_spec_for(model, project_slug);
    let mut files = vec![
        SpecFile { path: "infra/terraform/main.tf".into(), content: render_terraform_main(&spec) },
        SpecFile { path: "infra/terraform/variables.tf".into(), content: render_terraform_vars(&spec) },
        SpecFile { path: "infra/k8s/deployment.yaml".into(), content: render_k8s_manifest(&spec) },
        SpecFile { path: "docker-compose.yml".into(), content: render_docker_compose(&spec) },
        SpecFile { path: "Dockerfile".into(), content: render_starter_dockerfile(&spec) },
    ];
    // 레거시 운영 의존성 대응 리소스(SES·EventBridge Scheduler·S3·SSM·Secrets)와, DB 엔진이 바뀌면 이관 계획
    if let Some(ops_tf) = render_terraform_ops(&spec, &plan_ops(model, &spec)) {
        files.push(SpecFile { path: OPS_TF_PATH.into(), content: ops_tf });
    }
    let migration = migration_plan(model, &spec);
    if let Some(m) = &migration {
        files.extend(render_migration_files(&spec, m));
    }
    let mut audit = audit_infra(&spec, &files);
    let mut local_aws = derive_local_aws_bundle(model, &spec);
    let coverage = ops_coverage(model, &spec, &local_aws);
    // 목표 스택이 제안 값이면 그 사실을 감사에 남긴다(정해진 값처럼 '통과'만 보이지 않게)
    if let Some(sv) = spec.services.iter().find(|sv| sv.runtime_status == "제안") {
        let legacy = if sv.legacy_runtime.is_empty() { String::new() } else { format!("(기존: {})", sv.legacy_runtime) };
        audit.findings.push(InfraAuditFinding {
            severity: "P2".into(),
            rule: "IAC-STACK-01".into(),
            target: sv.id.clone(),
            message: format!("실행 환경({})은 확정 전 제안 값입니다{legacy}. 목표 스택을 정한 뒤 바꾸십시오", sv.runtime),
        });
    }
    if let Some(ds) = spec.datastores.iter().find(|ds| ds.kind_status == "제안") {
        let legacy = if ds.legacy_engine.is_empty() { String::new() } else { format!("(기존: {})", ds.legacy_engine) };
        audit.findings.push(InfraAuditFinding {
            severity: "P2".into(),
            rule: "IAC-STACK-01".into(),
            target: ds.id.clone(),
            message: format!("데이터베이스 엔진({})은 확정 전 제안 값입니다{legacy}. 목표 스택을 정한 뒤 바꾸십시오", ds.engine),
        });
    }
    for c in coverage.iter().filter(|c| c.status == "빠짐") {
        audit.findings.push(InfraAuditFinding {
            severity: "P1".into(),
            rule: "IAC-OPS-01".into(),
            target: c.name.clone(),
            message: format!("기존 {} '{}'에 대응하는 리소스가 새 인프라에 없습니다{}", c.kind, c.name, if c.location.is_empty() { String::new() } else { format!("({})", c.location) }),
        });
    }
    // 옮기지 못한 예약 작업 일정(꺼 둠)과 해야 할 데이터 이관도 '통과'에 가리지 않게 남긴다
    for c in coverage.iter().filter(|c| c.kind == "예약 작업" && c.status == "확인 필요") {
        audit.findings.push(InfraAuditFinding {
            severity: "P2".into(),
            rule: "IAC-OPS-02".into(),
            target: c.name.clone(),
            message: format!("기존 예약 작업 '{}'의 일정을 EventBridge 식으로 옮기지 못해 꺼 두었습니다. {OPS_TF_PATH} 에서 일정을 정한 뒤 켜십시오", c.name),
        });
    }
    if let Some(m) = &migration {
        audit.findings.push(InfraAuditFinding {
            severity: "P2".into(),
            rule: "IAC-MIG-01".into(),
            target: m.target_id.clone(),
            message: format!("기존 {} 자료를 새 {}로 옮겨야 합니다. {MIGRATION_README_PATH} 의 차례와 확인 목록을 따르십시오", m.legacy, target_label(m)),
        });
    }
    let missing = coverage.iter().filter(|c| c.status == "빠짐").count();
    audit.passed = !audit.findings.iter().any(|f| f.severity == "P0");
    audit.summary = audit_summary(&spec, &audit.findings, missing);
    if missing > 0 {
        local_aws.summary.push_str(&format!(" · 옮길 운영 의존성 빠짐 {missing}건(인프라 감사 참고)"));
    }
    InfraBundle { spec, files, audit, local_aws, ops_coverage: coverage, version: String::new(), tree_hash: String::new() }
}

pub fn generate_bundle(base: &Path) -> Result<InfraBundle, String> {
    generate_bundle_for(base, None)
}

/// 설계 폴더에서 인프라 묶음을 만든다. `project_slug` 를 주면 리소스 이름 바탕으로 쓴다
pub fn generate_bundle_for(base: &Path, project_slug: Option<&str>) -> Result<InfraBundle, String> {
    let text = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string())?;
    let model: Value = serde_json::from_str(&text).map_err(|e| format!("원본을 읽지 못했습니다: {e}"))?;
    Ok(generate_bundle_from_model_for(&model, project_slug))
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

        assert_eq!(b.local_aws.project_slug, "orderhub");

        // 한국어 프로젝트 이름은 영문이 없어 'app' 이 된다. 서버의 프로젝트 주소를 주면 두 프로젝트의 리소스 이름이 겹치지 않는다
        let mut kr = model.clone();
        kr["meta"]["project"] = json!("주문 관리 리빌드");
        assert_eq!(generate_bundle_from_model(&kr).spec.project_slug, "app");
        let a = generate_bundle_from_model_for(&kr, Some("order"));
        let g = generate_bundle_from_model_for(&kr, Some("order-git"));
        assert_eq!((a.spec.project_slug.as_str(), g.spec.project_slug.as_str()), ("order", "order-git"));
        let names_a: BTreeSet<&str> = a.local_aws.resources.iter().map(|r| r.name.as_str()).collect();
        assert!(g.local_aws.resources.iter().all(|r| !names_a.contains(r.name.as_str())), "두 프로젝트가 같은 이름의 리소스를 만들면 안 됨");
        assert!(a.local_aws.resources.iter().any(|r| r.service == "s3" && r.name.starts_with("order-local-")));

        assert_eq!(clean_local_aws_endpoint("").unwrap(), "http://127.0.0.1:4566");
        assert_eq!(clean_local_aws_endpoint("http://localhost:4567/").unwrap(), "http://localhost:4567");
        assert!(clean_local_aws_endpoint("https://s3.amazonaws.com").is_err());
        assert!(clean_local_aws_endpoint("http://10.0.0.5:4566").is_err());
        assert!(clean_local_aws_endpoint("http://127.0.0.1:80").is_err());
    }

    /// 고정 주기는 곱셈식·밑줄·L 접미사·ISO-8601·짧은 단위 꼴·timeUnit 까지 밀리초로 계산해 옮긴다.
    /// 상수처럼 계산할 수 없으면 틀린 값(0초·밀리초)으로 읽지 않고 바른 까닭을 남긴다. Quartz 7칸 식의 요일은 1=일요일이다
    #[test]
    fn computes_fixed_periods_and_quartz_weekdays_before_moving_them_to_eventbridge() {
        assert_eq!(period_ms("60 * 1000", None), Some(60_000));
        assert_eq!(period_ms("(2 * 60) * 1000L", None), Some(120_000));
        assert_eq!(period_ms("60_000L", None), Some(60_000));
        assert_eq!(period_ms("\"300000\"", None), Some(300_000));
        assert_eq!(period_ms("PT5M", None), Some(300_000));
        assert_eq!(period_ms("pt1h30m", None), Some(5_400_000));
        assert_eq!(period_ms("PT0.5S", None), Some(500));
        assert_eq!(period_ms("P1D", None), Some(86_400_000));
        assert_eq!(period_ms("30s", None), Some(30_000));
        assert_eq!(period_ms("500ms", None), Some(500));
        assert_eq!(period_ms("5", Some("TimeUnit.MINUTES")), Some(300_000));
        assert_eq!(period_ms("2", Some("HOURS")), Some(7_200_000));
        assert_eq!(period_ms("3000", Some("java.util.concurrent.TimeUnit.MILLISECONDS")), Some(3000));
        for raw in ["ONE_MINUTE", "Duration.ofMinutes(5)", "${sync.rate}", "1.5", "PT", "60 * ONE_SECOND", ""] {
            assert_eq!(period_ms(raw, None), None, "{raw}");
        }
        let ok = |raw: &str| to_eventbridge_schedule(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(ok("fixedRate=60 * 1000"), "rate(1 minute)");
        assert_eq!(ok("fixedRate=60_000L"), "rate(1 minute)");
        assert_eq!(ok("fixedRateString=PT10M"), "rate(10 minutes)");
        assert_eq!(ok("fixedRate=5, timeUnit=TimeUnit.MINUTES"), "rate(5 minutes)");
        assert_eq!(ok("0 0 2 ? * 1 *"), "cron(0 2 ? * SUN *)");
        assert_eq!(ok("0 30 3 ? * 2-6 *"), "cron(30 3 ? * MON-FRI *)");
        assert_eq!(ok("0 0 5 ? * 1,7 *"), "cron(0 5 ? * SUN,SAT *)");
        assert_eq!(ok("0 0 2 * * 1"), "cron(0 2 ? * MON *)");
        let err = |raw: &str| to_eventbridge_schedule(raw).err().unwrap_or_else(|| panic!("{raw} 는 옮기지 않아야 함"));
        let why = err("fixedRate=ONE_MINUTE");
        assert!(why.contains("상수나 식으로 정한 주기(fixedRate=ONE_MINUTE)") && !why.contains("밀리초") && !why.contains("0초"), "{why}");
        assert!(err("fixedRate=ONE_MINUTE, timeUnit=TimeUnit.SECONDS").contains("상수나 식"));
        assert!(err("fixedRate=500").contains("500밀리초"), "{}", err("fixedRate=500"));
        let why = err("fixedRate=1500, timeUnit=MILLISECONDS");
        assert!(why.contains("1500밀리초") && !why.contains("timeUnit"), "{why}");
        assert!(err("fixedRate=90, timeUnit=SECONDS").contains("90초"));
    }

    #[test]
    fn converts_legacy_cron_and_fixed_rate_to_eventbridge_schedules() {
        let ok = |raw: &str| to_eventbridge_schedule(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        // Spring 6칸(초 분 시 일 월 요일) → EventBridge 6칸(분 시 일 월 요일 연), 일·요일 가운데 하나는 '?'
        assert_eq!(ok("0 0 2 * * *"), "cron(0 2 * * ? *)");
        // '처음부터 n마다'(*/n)는 EventBridge 설명서의 꼴(분·시 0/n, 일·월 1/n)로 적는다
        assert_eq!(ok("\"0 */15 * * * *\""), "cron(0/15 * * * ? *)");
        assert_eq!(ok("0 0 */2 * * *"), "cron(0 0/2 * * ? *)");
        assert_eq!(ok("0 0 3 */2 * *"), "cron(0 3 1/2 * ? *)");
        assert_eq!(ok("0 0 1 1 */3 *"), "cron(0 1 1 1/3 ? *)");
        assert_eq!(ok("0 0,30 8-18 * * *"), "cron(0,30 8-18 * * ? *)");
        assert_eq!(ok("0 0 9 * * MON-FRI"), "cron(0 9 ? * MON-FRI *)");
        assert_eq!(ok("0 30 8 * * 1-5"), "cron(30 8 ? * MON-FRI *)", "Spring 요일 1=월요일");
        assert_eq!(ok("0 0 6 * * 1-7"), "cron(0 6 ? * MON,TUE,WED,THU,FRI,SAT,SUN *)", "일요일(7)을 넘는 범위는 하루씩");
        assert_eq!(ok("0 0 0 25 12 ?"), "cron(0 0 25 12 ? *)");
        assert_eq!(ok("0 0 4 1 JAN,jul *"), "cron(0 4 1 JAN,JUL ? *)");
        // Unix 5칸(0=일요일), Quartz 7칸(1=일요일, 연 포함)
        assert_eq!(ok("30 1 * * 0"), "cron(30 1 ? * SUN *)");
        assert_eq!(ok("0 3 1 * *"), "cron(0 3 1 * ? *)");
        assert_eq!(ok("0 15 10 ? * 6 2027"), "cron(15 10 ? * FRI 2027)");
        // 줄임말 · 고정 주기
        assert_eq!(ok("@daily"), "cron(0 0 * * ? *)");
        assert_eq!(ok("@weekly"), "cron(0 0 ? * SUN *)");
        assert_eq!(ok("fixedRate=60000"), "rate(1 minute)");
        assert_eq!(ok("fixedRate=300000, initialDelay=1000"), "rate(5 minutes)");
        assert_eq!(ok("fixedRateString=\"3600000\""), "rate(1 hour)");
        assert_eq!(ok("fixed-rate=86400000"), "rate(1 day)");
        // 뜻이 바뀌는 것은 옮기지 않고 까닭을 돌려준다
        let err = |raw: &str| to_eventbridge_schedule(raw).err().unwrap_or_else(|| panic!("{raw} 는 옮기지 않아야 함"));
        assert!(err("*/10 * * * * *").contains("초 단위"));
        assert!(err("30 0 2 * * *").contains("초 단위"));
        assert!(err("fixedDelay=5000").contains("fixedDelay"));
        assert!(err("fixed-delay=60000").contains("끝난 뒤"));
        assert!(err("fixedRate=30000").contains("분 단위가 아닌 주기(30초)"));
        // timeUnit 으로 단위를 바꾼 짧은 값(fixedRate = 5, timeUnit = MINUTES)을 '0초'로 적지 않는다
        assert!(err("fixedRate=5").contains("5밀리초") && err("fixedRate=5").contains("timeUnit"), "{}", err("fixedRate=5"));
        assert!(err("${export.cron}").contains("설정값"));
        assert!(err("0 0 2 1 * MON").contains("하나만"));
        assert!(err("0 0 9 ? * 1-5").contains("Quartz"), "'?' 가 든 식의 요일 번호는 체계가 모호하다");
        assert!(err("-").contains("꺼 둔"));
        assert!(err("0 0 25 * * *").contains("시 칸"));
        assert!(err("0 0 9 * * MON#2").contains("요일 칸"));
        assert!(err("1 2 3").contains("칸 수"));
        assert!(err("@reboot").contains("줄임말"));

        // 분석이 남긴 설명에서 기존 식을 꺼내고, 식이 없으면 사람이 읽는 주기로 옮긴다
        let seoul = DEFAULT_SCHEDULE_TIMEZONE.to_string();
        assert_eq!(legacy_schedule("매일 02:00 (0 0 2 * * *)"), ("0 0 2 * * *".to_string(), Ok("cron(0 2 * * ? *)".to_string()), seoul.clone()));
        assert_eq!(legacy_schedule("1분마다 (fixedRate=60000)").1, Ok("rate(1 minute)".to_string()));
        assert_eq!(legacy_schedule("매일 02:00"), ("매일 02:00".to_string(), Ok("cron(0 2 * * ? *)".to_string()), seoul.clone()));
        // 풀어 쓰지 못한 식은 분석이 식을 두 번 적는다(`식 (식)`)
        assert_eq!(legacy_schedule("0 0 */2 * * * (0 0 */2 * * *)").1, Ok("cron(0 0/2 * * ? *)".to_string()));
        // 기존 코드가 시간대를 정했으면(@Scheduled zone) 그 시간대를 쓴다. 설정값으로 정한 시간대는 확인 필요
        assert_eq!(legacy_schedule("매일 02:00 (0 0 2 * * *, zone=UTC)"), ("0 0 2 * * *, zone=UTC".to_string(), Ok("cron(0 2 * * ? *)".to_string()), "UTC".to_string()));
        assert_eq!(legacy_schedule("매일 09:00 (0 0 9 * * *, zone=America/New_York)").2, "America/New_York");
        let (_, tz_err, tz) = legacy_schedule("매일 02:00 (0 0 2 * * *, zone=${app.zone})");
        assert!(tz_err.is_err_and(|e| e.contains("설정값")) && tz == seoul);
        // Java 는 받지만 EventBridge 는 받지 않는 꼴(GMT+9)은 이름으로 바꾸게 한다. Etc/GMT-9 는 그대로
        assert!(legacy_schedule("매일 02:00 (0 0 2 * * *, zone=GMT+9)").1.is_err_and(|e| e.contains("시간대 이름")));
        assert_eq!(legacy_schedule("매일 02:00 (0 0 2 * * *, zone=Etc/GMT-9)").2, "Etc/GMT-9");
        assert_eq!(ok("0 0 2 * * *, zone=UTC"), "cron(0 2 * * ? *)", "식만 옮긴다(시간대는 따로)");
        assert_eq!(schedule_from_when("매주 월요일 09:30"), Ok("cron(30 9 ? * MON *)".to_string()));
        assert_eq!(schedule_from_when("매월 1일 03:00"), Ok("cron(0 3 1 * ? *)".to_string()));
        assert_eq!(schedule_from_when("매시 15분"), Ok("cron(15 * * * ? *)".to_string()));
        assert_eq!(schedule_from_when("5분마다"), Ok("rate(5 minutes)".to_string()));
        assert!(schedule_from_when("끝난 뒤 5분마다").is_err() && schedule_from_when("30초마다").is_err());
        assert!(legacy_schedule("").1.is_err());
    }

    /// Spring Boot 2.3 · MariaDB 레거시를 분석해 만든 초안의 원본 모양(운영 의존성·레거시 스택·데이터 모델)
    fn legacy_order_model() -> Value {
        json!({
            "meta": { "project": "주문 관리 리빌드" },
            "infra": {
                "services": [{ "id": "core-api", "runtime": "node:24-alpine", "runtimeStatus": "제안", "port": 8080, "public": true }],
                "datastores": [{ "id": "main-db", "name": "주 데이터베이스", "kind": "postgres", "kindStatus": "제안", "legacyEngine": "MariaDB", "encrypted": true, "privateOnly": true, "backupDays": 14 }]
            },
            "entities": [
                { "id": "ENT-AN-02", "name": "Order", "table": "orders", "columns": [{ "name": "id", "type": "bigint", "pk": true }, { "name": "customer_id", "type": "bigint", "ref": "customers.id" }, { "name": "order", "type": "integer" }] },
                { "id": "ENT-AN-01", "name": "Customer", "table": "customers", "columns": [{ "name": "id", "type": "bigint", "pk": true }, { "name": "name", "type": "string" }] }
            ],
            "internal": {
                "legacyStack": [{ "kind": "데이터베이스", "name": "MariaDB" }, { "kind": "데이터베이스", "name": "H2", "note": "내장형(시험·개발용일 수 있음)" }],
                "opsDependencies": [
                    { "kind": "메일", "name": "메일 발송", "detail": "spring.mail.host=${SMTP_HOST:smtp.example.com}", "file": "src/main/resources/application.properties", "line": 4 },
                    { "kind": "예약 작업", "name": "exportDailyOrders", "detail": "매일 02:00 (0 0 2 * * *)", "file": "src/main/java/com/acme/order/service/OrderService.java", "line": 13 },
                    { "kind": "예약 작업", "name": "syncStock", "detail": "끝난 뒤 5초마다 (fixedDelay=5000)", "file": "src/main/java/com/acme/order/service/StockService.java", "line": 8 },
                    { "kind": "파일 경로", "name": "order.export.dir", "detail": "order.export.dir=${EXPORT_DIR:/var/legacy/export}, 서버 폴더 /var/legacy/export", "file": "src/main/resources/application.properties", "line": 5 },
                    { "kind": "데이터베이스", "name": "MariaDB", "detail": "드라이버 org.mariadb.jdbc.Driver", "file": "pom.xml", "line": 9 },
                    { "kind": "환경 변수", "name": "SMTP_HOST", "detail": "기본값 smtp.example.com", "file": "src/main/resources/application.properties", "line": 4 },
                    { "kind": "환경 변수", "name": "DB_PASSWORD", "detail": "기본값 없음", "file": "src/main/resources/application.properties", "line": 3 },
                    { "kind": "환경 변수", "name": "spring.bad-name", "detail": "기본값 없음", "file": "x", "line": 1 }
                ]
            }
        })
    }

    #[test]
    fn maps_legacy_ops_dependencies_to_new_resources_and_marks_them_covered() {
        let b = generate_bundle_from_model_for(&legacy_order_model(), Some("legacy-order"));
        // 1. 운영 Terraform(ops.tf): SES · EventBridge Scheduler(+작업 큐·역할) · S3 · SSM · Secrets(이름만)
        let ops = b.files.iter().find(|f| f.path == OPS_TF_PATH).expect("ops.tf");
        for want in [
            "resource \"aws_ses_email_identity\" \"mail_from\"",
            "resource \"aws_sqs_queue\" \"scheduled_jobs\"",
            "Principal = { Service = \"scheduler.amazonaws.com\" }",
            "resource \"aws_scheduler_schedule\" \"job_export_daily_orders\"",
            "name                         = \"${var.project_name}-${var.env}-export-daily-orders\"",
            "schedule_expression          = \"cron(0 2 * * ? *)\"",
            "input    = jsonencode({ job = \"exportDailyOrders\" })",
            "# 확인 필요: 기존 예약 작업 syncStock",
            "state                        = \"DISABLED\"",
            "bucket = \"${var.project_name}-${var.env}-order-export\"",
            "name        = \"/${var.project_name}/${var.env}/env/SMTP_HOST\"",
            "ignore_changes = [value]",
            "name                    = \"${var.project_name}/${var.env}/env/DB_PASSWORD\"",
        ] {
            assert!(ops.content.contains(want), "ops.tf 에 '{want}' 없음:\n{}", ops.content);
        }
        assert!(!ops.content.contains("aws_secretsmanager_secret_version"), "비밀값은 이름만 만든다");
        assert!(!ops.content.contains("bad-name"), "환경 변수 꼴이 아닌 이름은 만들지 않는다");

        // 2. 로컬 AWS: 같은 리소스를 프로젝트 주소로 시작하는 이름으로 만든다
        let la = &b.local_aws;
        let res = |svc: &str, name: &str| la.resources.iter().find(|r| r.service == svc && r.name == name).unwrap_or_else(|| panic!("{svc} {name} 없음: {:?}", la.resources));
        assert!(res("ses", "no-reply@legacy-order.local.test").service == "ses");
        let job = res("scheduler", "legacy-order-local-export-daily-orders");
        assert_eq!(job.config["scheduleExpression"], "cron(0 2 * * ? *)");
        assert_eq!((job.config["state"].as_str(), job.config["timezone"].as_str()), ("ENABLED", DEFAULT_SCHEDULE_TIMEZONE));
        assert_eq!(job.config["targetArn"], "arn:aws:sqs:ap-northeast-2:000000000000:legacy-order-local-scheduled-jobs");
        assert_eq!(job.config["input"], r#"{"job":"exportDailyOrders"}"#);
        let off = res("scheduler", "legacy-order-local-sync-stock");
        assert!(off.config["state"] == "DISABLED" && off.config["why"].contains("fixedDelay") && off.config["scheduleExpression"] == PLACEHOLDER_SCHEDULE);
        res("sqs", "legacy-order-local-scheduled-jobs");
        res("sqs", "legacy-order-local-scheduled-jobs-dlq");
        assert_eq!(res("s3", "legacy-order-local-order-export").config["purpose"], "folder");
        assert!(la.resources.iter().any(|r| r.service == "s3" && r.name == "legacy-order-local-assets"), "일반 파일용 기본 버킷은 그대로 둔다");
        // 기존 기본값은 로컬 값으로도 옮기지 않는다(이 파일도 개발 코드 저장소에 올라간다)
        assert_eq!(res("ssm", "/legacy-order/local/env/SMTP_HOST").config["value"], "CHANGE_ME");
        let secret = res("secretsmanager", "legacy-order/local/env/DB_PASSWORD");
        assert!(secret.config["nameOnly"] == "true" && !secret.config.contains_key("secretString"));
        assert_eq!(la.resources.iter().find(|r| r.service == "secretsmanager").unwrap().name, "legacy-order/local/app-secret", "값이 있는 시크릿이 먼저(스모크 검증이 읽는다)");
        assert_eq!(la.env_vars["SQS_QUEUE_URL_SCHEDULED_JOBS"], "http://127.0.0.1:4566/000000000000/legacy-order-local-scheduled-jobs");
        assert_eq!(la.env_vars["S3_BUCKET_ORDER_EXPORT"], "legacy-order-local-order-export");
        assert!(la.services.contains(&"scheduler".to_string()));
        let local_file = |p: &str| la.files.iter().find(|f| f.path.ends_with(p)).map(|f| f.content.clone()).unwrap();
        assert!(local_file("provider.localstack.tf").contains("scheduler      = var.localstack_endpoint"));
        assert!(local_file("docker-compose.local-aws.yml").contains("scheduler"));
        let local_tf = local_file("local.tf");
        assert!(local_tf.contains("resource \"aws_scheduler_schedule\"") && local_tf.contains("schedule_expression          = \"cron(0 2 * * ? *)\""), "{local_tf}");
        assert!(!local_tf.contains("aws_secretsmanager_secret_version\" \"secretsmanager_legacy_order_local_env_db_password"), "{local_tf}");
        // HCL 겉모양: 중괄호 짝이 맞고 줄마다 따옴표가 닫힌다(이 컴퓨터에 terraform 이 없어 validate 대신 하는 가벼운 검사)
        for (path, content) in [(OPS_TF_PATH, ops.content.as_str()), ("local.tf", local_tf.as_str())] {
            assert_eq!(content.matches('{').count(), content.matches('}').count(), "{path} 중괄호 짝");
            for line in content.lines().filter(|l| !l.trim_start().starts_with('#')) {
                assert!(line.replace("\\\"", "").matches('"').count() % 2 == 0, "{path} 따옴표가 닫히지 않음: {line}");
            }
        }
        let init = local_file("init-aws.sh");
        assert!(init.contains("$AWS scheduler create-schedule --name 'legacy-order-local-export-daily-orders' --schedule-expression 'cron(0 2 * * ? *)'"), "{init}");
        assert!(init.contains("secretsmanager create-secret --name 'legacy-order/local/env/DB_PASSWORD' --description"), "{init}");

        // 3. 대응 표: 메일·예약 작업·서버 폴더·환경 변수·다른 DB 엔진이 모두 '대응'(옮기지 못한 일정만 '확인 필요')
        let cov = |kind: &str, name: &str| b.ops_coverage.iter().find(|c| c.kind == kind && c.name == name).cloned().unwrap_or_else(|| panic!("{kind} {name}: {:?}", b.ops_coverage));
        assert_eq!(cov("메일", "메일 발송").status, "대응");
        let export = cov("예약 작업", "exportDailyOrders");
        assert_eq!((export.status.as_str(), export.target.as_str()), ("대응", "EventBridge Scheduler legacy-order-local-export-daily-orders · cron(0 2 * * ? *)"));
        assert!(export.note.contains("legacy-order-local-scheduled-jobs") && export.note.contains(OPS_TF_PATH));
        let sync = cov("예약 작업", "syncStock");
        assert!(sync.status == "확인 필요" && sync.target.ends_with("(꺼 둠)") && sync.note.contains("fixedDelay"), "{sync:?}");
        let folder = cov("파일 경로", "order.export.dir");
        assert_eq!((folder.status.as_str(), folder.target.as_str()), ("대응", "S3 버킷 legacy-order-local-order-export"));
        let db = cov("데이터베이스", "MariaDB");
        assert!(db.status == "대응" && db.target == format!("main-db (PostgreSQL 16) · 이관 계획 {MIGRATION_README_PATH}"), "{db:?}");
        let env = b.ops_coverage.iter().find(|c| c.kind == "환경 변수").unwrap();
        assert!(env.status == "대응" && env.target.contains("SSM 매개변수 /legacy-order/local/env/ 1개") && env.target.contains("Secrets Manager legacy-order/local/env/ 1개(이름만)"), "{env:?}");
        assert!(env.note.contains("1개는 만들지 않았습니다"), "{env:?}");
        assert!(!b.ops_coverage.iter().any(|c| c.status == "빠짐"));

        // 4. 감사: 빠짐 없음 · 옮기지 못한 일정과 데이터 이관은 주의(P2) · 새 파일에 비밀값 경고 없음
        let rules: Vec<&str> = b.audit.findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(b.audit.passed && !b.audit.summary.contains("빠짐"), "{}", b.audit.summary);
        assert!(rules.contains(&"IAC-OPS-02") && rules.contains(&"IAC-MIG-01") && !rules.contains(&"IAC-OPS-01") && !rules.contains(&"IAC-SEC-01"), "{rules:?}");
        assert!(b.audit.findings.iter().filter(|f| f.rule == "IAC-OPS-02" || f.rule == "IAC-MIG-01").all(|f| f.severity == "P2"));
        // 같은 원본이면 같은 파일(내용 해시로 견준다)
        let again = generate_bundle_from_model_for(&legacy_order_model(), Some("legacy-order"));
        assert_eq!(serde_json::to_string(&again.files).unwrap(), serde_json::to_string(&b.files).unwrap());
        assert_eq!(serde_json::to_string(&again.local_aws.resources).unwrap(), serde_json::to_string(&la.resources).unwrap());
        // 운영 의존성이 없으면 ops.tf 도 없다
        assert!(!generate_bundle_from_model(&json!({ "meta": { "project": "x" } })).files.iter().any(|f| f.path == OPS_TF_PATH));
    }

    #[test]
    fn long_project_addresses_keep_every_job_and_folder_and_legacy_zone_and_credentials_stay_out() {
        // 프로젝트 주소는 40자까지다. 예전에는 이름 뒷부분을 나중에 잘라, 앞이 같은 두 작업·폴더가 같은 이름이 되어 하나가 빠졌다
        let slug = "hanwha-life-insurance-claims-rebuild-ab1";
        assert_eq!(slug.len(), 40);
        let model = json!({
            "meta": { "project": "x" },
            "internal": { "opsDependencies": [
                { "kind": "예약 작업", "name": "sendMonthlyReportToAdmin", "detail": "매일 02:00 (0 0 2 * * *)" },
                { "kind": "예약 작업", "name": "sendMonthlyReportToUser", "detail": "매일 03:00 (0 0 3 * * *, zone=UTC)" },
                { "kind": "파일 경로", "name": "report.archive.monthly.dir", "detail": "" },
                { "kind": "파일 경로", "name": "report.archive.monthly.tmp", "detail": "" },
                { "kind": "환경 변수", "name": "DB_URL", "detail": "기본값 jdbc:mysql://root:s3cret@db.internal:3306/orders" },
                { "kind": "환경 변수", "name": "ORACLE_URL", "detail": "기본값 jdbc:oracle:thin:scott/tiger@db:1521:orcl" },
                { "kind": "환경 변수", "name": "SMTP_HOST", "detail": "기본값 smtp.example.com" },
                { "kind": "메시지 큐", "name": "메시지 큐/SQS/Kafka", "detail": "설정 spring.rabbitmq.host" }
            ]}
        });
        let b = generate_bundle_from_model_for(&model, Some(slug));
        // 메시지 큐는 실패 재처리 큐(DLQ)가 아닌, 기존 메시지 큐를 대신해 만든 작업 큐로 대응한다(운영 큐는 ops.tf)
        let mq = b.ops_coverage.iter().find(|c| c.kind == "메시지 큐").unwrap();
        assert!(mq.status == "대응" && mq.target == format!("SQS {slug}-local-messages"), "{mq:?}");
        let la = &b.local_aws;
        let jobs: Vec<&LocalAwsResource> = la.resources.iter().filter(|r| r.service == "scheduler").collect();
        let buckets: Vec<&LocalAwsResource> = la.resources.iter().filter(|r| r.service == "s3" && r.config.get("purpose").is_some_and(|p| p == "folder")).collect();
        assert_eq!((jobs.len(), buckets.len()), (2, 2), "{:?}", la.resources);
        assert!(jobs[0].name != jobs[1].name && jobs.iter().all(|r| r.name.starts_with(&format!("{slug}-local-")) && r.name.len() <= 64), "{jobs:?}");
        assert!(buckets[0].name != buckets[1].name && buckets.iter().all(|r| r.name.len() <= 63 && !r.name.ends_with('-')), "{buckets:?}");
        let cov = |kind: &str, name: &str| b.ops_coverage.iter().find(|c| c.kind == kind && c.name == name).cloned().unwrap_or_else(|| panic!("{kind} {name}: {:?}", b.ops_coverage));
        for (kind, name) in [("예약 작업", "sendMonthlyReportToAdmin"), ("예약 작업", "sendMonthlyReportToUser"), ("파일 경로", "report.archive.monthly.dir"), ("파일 경로", "report.archive.monthly.tmp")] {
            assert_eq!(cov(kind, name).status, "대응", "{kind} {name}");
        }
        // 운영 이름(`{프로젝트 주소}-{env}-{뒷부분}`)도 기본 env(dev)에서 AWS 한도 안이다
        let ops = b.files.iter().find(|f| f.path == OPS_TF_PATH).map(|f| f.content.clone()).unwrap();
        for (marker, max) in [("name                         = \"${var.project_name}-${var.env}-", 64), ("bucket = \"${var.project_name}-${var.env}-", 63)] {
            let keys: Vec<&str> = ops.lines().filter_map(|l| l.trim_start().strip_prefix(marker.trim_start())).map(|rest| rest.trim_end_matches('"')).collect();
            assert_eq!(keys.len(), 2, "{marker}\n{ops}");
            assert!(keys.iter().all(|k| slug.len() + "-dev-".len() + k.len() <= max), "{keys:?}");
        }
        // 기존 코드가 정한 시간대(@Scheduled zone)는 그대로 옮기고, 정하지 않은 일정은 기본 시간대 변수를 쓴다
        let utc = jobs.iter().find(|r| r.config["job"] == "sendMonthlyReportToUser").unwrap();
        assert_eq!((utc.config["timezone"].as_str(), utc.config["scheduleExpression"].as_str()), ("UTC", "cron(0 3 * * ? *)"));
        assert!(ops.contains("schedule_expression_timezone = \"UTC\"") && ops.contains("schedule_expression_timezone = var.schedule_timezone"), "{ops}");
        assert!(cov("예약 작업", "sendMonthlyReportToUser").note.contains("시간대 UTC"));
        // 접속 정보(사용자:비밀번호@)가 든 기본값의 변수는 비밀값(Secrets Manager 에 이름만)이고, 기존 기본값은 로컬 값·Terraform 설명·로컬 파일에 옮기지 않는다
        let param = |n: &str| la.resources.iter().find(|r| r.service == "ssm" && r.name == format!("/{slug}/local/env/{n}")).map(|r| r.config["value"].clone()).unwrap();
        let name_only = |n: &str| la.resources.iter().any(|r| r.service == "secretsmanager" && r.name == format!("{slug}/local/env/{n}") && r.config.get("nameOnly").is_some_and(|v| v == "true"));
        assert!(name_only("DB_URL") && name_only("ORACLE_URL"), "{:?}", la.resources);
        assert_eq!(param("SMTP_HOST"), "CHANGE_ME");
        assert!(ops.contains("resource \"aws_secretsmanager_secret\" \"env_db_url\"") && ops.contains("기존 환경 변수 SMTP_HOST(기존 기본값 있음, 값은 옮기지 않음)"), "{ops}");
        for f in b.files.iter().chain(&la.files) {
            assert!(!f.content.contains("s3cret") && !f.content.contains("tiger") && !f.content.contains("smtp.example.com"), "{}", f.path);
        }
        assert!(!looks_like_credential("jdbc:mariadb://localhost:3306/orders") && !looks_like_credential("jdbc:oracle:thin:@db:1521:orcl") && !looks_like_credential("/var/legacy/export"));
        assert!(looks_like_credential("postgres://app:pw@127.0.0.1/app") && looks_like_credential("jdbc:mysql://db/x?user=a&password=b"));
    }

    #[test]
    fn writes_a_migration_plan_when_the_database_engine_changes() {
        let b = generate_bundle_from_model_for(&legacy_order_model(), Some("legacy-order"));
        let file = |p: &str| b.files.iter().find(|f| f.path == p).map(|f| f.content.clone()).unwrap_or_else(|| panic!("{p} 없음"));
        let readme = file(MIGRATION_README_PATH);
        assert!(readme.starts_with("# 데이터 이관 계획: 기존 MariaDB → 새 PostgreSQL 16(제안)"), "{readme}");
        for want in ["## 차례", "## 확인 목록", "## 되돌리기", "--profile migration run --rm pgloader", "infra/migration/transform.sql", "infra/migration/verify.sql"] {
            assert!(readme.contains(want), "README 에 '{want}' 없음:\n{readme}");
        }
        // 엔진 차이 확인 목록(자료형·AUTO_INCREMENT→IDENTITY·대소문자·날짜·문자 집합·예약어)
        let checks: Vec<&str> = readme.lines().filter(|l| l.starts_with("- [ ] ")).collect();
        for label in ["자료형:", "AUTO_INCREMENT→IDENTITY:", "대소문자:", "날짜:", "문자 집합:", "예약어:"] {
            assert!(checks.iter().any(|l| l["- [ ] ".len()..].starts_with(label)), "확인 목록에 '{label}' 없음: {checks:?}");
        }
        assert!(readme.contains("예약어와 겹치는 이름(order)") && readme.contains("TRUNCATE customers, orders RESTART IDENTITY CASCADE;"), "{readme}");
        let load = file("infra/migration/pgloader.load");
        assert!(load.contains("FROM {{LEGACY_DB_URL}}") && load.contains("INTO {{NEW_DB_URL}}") && load.contains("ALTER SCHEMA '{{LEGACY_DB_NAME}}' RENAME TO 'legacy';"), "{load}");
        assert!(!load.to_ascii_lowercase().contains("password"), "비밀번호는 환경 변수로만");
        // 참조되는 표(customers)가 먼저
        let transform = file("infra/migration/transform.sql");
        assert!(transform.contains("FOREACH t IN ARRAY ARRAY['customers', 'orders'] LOOP") && transform.contains("SET TIME ZONE 'Asia/Seoul';") && transform.contains("setval(pg_get_serial_sequence"), "{transform}");
        // 확인 목록대로 번호 열을 GENERATED ALWAYS AS IDENTITY 로 바꿔도 기존 번호를 그대로 옮긴다(없으면 INSERT 가 막힌다)
        assert!(transform.contains("INSERT INTO public.%I (%s) OVERRIDING SYSTEM VALUE SELECT %s FROM legacy.%I"), "{transform}");
        assert!(file("infra/migration/verify.sql").contains("RAISE NOTICE '% : 기존 % · 새 % · %'"));

        // 다른 갈래: Oracle 은 ora2pg, 그 밖은 CSV 싣기. PostgreSQL·내장형은 이관하지 않는다
        let with_engine = |engine: &str| {
            let mut m = legacy_order_model();
            m["infra"]["datastores"][0]["legacyEngine"] = json!(engine);
            m["internal"] = json!({ "legacyStack": [{ "kind": "데이터베이스", "name": engine }] });
            generate_bundle_from_model_for(&m, Some("legacy-order"))
        };
        let ora = with_engine("Oracle");
        let conf = ora.files.iter().find(|f| f.path == "infra/migration/ora2pg.conf").map(|f| f.content.clone()).unwrap();
        assert!(conf.contains("PG_SCHEMA       legacy") && conf.contains("PG_VERSION      16"), "{conf}");
        // README 의 차례는 개발환경 compose 에 실제로 있는 서비스만 띄우게 한다(Tibero 는 이관 원본 DB 를 두지 않는다)
        let compose_of = |engine: &str| {
            let mut m = legacy_order_model();
            m["infra"]["datastores"][0]["legacyEngine"] = json!(engine);
            m["internal"] = json!({ "legacyStack": [{ "kind": "데이터베이스", "name": engine }] });
            let spec = derive_infra_spec_for(&m, Some("legacy-order"));
            legacy_db_compose(&migration_plan(&m, &spec).unwrap())
        };
        for engine in ["MariaDB", "MySQL", "SQL Server", "Oracle", "Tibero", "CUBRID"] {
            let readme = with_engine(engine).files.iter().find(|f| f.path == MIGRATION_README_PATH).map(|f| f.content.clone()).unwrap();
            assert_eq!(readme.contains("up -d db legacy-db"), compose_of(engine).contains("  legacy-db:\n"), "{engine}: README 와 compose 가 어긋남\n{readme}");
        }
        assert!(compose_of("SQL Server").contains("LEGACY_DB_URL: mssql://sa:${MSSQL_SA_PASSWORD:-Legacy-local-only1}@legacy-db:1433/legacy"), "sa 비밀번호를 바꾸면 pgloader 도 같은 값으로");
        let cub = with_engine("CUBRID");
        let csv = cub.files.iter().find(|f| f.path == "infra/migration/load-csv.sql").map(|f| f.content.clone()).unwrap();
        assert!(csv.contains("CREATE TABLE IF NOT EXISTS legacy.customers (LIKE public.customers INCLUDING DEFAULTS);") && csv.contains("\\copy legacy.orders (id, customer_id, \"order\") FROM 'infra/migration/export/orders.csv'"), "{csv}");
        for same in ["PostgreSQL", "H2", ""] {
            let bb = with_engine(same);
            assert!(!bb.files.iter().any(|f| f.path.starts_with("infra/migration/")), "{same}: 이관 계획을 만들지 않는다");
            assert!(!bb.audit.findings.iter().any(|f| f.rule == "IAC-MIG-01"));
        }
        // 설계에 표가 아직 없어도 SQL 이 깨지지 않는다
        let mut empty = legacy_order_model();
        empty["entities"] = json!([]);
        let eb = generate_bundle_from_model_for(&empty, Some("legacy-order"));
        assert!(eb.files.iter().any(|f| f.path == "infra/migration/transform.sql" && f.content.contains("ARRAY[]::text[]")));
    }

    /// HCL 겉모양: 중괄호 짝이 맞고 줄마다 따옴표가 닫힌다(이 컴퓨터에 terraform 이 없어 validate 대신 하는 가벼운 검사)
    fn assert_hcl_shape(path: &str, content: &str) {
        assert_eq!(content.matches('{').count(), content.matches('}').count(), "{path} 중괄호 짝\n{content}");
        for line in content.lines().filter(|l| !l.trim_start().starts_with('#')) {
            assert!(line.replace("\\\"", "").matches('"').count() % 2 == 0, "{path} 따옴표가 닫히지 않음: {line}");
        }
    }

    /// 메시지 큐·파일 저장소·캐시는 운영 Terraform(PR 로 올라가는 파일)에 실제 리소스가 있을 때만 '대응'이다.
    /// 로컬 AWS 의 기본 버킷·큐(assets·jobs)는 근거가 아니고, 설계의 redis 저장소는 주석 한 줄이 아니라 ElastiCache 로 만든다
    #[test]
    fn queue_storage_and_cache_count_only_when_operational_terraform_has_them() {
        let deps = json!([
            { "kind": "메시지 큐", "name": "메시지 큐/SQS/Kafka", "detail": "의존성 kafkajs", "file": "package.json", "line": 3 },
            { "kind": "파일 저장소", "name": "S3/파일 저장소", "detail": "의존성 @aws-sdk/client-s3", "file": "package.json", "line": 4 },
            { "kind": "캐시", "name": "Redis", "detail": "의존성 ioredis", "file": "package.json", "line": 5 }
        ]);
        let cov = |b: &InfraBundle, kind: &str| b.ops_coverage.iter().find(|c| c.kind == kind).cloned().unwrap_or_else(|| panic!("{kind}: {:?}", b.ops_coverage));
        // 1. 설계에 큐·버킷·캐시 저장소가 없으면: 큐·버킷은 운영 ops.tf 에 만들어 대응, 캐시는 빠짐(로컬 Redis 컨테이너로 가리지 않는다).
        //    (resources 의 '데이터' 묶음에 캐시가 있으면 그것이 설계의 캐시 저장소다. 여기서는 연계 묶음이라 저장소가 아니다)
        let bare = json!({ "meta": { "project": "x" }, "resources": [{ "id": "cache", "label": "캐시 · 세션", "sub": "Redis", "group": "연계" }], "internal": { "opsDependencies": deps } });
        let b = generate_bundle_from_model_for(&bare, Some("shop"));
        let ops = b.files.iter().find(|f| f.path == OPS_TF_PATH).map(|f| f.content.clone()).expect("ops.tf");
        for want in [
            "resource \"aws_sqs_queue\" \"message_queue_dlq\"",
            "resource \"aws_sqs_queue\" \"message_queue\"",
            "name              = \"${var.project_name}-${var.env}-messages\"",
            "deadLetterTargetArn = aws_sqs_queue.message_queue_dlq.arn",
            "resource \"aws_s3_bucket\" \"file_storage\"",
            "bucket = \"${var.project_name}-${var.env}-files\"",
            "resource \"aws_s3_bucket_public_access_block\" \"file_storage\"",
            "resource \"aws_s3_bucket_server_side_encryption_configuration\" \"file_storage\"",
        ] {
            assert!(ops.contains(want), "ops.tf 에 '{want}' 없음:\n{ops}");
        }
        assert_hcl_shape(OPS_TF_PATH, &ops);
        let mq = cov(&b, "메시지 큐");
        assert_eq!((mq.status.as_str(), mq.target.as_str()), ("대응", "SQS shop-local-messages"));
        assert!(mq.note.contains(OPS_TF_PATH), "{mq:?}");
        let st = cov(&b, "파일 저장소");
        assert_eq!((st.status.as_str(), st.target.as_str()), ("대응", "S3 버킷 shop-local-files"));
        let cache = cov(&b, "캐시");
        assert!(cache.status == "빠짐" && cache.note.contains("로컬 AWS 에만"), "{cache:?}");
        assert!(b.audit.findings.iter().any(|f| f.rule == "IAC-OPS-01" && f.target == "Redis"), "{:?}", b.audit.findings);
        // 로컬 AWS 는 새로 만든 큐·버킷을 쓰고, 그 위에 기본 버킷·큐(assets·jobs)를 겹쳐 만들지 않는다
        let la = &b.local_aws;
        assert!(la.resources.iter().any(|r| r.service == "sqs" && r.name == "shop-local-messages-dlq"));
        assert!(!la.resources.iter().any(|r| r.name == "shop-local-assets" || r.name == "shop-local-jobs"), "{:?}", la.resources);
        // 기본 버킷·큐만 있는 원본(운영 의존성 없음)은 ops.tf 를 만들지 않는다
        let plain = generate_bundle_from_model_for(&json!({ "meta": { "project": "x" } }), Some("shop"));
        assert!(plain.local_aws.resources.iter().any(|r| r.name == "shop-local-assets") && !plain.files.iter().any(|f| f.path == OPS_TF_PATH));

        // 2. 설계에 redis·queue·s3 저장소가 있으면 main.tf 가 실제 리소스(ElastiCache·SQS·S3)를 만들고 그것으로 대응한다(ops.tf 에 겹쳐 만들지 않는다)
        let full = json!({ "meta": { "project": "x" }, "infra": { "datastores": [
            { "id": "main-db", "kind": "postgres" },
            { "id": "cache-redis", "name": "캐시 저장소", "kind": "redis", "backupDays": 7 },
            { "id": "events", "name": "이벤트 큐", "kind": "queue" },
            { "id": "docs", "name": "문서 저장소", "kind": "s3" }
        ]}, "internal": { "opsDependencies": deps } });
        let f = generate_bundle_from_model_for(&full, Some("shop"));
        let main = f.files.iter().find(|x| x.path == "infra/terraform/main.tf").map(|x| x.content.clone()).unwrap();
        for want in [
            "resource \"aws_elasticache_subnet_group\" \"cache_redis\"",
            "resource \"aws_elasticache_replication_group\" \"cache_redis\"",
            "replication_group_id       = trimsuffix(substr(\"${var.project_name}-${var.env}-cache-redis\", 0, 40), \"-\")",
            "at_rest_encryption_enabled = true",
            "transit_encryption_enabled = true",
            "resource \"aws_sqs_queue\" \"events\"",
            "deadLetterTargetArn = aws_sqs_queue.events_dlq.arn",
            "resource \"aws_s3_bucket\" \"docs\"",
            "from_port   = 6379",
        ] {
            assert!(main.contains(want), "main.tf 에 '{want}' 없음:\n{main}");
        }
        assert!(!main.contains("# 데이터저장소 cache-redis") && !main.contains("# 데이터저장소 events"), "주석 한 줄로 두지 않는다:\n{main}");
        assert_hcl_shape("main.tf", &main);
        let ops = f.files.iter().find(|x| x.path == OPS_TF_PATH).map(|x| x.content.clone()).unwrap_or_default();
        assert!(!ops.contains("message_queue") && !ops.contains("file_storage"), "{ops}");
        assert_eq!((cov(&f, "캐시").status.as_str(), cov(&f, "캐시").target.as_str()), ("대응", "cache-redis (Redis 7)"));
        assert_eq!((cov(&f, "메시지 큐").status.as_str(), cov(&f, "메시지 큐").target.as_str()), ("대응", "SQS shop-local-events"));
        assert_eq!((cov(&f, "파일 저장소").status.as_str(), cov(&f, "파일 저장소").target.as_str()), ("대응", "S3 버킷 shop-local-docs"));
        assert!(!f.audit.findings.iter().any(|x| x.rule == "IAC-OPS-01"), "{:?}", f.audit.findings);
    }

    /// 보안 그룹·캐시 복제 그룹 설명은 ASCII 로만 쓴다(서비스·저장소 이름이 한글이어도). AWS 는 보안 그룹 설명에 ASCII 만 받아
    /// 한글이면 운영 apply 가 실패한다. 사람이 읽을 이름은 주석에 남긴다
    #[test]
    fn security_group_and_cache_descriptions_are_ascii() {
        let model = json!({ "meta": { "project": "주문 관리" }, "infra": {
            "services": [{ "id": "core-api", "name": "핵심 업무 서비스", "port": 8080, "public": true }, { "id": "admin-api", "name": "관리자 서비스", "port": 8081 }],
            "datastores": [{ "id": "main-db", "kind": "postgres" }, { "id": "cache-redis", "name": "캐시 저장소", "kind": "redis" }]
        }});
        let b = generate_bundle_from_model_for(&model, Some("order"));
        let main = b.files.iter().find(|f| f.path == "infra/terraform/main.tf").map(|f| f.content.clone()).unwrap();
        let mut kind = String::new();
        let mut checked = 0;
        for line in main.lines() {
            if let Some(rest) = line.strip_prefix("resource \"") {
                kind = rest.split('"').next().unwrap_or("").to_string();
            }
            if matches!(kind.as_str(), "aws_security_group" | "aws_elasticache_replication_group") && line.trim_start().starts_with("description") {
                assert!(line.is_ascii(), "ASCII 가 아닌 설명: {line}");
                checked += 1;
            }
        }
        assert_eq!(checked, 5, "보안 그룹 4개(DB·캐시·서비스 2개)와 캐시 복제 그룹 1개:\n{main}");
        assert!(main.contains("# 서비스: 핵심 업무 서비스") && main.contains("description = \"core-api service, least privilege\"") && main.contains("description                = \"cache-redis cache (Redis)\""), "{main}");
        assert_eq!((aws_ascii_id("관리-api"), aws_ascii_id("관리")), ("-api".to_string(), "app".to_string()));
    }
}
