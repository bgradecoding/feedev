//! 로컬 AWS 에뮬레이터(내장 HTTP 서버) 및 LocalStack·내장 에뮬레이터 공용 AWS 프로토콜 프로비저너.
//!
//! Docker / LocalStack / Terraform 이 없는 로컬 개발 환경에서도 `model.json` 의 백엔드 AWS 인프라
//! (S3 · SQS · SNS · Secrets Manager · SSM · KMS · CloudWatch Logs · EventBridge · SES · DynamoDB · ECR · STS)를
//! 실제 AWS HTTP 프로토콜(REST-XML, AWS Query, AWS JSON-RPC + SigV4 서명)로 생성·조회·스모크 검증·정리할 수 있다.
//! 이미 LocalStack 이 같은 루프백 포트(예: `http://127.0.0.1:4566`)에 떠 있으면 그 LocalStack 에 그대로 프로비저닝한다.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Bytes,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::Utc;
use feedev_core::design::infra::{
    AwsBucketSnapshot, AwsEmailSnapshot, AwsLogGroupSnapshot, AwsParamSnapshot, AwsQueueSnapshot, AwsSecretSnapshot, AwsSmokeCheck,
    LocalAwsBundle, LocalAwsInspectorSnapshot, LocalAwsResource, LocalAwsStatus, ProvisionedAwsItem, clean_local_aws_endpoint,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use uuid::Uuid;

const ACCOUNT_ID: &str = "000000000000";
const DEFAULT_REGION: &str = "ap-northeast-2";

const SUPPORTED_SERVICES: [&str; 12] = [
    "s3",
    "sqs",
    "sns",
    "secretsmanager",
    "ssm",
    "kms",
    "logs",
    "events",
    "ses",
    "dynamodb",
    "ecr",
    "sts",
];

// ---- 내장 AWS 에뮬레이터 영속 상태 ---------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SqsMsg {
    id: String,
    receipt: String,
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretEntry {
    arn: String,
    value: String,
    description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KmsEntry {
    key_id: String,
    arn: String,
    description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct EmulatorState {
    buckets: BTreeSet<String>,
    queues: BTreeMap<String, Vec<SqsMsg>>,
    topics: BTreeMap<String, Vec<String>>,
    secrets: BTreeMap<String, SecretEntry>,
    parameters: BTreeMap<String, String>,
    kms_keys: BTreeMap<String, KmsEntry>,
    log_groups: BTreeMap<String, Vec<String>>,
    event_rules: BTreeMap<String, String>,
    ses_identities: BTreeSet<String>,
    sent_emails: Vec<Value>,
    dynamodb_tables: BTreeMap<String, BTreeMap<String, Value>>,
    ecr_repos: BTreeSet<String>,
}

struct EmulatorStore {
    root: PathBuf,
    endpoint: String,
    state: Mutex<EmulatorState>,
}

impl EmulatorStore {
    fn open(root: PathBuf, endpoint: String) -> Self {
        let _ = fs::create_dir_all(root.join("s3"));
        let state = fs::read_to_string(root.join("state.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<EmulatorState>(&s).ok())
            .unwrap_or_default();
        Self { root, endpoint, state: Mutex::new(state) }
    }

    fn save_locked(&self, st: &EmulatorState) {
        let _ = fs::create_dir_all(&self.root);
        if let Ok(text) = serde_json::to_string_pretty(st) {
            let tmp = self.root.join("state.json.tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(&tmp, self.root.join("state.json"));
            }
        }
    }

    fn safe_bucket(bucket: &str) -> Option<String> {
        if bucket.is_empty()
            || bucket.len() > 63
            || bucket.contains("..")
            || !bucket.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
        {
            return None;
        }
        Some(bucket.to_string())
    }

    fn object_path(&self, bucket: &str, key: &str) -> Option<PathBuf> {
        let b = Self::safe_bucket(bucket)?;
        if key.is_empty() || key.starts_with('/') || key.contains('\0') {
            return None;
        }
        let mut out = self.root.join("s3").join(b);
        for seg in key.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
                return None;
            }
            out.push(seg);
        }
        Some(out)
    }

    fn list_objects(&self, bucket: &str) -> Vec<(String, u64)> {
        let Some(b) = Self::safe_bucket(bucket) else { return Vec::new() };
        let base = self.root.join("s3").join(b);
        let mut out = Vec::new();
        walk_s3(&base, "", &mut out);
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn reset(&self) {
        let mut st = self.state.lock().unwrap();
        *st = EmulatorState::default();
        let _ = fs::remove_dir_all(self.root.join("s3"));
        let _ = fs::create_dir_all(self.root.join("s3"));
        self.save_locked(&st);
    }
}

fn walk_s3(dir: &Path, prefix: &str, out: &mut Vec<(String, u64)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let path = entry.path();
        if path.is_dir() {
            walk_s3(&path, &rel, out);
        } else if let Ok(meta) = entry.metadata() {
            out.push((rel, meta.len()));
        }
    }
}

fn xml_esc(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn xml_resp(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "application/xml; charset=utf-8")], body).into_response()
}

fn json_resp(status: StatusCode, val: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/x-amz-json-1.1")], val.to_string()).into_response()
}

fn parse_form(body: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(body);
    let mut map = BTreeMap::new();
    for pair in text.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(url_decode(k), url_decode(v));
        }
    }
    map
}

fn url_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn emulator_router(store: Arc<EmulatorStore>) -> Router {
    Router::new()
        .route("/_localstack/health", get(em_health))
        .route("/_feedev/state", get(em_state))
        .route("/_feedev/reset", post(em_reset))
        .route("/", get(em_s3_list_buckets).post(em_root_post))
        .route("/{bucket}", put(em_s3_put_bucket).head(em_s3_head_bucket).get(em_s3_list_objects).delete(em_s3_delete_bucket))
        .route("/{account_or_bucket}/{*key}", put(em_s3_put_object).get(em_s3_get_object).head(em_s3_head_object).delete(em_s3_delete_object).post(em_sqs_queue_post))
        .with_state(store)
}

async fn em_health() -> Response {
    let mut services = serde_json::Map::new();
    for s in SUPPORTED_SERVICES {
        services.insert(s.into(), Value::String("running".into()));
    }
    let body = json!({
        "services": services,
        "edition": "feedev-builtin",
        "version": "1.0.0"
    });
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

async fn em_state(State(store): State<Arc<EmulatorStore>>) -> Response {
    let st = store.state.lock().unwrap();
    let buckets: Vec<Value> = st
        .buckets
        .iter()
        .map(|b| {
            let objs = store.list_objects(b);
            let sample: Vec<String> = objs.iter().take(12).map(|(k, sz)| format!("{k} ({sz}B)")).collect();
            json!({ "name": b, "objects": objs.len(), "sampleKeys": sample })
        })
        .collect();
    let queues: Vec<Value> = st
        .queues
        .iter()
        .map(|(k, v)| {
            let sample: Vec<String> = v.iter().rev().take(6).map(|m| m.body.chars().take(120).collect()).collect();
            json!({ "name": k, "messages": v.len(), "sampleBodies": sample })
        })
        .collect();
    let tables: Vec<Value> = st.dynamodb_tables.iter().map(|(k, v)| json!({ "name": k, "items": v.len() })).collect();
    let secret_meta: Vec<Value> = st
        .secrets
        .iter()
        .map(|(k, v)| json!({ "name": k, "description": v.description, "hasValue": !v.value.is_empty() }))
        .collect();
    let param_items: Vec<Value> = st.parameters.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect();
    let log_items: Vec<Value> = st
        .log_groups
        .iter()
        .map(|(k, v)| {
            let recent: Vec<String> = v.iter().rev().take(6).map(|m| m.chars().take(140).collect()).collect();
            json!({ "name": k, "events": v.len(), "recent": recent })
        })
        .collect();
    let email_items: Vec<Value> = st.sent_emails.iter().rev().take(10).cloned().collect();
    let val = json!({
        "edition": "feedev-builtin",
        "endpoint": store.endpoint,
        "buckets": buckets,
        "queues": queues,
        "topics": st.topics.keys().collect::<Vec<_>>(),
        "secrets": st.secrets.keys().collect::<Vec<_>>(),
        "secretMeta": secret_meta,
        "parameters": st.parameters.keys().collect::<Vec<_>>(),
        "parameterItems": param_items,
        "kmsKeys": st.kms_keys.values().map(|k| json!({"keyId": k.key_id, "description": k.description})).collect::<Vec<_>>(),
        "logGroups": st.log_groups.keys().collect::<Vec<_>>(),
        "logGroupItems": log_items,
        "eventRules": st.event_rules.keys().collect::<Vec<_>>(),
        "sesIdentities": st.ses_identities.iter().collect::<Vec<_>>(),
        "sentEmails": st.sent_emails.len(),
        "sentEmailItems": email_items,
        "dynamodbTables": tables,
        "ecrRepos": st.ecr_repos.iter().collect::<Vec<_>>(),
    });
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], val.to_string()).into_response()
}

async fn em_reset(State(store): State<Arc<EmulatorStore>>) -> Response {
    store.reset();
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], r#"{"ok":true}"#).into_response()
}

// ---- S3 REST-XML 핸들러 -----------------------------------------------------

async fn em_s3_list_buckets(State(store): State<Arc<EmulatorStore>>) -> Response {
    let st = store.state.lock().unwrap();
    let mut items = String::new();
    for b in &st.buckets {
        items.push_str(&format!("<Bucket><Name>{}</Name><CreationDate>2026-01-01T00:00:00Z</CreationDate></Bucket>", xml_esc(b)));
    }
    xml_resp(
        StatusCode::OK,
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><ListAllMyBucketsResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Owner><ID>{ACCOUNT_ID}</ID><DisplayName>feedev-local</DisplayName></Owner><Buckets>{items}</Buckets></ListAllMyBucketsResult>"#),
    )
}

async fn em_s3_put_bucket(State(store): State<Arc<EmulatorStore>>, AxPath(bucket): AxPath<String>) -> Response {
    let Some(b) = EmulatorStore::safe_bucket(&bucket) else {
        return xml_resp(StatusCode::BAD_REQUEST, "<Error><Code>InvalidBucketName</Code></Error>".into());
    };
    let mut st = store.state.lock().unwrap();
    st.buckets.insert(b.clone());
    let _ = fs::create_dir_all(store.root.join("s3").join(&b));
    store.save_locked(&st);
    (StatusCode::OK, [("location", format!("/{b}"))], "").into_response()
}

async fn em_s3_head_bucket(State(store): State<Arc<EmulatorStore>>, AxPath(bucket): AxPath<String>) -> Response {
    let st = store.state.lock().unwrap();
    if st.buckets.contains(&bucket) { StatusCode::OK.into_response() } else { StatusCode::NOT_FOUND.into_response() }
}

async fn em_s3_delete_bucket(State(store): State<Arc<EmulatorStore>>, AxPath(bucket): AxPath<String>) -> Response {
    let mut st = store.state.lock().unwrap();
    if st.buckets.remove(&bucket) {
        if let Some(b) = EmulatorStore::safe_bucket(&bucket) {
            let _ = fs::remove_dir_all(store.root.join("s3").join(b));
        }
        store.save_locked(&st);
        StatusCode::NO_CONTENT.into_response()
    } else {
        xml_resp(StatusCode::NOT_FOUND, "<Error><Code>NoSuchBucket</Code></Error>".into())
    }
}

async fn em_s3_list_objects(State(store): State<Arc<EmulatorStore>>, AxPath(bucket): AxPath<String>) -> Response {
    let exists = store.state.lock().unwrap().buckets.contains(&bucket);
    if !exists {
        return xml_resp(StatusCode::NOT_FOUND, "<Error><Code>NoSuchBucket</Code></Error>".into());
    }
    let objs = store.list_objects(&bucket);
    let mut items = String::new();
    for (k, sz) in &objs {
        items.push_str(&format!("<Contents><Key>{}</Key><Size>{sz}</Size><LastModified>2026-01-01T00:00:00Z</LastModified></Contents>", xml_esc(k)));
    }
    xml_resp(
        StatusCode::OK,
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>{}</Name><KeyCount>{}</KeyCount><IsTruncated>false</IsTruncated>{items}</ListBucketResult>"#, xml_esc(&bucket), objs.len()),
    )
}

async fn em_s3_put_object(State(store): State<Arc<EmulatorStore>>, AxPath((bucket, key)): AxPath<(String, String)>, body: Bytes) -> Response {
    {
        let st = store.state.lock().unwrap();
        if !st.buckets.contains(&bucket) {
            return xml_resp(StatusCode::NOT_FOUND, "<Error><Code>NoSuchBucket</Code></Error>".into());
        }
    }
    let Some(path) = store.object_path(&bucket, &key) else {
        return xml_resp(StatusCode::BAD_REQUEST, "<Error><Code>InvalidArgument</Code></Error>".into());
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&path, &body).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let etag = format!("\"{}\"", hex_digest(&body));
    (StatusCode::OK, [(header::ETAG, etag)], "").into_response()
}

async fn em_s3_get_object(State(store): State<Arc<EmulatorStore>>, AxPath((bucket, key)): AxPath<(String, String)>) -> Response {
    let Some(path) = store.object_path(&bucket, &key) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match fs::read(&path) {
        Ok(bytes) => (StatusCode::OK, [(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response(),
        Err(_) => xml_resp(StatusCode::NOT_FOUND, "<Error><Code>NoSuchKey</Code></Error>".into()),
    }
}

async fn em_s3_head_object(State(store): State<Arc<EmulatorStore>>, AxPath((bucket, key)): AxPath<(String, String)>) -> Response {
    let Some(path) = store.object_path(&bucket, &key) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match fs::metadata(&path) {
        Ok(m) => (StatusCode::OK, [(header::CONTENT_LENGTH, m.len().to_string())], "").into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn em_s3_delete_object(State(store): State<Arc<EmulatorStore>>, AxPath((bucket, key)): AxPath<(String, String)>) -> Response {
    if let Some(path) = store.object_path(&bucket, &key) {
        let _ = fs::remove_file(path);
    }
    StatusCode::NO_CONTENT.into_response()
}

// ---- AWS JSON-RPC & Query Protocol 디스패처 ----------------------------------

async fn em_sqs_queue_post(State(store): State<Arc<EmulatorStore>>, AxPath((acct, queue)): AxPath<(String, String)>, headers: HeaderMap, body: Bytes) -> Response {
    if acct == ACCOUNT_ID {
        let mut form = parse_form(&body);
        form.entry("QueueName".into()).or_insert(queue);
        return handle_query(&store, &form);
    }
    em_root_post(State(store), headers, body).await
}

async fn em_root_post(State(store): State<Arc<EmulatorStore>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(target) = headers.get("x-amz-target").and_then(|v| v.to_str().ok()) {
        let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        return handle_json_target(&store, target, &payload);
    }
    let form = parse_form(&body);
    handle_query(&store, &form)
}

fn handle_json_target(store: &EmulatorStore, target: &str, p: &Value) -> Response {
    let mut st = store.state.lock().unwrap();
    let str_field = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match target {
        // ---- Secrets Manager ----
        "secretsmanager.CreateSecret" => {
            let name = str_field("Name");
            let val = str_field("SecretString");
            let desc = str_field("Description");
            let arn = format!("arn:aws:secretsmanager:{DEFAULT_REGION}:{ACCOUNT_ID}:secret:{name}");
            st.secrets.insert(name.clone(), SecretEntry { arn: arn.clone(), value: val, description: desc });
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "ARN": arn, "Name": name, "VersionId": "local-v1" }))
        }
        "secretsmanager.PutSecretValue" => {
            let id = str_field("SecretId");
            let val = str_field("SecretString");
            let arn = format!("arn:aws:secretsmanager:{DEFAULT_REGION}:{ACCOUNT_ID}:secret:{id}");
            let entry = st.secrets.entry(id.clone()).or_insert_with(|| SecretEntry { arn: arn.clone(), value: String::new(), description: String::new() });
            entry.value = val;
            let arn_out = entry.arn.clone();
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "ARN": arn_out, "Name": id, "VersionId": "local-v2" }))
        }
        "secretsmanager.GetSecretValue" => {
            let id = str_field("SecretId");
            match st.secrets.get(&id) {
                Some(e) => json_resp(StatusCode::OK, json!({ "ARN": e.arn, "Name": id, "SecretString": e.value })),
                None => json_resp(StatusCode::BAD_REQUEST, json!({ "__type": "ResourceNotFoundException", "message": "Secret not found" })),
            }
        }
        "secretsmanager.ListSecrets" => {
            let list: Vec<Value> = st.secrets.iter().map(|(k, v)| json!({ "ARN": v.arn, "Name": k, "Description": v.description })).collect();
            json_resp(StatusCode::OK, json!({ "SecretList": list }))
        }
        "secretsmanager.DeleteSecret" => {
            let id = str_field("SecretId");
            let arn = st.secrets.remove(&id).map(|e| e.arn).unwrap_or_default();
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "ARN": arn, "Name": id }))
        }

        // ---- SSM Parameter Store ----
        "AmazonSSM.PutParameter" => {
            let name = str_field("Name");
            let val = str_field("Value");
            st.parameters.insert(name, val);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "Version": 1, "Tier": "Standard" }))
        }
        "AmazonSSM.GetParameter" => {
            let name = str_field("Name");
            match st.parameters.get(&name) {
                Some(v) => json_resp(StatusCode::OK, json!({ "Parameter": { "Name": name, "Type": "String", "Value": v, "Version": 1 } })),
                None => json_resp(StatusCode::BAD_REQUEST, json!({ "__type": "ParameterNotFound", "message": "Parameter not found" })),
            }
        }
        "AmazonSSM.GetParametersByPath" => {
            let path = str_field("Path");
            let list: Vec<Value> = st
                .parameters
                .iter()
                .filter(|(k, _)| path.is_empty() || k.starts_with(&path))
                .map(|(k, v)| json!({ "Name": k, "Type": "String", "Value": v, "Version": 1 }))
                .collect();
            json_resp(StatusCode::OK, json!({ "Parameters": list }))
        }
        "AmazonSSM.DeleteParameter" => {
            let name = str_field("Name");
            st.parameters.remove(&name);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({}))
        }

        // ---- KMS ----
        "TrentService.CreateKey" => {
            let desc = str_field("Description");
            if let Some(existing) = st.kms_keys.values().find(|k| !desc.is_empty() && k.description == desc) {
                return json_resp(StatusCode::OK, json!({ "KeyMetadata": { "KeyId": existing.key_id, "Arn": existing.arn, "Description": existing.description, "KeyState": "Enabled" } }));
            }
            let key_id = Uuid::new_v4().to_string();
            let arn = format!("arn:aws:kms:{DEFAULT_REGION}:{ACCOUNT_ID}:key/{key_id}");
            st.kms_keys.insert(key_id.clone(), KmsEntry { key_id: key_id.clone(), arn: arn.clone(), description: desc.clone() });
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "KeyMetadata": { "KeyId": key_id, "Arn": arn, "Description": desc, "KeyState": "Enabled" } }))
        }
        "TrentService.ListKeys" => {
            let keys: Vec<Value> = st.kms_keys.values().map(|k| json!({ "KeyId": k.key_id, "KeyArn": k.arn })).collect();
            json_resp(StatusCode::OK, json!({ "Keys": keys, "Truncated": false }))
        }
        "TrentService.DescribeKey" => {
            let id = str_field("KeyId");
            match st.kms_keys.get(&id) {
                Some(k) => json_resp(StatusCode::OK, json!({ "KeyMetadata": { "KeyId": k.key_id, "Arn": k.arn, "Description": k.description, "KeyState": "Enabled" } })),
                None => json_resp(StatusCode::BAD_REQUEST, json!({ "__type": "NotFoundException" })),
            }
        }

        // ---- CloudWatch Logs ----
        "Logs_20140328.CreateLogGroup" => {
            let name = str_field("logGroupName");
            st.log_groups.entry(name).or_default();
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({}))
        }
        "Logs_20140328.DescribeLogGroups" => {
            let prefix = str_field("logGroupNamePrefix");
            let groups: Vec<Value> = st
                .log_groups
                .keys()
                .filter(|k| prefix.is_empty() || k.starts_with(&prefix))
                .map(|k| json!({ "logGroupName": k, "arn": format!("arn:aws:logs:{DEFAULT_REGION}:{ACCOUNT_ID}:log-group:{k}:*") }))
                .collect();
            json_resp(StatusCode::OK, json!({ "logGroups": groups }))
        }
        "Logs_20140328.PutLogEvents" => {
            let name = str_field("logGroupName");
            let entry = st.log_groups.entry(name).or_default();
            if let Some(evts) = p.get("logEvents").and_then(Value::as_array) {
                for ev in evts {
                    if let Some(m) = ev.get("message").and_then(Value::as_str) {
                        entry.push(m.to_string());
                    }
                }
            }
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "nextSequenceToken": "local-seq" }))
        }
        "Logs_20140328.DeleteLogGroup" => {
            st.log_groups.remove(&str_field("logGroupName"));
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({}))
        }

        // ---- EventBridge ----
        "AWSEvents.PutRule" => {
            let name = str_field("Name");
            let pat = str_field("EventPattern");
            st.event_rules.insert(name.clone(), pat);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "RuleArn": format!("arn:aws:events:{DEFAULT_REGION}:{ACCOUNT_ID}:rule/{name}") }))
        }
        "AWSEvents.ListRules" => {
            let prefix = str_field("NamePrefix");
            let rules: Vec<Value> = st
                .event_rules
                .iter()
                .filter(|(k, _)| prefix.is_empty() || k.starts_with(&prefix))
                .map(|(k, pat)| json!({ "Name": k, "Arn": format!("arn:aws:events:{DEFAULT_REGION}:{ACCOUNT_ID}:rule/{k}"), "State": "ENABLED", "EventPattern": pat }))
                .collect();
            json_resp(StatusCode::OK, json!({ "Rules": rules }))
        }
        "AWSEvents.PutEvents" => json_resp(StatusCode::OK, json!({ "FailedEntryCount": 0, "Entries": [{ "EventId": Uuid::new_v4().to_string() }] })),
        "AWSEvents.DeleteRule" => {
            st.event_rules.remove(&str_field("Name"));
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({}))
        }

        // ---- DynamoDB ----
        "DynamoDB_20120810.CreateTable" => {
            let name = str_field("TableName");
            st.dynamodb_tables.entry(name.clone()).or_default();
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "TableDescription": { "TableName": name, "TableStatus": "ACTIVE", "TableArn": format!("arn:aws:dynamodb:{DEFAULT_REGION}:{ACCOUNT_ID}:table/{name}") } }))
        }
        "DynamoDB_20120810.ListTables" => {
            let names: Vec<String> = st.dynamodb_tables.keys().cloned().collect();
            json_resp(StatusCode::OK, json!({ "TableNames": names }))
        }
        "DynamoDB_20120810.PutItem" => {
            let name = str_field("TableName");
            if let Some(item) = p.get("Item").cloned() {
                let pk = item.pointer("/pk/S").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| Uuid::new_v4().to_string());
                st.dynamodb_tables.entry(name).or_default().insert(pk, item);
                store.save_locked(&st);
            }
            json_resp(StatusCode::OK, json!({}))
        }
        "DynamoDB_20120810.Scan" => {
            let name = str_field("TableName");
            let items: Vec<Value> = st.dynamodb_tables.get(&name).map(|m| m.values().cloned().collect()).unwrap_or_default();
            json_resp(StatusCode::OK, json!({ "Count": items.len(), "Items": items }))
        }
        "DynamoDB_20120810.DeleteTable" => {
            let name = str_field("TableName");
            st.dynamodb_tables.remove(&name);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "TableDescription": { "TableName": name, "TableStatus": "DELETING" } }))
        }

        // ---- ECR ----
        "AmazonEC2ContainerRegistry_V20150921.CreateRepository" => {
            let name = str_field("repositoryName");
            st.ecr_repos.insert(name.clone());
            store.save_locked(&st);
            let arn = format!("arn:aws:ecr:{DEFAULT_REGION}:{ACCOUNT_ID}:repository/{name}");
            let uri = format!("127.0.0.1:4566/{name}");
            json_resp(StatusCode::OK, json!({ "repository": { "repositoryArn": arn, "repositoryName": name, "repositoryUri": uri } }))
        }
        "AmazonEC2ContainerRegistry_V20150921.DescribeRepositories" => {
            let repos: Vec<Value> = st
                .ecr_repos
                .iter()
                .map(|n| json!({ "repositoryArn": format!("arn:aws:ecr:{DEFAULT_REGION}:{ACCOUNT_ID}:repository/{n}"), "repositoryName": n, "repositoryUri": format!("127.0.0.1:4566/{n}") }))
                .collect();
            json_resp(StatusCode::OK, json!({ "repositories": repos }))
        }
        "AmazonEC2ContainerRegistry_V20150921.DeleteRepository" => {
            let name = str_field("repositoryName");
            st.ecr_repos.remove(&name);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "repository": { "repositoryName": name } }))
        }

        // ---- SQS (JSON 1.0 - AWS SDK v3 지원) ----
        "AmazonSQS.CreateQueue" => {
            let name = str_field("QueueName");
            st.queues.entry(name.clone()).or_default();
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "QueueUrl": format!("{}/{ACCOUNT_ID}/{name}", store.endpoint) }))
        }
        "AmazonSQS.ListQueues" => {
            let prefix = str_field("QueueNamePrefix");
            let urls: Vec<String> = st.queues.keys().filter(|k| prefix.is_empty() || k.starts_with(&prefix)).map(|k| format!("{}/{ACCOUNT_ID}/{k}", store.endpoint)).collect();
            json_resp(StatusCode::OK, json!({ "QueueUrls": urls }))
        }
        "AmazonSQS.GetQueueUrl" => {
            let name = str_field("QueueName");
            if st.queues.contains_key(&name) {
                json_resp(StatusCode::OK, json!({ "QueueUrl": format!("{}/{ACCOUNT_ID}/{name}", store.endpoint) }))
            } else {
                json_resp(StatusCode::BAD_REQUEST, json!({ "__type": "QueueDoesNotExist" }))
            }
        }
        "AmazonSQS.SendMessage" => {
            let qurl = str_field("QueueUrl");
            let qname = qurl.rsplit('/').next().unwrap_or("").to_string();
            let body = str_field("MessageBody");
            let msg = SqsMsg { id: Uuid::new_v4().to_string(), receipt: Uuid::new_v4().to_string(), body };
            let id = msg.id.clone();
            st.queues.entry(qname).or_default().push(msg);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({ "MessageId": id }))
        }
        "AmazonSQS.ReceiveMessage" => {
            let qurl = str_field("QueueUrl");
            let qname = qurl.rsplit('/').next().unwrap_or("");
            let msgs: Vec<Value> = st
                .queues
                .get(qname)
                .map(|q| q.iter().take(10).map(|m| json!({ "MessageId": m.id, "ReceiptHandle": m.receipt, "Body": m.body })).collect())
                .unwrap_or_default();
            json_resp(StatusCode::OK, json!({ "Messages": msgs }))
        }
        "AmazonSQS.DeleteMessage" => {
            let qurl = str_field("QueueUrl");
            let qname = qurl.rsplit('/').next().unwrap_or("");
            let receipt = str_field("ReceiptHandle");
            if let Some(q) = st.queues.get_mut(qname) {
                q.retain(|m| m.receipt != receipt);
            }
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({}))
        }
        "AmazonSQS.DeleteQueue" => {
            let qurl = str_field("QueueUrl");
            let qname = qurl.rsplit('/').next().unwrap_or("");
            st.queues.remove(qname);
            store.save_locked(&st);
            json_resp(StatusCode::OK, json!({}))
        }

        _ => json_resp(StatusCode::BAD_REQUEST, json!({ "__type": "UnsupportedOperation", "message": format!("지원하지 않는 AWS 동작: {target}") })),
    }
}

fn handle_query(store: &EmulatorStore, form: &BTreeMap<String, String>) -> Response {
    let action = form.get("Action").map(String::as_str).unwrap_or("");
    let get = |k: &str| form.get(k).cloned().unwrap_or_default();
    let mut st = store.state.lock().unwrap();
    match action {
        // ---- STS ----
        "GetCallerIdentity" => xml_resp(
            StatusCode::OK,
            format!(r#"<GetCallerIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/"><GetCallerIdentityResult><Arn>arn:aws:iam::{ACCOUNT_ID}:root</Arn><UserId>{ACCOUNT_ID}</UserId><Account>{ACCOUNT_ID}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"#),
        ),

        // ---- SQS Query ----
        "CreateQueue" => {
            let name = get("QueueName");
            st.queues.entry(name.clone()).or_default();
            store.save_locked(&st);
            let url = format!("{}/{ACCOUNT_ID}/{name}", store.endpoint);
            xml_resp(StatusCode::OK, format!(r#"<CreateQueueResponse><CreateQueueResult><QueueUrl>{}</QueueUrl></CreateQueueResult></CreateQueueResponse>"#, xml_esc(&url)))
        }
        "ListQueues" => {
            let prefix = get("QueueNamePrefix");
            let items: String = st
                .queues
                .keys()
                .filter(|k| prefix.is_empty() || k.starts_with(&prefix))
                .map(|k| format!("<QueueUrl>{}</QueueUrl>", xml_esc(&format!("{}/{ACCOUNT_ID}/{k}", store.endpoint))))
                .collect();
            xml_resp(StatusCode::OK, format!(r#"<ListQueuesResponse><ListQueuesResult>{items}</ListQueuesResult></ListQueuesResponse>"#))
        }
        "SendMessage" => {
            let qname = form.get("QueueName").cloned().or_else(|| form.get("QueueUrl").and_then(|u| u.rsplit('/').next().map(str::to_string))).unwrap_or_default();
            let body = get("MessageBody");
            let msg = SqsMsg { id: Uuid::new_v4().to_string(), receipt: Uuid::new_v4().to_string(), body };
            let id = msg.id.clone();
            st.queues.entry(qname).or_default().push(msg);
            store.save_locked(&st);
            xml_resp(StatusCode::OK, format!(r#"<SendMessageResponse><SendMessageResult><MessageId>{id}</MessageId></SendMessageResult></SendMessageResponse>"#))
        }
        "ReceiveMessage" => {
            let qname = form.get("QueueName").cloned().or_else(|| form.get("QueueUrl").and_then(|u| u.rsplit('/').next().map(str::to_string))).unwrap_or_default();
            let items: String = st
                .queues
                .get(&qname)
                .map(|q| {
                    q.iter()
                        .take(5)
                        .map(|m| format!("<Message><MessageId>{}</MessageId><ReceiptHandle>{}</ReceiptHandle><Body>{}</Body></Message>", xml_esc(&m.id), xml_esc(&m.receipt), xml_esc(&m.body)))
                        .collect()
                })
                .unwrap_or_default();
            xml_resp(StatusCode::OK, format!(r#"<ReceiveMessageResponse><ReceiveMessageResult>{items}</ReceiveMessageResult></ReceiveMessageResponse>"#))
        }
        "DeleteMessage" => {
            let qname = form.get("QueueName").cloned().or_else(|| form.get("QueueUrl").and_then(|u| u.rsplit('/').next().map(str::to_string))).unwrap_or_default();
            let receipt = get("ReceiptHandle");
            if let Some(q) = st.queues.get_mut(&qname) {
                q.retain(|m| m.receipt != receipt);
            }
            store.save_locked(&st);
            xml_resp(StatusCode::OK, "<DeleteMessageResponse/>".into())
        }
        "DeleteQueue" => {
            let qname = form.get("QueueName").cloned().or_else(|| form.get("QueueUrl").and_then(|u| u.rsplit('/').next().map(str::to_string))).unwrap_or_default();
            st.queues.remove(&qname);
            store.save_locked(&st);
            xml_resp(StatusCode::OK, "<DeleteQueueResponse/>".into())
        }

        // ---- SNS ----
        "CreateTopic" => {
            let name = get("Name");
            st.topics.entry(name.clone()).or_default();
            store.save_locked(&st);
            let arn = format!("arn:aws:sns:{DEFAULT_REGION}:{ACCOUNT_ID}:{name}");
            xml_resp(StatusCode::OK, format!(r#"<CreateTopicResponse><CreateTopicResult><TopicArn>{}</TopicArn></CreateTopicResult></CreateTopicResponse>"#, xml_esc(&arn)))
        }
        "ListTopics" => {
            let items: String = st
                .topics
                .keys()
                .map(|k| format!("<member><TopicArn>arn:aws:sns:{DEFAULT_REGION}:{ACCOUNT_ID}:{}</TopicArn></member>", xml_esc(k)))
                .collect();
            xml_resp(StatusCode::OK, format!(r#"<ListTopicsResponse><ListTopicsResult><Topics>{items}</Topics></ListTopicsResult></ListTopicsResponse>"#))
        }
        "Publish" => {
            let arn = get("TopicArn");
            let topic = arn.rsplit(':').next().unwrap_or("").to_string();
            let msg = get("Message");
            st.topics.entry(topic).or_default().push(msg);
            store.save_locked(&st);
            xml_resp(StatusCode::OK, format!(r#"<PublishResponse><PublishResult><MessageId>{}</MessageId></PublishResult></PublishResponse>"#, Uuid::new_v4()))
        }
        "DeleteTopic" => {
            let arn = get("TopicArn");
            let topic = arn.rsplit(':').next().unwrap_or("");
            st.topics.remove(topic);
            store.save_locked(&st);
            xml_resp(StatusCode::OK, "<DeleteTopicResponse/>".into())
        }

        // ---- SES ----
        "VerifyEmailIdentity" => {
            let email = get("EmailAddress");
            st.ses_identities.insert(email);
            store.save_locked(&st);
            xml_resp(StatusCode::OK, "<VerifyEmailIdentityResponse/>".into())
        }
        "ListIdentities" => {
            let items: String = st.ses_identities.iter().map(|e| format!("<member>{}</member>", xml_esc(e))).collect();
            xml_resp(StatusCode::OK, format!(r#"<ListIdentitiesResponse><ListIdentitiesResult><Identities>{items}</Identities></ListIdentitiesResult></ListIdentitiesResponse>"#))
        }
        "SendEmail" => {
            let id = Uuid::new_v4().to_string();
            let body_txt: String = get("Message.Body.Text.Data").chars().take(160).collect();
            st.sent_emails.push(json!({
                "id": id,
                "from": get("Source"),
                "to": get("Destination.ToAddresses.member.1"),
                "subject": get("Message.Subject.Data"),
                "body": body_txt,
                "at": Utc::now().to_rfc3339()
            }));
            store.save_locked(&st);
            xml_resp(StatusCode::OK, format!(r#"<SendEmailResponse><SendEmailResult><MessageId>{id}</MessageId></SendEmailResult></SendEmailResponse>"#))
        }

        _ => xml_resp(StatusCode::BAD_REQUEST, format!("<Error><Code>InvalidAction</Code><Message>{}</Message></Error>", xml_esc(action))),
    }
}

// ---- 내장 AWS 에뮬레이터 수명주기 관리자 --------------------------------------

struct RunningEmulator {
    endpoint: String,
    shutdown: Option<oneshot::Sender<()>>,
}

pub struct AwsEmulatorManager {
    data_dir: PathBuf,
    running: Mutex<Option<RunningEmulator>>,
}

impl AwsEmulatorManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir, running: Mutex::new(None) }
    }

    /// 지정한 루프백 주소(예: `http://127.0.0.1:4566`)에 내장 AWS 에뮬레이터를 띄운다.
    pub async fn ensure_running(&self, endpoint: &str) -> Result<String, String> {
        let clean = clean_local_aws_endpoint(endpoint)?;
        {
            let guard = self.running.lock().unwrap();
            if let Some(r) = guard.as_ref()
                && r.endpoint == clean
            {
                return Ok(clean);
            }
        }
        let bind_str = clean.trim_start_matches("http://").replace("localhost:", "127.0.0.1:");
        let addr: SocketAddr = bind_str.parse().map_err(|e| format!("에뮬레이터 바인딩 주소 오류: {e}"))?;
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| format!("로컬 AWS 에뮬레이터({bind_str}) 포트를 열지 못했습니다: {e}"))?;
        let store = Arc::new(EmulatorStore::open(self.data_dir.join("aws-emulator"), clean.clone()));
        let app = emulator_router(store);
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });
        {
            let mut guard = self.running.lock().unwrap();
            if let Some(mut prev) = guard.take()
                && let Some(stop) = prev.shutdown.take()
            {
                let _ = stop.send(());
            }
            *guard = Some(RunningEmulator { endpoint: clean.clone(), shutdown: Some(tx) });
        }
        Ok(clean)
    }

    pub fn stop(&self) -> bool {
        let mut guard = self.running.lock().unwrap();
        if let Some(mut prev) = guard.take() {
            if let Some(stop) = prev.shutdown.take() {
                let _ = stop.send(());
            }
            true
        } else {
            false
        }
    }

    pub fn running_endpoint(&self) -> Option<String> {
        self.running.lock().unwrap().as_ref().map(|r| r.endpoint.clone())
    }
}

/// CLI(`feedev-server aws-emulator`) 단독 실행용
pub async fn serve_standalone(bind: String, data_dir: PathBuf) -> anyhow::Result<()> {
    let addr: SocketAddr = bind.parse()?;
    let endpoint = format!("http://{addr}");
    let store = Arc::new(EmulatorStore::open(data_dir, endpoint.clone()));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("FEEDEV 로컬 AWS 에뮬레이터: {endpoint} (/_localstack/health)");
    axum::serve(listener, emulator_router(store)).await?;
    Ok(())
}

// ---- AWS SigV4 서명 (LocalStack · 내장 에뮬레이터 공용) -----------------------

fn hex_digest(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let hashed = Sha256::digest(key);
        k[..32].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

fn sigv4_headers(method: &str, host: &str, path: &str, query: &str, service: &str, region: &str, body: &[u8]) -> Vec<(&'static str, String)> {
    let now = Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let payload_hash = hex_digest(body);
    let canonical_headers = format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_req = format!("{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex_digest(canonical_req.as_bytes()));
    let k_date = hmac_sha256(b"AWS4test", date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let sig_bytes = hmac_sha256(&k_signing, string_to_sign.as_bytes());
    let mut sig = String::with_capacity(64);
    for b in sig_bytes {
        sig.push_str(&format!("{b:02x}"));
    }
    let auth = format!("AWS4-HMAC-SHA256 Credential=test/{scope}, SignedHeaders={signed_headers}, Signature={sig}");
    vec![("x-amz-date", amz_date), ("x-amz-content-sha256", payload_hash), ("authorization", auth)]
}

// ---- 공용 AWS HTTP 클라이언트 & 프로비저너 ------------------------------------

struct AwsClient {
    http: reqwest::Client,
    endpoint: String,
    host: String,
    region: String,
}

impl AwsClient {
    fn new(endpoint: &str, region: &str) -> Result<Self, String> {
        let clean = clean_local_aws_endpoint(endpoint)?;
        let host = clean.trim_start_matches("http://").to_string();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .no_proxy()
            .build()
            .map_err(|e| format!("HTTP 클라이언트 생성 실패: {e}"))?;
        Ok(Self { http, endpoint: clean, host, region: region.to_string() })
    }

    async fn health(&self) -> Option<(String, BTreeMap<String, String>)> {
        let res = self.http.get(format!("{}/_localstack/health", self.endpoint)).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let val: Value = res.json().await.ok()?;
        let mode = if val.get("edition").and_then(Value::as_str) == Some("feedev-builtin") {
            "builtin".to_string()
        } else {
            "localstack".to_string()
        };
        let mut services = BTreeMap::new();
        if let Some(obj) = val.get("services").and_then(Value::as_object) {
            for (k, v) in obj {
                services.insert(k.clone(), v.as_str().unwrap_or("available").to_string());
            }
        }
        Some((mode, services))
    }

    async fn send_raw(&self, method: reqwest::Method, path: &str, query: &str, service: &str, content_type: Option<&str>, target: Option<&str>, body: Vec<u8>) -> Result<(u16, String), String> {
        let url = if query.is_empty() { format!("{}{path}", self.endpoint) } else { format!("{}{path}?{query}", self.endpoint) };
        let sig = sigv4_headers(method.as_str(), &self.host, path, query, service, &self.region, &body);
        let mut req = self.http.request(method, &url);
        for (k, v) in sig {
            req = req.header(k, v);
        }
        if let Some(ct) = content_type {
            req = req.header(header::CONTENT_TYPE, ct);
        }
        if let Some(t) = target {
            req = req.header("x-amz-target", t);
        }
        let res = req.body(body).send().await.map_err(|e| format!("에뮬레이터 요청 실패: {e}"))?;
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        Ok((status, text))
    }

    async fn json_rpc(&self, service: &str, target: &str, payload: Value, json_v10: bool) -> Result<(u16, Value), String> {
        let ct = if json_v10 { "application/x-amz-json-1.0" } else { "application/x-amz-json-1.1" };
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        let (code, text) = self.send_raw(reqwest::Method::POST, "/", "", service, Some(ct), Some(target), body).await?;
        let val = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((code, val))
    }

    async fn query_rpc(&self, service: &str, path: &str, params: &[(&str, &str)]) -> Result<(u16, String), String> {
        let encoded: String = params.iter().map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v))).collect::<Vec<_>>().join("&");
        self.send_raw(reqwest::Method::POST, path, "", service, Some("application/x-www-form-urlencoded"), None, encoded.into_bytes()).await
    }
}

fn xml_tags(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        if let Some(j) = after.find(&close) {
            out.push(after[..j].to_string());
            rest = &after[j + close.len()..];
        } else {
            break;
        }
    }
    out
}

async fn provision_one(client: &AwsClient, r: &LocalAwsResource) -> ProvisionedAwsItem {
    let region = &client.region;
    let ok_or_exists = |code: u16, body: &str| (200..300).contains(&code) || body.contains("AlreadyExists") || body.contains("ResourceExists") || body.contains("BucketAlreadyOwnedByYou") || body.contains("BucketAlreadyExists") || body.contains("ResourceInUseException");
    match r.service.as_str() {
        "s3" => match client.send_raw(reqwest::Method::PUT, &format!("/{}", r.name), "", "s3", None, None, Vec::new()).await {
            Ok((code, body)) if ok_or_exists(code, &body) => ProvisionedAwsItem {
                service: "s3".into(),
                name: r.name.clone(),
                arn_or_url: format!("{}/{}", client.endpoint, r.name),
                status: if (200..300).contains(&code) { "created".into() } else { "exists".into() },
                detail: r.description.clone(),
            },
            Ok((code, body)) => ProvisionedAwsItem { service: "s3".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", body.chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "s3".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "sqs" => match client.query_rpc("sqs", "/", &[("Action", "CreateQueue"), ("QueueName", &r.name)]).await {
            Ok((code, body)) if ok_or_exists(code, &body) => {
                let url = xml_tags(&body, "QueueUrl").into_iter().next().unwrap_or_else(|| format!("{}/{ACCOUNT_ID}/{}", client.endpoint, r.name));
                ProvisionedAwsItem { service: "sqs".into(), name: r.name.clone(), arn_or_url: url, status: "created".into(), detail: r.description.clone() }
            }
            Ok((code, body)) => ProvisionedAwsItem { service: "sqs".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", body.chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "sqs".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "sns" => match client.query_rpc("sns", "/", &[("Action", "CreateTopic"), ("Name", &r.name)]).await {
            Ok((code, body)) if ok_or_exists(code, &body) => {
                let arn = xml_tags(&body, "TopicArn").into_iter().next().unwrap_or_else(|| format!("arn:aws:sns:{region}:{ACCOUNT_ID}:{}", r.name));
                ProvisionedAwsItem { service: "sns".into(), name: r.name.clone(), arn_or_url: arn, status: "created".into(), detail: r.description.clone() }
            }
            Ok((code, body)) => ProvisionedAwsItem { service: "sns".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", body.chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "sns".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "secretsmanager" => {
            let sv = r.config.get("secretString").map(String::as_str).unwrap_or(r#"{"env":"local"}"#);
            match client.json_rpc("secretsmanager", "secretsmanager.CreateSecret", json!({ "Name": r.name, "Description": r.description, "SecretString": sv }), false).await {
                Ok((code, val)) if (200..300).contains(&code) => {
                    let arn = val.get("ARN").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("arn:aws:secretsmanager:{region}:{ACCOUNT_ID}:secret:{}", r.name));
                    ProvisionedAwsItem { service: "secretsmanager".into(), name: r.name.clone(), arn_or_url: arn, status: "created".into(), detail: r.description.clone() }
                }
                Ok((_, val)) if val.to_string().contains("ResourceExists") => {
                    let _ = client.json_rpc("secretsmanager", "secretsmanager.PutSecretValue", json!({ "SecretId": r.name, "SecretString": sv }), false).await;
                    ProvisionedAwsItem { service: "secretsmanager".into(), name: r.name.clone(), arn_or_url: format!("arn:aws:secretsmanager:{region}:{ACCOUNT_ID}:secret:{}", r.name), status: "exists".into(), detail: r.description.clone() }
                }
                Ok((code, val)) => ProvisionedAwsItem { service: "secretsmanager".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
                Err(e) => ProvisionedAwsItem { service: "secretsmanager".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
            }
        }
        "ssm" => {
            let val_s = r.config.get("value").map(String::as_str).unwrap_or("local");
            match client.json_rpc("ssm", "AmazonSSM.PutParameter", json!({ "Name": r.name, "Type": "String", "Value": val_s, "Overwrite": true }), false).await {
                Ok((code, _)) if (200..300).contains(&code) => ProvisionedAwsItem {
                    service: "ssm".into(),
                    name: r.name.clone(),
                    arn_or_url: format!("arn:aws:ssm:{region}:{ACCOUNT_ID}:parameter{}", r.name),
                    status: "created".into(),
                    detail: format!("값: {val_s}"),
                },
                Ok((code, val)) => ProvisionedAwsItem { service: "ssm".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
                Err(e) => ProvisionedAwsItem { service: "ssm".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
            }
        }
        "kms" => match client.json_rpc("kms", "TrentService.CreateKey", json!({ "Description": r.description }), false).await {
            Ok((code, val)) if (200..300).contains(&code) => {
                let arn = val.pointer("/KeyMetadata/Arn").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("arn:aws:kms:{region}:{ACCOUNT_ID}:key/{}", r.name));
                ProvisionedAwsItem { service: "kms".into(), name: r.name.clone(), arn_or_url: arn, status: "created".into(), detail: r.description.clone() }
            }
            Ok((code, val)) => ProvisionedAwsItem { service: "kms".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "kms".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "logs" => match client.json_rpc("logs", "Logs_20140328.CreateLogGroup", json!({ "logGroupName": r.name }), false).await {
            Ok((code, val)) if ok_or_exists(code, &val.to_string()) => ProvisionedAwsItem {
                service: "logs".into(),
                name: r.name.clone(),
                arn_or_url: format!("arn:aws:logs:{region}:{ACCOUNT_ID}:log-group:{}:*", r.name),
                status: if (200..300).contains(&code) { "created".into() } else { "exists".into() },
                detail: r.description.clone(),
            },
            Ok((code, val)) => ProvisionedAwsItem { service: "logs".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "logs".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "events" => match client.json_rpc("events", "AWSEvents.PutRule", json!({ "Name": r.name, "Description": r.description, "EventPattern": r#"{"source":["feedev.local"]}"#, "State": "ENABLED" }), false).await {
            Ok((code, val)) if (200..300).contains(&code) => {
                let arn = val.get("RuleArn").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("arn:aws:events:{region}:{ACCOUNT_ID}:rule/{}", r.name));
                ProvisionedAwsItem { service: "events".into(), name: r.name.clone(), arn_or_url: arn, status: "created".into(), detail: r.description.clone() }
            }
            Ok((code, val)) => ProvisionedAwsItem { service: "events".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "events".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "ecr" => match client.json_rpc("ecr", "AmazonEC2ContainerRegistry_V20150921.CreateRepository", json!({ "repositoryName": r.name }), false).await {
            Ok((code, val)) if ok_or_exists(code, &val.to_string()) => {
                let uri = val.pointer("/repository/repositoryUri").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("127.0.0.1:4566/{}", r.name));
                ProvisionedAwsItem { service: "ecr".into(), name: r.name.clone(), arn_or_url: uri, status: if (200..300).contains(&code) { "created".into() } else { "exists".into() }, detail: r.description.clone() }
            }
            Ok((code, val)) => ProvisionedAwsItem { service: "ecr".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "ecr".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "ses" => match client.query_rpc("ses", "/", &[("Action", "VerifyEmailIdentity"), ("EmailAddress", &r.name)]).await {
            Ok((code, body)) if ok_or_exists(code, &body) => ProvisionedAwsItem { service: "ses".into(), name: r.name.clone(), arn_or_url: r.name.clone(), status: "created".into(), detail: r.description.clone() },
            Ok((code, body)) => ProvisionedAwsItem { service: "ses".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", body.chars().take(120).collect::<String>()) },
            Err(e) => ProvisionedAwsItem { service: "ses".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
        },
        "dynamodb" => {
            let payload = json!({
                "TableName": r.name,
                "AttributeDefinitions": [{ "AttributeName": "pk", "AttributeType": "S" }],
                "KeySchema": [{ "AttributeName": "pk", "KeyType": "HASH" }],
                "BillingMode": "PAY_PER_REQUEST"
            });
            match client.json_rpc("dynamodb", "DynamoDB_20120810.CreateTable", payload, true).await {
                Ok((code, val)) if ok_or_exists(code, &val.to_string()) => ProvisionedAwsItem {
                    service: "dynamodb".into(),
                    name: r.name.clone(),
                    arn_or_url: format!("arn:aws:dynamodb:{region}:{ACCOUNT_ID}:table/{}", r.name),
                    status: if (200..300).contains(&code) { "created".into() } else { "exists".into() },
                    detail: r.description.clone(),
                },
                Ok((code, val)) => ProvisionedAwsItem { service: "dynamodb".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: format!("HTTP {code}: {}", val.to_string().chars().take(120).collect::<String>()) },
                Err(e) => ProvisionedAwsItem { service: "dynamodb".into(), name: r.name.clone(), arn_or_url: String::new(), status: "error".into(), detail: e },
            }
        }
        other => ProvisionedAwsItem { service: other.into(), name: r.name.clone(), arn_or_url: String::new(), status: "exists".into(), detail: r.description.clone() },
    }
}

async fn run_smoke_checks(client: &AwsClient, bundle: &LocalAwsBundle) -> Vec<AwsSmokeCheck> {
    let mut checks = Vec::new();
    // 1. STS GetCallerIdentity
    let sts = client.query_rpc("sts", "/", &[("Action", "GetCallerIdentity"), ("Version", "2011-06-15")]).await;
    checks.push(match sts {
        Ok((code, body)) if (200..300).contains(&code) && body.contains(ACCOUNT_ID) => AwsSmokeCheck { service: "sts".into(), operation: "GetCallerIdentity".into(), passed: true, detail: format!("로컬 계정 {ACCOUNT_ID} 확인") },
        Ok((code, _)) => AwsSmokeCheck { service: "sts".into(), operation: "GetCallerIdentity".into(), passed: false, detail: format!("HTTP {code}") },
        Err(e) => AwsSmokeCheck { service: "sts".into(), operation: "GetCallerIdentity".into(), passed: false, detail: e },
    });

    // 2. S3 PutObject → GetObject → DeleteObject 왕복 검증
    if let Some(bucket) = bundle.resources.iter().find(|r| r.service == "s3").map(|r| r.name.as_str()) {
        let key = ".feedev-smoke.txt";
        let path = format!("/{bucket}/{key}");
        let payload = b"feedev-local-aws-smoke-ok".to_vec();
        let put = client.send_raw(reqwest::Method::PUT, &path, "", "s3", Some("text/plain"), None, payload).await;
        let get = client.send_raw(reqwest::Method::GET, &path, "", "s3", None, None, Vec::new()).await;
        let _ = client.send_raw(reqwest::Method::DELETE, &path, "", "s3", None, None, Vec::new()).await;
        let passed = matches!((&put, &get), (Ok((pc, _)), Ok((gc, gb))) if (200..300).contains(pc) && (200..300).contains(gc) && gb == "feedev-local-aws-smoke-ok");
        checks.push(AwsSmokeCheck {
            service: "s3".into(),
            operation: format!("Put/Get/Delete ({bucket})"),
            passed,
            detail: if passed { "객체 쓰기·읽기·삭제 왕복 검증 통과".into() } else { "S3 객체 왕복 검증 실패".into() },
        });
    }

    // 3. SQS SendMessage → ReceiveMessage 왕복 검증
    if let Some(queue) = bundle.resources.iter().find(|r| r.service == "sqs" && !r.name.ends_with("-dlq")).map(|r| r.name.as_str()) {
        let qpath = format!("/{ACCOUNT_ID}/{queue}");
        let send = client.query_rpc("sqs", &qpath, &[("Action", "SendMessage"), ("MessageBody", "feedev-smoke-msg")]).await;
        let recv = client.query_rpc("sqs", &qpath, &[("Action", "ReceiveMessage"), ("MaxNumberOfMessages", "1")]).await;
        if let Ok((_, ref rbody)) = recv
            && let Some(receipt) = xml_tags(rbody, "ReceiptHandle").into_iter().next()
        {
            let _ = client.query_rpc("sqs", &qpath, &[("Action", "DeleteMessage"), ("ReceiptHandle", &receipt)]).await;
        }
        let passed = matches!((&send, &recv), (Ok((sc, _)), Ok((rc, rb))) if (200..300).contains(sc) && (200..300).contains(rc) && rb.contains("feedev-smoke-msg"));
        checks.push(AwsSmokeCheck {
            service: "sqs".into(),
            operation: format!("Send/Receive ({queue})"),
            passed,
            detail: if passed { "큐 메시지 발행·수신·삭제 왕복 검증 통과".into() } else { "SQS 메시지 왕복 검증 실패".into() },
        });
    }

    // 4. Secrets Manager GetSecretValue 검증
    if let Some(sec) = bundle.resources.iter().find(|r| r.service == "secretsmanager").map(|r| r.name.as_str()) {
        let res = client.json_rpc("secretsmanager", "secretsmanager.GetSecretValue", json!({ "SecretId": sec }), false).await;
        let passed = matches!(&res, Ok((code, val)) if (200..300).contains(code) && val.get("SecretString").and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        checks.push(AwsSmokeCheck {
            service: "secretsmanager".into(),
            operation: format!("GetSecretValue ({sec})"),
            passed,
            detail: if passed { "시크릿 조회 확인 완료".into() } else { "시크릿 조회 실패".into() },
        });
    }
    checks
}

fn rewrite_env_endpoint(env_vars: &BTreeMap<String, String>, default_ep: &str, actual_ep: &str) -> BTreeMap<String, String> {
    env_vars.iter().map(|(k, v)| (k.clone(), v.replace(default_ep, actual_ep))).collect()
}

/// 로컬 AWS 에뮬레이터(LocalStack 또는 내장 에뮬레이터)에 설계 기반 리소스 전체를 프로비저닝하고 스모크 검증한다.
pub async fn provision_local_aws(manager: &AwsEmulatorManager, endpoint: &str, bundle: &LocalAwsBundle, use_builtin: bool) -> Result<LocalAwsStatus, String> {
    let clean = clean_local_aws_endpoint(endpoint)?;
    let client = AwsClient::new(&clean, &bundle.region)?;
    let health = match client.health().await {
        Some(h) => h,
        None if use_builtin => {
            manager.ensure_running(&clean).await?;
            let mut found = None;
            for _ in 0..20 {
                if let Some(h) = client.health().await {
                    found = Some(h);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            found.ok_or_else(|| format!("내장 AWS 에뮬레이터({clean}) 헬스체크에 응답하지 않았습니다"))?
        }
        None => {
            return Err(format!("AWS 에뮬레이터({clean})에 연결할 수 없습니다. LocalStack 을 띄우거나 [내장 에뮬레이터 자동 시작]을 켜십시오"));
        }
    };
    let (mode, services) = health;
    let mut provisioned = Vec::with_capacity(bundle.resources.len());
    for res in &bundle.resources {
        provisioned.push(provision_one(&client, res).await);
    }
    let smoke_checks = run_smoke_checks(&client, bundle).await;
    let ok_cnt = provisioned.iter().filter(|p| p.status != "error").count();
    let smoke_ok = smoke_checks.iter().filter(|s| s.passed).count();
    let healthy = ok_cnt == provisioned.len() && smoke_ok == smoke_checks.len();
    let mode_kr = if mode == "builtin" { "내장 AWS 에뮬레이터" } else { "LocalStack" };
    let summary = format!("{mode_kr}({clean}) 프로비저닝 완료: 리소스 {ok_cnt}/{} · 스모크 검증 {smoke_ok}/{}", provisioned.len(), smoke_checks.len());
    Ok(LocalAwsStatus {
        running: true,
        mode,
        endpoint: clean.clone(),
        region: bundle.region.clone(),
        healthy,
        services,
        provisioned,
        smoke_checks,
        env_vars: rewrite_env_endpoint(&bundle.env_vars, &bundle.endpoint, &clean),
        summary,
        updated_at: Utc::now().to_rfc3339(),
    })
}

/// 현재 실행 중인 로컬 AWS 에뮬레이터 상태와 실제 생성된 리소스를 조회한다.
pub async fn inspect_local_aws(_manager: &AwsEmulatorManager, endpoint: &str, bundle: &LocalAwsBundle) -> Result<LocalAwsStatus, String> {
    let clean = clean_local_aws_endpoint(endpoint)?;
    let client = AwsClient::new(&clean, &bundle.region)?;
    let Some((mode, services)) = client.health().await else {
        return Ok(LocalAwsStatus {
            running: false,
            mode: "stopped".into(),
            endpoint: clean.clone(),
            region: bundle.region.clone(),
            healthy: false,
            services: BTreeMap::new(),
            provisioned: Vec::new(),
            smoke_checks: Vec::new(),
            env_vars: rewrite_env_endpoint(&bundle.env_vars, &bundle.endpoint, &clean),
            summary: format!("로컬 AWS 에뮬레이터({clean})가 아직 실행 중이 아닙니다"),
            updated_at: Utc::now().to_rfc3339(),
        });
    };

    // 실제 에뮬레이터에 생성돼 있는 리소스 목록을 AWS List API 로 수집
    let s3_live: BTreeSet<String> = client.send_raw(reqwest::Method::GET, "/", "", "s3", None, None, Vec::new()).await.ok().map(|(_, b)| xml_tags(&b, "Name").into_iter().collect()).unwrap_or_default();
    let sqs_live: BTreeSet<String> = client.query_rpc("sqs", "/", &[("Action", "ListQueues")]).await.ok().map(|(_, b)| xml_tags(&b, "QueueUrl").into_iter().filter_map(|u| u.rsplit('/').next().map(str::to_string)).collect()).unwrap_or_default();
    let sns_live: BTreeSet<String> = client.query_rpc("sns", "/", &[("Action", "ListTopics")]).await.ok().map(|(_, b)| xml_tags(&b, "TopicArn").into_iter().filter_map(|a| a.rsplit(':').next().map(str::to_string)).collect()).unwrap_or_default();
    let ses_live: BTreeSet<String> = client.query_rpc("ses", "/", &[("Action", "ListIdentities")]).await.ok().map(|(_, b)| xml_tags(&b, "member").into_iter().collect()).unwrap_or_default();
    let sec_live: BTreeSet<String> = client.json_rpc("secretsmanager", "secretsmanager.ListSecrets", json!({}), false).await.ok().and_then(|(_, v)| v.get("SecretList").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("Name").and_then(Value::as_str).map(str::to_string)).collect())).unwrap_or_default();
    let ssm_live: BTreeSet<String> = client.json_rpc("ssm", "AmazonSSM.GetParametersByPath", json!({ "Path": "/" }), false).await.ok().and_then(|(_, v)| v.get("Parameters").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("Name").and_then(Value::as_str).map(str::to_string)).collect())).unwrap_or_default();
    let log_live: BTreeSet<String> = client.json_rpc("logs", "Logs_20140328.DescribeLogGroups", json!({}), false).await.ok().and_then(|(_, v)| v.get("logGroups").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("logGroupName").and_then(Value::as_str).map(str::to_string)).collect())).unwrap_or_default();
    let ev_live: BTreeSet<String> = client.json_rpc("events", "AWSEvents.ListRules", json!({}), false).await.ok().and_then(|(_, v)| v.get("Rules").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("Name").and_then(Value::as_str).map(str::to_string)).collect())).unwrap_or_default();
    let ecr_live: BTreeSet<String> = client.json_rpc("ecr", "AmazonEC2ContainerRegistry_V20150921.DescribeRepositories", json!({}), false).await.ok().and_then(|(_, v)| v.get("repositories").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("repositoryName").and_then(Value::as_str).map(str::to_string)).collect())).unwrap_or_default();
    let ddb_live: BTreeSet<String> = client.json_rpc("dynamodb", "DynamoDB_20120810.ListTables", json!({}), true).await.ok().and_then(|(_, v)| v.get("TableNames").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())).unwrap_or_default();
    let kms_count: usize = client.json_rpc("kms", "TrentService.ListKeys", json!({}), false).await.ok().and_then(|(_, v)| v.get("Keys").and_then(Value::as_array).map(|a| a.len())).unwrap_or(0);

    let mut provisioned = Vec::with_capacity(bundle.resources.len());
    for r in &bundle.resources {
        let present = match r.service.as_str() {
            "s3" => s3_live.contains(&r.name),
            "sqs" => sqs_live.contains(&r.name),
            "sns" => sns_live.contains(&r.name),
            "ses" => ses_live.contains(&r.name),
            "secretsmanager" => sec_live.contains(&r.name),
            "ssm" => ssm_live.contains(&r.name),
            "logs" => log_live.contains(&r.name),
            "events" => ev_live.contains(&r.name),
            "ecr" => ecr_live.contains(&r.name),
            "dynamodb" => ddb_live.contains(&r.name),
            "kms" => kms_count > 0,
            _ => false,
        };
        provisioned.push(ProvisionedAwsItem {
            service: r.service.clone(),
            name: r.name.clone(),
            arn_or_url: if r.service == "s3" {
                format!("{clean}/{}", r.name)
            } else if r.service == "sqs" {
                format!("{clean}/{ACCOUNT_ID}/{}", r.name)
            } else {
                format!("arn:aws:{}:{}:{ACCOUNT_ID}:{}", r.service, bundle.region, r.name)
            },
            status: if present { "ready".into() } else { "missing".into() },
            detail: r.description.clone(),
        });
    }
    let ready_cnt = provisioned.iter().filter(|p| p.status == "ready").count();
    let mode_kr = if mode == "builtin" { "내장 AWS 에뮬레이터" } else { "LocalStack" };
    Ok(LocalAwsStatus {
        running: true,
        mode,
        endpoint: clean.clone(),
        region: bundle.region.clone(),
        healthy: ready_cnt == provisioned.len(),
        services,
        provisioned,
        smoke_checks: Vec::new(),
        env_vars: rewrite_env_endpoint(&bundle.env_vars, &bundle.endpoint, &clean),
        summary: format!("{mode_kr}({clean}) 실행 중: 리소스 {ready_cnt}/{} 준비됨", bundle.resources.len()),
        updated_at: Utc::now().to_rfc3339(),
    })
}

/// 로컬 AWS 에뮬레이터에 생성된 리소스를 정리하고, 요청 시 내장 에뮬레이터를 중지한다.
pub async fn destroy_local_aws(manager: &AwsEmulatorManager, endpoint: &str, bundle: &LocalAwsBundle, stop_emulator: bool) -> Result<LocalAwsStatus, String> {
    let clean = clean_local_aws_endpoint(endpoint)?;
    let client = AwsClient::new(&clean, &bundle.region)?;
    if let Some((mode, _)) = client.health().await {
        if mode == "builtin" {
            let _ = client.http.post(format!("{clean}/_feedev/reset")).send().await;
        } else {
            for r in &bundle.resources {
                match r.service.as_str() {
                    "s3" => {
                        let _ = client.send_raw(reqwest::Method::DELETE, &format!("/{}", r.name), "", "s3", None, None, Vec::new()).await;
                    }
                    "sqs" => {
                        let _ = client.query_rpc("sqs", &format!("/{ACCOUNT_ID}/{}", r.name), &[("Action", "DeleteQueue")]).await;
                    }
                    "sns" => {
                        let arn = format!("arn:aws:sns:{}:{ACCOUNT_ID}:{}", bundle.region, r.name);
                        let _ = client.query_rpc("sns", "/", &[("Action", "DeleteTopic"), ("TopicArn", &arn)]).await;
                    }
                    "secretsmanager" => {
                        let _ = client.json_rpc("secretsmanager", "secretsmanager.DeleteSecret", json!({ "SecretId": r.name, "ForceDeleteWithoutRecovery": true }), false).await;
                    }
                    "ssm" => {
                        let _ = client.json_rpc("ssm", "AmazonSSM.DeleteParameter", json!({ "Name": r.name }), false).await;
                    }
                    "logs" => {
                        let _ = client.json_rpc("logs", "Logs_20140328.DeleteLogGroup", json!({ "logGroupName": r.name }), false).await;
                    }
                    "events" => {
                        let _ = client.json_rpc("events", "AWSEvents.DeleteRule", json!({ "Name": r.name }), false).await;
                    }
                    "ecr" => {
                        let _ = client.json_rpc("ecr", "AmazonEC2ContainerRegistry_V20150921.DeleteRepository", json!({ "repositoryName": r.name, "force": true }), false).await;
                    }
                    "dynamodb" => {
                        let _ = client.json_rpc("dynamodb", "DynamoDB_20120810.DeleteTable", json!({ "TableName": r.name }), true).await;
                    }
                    _ => {}
                }
            }
        }
    }
    let stopped = if stop_emulator && manager.running_endpoint().as_deref() == Some(clean.as_str()) {
        manager.stop()
    } else {
        false
    };
    if stopped {
        return Ok(LocalAwsStatus {
            running: false,
            mode: "stopped".into(),
            endpoint: clean.clone(),
            region: bundle.region.clone(),
            healthy: false,
            services: BTreeMap::new(),
            provisioned: Vec::new(),
            smoke_checks: Vec::new(),
            env_vars: rewrite_env_endpoint(&bundle.env_vars, &bundle.endpoint, &clean),
            summary: format!("로컬 AWS 리소스를 정리하고 내장 에뮬레이터({clean})를 중지했습니다"),
            updated_at: Utc::now().to_rfc3339(),
        });
    }
    let mut st = inspect_local_aws(manager, &clean, bundle).await?;
    st.summary = format!("로컬 AWS 에뮬레이터({clean}) 리소스 정리 완료");
    Ok(st)
}

/// 실행 중인 로컬 AWS 에뮬레이터의 내부 데이터(S3 오브젝트 · SQS 메시지 · SES 개발 메일 · CloudWatch 로그 · SSM 파라미터)를 조회한다.
pub async fn snapshot_local_aws(endpoint: &str, bundle: &LocalAwsBundle) -> Result<LocalAwsInspectorSnapshot, String> {
    let clean = clean_local_aws_endpoint(endpoint)?;
    let client = AwsClient::new(&clean, &bundle.region)?;
    let Some((mode, _)) = client.health().await else {
        return Ok(LocalAwsInspectorSnapshot {
            running: false,
            mode: "stopped".into(),
            endpoint: clean,
            summary: "로컬 AWS 에뮬레이터가 실행 중이 아닙니다. 먼저 인프라를 생성·적용하십시오.".into(),
            ..Default::default()
        });
    };

    if mode == "builtin" {
        let resp = client
            .http
            .get(format!("{clean}/_feedev/state"))
            .send()
            .await
            .map_err(|e| format!("에뮬레이터 상태를 읽지 못했습니다: {e}"))?;
        let raw: Value = resp.json().await.map_err(|e| format!("에뮬레이터 상태 JSON 파싱 실패: {e}"))?;
        let buckets: Vec<AwsBucketSnapshot> = raw
            .get("buckets")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|b| AwsBucketSnapshot {
                        name: b.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        object_count: b.get("objects").and_then(Value::as_u64).unwrap_or(0) as usize,
                        sample_keys: b
                            .get("sampleKeys")
                            .and_then(Value::as_array)
                            .map(|xs| xs.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let queues: Vec<AwsQueueSnapshot> = raw
            .get("queues")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|q| AwsQueueSnapshot {
                        name: q.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        message_count: q.get("messages").and_then(Value::as_u64).unwrap_or(0) as usize,
                        sample_bodies: q
                            .get("sampleBodies")
                            .and_then(Value::as_array)
                            .map(|xs| xs.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let topics: Vec<String> = raw
            .get("topics")
            .and_then(Value::as_array)
            .map(|xs| xs.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let secrets: Vec<AwsSecretSnapshot> = raw
            .get("secretMeta")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|s| AwsSecretSnapshot {
                        name: s.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        description: s.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                        has_value: s.get("hasValue").and_then(Value::as_bool).unwrap_or(true),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let parameters: Vec<AwsParamSnapshot> = raw
            .get("parameterItems")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|p| AwsParamSnapshot {
                        name: p.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        value: p.get("value").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let log_groups: Vec<AwsLogGroupSnapshot> = raw
            .get("logGroupItems")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|g| AwsLogGroupSnapshot {
                        name: g.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        event_count: g.get("events").and_then(Value::as_u64).unwrap_or(0) as usize,
                        recent_events: g
                            .get("recent")
                            .and_then(Value::as_array)
                            .map(|xs| xs.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sent_emails: Vec<AwsEmailSnapshot> = raw
            .get("sentEmailItems")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|m| AwsEmailSnapshot {
                        from: m.get("from").and_then(Value::as_str).unwrap_or("").to_string(),
                        to: m.get("to").and_then(Value::as_str).unwrap_or("").to_string(),
                        subject: m.get("subject").and_then(Value::as_str).unwrap_or("").to_string(),
                        body_preview: m.get("body").and_then(Value::as_str).unwrap_or("").to_string(),
                        sent_at: m.get("at").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut dynamodb_tables = BTreeMap::new();
        if let Some(arr) = raw.get("dynamodbTables").and_then(Value::as_array) {
            for t in arr {
                if let Some(n) = t.get("name").and_then(Value::as_str) {
                    dynamodb_tables.insert(n.to_string(), t.get("items").and_then(Value::as_u64).unwrap_or(0) as usize);
                }
            }
        }
        let total_objs: usize = buckets.iter().map(|b| b.object_count).sum();
        let total_msgs: usize = queues.iter().map(|q| q.message_count).sum();
        let total_logs: usize = log_groups.iter().map(|g| g.event_count).sum();
        let summary = format!(
            "S3 버킷 {}개(객체 {}건) · SQS 큐 {}개(메시지 {}건) · SES 메일 {}건 · 로그 {}건 · 시크릿 {}개",
            buckets.len(),
            total_objs,
            queues.len(),
            total_msgs,
            sent_emails.len(),
            total_logs,
            secrets.len()
        );
        return Ok(LocalAwsInspectorSnapshot {
            running: true,
            mode,
            endpoint: clean,
            buckets,
            queues,
            topics,
            secrets,
            parameters,
            log_groups,
            sent_emails,
            dynamodb_tables,
            summary,
        });
    }

    // 외부 LocalStack 일 경우 표준 AWS List API 로 버킷·오브젝트·큐·로그 조회
    let mut buckets = Vec::new();
    if let Ok((st, txt)) = client.send_raw(reqwest::Method::GET, "/", "", "s3", None, None, Vec::new()).await
        && (200..300).contains(&st)
    {
        for name in xml_tags(&txt, "Name") {
            let mut sample_keys = Vec::new();
            if let Ok((os, otxt)) = client.send_raw(reqwest::Method::GET, &format!("/{name}"), "", "s3", None, None, Vec::new()).await
                && (200..300).contains(&os)
            {
                sample_keys = xml_tags(&otxt, "Key").into_iter().take(12).collect();
            }
            buckets.push(AwsBucketSnapshot { name, object_count: sample_keys.len(), sample_keys });
        }
    }
    let mut queues = Vec::new();
    if let Ok((st, txt)) = client.query_rpc("sqs", "/", &[("Action", "ListQueues")]).await
        && (200..300).contains(&st)
    {
        for url in xml_tags(&txt, "QueueUrl") {
            let name = url.rsplit('/').next().unwrap_or(&url).to_string();
            queues.push(AwsQueueSnapshot { name, message_count: 0, sample_bodies: Vec::new() });
        }
    }
    let mut log_groups = Vec::new();
    if let Ok((st, v)) = client.json_rpc("logs", "Logs_20140328.DescribeLogGroups", json!({}), false).await
        && (200..300).contains(&st)
        && let Some(arr) = v.get("logGroups").and_then(Value::as_array)
    {
        for g in arr {
            if let Some(n) = g.get("logGroupName").and_then(Value::as_str) {
                log_groups.push(AwsLogGroupSnapshot { name: n.to_string(), event_count: 0, recent_events: Vec::new() });
            }
        }
    }
    let summary = format!("LocalStack({clean}) 조회: S3 버킷 {}개 · SQS 큐 {}개 · 로그 그룹 {}개", buckets.len(), queues.len(), log_groups.len());
    Ok(LocalAwsInspectorSnapshot {
        running: true,
        mode,
        endpoint: clean,
        buckets,
        queues,
        topics: Vec::new(),
        secrets: Vec::new(),
        parameters: Vec::new(),
        log_groups,
        sent_emails: Vec::new(),
        dynamodb_tables: BTreeMap::new(),
        summary,
    })
}

/// 라이브 AWS 에뮬레이터에 실제 SigV4 테스트 이벤트(S3 업로드 · SQS 메시지 · SES 개발 메일 · CloudWatch 로그)를 발생시키고 최신 스냅샷을 돌려준다.
pub async fn fire_local_aws_test_event(endpoint: &str, bundle: &LocalAwsBundle, kind: &str, payload: &str) -> Result<LocalAwsInspectorSnapshot, String> {
    let clean = clean_local_aws_endpoint(endpoint)?;
    let client = AwsClient::new(&clean, &bundle.region)?;
    if client.health().await.is_none() {
        return Err("로컬 AWS 에뮬레이터가 실행 중이 아닙니다. 먼저 [로컬 AWS 인프라 생성·적용]을 실행하십시오.".into());
    }
    let msg = if payload.trim().is_empty() {
        format!("FEEDEV 로컬 인프라 테스트 이벤트 ({})", Utc::now().format("%H:%M:%S"))
    } else {
        payload.trim().chars().take(400).collect()
    };
    let k = kind.trim().to_ascii_lowercase();
    let run_all = k.is_empty() || k == "all";

    if run_all || k == "s3" {
        if let Some(bucket) = bundle.resources.iter().find(|r| r.service == "s3").map(|r| r.name.as_str()) {
            let key = format!("samples/demo-{}.json", Utc::now().timestamp_millis());
            let body = json!({ "source": "feedev-playground", "message": msg, "createdAt": Utc::now().to_rfc3339() }).to_string();
            let (st, txt) = client.send_raw(reqwest::Method::PUT, &format!("/{bucket}/{key}"), "", "s3", Some("application/json"), None, body.into_bytes()).await?;
            if !(200..300).contains(&st) {
                return Err(format!("S3 테스트 업로드 실패 ({st}): {txt}"));
            }
        } else if !run_all {
            return Err("이 프로젝트에 프로비저닝된 S3 버킷이 없습니다".into());
        }
    }

    if run_all || k == "sqs" {
        if let Some(queue) = bundle.resources.iter().find(|r| r.service == "sqs").map(|r| r.name.as_str()) {
            let body = json!({ "event": "feedev.test", "payload": msg, "at": Utc::now().to_rfc3339() }).to_string();
            let (st, txt) = client
                .query_rpc("sqs", &format!("/{ACCOUNT_ID}/{queue}"), &[("Action", "SendMessage"), ("MessageBody", &body)])
                .await?;
            if !(200..300).contains(&st) {
                return Err(format!("SQS 테스트 메시지 발송 실패 ({st}): {txt}"));
            }
        } else if !run_all {
            return Err("이 프로젝트에 프로비저닝된 SQS 큐가 없습니다".into());
        }
    }

    if run_all || k == "ses" {
        let sender = bundle
            .resources
            .iter()
            .find(|r| r.service == "ses")
            .map(|r| r.name.as_str())
            .unwrap_or("noreply@demo.local");
        let (st, txt) = client
            .query_rpc(
                "ses",
                "/",
                &[
                    ("Action", "SendEmail"),
                    ("Source", sender),
                    ("Destination.ToAddresses.member.1", "dev-inbox@demo.local"),
                    ("Message.Subject.Data", "[FEEDEV 로컬] 테스트 알림 메일"),
                    ("Message.Body.Text.Data", &msg),
                ],
            )
            .await?;
        if !(200..300).contains(&st) {
            return Err(format!("SES 테스트 메일 발송 실패 ({st}): {txt}"));
        }
    }

    if run_all || k == "logs" {
        if let Some(lg) = bundle.resources.iter().find(|r| r.service == "logs").map(|r| r.name.as_str()) {
            let (st, val) = client
                .json_rpc(
                    "logs",
                    "Logs_20140328.PutLogEvents",
                    json!({
                        "logGroupName": lg,
                        "logStreamName": "local-dev",
                        "logEvents": [{ "timestamp": Utc::now().timestamp_millis(), "message": format!("[INFO] {msg}") }]
                    }),
                    false,
                )
                .await?;
            if !(200..300).contains(&st) {
                return Err(format!("CloudWatch Logs 테스트 기록 실패 ({st}): {val}"));
            }
        } else if !run_all {
            return Err("이 프로젝트에 프로비저닝된 CloudWatch Logs 그룹이 없습니다".into());
        }
    }

    snapshot_local_aws(&clean, bundle).await
}

#[cfg(test)]
mod tests {
    use feedev_core::design::infra;
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn builtin_emulator_provisions_inspects_smokes_and_destroys_full_stack() {
        let tmp = std::env::temp_dir().join(format!("feedev-aws-em-{}", Uuid::new_v4()));
        let mgr = AwsEmulatorManager::new(tmp.clone());

        // 빈 포트를 잠깐 확보해 충돌 없이 내장 에뮬레이터 기동
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let ep = format!("http://127.0.0.1:{port}");

        let model = json!({
            "meta": { "project": "OrderHub" },
            "services": [{ "id": "core-api", "label": "주문 API" }],
            "resources": [
                { "id": "rds", "label": "PostgreSQL", "group": "데이터" },
                { "id": "s3", "label": "문서 저장소", "group": "데이터" },
                { "id": "sqs", "label": "정산 큐", "group": "연계" },
                { "id": "ses", "label": "메일 발송", "group": "연계" },
                { "id": "events", "label": "도메인 이벤트", "group": "연계" }
            ],
            "settings": [{ "key": "retry.max", "value": "3" }]
        });
        let infra_bundle = infra::generate_bundle_from_model(&model);
        let la = &infra_bundle.local_aws;

        // 1. 아직 안 뜬 상태 점검
        let before = inspect_local_aws(&mgr, &ep, la).await.unwrap();
        assert!(!before.running && before.mode == "stopped");

        // 2. 자동 기동 + 전체 AWS 리소스 프로비저닝 + S3/SQS/Secrets/STS 스모크 검증
        let applied = provision_local_aws(&mgr, &ep, la, true).await.unwrap();
        assert!(applied.running && applied.mode == "builtin" && applied.healthy, "{applied:?}");
        assert!(applied.provisioned.iter().all(|p| p.status != "error"), "{:?}", applied.provisioned);
        assert!(applied.smoke_checks.len() >= 4 && applied.smoke_checks.iter().all(|s| s.passed), "{:?}", applied.smoke_checks);

        // 3. 실제 List API 로 모든 리소스 존재 확인
        let live = inspect_local_aws(&mgr, &ep, la).await.unwrap();
        assert!(live.running && live.healthy && live.provisioned.iter().all(|p| p.status == "ready"), "{:?}", live.provisioned);

        // 3.5 라이브 테스트 이벤트(S3·SQS·SES·Logs) 발행 및 내부 데이터 탐색기 스냅샷 확인
        let snap = fire_local_aws_test_event(&ep, la, "all", "주문 이벤트 점검").await.unwrap();
        assert!(snap.running && snap.mode == "builtin");
        assert!(snap.buckets.iter().any(|b| b.object_count >= 1), "{snap:?}");
        assert!(snap.queues.iter().any(|q| q.message_count >= 1), "{snap:?}");
        assert!(!snap.sent_emails.is_empty(), "{snap:?}");
        assert!(snap.log_groups.iter().any(|g| g.event_count >= 1), "{snap:?}");

        // 4. 리소스 정리 + 내장 에뮬레이터 중지
        let destroyed = destroy_local_aws(&mgr, &ep, la, true).await.unwrap();
        assert!(!destroyed.running && destroyed.mode == "stopped");

        let _ = fs::remove_dir_all(tmp);
    }
}
