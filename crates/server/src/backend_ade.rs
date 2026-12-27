//! 백엔드 · API X-Ray 모드 전용 서버 API:
//!   1. `GET  /p/{slug}/api/versions/{version}/backend` — 화면↔API↔엔티티 매핑, OpenAPI 3.1, DDL, 권한 매트릭스, 예시 페이로드 번들
//!   2. `PATCH /p/{slug}/api/backend/contract`          — 작업본(`design/model.json`) API 입출력 계약 · 데이터 엔티티 실시간 편집 및 정합성 검증
//!   3. `POST /p/{slug}/api/backend/simulate`           — 계약 기반 Mock 시뮬레이션 및 로컬 백엔드(`127.0.0.1`) 실호출 · 실시간 Contract Drift 진단
//!   4. `POST /p/{slug}/api/backend/equivalence`        — 동작 비교: 같은 요청을 AS-IS(기존 시스템)·TO-BE(새 시스템) 두 루프백 서버에 나란히 보내 응답끼리 견주고 저장
//!      `GET  /p/{slug}/api/backend/equivalence`        — 저장한 동작 비교 결과(그 버전, API 마다 가장 최근). 웹 실행 칸이 다시 보인다
//!      `DELETE /p/{slug}/api/backend/equivalence`      — 저장한 동작 비교 기록 지우기(그 버전 모두, 또는 한 API)
//!      `GET  /api/projects/{slug}/equivalence`         — 동작 비교 요약(가장 최근 버전, API 마다 가장 최근 결과). 이름 대조 이관률과 따로 센다

mod fields;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    net::SocketAddr,
    path::Path as FsPath,
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
};
use chrono::{DateTime, Utc};
use feedev_core::{
    EquivalenceItem, EquivalenceSummary,
    design::{check, figures, json_edit, spec},
    perm,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    review::Rv,
    state::{AppState, AuthUser, Config, ProjectCtx, Shared, project_ctx},
    web::rv_of,
};

/// 설계 작업 권한이 없어 실호출을 못 할 때
const LIVE_NEEDS_WORK: &str = "로컬 백엔드 실호출은 설계 작업 권한이 있어야 합니다";
/// 공유 서버라 실호출이 꺼져 있을 때(화면 안내)
const LIVE_OFF_ON_SHARED: &str = "이 서버는 다른 컴퓨터에서도 접속되도록 떠 있어 로컬 백엔드 실호출이 꺼져 있습니다(서버 관리자가 --allow-live-backend 로 켤 수 있음)";
/// 실호출 응답 본문을 읽는 한도. 넘으면 그 뒤는 받지 않고 연결을 끊는다
const LIVE_BODY_LIMIT: usize = 256 * 1024;
/// JSON 이 아니거나 잘린 실호출 응답을 화면에 돌려줄 때의 글자 수 한도(앞부분만)
const RESPONSE_TEXT_LIMIT: usize = 16 * 1024;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct BackendViewQuery {
    pub view: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElementApiBinding {
    pub element_id: String,
    pub element_label: String,
    pub element_type: String,
    pub action_id: String,
    pub action_label: String,
    pub interface_id: String,
    pub method: String,
    pub path: String,
}

/// 화면에서 API 로 받아 온 데이터가 보이는 요소(데이터 영역)나, 쓰기 API 로 보내는 값을 넣는 요소(보내는 값 영역).
/// 그 API 를 부르는 요소(호출 영역)는 `ElementApiBinding` 이다. 스스로 조회해 보이는 목록·표시·카드는 두 쪽에 모두 든다
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DataElementBinding {
    pub element_id: String,
    pub element_label: String,
    pub element_type: String,
    pub interface_id: String,
    /// 그 데이터를 가져오는 동작(같은 API 를 여러 동작이 부르면 근거를 준 동작)
    pub action_id: String,
    /// `data`(받아 온 데이터가 보이는 곳) · `input`(GET 이 아닌 API 로 보내는 값을 넣는 입력·선택)
    pub role: String,
    /// `explicit`(요소의 `data` 칸에 적음) · `caller`(그 조회를 부르는 목록·표시·카드 자신) · `function`(같은 기능) ·
    /// `result`(동작의 결과 글에 요소 이름이 듦) · `list`(결과가 목록이고 화면의 목록 요소가 하나). `explicit` 말고는 짐작이다
    pub basis: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBackendBinding {
    pub screen_id: String,
    pub screen_title: String,
    pub on_load_action: String,
    pub on_load_interface: String,
    pub interfaces: Vec<String>,
    pub entities: Vec<String>,
    pub system_actions: Vec<String>,
    pub elements: Vec<ElementApiBinding>,
    /// 이 화면이 부르는 API 마다 그 데이터가 보이는(보내는 값을 넣는) 요소. 원본의 요소 순서. 이 칸을 모르는 옛 화면은 읽지 않는다
    #[serde(default)]
    pub data_elements: Vec<DataElementBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractDriftReport {
    pub checked: bool,
    pub passed: bool,
    pub expected_status: u16,
    pub actual_status: u16,
    pub matched_fields: Vec<String>,
    pub missing_fields: Vec<String>,
    /// 응답에 있으나 계약에 없는 필드(본문에 나온 순서). 목록 원소 필드는 `item.필드`
    pub undeclared_fields: Vec<String>,
    /// 미선언 필드마다 실제 값으로 짐작한 계약 타입(1-클릭 계약 등록에 쓴다)
    pub undeclared_types: BTreeMap<String, String>,
    pub type_mismatches: Vec<String>,
    pub summary: String,
    /// 계약 이름과 표기만 다른 응답 필드(`total_amount` ↔ `totalAmount`). 짝지은 응답 이름은 미선언 필드에서 뺀다
    /// (1-클릭 등록으로 두 이름이 함께 계약에 남지 않게). 필수 필드면 누락 대신 여기에 들고 실패로 본다
    pub name_variants: Vec<NameVariant>,
    /// 응답에 없는 선택 필드(계약이 필수로 적지 않은 것). 판정에 넣지 않고 정보로만 알린다
    pub optional_missing: Vec<String>,
    /// 통과·실패와 따로 알리는 경고(성공 상태가 계약과 다름, 선택 필드의 이름 표기 차이)
    pub warnings: Vec<String>,
}

/// 표기만 다른 이름 한 쌍
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NameVariant {
    /// 계약에 적힌 이름(`item.total_amount`)
    pub declared: String,
    /// 응답에 온 이름(`item.totalAmount`)
    pub actual: String,
    pub required: bool,
    /// 응답 값으로 짐작한 타입
    pub actual_type: String,
}

/// 이름을 표기와 상관없이 견줄 꼴: 글자·숫자만 남겨 소문자로(`total_amount`·`totalAmount`·`Total-Amount` → `totalamount`)
fn loose_name(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn strs<'a>(v: &'a Value, key: &str) -> Vec<&'a str> {
    list(v, key).iter().filter_map(Value::as_str).collect()
}

/// 인터페이스에 연결된 엔티티 번호를 찾는다(명시적 `entities` 우선, 없으면 경로·테이블명 매칭)
pub fn infer_entities_for_interface(iface: &Value, entities: &[Value]) -> Vec<String> {
    let explicit: Vec<String> = strs(iface, "entities")
        .into_iter()
        .filter(|eid| entities.iter().any(|e| s(e, "id") == *eid))
        .map(str::to_string)
        .collect();
    if !explicit.is_empty() {
        return explicit;
    }
    let path = s(iface, "path");
    let segs: Vec<String> = path
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "api" && *seg != "v1" && *seg != "v2" && !seg.starts_with(':') && !seg.starts_with('{'))
        .map(|seg| seg.to_ascii_lowercase().trim_end_matches('s').to_string())
        .filter(|seg| !seg.is_empty())
        .collect();
    let mut matched: Vec<String> = entities
        .iter()
        .filter(|ent| {
            let tbl = s(ent, "table").to_ascii_lowercase();
            let nm = s(ent, "name").to_ascii_lowercase();
            let stem = tbl.trim_end_matches('s');
            segs.iter().any(|sg| sg == stem || sg == &tbl || sg == &nm)
        })
        .map(|ent| s(ent, "id").to_string())
        .filter(|id| !id.is_empty())
        .collect();
    if matched.is_empty() && entities.len() == 1 {
        let only = s(&entities[0], "id");
        if !only.is_empty() {
            matched.push(only.to_string());
        }
    }
    matched
}

/// 필드 이름과 타입에서 개인정보 없는 현실적인 예시 값을 합성한다(`AGENTS.md` 2-1절 준수)
fn sample_value_for_field(name: &str, ty: &str, idx: usize) -> Value {
    let low = name.to_ascii_lowercase();
    match contract_type(ty).as_str() {
        "int" | "integer" | "i32" | "i64" | "bigint" | "smallint" => {
            if low.contains("limit") || low.contains("size") {
                json!(20)
            } else if low.contains("offset") || low.contains("page") {
                json!(0)
            } else if low.contains("count") || low.contains("total") {
                json!(3)
            } else if low.contains("price") || low.contains("amount") {
                json!(15000)
            } else {
                json!(idx + 1)
            }
        }
        "number" | "float" | "double" | "decimal" | "numeric" => json!(98.5),
        "bool" | "boolean" => json!(idx == 0),
        "uuid" => json!(format!("00000000-0000-4000-8000-{:012}", idx + 1)),
        "date" => json!("2026-11-28"),
        "datetime" | "timestamp" | "timestamptz" => json!("2026-11-28T09:00:00Z"),
        "email" => json!(format!("user{}@demo.example", idx + 1)),
        "array" | "list" | "string[]" => {
            if low.contains("tag") {
                json!(["설계검토", "백엔드API"])
            } else {
                json!(["예시항목-1", "예시항목-2"])
            }
        }
        "object" | "json" | "jsonb" | "map" => json!({ "key": "예시값" }),
        _ => {
            if low == "id" {
                json!(format!("EX-{:03}", idx + 1))
            } else if low.contains("slug") {
                json!(format!("sample-post-{}", idx + 1))
            } else if low.contains("email") {
                json!(format!("user{}@demo.example", idx + 1))
            } else if low.contains("phone") || low.contains("tel") {
                json!("010-0000-0001")
            } else if low.contains("username") || low.contains("author") || low.contains("name") {
                json!(format!("김예시{}", idx + 1))
            } else if low.contains("title") {
                json!(format!("예시 제목 {}", idx + 1))
            } else if low.contains("body") || low.contains("content") || low.contains("description") {
                json!("예시 본문 데이터입니다. 실제 개인정보는 포함하지 않습니다.")
            } else if low.contains("status") {
                json!("정상")
            } else if low.contains("cursor") {
                json!("cur_next_002")
            } else if low.contains("token") {
                json!("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.demo.signature")
            } else {
                json!(format!("{}_예시_{}", name, idx + 1))
            }
        }
    }
}

/// 경로 매개변수의 예시 값. 계약 타입이 글자(또는 비어 있음)인 번호 매개변수(`id`·`customerId`·`order_no`·`seq`)는 연결 엔티티에서
/// 같은 이름의 컬럼(없으면 기본 키)의 타입을 본다: 숫자형이면 숫자, uuid 면 uuid 예시. 그 밖에는 계약 타입대로 만든다.
/// 리빌드 초안은 경로 매개변수를 늘 string 으로 적는다. 그대로 'EX-001' 을 보내면 숫자 번호(Long id)를 받는 레거시가 400 을 돌려준다
fn path_param_sample(name: &str, ty: &str, idx: usize, cols: &[&Value]) -> Value {
    let declared = contract_type(ty);
    if !(declared.is_empty() || declared == "string") {
        return sample_value_for_field(name, ty, idx);
    }
    let want = loose_name(name);
    let col = cols
        .iter()
        .find(|c| !want.is_empty() && loose_name(s(c, "name")) == want)
        .or_else(|| if id_like_name(name) { cols.iter().find(|c| is_primary_key(c)) } else { None });
    let col_type = col.map(|c| contract_type(s(c, "type"))).unwrap_or_default();
    if NUMERIC_KEY_TYPES.contains(&col_type.as_str()) {
        json!(idx + 1)
    } else if col_type == "uuid" {
        sample_value_for_field(name, "uuid", idx)
    } else {
        sample_value_for_field(name, ty, idx)
    }
}

/// 번호로 쓰는 숫자형 컬럼 타입(경로 번호·예시 레코드 번호를 숫자로 만들 때 본다)
const NUMERIC_KEY_TYPES: [&str; 14] = ["int", "integer", "int4", "int8", "i32", "i64", "bigint", "smallint", "serial", "bigserial", "long", "number", "numeric", "decimal"];

/// 번호 매개변수 이름인지(`id`·`customerId`·`order_no`·`orderNo`·`seq`)
fn id_like_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low == "id" || name.ends_with("Id") || low.ends_with("_id") || name.ends_with("No") || low.ends_with("_no") || low.ends_with("seq")
}

fn is_primary_key(col: &Value) -> bool {
    col.get("pk").and_then(Value::as_bool).unwrap_or(false)
}

/// 연결 엔티티가 없는 API 의 예시 레코드 번호(`id`). 레거시 번호 규칙은 프로젝트 전체에 하나다(리빌드 초안은 경로 번호가 숫자인 레거시면
/// 모든 엔티티의 id·*_id 를 bigint 로 적는다). 그래서 이 API 의 경로 번호 예시가 숫자면 숫자, 아니면 원본 엔티티의 기본 키 타입
/// (숫자형이면 숫자, uuid 면 uuid 예시)을 따른다. 기본 키를 알 수 없으면 글자 번호('EX-001')
fn fallback_row_id(entities: &[Value], path_params: &Map<String, Value>, idx: usize) -> Value {
    if path_params.iter().any(|(name, v)| id_like_name(name) && v.is_number()) {
        return json!(idx + 1);
    }
    let pk_type = entities.iter().flat_map(|e| list(e, "columns").iter()).find(|c| is_primary_key(c)).map(|c| contract_type(s(c, "type"))).unwrap_or_default();
    if NUMERIC_KEY_TYPES.contains(&pk_type.as_str()) {
        json!(idx + 1)
    } else if pk_type == "uuid" {
        sample_value_for_field("id", "uuid", idx)
    } else {
        json!(format!("EX-{:03}", idx + 1))
    }
}

/// 로그인 없이 쓰는 API 의 계약인지(`auth: "public"`). OpenAPI(보안 요구·401 응답)와 Mock(인증 머리글), 진단(401·403 판정)이 같은 규칙을 쓴다
fn public_api(contract: &Value) -> bool {
    s(contract, "auth") == "public"
}

/// 인터페이스 계약과 연결 엔티티로부터 상태별 예시 요청·응답 페이로드를 만든다
pub fn build_interface_samples(iface: &Value, entities: &[Value], linked_entity_ids: &[String]) -> Value {
    let method = s(iface, "method").to_ascii_uppercase();
    let path = s(iface, "path");
    let contract = iface.get("contract");
    let public = contract.is_some_and(public_api);

    let mut path_params = Map::new();
    let mut query_params = Map::new();
    let mut req_headers = Map::new();
    // 경로 번호의 예시 타입을 정할 연결 엔티티의 컬럼(같은 이름의 컬럼, 없으면 기본 키)
    let key_cols: Vec<&Value> = linked_entity_ids.first().and_then(|eid| entities.iter().find(|e| s(e, "id") == eid)).map(|e| list(e, "columns").iter().collect()).unwrap_or_default();
    if let Some(c) = contract {
        for (i, p) in list(c, "params").iter().enumerate() {
            let pname = s(p, "name");
            if pname.is_empty() {
                continue;
            }
            let location = param_in(p);
            let val = p.get("example").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| {
                if location == "path" { path_param_sample(pname, s(p, "type"), i, &key_cols) } else { sample_value_for_field(pname, s(p, "type"), i) }
            });
            match location {
                "path" => path_params.insert(pname.to_string(), val),
                // 머리글은 URL과 요청 이력에 노출하지 않는다. 인증은 접근 기준으로만 정한다.
                "header" if pname.eq_ignore_ascii_case("authorization") => continue,
                "header" => req_headers.insert(pname.to_ascii_lowercase(), val),
                _ => query_params.insert(pname.to_string(), val),
            };
        }
    }
    for seg in path.split('/') {
        let pname = seg
            .strip_prefix(':')
            .map(|x| x.chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect::<String>())
            .or_else(|| seg.strip_prefix('{').and_then(|x| x.strip_suffix('}')).map(str::to_string));
        if let Some(pn) = pname.filter(|x| !x.is_empty()) {
            path_params.entry(pn.clone()).or_insert_with(|| path_param_sample(&pn, "string", 0, &key_cols));
        }
    }

    req_headers.insert("accept".into(), json!("application/json"));
    if !public {
        req_headers.insert("authorization".into(), json!("Bearer <session-jwt-token>"));
    }
    if matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
        req_headers.insert("content-type".into(), json!("application/json"));
    }

    let req_body = if matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
        let req_fields = contract.map(|c| list(c, "request")).unwrap_or(&[]);
        if req_fields.is_empty() {
            if contract.is_some() { Value::Null } else { json!({}) }
        } else {
            fields::object_sample(req_fields)
        }
    } else {
        Value::Null
    };

    // 연결 엔티티 컬럼으로 원소 예시 레코드 구성
    let linked_cols: Vec<&Value> = linked_entity_ids
        .first()
        .and_then(|eid| entities.iter().find(|e| s(e, "id") == eid))
        .map(|e| {
            list(e, "columns")
                .iter()
                .filter(|c| {
                    let low = s(c, "name").to_ascii_lowercase();
                    !low.contains("password") && !low.contains("secret") && !low.ends_with("_hash") && low != "salt"
                })
                .collect()
        })
        .unwrap_or_default();

    let make_entity_row = |row_idx: usize| -> Value {
        if linked_cols.is_empty() {
            // 연결 엔티티가 없으면 번호는 이 API 의 경로 번호·원본 엔티티의 기본 키 타입을 따른다(숫자 번호 레거시면 숫자)
            return json!({
                "id": fallback_row_id(entities, &path_params, row_idx),
                "title": format!("{} 예시 항목 {}", s(iface, "name"), row_idx + 1),
                "createdAt": "2026-11-28T09:00:00Z"
            });
        }
        let mut row = Map::new();
        for c in &linked_cols {
            let cname = s(c, "name");
            if !cname.is_empty() {
                row.insert(cname.to_string(), sample_value_for_field(cname, s(c, "type"), row_idx));
            }
        }
        Value::Object(row)
    };

    let res_fields = contract.map(|c| list(c, "response")).unwrap_or(&[]);
    let mut ok_body = Map::new();
    let mut empty_body = Map::new();
    if res_fields.is_empty() {
        if method == "GET" && path_params.is_empty() {
            ok_body.insert("items".into(), json!([make_entity_row(0), make_entity_row(1)]));
            ok_body.insert("totalCount".into(), json!(2));
            empty_body.insert("items".into(), json!([]));
            empty_body.insert("totalCount".into(), json!(0));
        } else {
            if let Value::Object(m) = make_entity_row(0) {
                ok_body = m;
            }
        }
    } else {
        // 목록 원소 필드(item.*)
        let item_subfields: Vec<(&str, &Value)> = res_fields.iter().filter_map(|f| s(f, "name").strip_prefix("item.").filter(|sub| !sub.is_empty()).map(|sub| (sub, f))).collect();
        // 원소 필드를 담을 목록: 계약에 배열로 적은 필드 가운데 이름이 items 인 것, 없으면 첫 번째(글자 목록 string[] 은 빼고)
        let list_fields: Vec<&str> = res_fields
            .iter()
            .filter(|f| !s(f, "name").is_empty() && !s(f, "name").starts_with("item.") && is_array_type(s(f, "type")) && !is_text_list_type(s(f, "type")))
            .map(|f| s(f, "name"))
            .collect();
        let list_owner = list_fields.iter().copied().find(|n| *n == "items").or_else(|| list_fields.first().copied());
        let item_row = |r_idx: usize| -> Value {
            let mut m = Map::new();
            for (sub_n, sub_t) in &item_subfields {
                m.insert((*sub_n).to_string(), fields::sample(sub_t, sub_n, r_idx));
            }
            Value::Object(m)
        };
        for (i, f) in res_fields.iter().enumerate() {
            let fname = s(f, "name");
            if fname.is_empty() || fname.starts_with("item.") {
                continue;
            }
            let ftype = s(f, "type");
            let example = f.get("example").filter(|v| !v.is_null()).cloned();
            // 배열인지는 계약의 타입으로만 정한다(이름으로 타입을 덮지 않는다)
            if is_array_type(ftype) {
                let ok = if is_text_list_type(ftype) {
                    example.unwrap_or_else(|| sample_value_for_field(fname, ftype, i))
                } else if Some(fname) == list_owner && !item_subfields.is_empty() {
                    json!([item_row(0), item_row(1)])
                } else if f.get("itemType").is_some() || !list(f, "children").is_empty() {
                    fields::sample(f, fname, i)
                } else {
                    example.unwrap_or_else(|| json!([make_entity_row(0), make_entity_row(1)]))
                };
                ok_body.insert(fname.to_string(), ok);
                empty_body.insert(fname.to_string(), json!([]));
            } else if (fname == "totalCount" || fname.ends_with("Count")) && value_matches_contract_type(&json!(2), ftype) && example.is_none() {
                ok_body.insert(fname.to_string(), json!(2));
                empty_body.insert(fname.to_string(), json!(0));
            } else if fname == "nextCursor" && example.is_none() && value_matches_contract_type(&json!("cur_002"), ftype) {
                ok_body.insert(fname.to_string(), json!("cur_002"));
                empty_body.insert(fname.to_string(), Value::Null);
            } else {
                let v = fields::sample(f, fname, i);
                ok_body.insert(fname.to_string(), v);
                empty_body.insert(fname.to_string(), Value::Null);
            }
        }
        // 배열 필드 없이 원소 필드만 적은 예전 계약(`item.email` + `token`)은 그 필드를 레코드에 둔다(진단이 레코드에서 찾는다)
        if list_owner.is_none() {
            for (i, (sub_n, sub_t)) in item_subfields.iter().enumerate() {
                ok_body.entry(sub_n.to_string()).or_insert_with(|| fields::sample(sub_t, sub_n, i));
                empty_body.entry(sub_n.to_string()).or_insert(Value::Null);
            }
        }
    }

    let ok_status = expected_status(iface);
    let no_content = matches!(ok_status, 204 | 205);
    let (ok_body, empty_body) = if no_content {
        (Value::Null, Value::Null)
    } else {
        (Value::Object(ok_body), Value::Object(empty_body))
    };

    json!({
        "okStatus": ok_status,
        "request": {
            "method": method,
            "path": path,
            "pathParams": path_params,
            "queryParams": query_params,
            "headers": req_headers,
            "body": req_body
        },
        "responses": {
            "ok": { "status": ok_status, "body": ok_body },
            "empty": { "status": if no_content { ok_status } else { 200 }, "body": empty_body },
            "400": { "status": 400, "body": { "error": { "code": "INVALID_INPUT", "message": "필수 입력 항목이 누락되었거나 형식이 올바르지 않습니다." } } },
            "401": { "status": 401, "body": { "error": { "code": "AUTH_REQUIRED", "message": "인증 토큰이 없거나 만료되었습니다." } } },
            "403": { "status": 403, "body": { "error": { "code": "FORBIDDEN", "message": "이 리소스를 처리할 역할 권한이 없습니다." } } },
            "500": { "status": 500, "body": { "error": { "code": "INTERNAL_ERROR", "message": "일시적인 백엔드 처리 오류가 발생했습니다." } } }
        }
    })
}

/// 화면 하나가 부르는 API 하나와, 이 화면에서 그 API 를 부르는 동작(화면 진입 동작 먼저, 그다음 요소 순서)
struct ScreenCall<'a> {
    interface_id: &'a str,
    /// 원본의 인터페이스(이름·주소·기능을 짐작에 쓴다)
    iface: &'a Value,
    /// 대문자 메서드(GET 이 아니면 입력·선택 요소를 보내는 값 영역으로 본다)
    method: String,
    /// 화면에 들어올 때 부르는지
    on_load: bool,
    actions: Vec<&'a Value>,
}

impl ScreenCall<'_> {
    /// 값을 받아 오는 조회인지
    fn reads(&self) -> bool {
        self.method == "GET"
    }

    /// 목록에서 고른 한 건을 받아 오는 조회인지(화면 진입 때 부르지 않고 주소가 `{번호}` 꼴로 끝남)
    fn picks_one(&self) -> bool {
        !self.on_load && s(self.iface, "path").trim_end_matches('/').rsplit('/').next().is_some_and(|last| last.starts_with(['{', ':']))
    }

    /// 그 조회로 받아 온 것을 고쳐 보내는 쓰기인지(같은 주소의 PUT·PATCH)
    fn edits(&self, read: &ScreenCall<'_>) -> bool {
        matches!(self.method.as_str(), "PUT" | "PATCH") && s(self.iface, "path") == s(read.iface, "path")
    }

    /// 되돌리기만 하고 값은 보내지 않는 쓰기인지(DELETE 이거나 이름에 취소·삭제가 듦)
    fn takes_back(&self) -> bool {
        self.method == "DELETE" || self.actions.iter().map(|a| s(a, "label")).chain([s(self.iface, "name")]).any(names_undoing)
    }

    /// 결과가 이 화면에 보이는지. 결과 글이 모두 다른 화면 이야기면 보이지 않는다(글이 비었으면 보인다고 본다)
    fn shown_here(&self) -> bool {
        self.actions.iter().any(|a| s(a, "result").trim().is_empty() || result_here(a).contains(char::is_alphanumeric))
    }
}

/// 화면이 부르는 API 목록에 동작 하나를 더한다(화면 진입 동작을 먼저). API 가 없는 동작은 넣지 않고, 이미 있는 API 면 그 API 를 부르는 동작에 더한다
fn add_call<'a>(calls: &mut Vec<ScreenCall<'a>>, act: &'a Value, on_load: bool, if_by_id: &HashMap<&str, &'a Value>) {
    let iid = s(act, "interface");
    let Some(iface) = if_by_id.get(iid) else { return };
    match calls.iter_mut().find(|c| c.interface_id == iid) {
        Some(call) if call.actions.iter().any(|a| s(a, "id") == s(act, "id")) => {}
        Some(call) => call.actions.push(act),
        None => calls.push(ScreenCall { interface_id: iid, iface, method: s(iface, "method").to_ascii_uppercase(), on_load, actions: vec![act] }),
    }
}

/// 이름 끝에 흔히 붙는 말. 데이터 영역을 동작의 결과 글로 짐작할 때 거듭 떼어 낸다('신청 접수 결과 표시' → '신청 접수')
const LABEL_TAILS: [&str; 10] = ["표시", "결과", "목록", "버튼", "안내", "영역", "칸", "정보", "내용", "요약"];
/// 이름을 견줄 때 `LABEL_TAILS` 와 함께 세지 않는 낱말. 요소의 종류나 조회 API 의 이름에 거의 다 들어 겹쳐도 뜻이 없다
const COMMON_WORDS: [&str; 4] = ["입력", "선택", "조회", "검색"];
/// 결과 글로 짐작할 때 뗀 이름이 빈칸을 빼고 이만큼은 되어야 한다(두 글자 낱말은 아무 결과 글에나 든다)
const MIN_RESULT_STEM: usize = 3;

/// 이름이 취소·삭제를 말하는지
fn names_undoing(name: &str) -> bool {
    name.contains("취소") || name.contains("삭제")
}

/// 결과 글의 한 마디가 다른 화면 이야기인지: 다른 곳으로 가거나 새 창에 보임, 다른 화면에서 일어나는 일('환자 화면의 목록에 반영').
/// '…결과를 화면에 표시'라고 한 마디는 그 앞에 무슨 이름이 있어도 이 화면 이야기로 본다(리빌드 초안의 결과 글이 이 꼴이다)
fn tells_other_screen(clause: &str) -> bool {
    let words: Vec<&str> = clause.split_whitespace().collect();
    let another = |pair: &[&str]| matches!(pair[1], "화면의" | "화면은" | "화면도" | "화면으로") && !matches!(pair[0], "이" | "현재" | "전체");
    !words.contains(&"화면에") && (["로 이동", "새 창", "새 탭"].iter().any(|away| clause.contains(away)) || words.windows(2).any(another))
}

/// 동작의 결과 글에서 이 화면 이야기만 남긴 글(마침표·쉼표·쌍반점·줄로 나눈 마디마다 본다)
fn result_here(act: &Value) -> String {
    s(act, "result").split_inclusive(['.', ',', ';', '\n']).filter(|clause| !tells_other_screen(clause)).collect()
}

/// 요소 이름에서 끝의 흔한 말을 거듭 뗀 말(앞뒤 빈칸 없이)
fn label_stem(label: &str) -> &str {
    let mut stem = label.trim();
    while let Some(rest) = LABEL_TAILS.iter().find_map(|tail| stem.strip_suffix(tail)) {
        stem = rest.trim_end();
    }
    stem
}

/// 빈칸을 모두 뺀 글. 띄어쓰기만 다른 말('신청접수' · '신청 접수')을 같게 본다
fn without_spaces(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 요소 이름의 뜻 있는 낱말(두 글자 이상, 흔한 말은 뺌)이나 이름 통째가 그 API 를 부르는 동작의 이름·때·결과 글이나 API 이름에 드는지
fn shares_a_word(el: &Value, call: &ScreenCall<'_>) -> bool {
    let label = s(el, "label");
    let whole = without_spaces(label);
    let words: Vec<&str> = label
        .split(|c: char| !c.is_alphanumeric())
        .chain([whole.as_str()])
        .filter(|w| w.chars().count() >= 2 && !LABEL_TAILS.contains(w) && !COMMON_WORDS.contains(w))
        .collect();
    call.actions.iter().any(|a| {
        [s(call.iface, "name"), s(a, "label"), s(a, "trigger"), &result_here(a)].iter().any(|text| {
            let text = without_spaces(text);
            words.iter().any(|w| text.contains(w))
        })
    })
}

/// 값을 보이는 요소. 제 동작으로 조회하면 받아 온 값이 제 자리에 보이고, 제 동작이 있어도 다른 API 의 데이터가 될 수 있다
fn shows_values(el: &Value) -> bool {
    matches!(s(el, "type"), "목록" | "표시" | "카드")
}

/// 값을 넣는 요소. 쓰기 API 에는 보내는 값이 된다
fn takes_values(el: &Value) -> bool {
    matches!(s(el, "type"), "입력" | "선택")
}

/// 요소의 `data` 칸(설계에 적은 데이터 영역): 그 데이터를 가져오는 동작 번호 목록. 글자 하나도 받는다.
/// 칸이 없으면(또는 null) `None` 이라 짐작한다. 빈 목록은 '어느 API 의 데이터 영역도 아님'이다
fn declared_data(el: &Value) -> Option<Vec<&str>> {
    match el.get("data")? {
        Value::String(one) => Some(vec![one.as_str()]),
        Value::Array(items) => Some(items.iter().filter_map(Value::as_str).collect()),
        _ => None,
    }
}

/// 같은 기능의 요소와 API 가 데이터(보내는 값)로 짝이 맞는지. 한 기능에 화면의 여러 요소와 API 가 들므로 기능만으로 모자란 짝은 더 본다
fn pairs_up(el: &Value, call: &ScreenCall<'_>, edited: bool) -> bool {
    match (call.reads(), takes_values(el)) {
        (true, false) => true,
        // 받아 온 것을 이 화면에서 고치면 칸은 그 값으로 채워져 있다. 그 밖의 입력은 찾는 말이기 쉽고, 선택은 고를 것을 받아 오기도 해 이름을 본다
        (true, true) => edited || (s(el, "type") == "선택" && shares_a_word(el, call)),
        // 취소·삭제에는 보내는 값이 없다. 취소 사유처럼 이름에 그 말이 든 칸만 잇는다
        (false, true) => !call.takes_back() || names_undoing(s(el, "label")),
        (false, false) => shares_a_word(el, call),
    }
}

/// 그 API 의 데이터(보내는 값) 영역인지 짐작한 근거와 그 근거를 준 동작. 같은 기능 → 결과 글 → 화면의 하나뿐인 목록 차례로 본다.
/// 같은 기능과 하나뿐인 목록은 그 요소와 API 에서 근거가 될 때만 본다(`by_function` · `by_list`, `data_elements_of` 가 정함)
fn guess_basis<'a>(el: &Value, call: &ScreenCall<'a>, by_function: bool, by_list: bool) -> Option<(&'a str, &'static str)> {
    let function = s(el, "function");
    if by_function
        && !function.is_empty()
        && let Some(act) = call.actions.iter().find(|a| s(a, "function") == function || s(call.iface, "function") == function)
    {
        return Some((s(act, "id"), "function"));
    }
    let stem = without_spaces(label_stem(s(el, "label")));
    if stem.chars().count() >= MIN_RESULT_STEM
        && let Some(act) = call.actions.iter().find(|a| without_spaces(&result_here(a)).contains(&stem))
    {
        return Some((s(act, "id"), "result"));
    }
    if by_list && let Some(act) = call.actions.iter().find(|a| result_here(a).contains("목록")) {
        return Some((s(act, "id"), "list"));
    }
    None
}

/// 화면의 데이터 영역: 그 화면이 부르는 API 마다, 그 API 로 받아 온 데이터가 보이는 요소(GET 이 아닌 API 면 보내는 값을 넣는 입력·선택도).
/// - 요소에 `data` 칸이 있으면 그 칸이 가리키는 동작의 API 에만 잇고 짐작하지 않는다(빈 목록이면 어디에도 잇지 않음). 그 API 를 부르는 요소여도 같다
/// - 제 동작으로 조회해 결과를 이 화면에 보이는 목록·표시·카드는 그 조회의 데이터 영역이다(`caller`). 그 밖에 API 를 부르는 요소는 호출 영역일 뿐이다
/// - 나머지는 짐작한다(`guess_basis`). 단추와 제 동작이 있는 입력·안내, 결과가 모두 다른 화면 이야기인 API 의 데이터는 짐작하지 않는다
///
/// 한 요소·한 API 는 한 번만 넣고(같은 API 를 화면 진입과 단추가 함께 불러도), 차례는 원본의 요소 순서다
fn data_elements_of(sc: &Value, calls: &[ScreenCall<'_>], act_by_id: &HashMap<&str, &Value>) -> Vec<DataElementBinding> {
    let elements = list(sc, "elements");
    // 동작이 부르는 API(없는 동작이거나 API 가 없는 동작이면 빈 글)
    let api_of = |action_id: &str| act_by_id.get(action_id).map_or("", |a| s(a, "interface"));
    // 요소마다, 제 동작으로 불러 받아 온 값을 제 자리에 보이는 조회(없으면 None). `data` 칸이 있으면 그 칸을 따른다.
    // 목록에서 고른 한 건은 그 목록이 아니라 상세를 보이는 다른 요소에 보인다
    let own_reads: Vec<Option<&str>> = elements
        .iter()
        .map(|el| {
            let own = calls.iter().find(|c| c.reads() && c.interface_id == api_of(s(el, "action")))?;
            let shows = match declared_data(el) {
                Some(ids) => ids.iter().any(|aid| api_of(aid) == own.interface_id),
                None => shows_values(el) && own.shown_here() && !(s(el, "type") == "목록" && own.picks_one()),
            };
            shows.then_some(own.interface_id)
        })
        .collect();
    let mut out = Vec::new();
    for (el, own_read) in elements.iter().zip(&own_reads) {
        let eid = s(el, "id");
        if eid.is_empty() {
            continue;
        }
        let declared = declared_data(el);
        let own_action = s(el, "action");
        for call in calls {
            let role = if !call.reads() && takes_values(el) { "input" } else { "data" };
            let found = match &declared {
                Some(ids) => ids.iter().find(|aid| api_of(aid) == call.interface_id).map(|aid| (*aid, "explicit")),
                None if api_of(own_action) == call.interface_id => own_read.map(|_| (own_action, "caller")),
                None if !shows_values(el) && (!own_action.is_empty() || s(el, "type") == "버튼") => None,
                None if role == "data" && !call.shown_here() => None,
                None => {
                    // 스스로 조회해 채우는 요소는 다른 조회의 자리가 아니다(결과 글이 그 이름을 부를 때만 잇는다)
                    let filled = call.reads() && own_read.is_some();
                    // 부르는 요소가 제 자리에 보이는 조회는 그 요소의 것으로 둔다(화면 진입 때도 부르는 조회는 다른 요소도 채운다)
                    let settled = !call.on_load && own_reads.contains(&Some(call.interface_id));
                    let edited = calls.iter().any(|c| c.edits(call));
                    let only_list = s(el, "type") == "목록" && elements.iter().filter(|e| s(e, "type") == "목록" && api_of(s(e, "action")) != call.interface_id).count() == 1;
                    guess_basis(el, call, !filled && !settled && pairs_up(el, call, edited), !filled && only_list)
                }
            };
            let Some((action_id, basis)) = found else { continue };
            out.push(DataElementBinding {
                element_id: eid.to_string(),
                element_label: s(el, "label").to_string(),
                element_type: s(el, "type").to_string(),
                interface_id: call.interface_id.to_string(),
                action_id: action_id.to_string(),
                role: role.to_string(),
                basis: basis.to_string(),
            });
        }
    }
    out
}

/// 화면마다 부르는 API(화면 진입 동작과 요소 동작의 API)와 부르는 요소, 데이터 영역, 연결 엔티티, 같은 프로세스의 시스템 동작을 묶는다
/// (`GET …/backend` 의 `screenBindings`). 보기에 맞게 거른 원본(`Rv::model`)을 받는다
fn screen_bindings(model: &Value, interface_entities: &BTreeMap<String, Vec<String>>) -> Vec<ScreenBackendBinding> {
    let interfaces = list(model, "interfaces");
    let actions = list(model, "actions");
    let processes = list(model, "processes");
    let act_by_id: HashMap<&str, &Value> = actions.iter().map(|a| (s(a, "id"), a)).collect();
    let if_by_id: HashMap<&str, &Value> = interfaces.iter().map(|i| (s(i, "id"), i)).collect();

    let mut screen_bindings = Vec::new();
    for sc in list(model, "screens") {
        let sc_id = s(sc, "id");
        let sc_title = s(sc, "title");
        let on_load_act = s(sc, "onLoad");
        let on_load_if = act_by_id.get(on_load_act).map(|a| s(a, "interface")).unwrap_or("");

        // 이 화면이 부르는 API(화면 진입 먼저, 그다음 요소 순서). 같은 API 를 여러 동작이 부르면 하나로 합친다
        let mut calls: Vec<ScreenCall> = Vec::new();
        if let Some(&act) = act_by_id.get(on_load_act) {
            add_call(&mut calls, act, true, &if_by_id);
        }

        let mut elem_bindings = Vec::new();
        for el in list(sc, "elements") {
            let act_id = s(el, "action");
            if act_id.is_empty() {
                continue;
            }
            if let Some(&act) = act_by_id.get(act_id) {
                let iid = s(act, "interface");
                if let Some(iface) = if_by_id.get(iid) {
                    add_call(&mut calls, act, false, &if_by_id);
                    elem_bindings.push(ElementApiBinding {
                        element_id: s(el, "id").to_string(),
                        element_label: s(el, "label").to_string(),
                        element_type: s(el, "type").to_string(),
                        action_id: act_id.to_string(),
                        action_label: s(act, "label").to_string(),
                        interface_id: iid.to_string(),
                        method: s(iface, "method").to_string(),
                        path: s(iface, "path").to_string(),
                    });
                }
            }
        }
        let if_set: Vec<String> = calls.iter().map(|c| c.interface_id.to_string()).collect();
        let data_elements = data_elements_of(sc, &calls, &act_by_id);

        // 같은 프로세스에 속한 백그라운드/시스템 동작 수집
        let mut sys_actions = Vec::new();
        for proc_item in processes {
            let steps = list(proc_item, "steps");
            if steps.iter().any(|st| s(st, "screen") == sc_id) {
                for st in steps {
                    if s(st, "screen").is_empty() {
                        for aid in strs(st, "actions") {
                            if !aid.is_empty() && !sys_actions.iter().any(|x| x == aid) {
                                sys_actions.push(aid.to_string());
                            }
                        }
                    }
                }
            }
        }

        let mut ent_set = Vec::new();
        for iid in &if_set {
            if let Some(eids) = interface_entities.get(iid) {
                for eid in eids {
                    if !ent_set.iter().any(|x| x == eid) {
                        ent_set.push(eid.clone());
                    }
                }
            }
        }

        screen_bindings.push(ScreenBackendBinding {
            screen_id: sc_id.to_string(),
            screen_title: sc_title.to_string(),
            on_load_action: on_load_act.to_string(),
            on_load_interface: on_load_if.to_string(),
            interfaces: if_set,
            entities: ent_set,
            system_actions: sys_actions,
            elements: elem_bindings,
            data_elements,
        });
    }
    screen_bindings
}

/// `GET /p/{slug}/api/versions/{version}/backend`
pub async fn version_backend(
    State(state): State<Shared>,
    user: AuthUser,
    headers_in: HeaderMap,
    Path((slug, version)): Path<(String, String)>,
    Query(q): Query<BackendViewQuery>,
) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let _guard = state.project_lock(ctx.id).read_owned().await;
    let rv = rv_of(&ctx, &user)?;
    let internal_view = q.view == "internal" && rv.internal;
    let model = rv.model(&version, internal_view)?;

    let spec_bundle = spec::generate_bundle_from_model(&model);
    let interfaces = list(&model, "interfaces");
    let entities = list(&model, "entities");

    let mut interface_entities: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut samples: BTreeMap<String, Value> = BTreeMap::new();
    for iface in interfaces {
        let iid = s(iface, "id");
        if iid.is_empty() {
            continue;
        }
        let ent_ids = infer_entities_for_interface(iface, entities);
        samples.insert(iid.to_string(), build_interface_samples(iface, entities, &ent_ids));
        interface_entities.insert(iid.to_string(), ent_ids);
    }

    // 보기에 맞게 거른 원본으로 묶는다(회의용 보기·고객에게는 내부 메모를 뺀 원본)
    let screen_bindings = screen_bindings(&model, &interface_entities);

    let can_edit_work = ctx.can(perm::DESIGN_WORK)
        && ctx.design_source == "folder"
        && ctx.folder.as_ref().is_some_and(|f| FsPath::new(f).join("design").join("model.json").is_file());
    let has_work = rv.internal && ctx.settings.show_work;
    let live = live_gate(&state.cfg, ctx.can(perm::DESIGN_WORK), &headers_in);
    // 코드 에이전트 지시문·명세 내보내기는 작업 방식과 도구 이름을 담으므로 내부용 보기의 설계 작업자에게만 보인다(회의 화면에 내지 않음)
    let can_use_agent = internal_view && ctx.can(perm::DESIGN_WORK);

    Ok(Json(json!({
        "version": version,
        "canEditWork": can_edit_work,
        "hasWork": has_work,
        "canUseAgent": can_use_agent,
        // 작업본 보이기(프로젝트 설정)를 바꿀 수 있는 사람인지. 작업본이 보이지 않는 프로젝트의 안내를 고른다(설정 이름을 대거나, 관리자에게 부탁하라고)
        "canChangeSettings": ctx.can(perm::PROJECT_SETTINGS),
        "liveAllowed": live.is_ok(),
        "liveBlockedReason": live.err().map_or(String::new(), |b| b.reason(state.cfg.bind.port())),
        // 동작 비교(AS-IS ↔ TO-BE)에서 값을 견주지 않는 기본 칸(시각류). 웹의 '값 비교에서 뺄 칸' 첫 값이다
        "compareIgnore": DEFAULT_COMPARE_IGNORE,
        "coverage": spec_bundle.coverage,
        "openapiJson": spec_bundle.openapi_json,
        "openapiYaml": spec_bundle.openapi_yaml,
        "ddlSql": if internal_view { spec_bundle.ddl_sql } else { String::new() },
        "permissions": spec_bundle.permissions,
        "screenBindings": screen_bindings,
        "interfaceEntities": interface_entities,
        "samples": samples,
    })))
}

// ---- 2. 작업본(`design/model.json`) API 계약 · 데이터 엔티티 실시간 편집 ---------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchBackendContractRequest {
    /// `update_interface` · `upsert_field` · `remove_field` · `update_entity` · `upsert_column`
    pub op: String,
    #[serde(default)]
    pub interface_id: String,
    #[serde(default)]
    pub entity_id: String,
    /// `params` · `request` · `response` · `errors`
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub prev_key: String,
    /// 매개변수(params)를 고칠 때 [편집]으로 불러온 행의 원래 위치(`path`·`query`·`header`).
    /// `prevKey` 와 함께 오면 (원래 이름, 원래 위치)의 행을 고친다. 없으면 이름과 보낸 위치(`payload.in`)로 찾는다
    #[serde(default)]
    pub prev_in: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub payload: Value,
    /// 피드백 세션 코멘트로부터 수정할 때 남기는 근거(`{ session, comment }`). 근거의 이름(label)은 서버가 세션 기록으로 만든다
    #[serde(default)]
    pub basis: Option<Value>,
}

/// 계약 항목(params·request·response)의 키 차례. 템플릿·분석 초안과 같게 두어 새 줄이 형제 줄과 같은 모양이 된다
const FIELD_ORDER: [&str; 7] = ["name", "in", "type", "required", "desc", "example", "internal"];
/// 오류 응답 항목의 키 차례
const ERROR_ORDER: [&str; 4] = ["status", "code", "when", "internal"];
/// 엔티티 컬럼의 키 차례
const COLUMN_ORDER: [&str; 8] = ["name", "type", "pk", "nullable", "unique", "ref", "desc", "internal"];

/// 항목 객체에 키를 넣는다. 이미 있는 키는 그 자리에서 값만 바꾸고(폼 밖의 키와 차례를 지킨다),
/// 없는 키는 `order` 차례를 따라 앞서는 키 바로 뒤에 넣는다(차례에 없는 키는 끝에)
fn put(map: &mut Map<String, Value>, order: &[&str], key: &str, value: Value) {
    if let Some(slot) = map.get_mut(key) {
        *slot = value;
        return;
    }
    let rank = |k: &str| order.iter().position(|o| *o == k);
    let at = match rank(key) {
        Some(r) => map.keys().enumerate().filter(|(_, k)| rank(k).is_some_and(|kr| kr < r)).map(|(i, _)| i + 1).max().unwrap_or(0),
        None => map.len(),
    };
    map.shift_insert(at, key.to_string(), value);
}

/// 고칠 항목의 객체 사본(새 항목이면 빈 객체)
fn item_at(list: &[Value], at: Option<usize>) -> Map<String, Value> {
    at.and_then(|i| list[i].as_object().cloned()).unwrap_or_default()
}

/// 목록에서 `hit` 이 맞는 항목의 번호들
fn positions(list: &[Value], hit: impl Fn(&Value) -> bool) -> Vec<usize> {
    list.iter().enumerate().filter(|(_, e)| hit(e)).map(|(i, _)| i).collect()
}

/// 고칠(지울) 항목 하나. 같은 열쇠의 항목이 둘 이상이면 어느 것인지 정할 수 없어 `ambiguous` 를 까닭으로 409(엉뚱한 항목을 고치지 않게)
fn single(found: &[usize], ambiguous: &str) -> AppResult<Option<usize>> {
    match found {
        [] => Ok(None),
        [i] => Ok(Some(*i)),
        _ => Err(AppError::conflict(ambiguous)),
    }
}

/// 같은 열쇠의 항목이 둘 이상일 때의 까닭(`what` 은 '같은 이름의 항목이' 꼴)
fn twice(what: &str) -> String {
    format!("{what} 둘 이상이라 어느 것인지 정할 수 없습니다. 원본(design/model.json)에서 겹친 항목을 정리한 뒤 다시 하십시오")
}

/// 이름이 같은 매개변수가 여러 위치에 있는데 위치를 보내지 않았을 때의 까닭
const PARAM_NEEDS_IN: &str = "같은 이름의 매개변수가 여러 위치에 있어 어느 것인지 정할 수 없습니다. 위치(in)를 함께 보내십시오";

/// 매개변수의 위치(path·query·header). 적지 않았거나 모르는 값은 query
fn param_loc(raw: &str) -> &'static str {
    match raw.trim() {
        "path" => "path",
        "header" => "header",
        _ => "query",
    }
}

fn param_in(e: &Value) -> &'static str {
    param_loc(s(e, "in"))
}

/// 오류 응답 항목의 상태 번호(글자)
fn status_of(e: &Value) -> String {
    e.get("status").and_then(Value::as_u64).map(|n| n.to_string()).unwrap_or_else(|| s(e, "status").to_string())
}

/// 고친 항목을 제자리에 두거나 끝에 더한다
fn store_item(list: &mut Vec<Value>, at: Option<usize>, item: Map<String, Value>) {
    match at {
        Some(i) => list[i] = Value::Object(item),
        None => list.push(Value::Object(item)),
    }
}

/// 출처 메모(`internalNote`)를 항목의 `internal.note` 에 둔다. 회의용 보기·고객 원본에는 나오지 않는다. 이미 메모가 있으면 두고 덧붙이지 않는다
fn put_internal_note(map: &mut Map<String, Value>, order: &[&str], note: Option<&str>) {
    let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) else { return };
    let note: String = note.chars().take(200).collect();
    match map.get_mut("internal") {
        Some(Value::Object(inner)) => {
            inner.entry("note").or_insert_with(|| json!(note));
        }
        // 모양이 다른 internal 은 건드리지 않는다
        Some(_) => {}
        None => put(map, order, "internal", json!({ "note": note })),
    }
}

fn ensure_object(v: &mut Value) -> &mut Map<String, Value> {
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().expect("object")
}

fn ensure_array(v: &mut Value) -> &mut Vec<Value> {
    if !v.is_array() {
        *v = Value::Array(Vec::new());
    }
    v.as_array_mut().expect("array")
}

/// 클라이언트가 고른 근거(`{ session, comment }`)를 프로젝트의 세션 기록에서 찾아 서버가 근거를 정한다.
/// - 없는 세션·코멘트, 내부 메모 코멘트, 폐기한 세션은 400(고친 뒤에는 versions/ 에 남아 되돌릴 수 없으므로 미리 막는다)
/// - 근거는 확정본에 든 코멘트만: 확정해 공유하기 전(진행 중) 세션의 코멘트와 공유에서 뺀 코멘트는 400
///   (처리 결과 쓰기가 확정본에 없는 코멘트를 막는 것과 같은 규칙. 작업 입력은 확정본뿐)
/// - 이름(label)은 클라이언트 값을 쓰지 않고 '<세션 이름>(<일자>) 발주처|우리 의견' 꼴로 만든다(코멘트 본문이 원본에 들어가지 않게).
///   세션 이름에 내부 표기가 있으면(`policy`) 세션 번호로 만든다
fn resolve_basis(rv: &Rv, raw: Option<&Value>, policy: &check::CheckPolicy) -> AppResult<Option<Value>> {
    let Some(raw) = raw.filter(|v| !v.is_null()) else { return Ok(None) };
    if !raw.is_object() {
        return Err(AppError::bad("근거(basis)는 { session, comment } 모양이어야 합니다"));
    }
    let (session, comment) = (s(raw, "session").trim(), s(raw, "comment").trim());
    if session.is_empty() && comment.is_empty() {
        return Ok(None);
    }
    if session.is_empty() || comment.is_empty() {
        return Err(AppError::bad("근거(basis)에는 세션 번호(session)와 코멘트 번호(comment)가 함께 있어야 합니다"));
    }
    // 없는 세션·코멘트·폐기·내부 메모·확정 전 세션·공유에서 뺀 코멘트는 세션 기록을 읽는 쪽(Rv::comment_basis)이 같은 문구로 막는다
    rv.comment_basis(session, comment, policy).map(Some)
}

/// 작업본 모델에 계약 편집을 적용한다. `basis` 는 `resolve_basis` 가 정한 근거
fn apply_contract_patch(model: &mut Value, req: PatchBackendContractRequest, basis: Option<Value>) -> AppResult<String> {
    match req.op.as_str() {
        "update_interface" => {
            let iid = req.interface_id.trim();
            if iid.is_empty() {
                return Err(AppError::bad("수정할 인터페이스 번호(interfaceId)가 필요합니다"));
            }
            let ifaces = model.get_mut("interfaces").and_then(Value::as_array_mut).ok_or_else(|| AppError::bad("model.json 에 interfaces 목록이 없습니다"))?;
            let target = ifaces.iter_mut().find(|i| s(i, "id") == iid).ok_or_else(|| AppError::not_found(format!("없는 인터페이스입니다: {iid}")))?;
            let map = ensure_object(target);
            if let Some(name) = req.payload.get("name").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()) {
                map.insert("name".into(), json!(name));
            }
            if let Some(method) = req.payload.get("method").and_then(Value::as_str).map(|m| m.trim().to_ascii_uppercase()) {
                if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS") {
                    return Err(AppError::bad(format!("지원하지 않는 HTTP 메서드입니다: {method}")));
                }
                map.insert("method".into(), json!(method));
            }
            if let Some(path) = req.payload.get("path").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()) {
                let norm = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
                map.insert("path".into(), json!(norm));
            }
            if let Some(ents) = req.payload.get("entities").and_then(Value::as_array) {
                let cleaned: Vec<Value> = ents.iter().filter_map(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(|x| json!(x)).collect();
                map.insert("entities".into(), Value::Array(cleaned));
            }
            if let Some(contract) = req.payload.get("contract").filter(|v| v.is_object()) {
                map.insert("contract".into(), contract.clone());
            }
            if let Some(b) = basis {
                map.insert("basis".into(), b);
            }
            Ok(format!("인터페이스 {iid} 계약 갱신"))
        }
        "upsert_field" => {
            let iid = req.interface_id.trim();
            let sec = req.section.trim();
            if !matches!(sec, "params" | "request" | "response" | "errors") {
                return Err(AppError::bad("section 은 params, request, response, errors 중 하나여야 합니다"));
            }
            let ifaces = model.get_mut("interfaces").and_then(Value::as_array_mut).ok_or_else(|| AppError::bad("interfaces 목록이 없습니다"))?;
            let target = ifaces.iter_mut().find(|i| s(i, "id") == iid).ok_or_else(|| AppError::not_found(format!("없는 인터페이스입니다: {iid}")))?;
            let map = ensure_object(target);
            if let Some(b) = basis {
                map.insert("basis".into(), b);
            }
            let contract = ensure_object(map.entry("contract").or_insert_with(|| json!({})));
            let arr = ensure_array(contract.entry(sec.to_string()).or_insert_with(|| json!([])));

            let p = &req.payload;
            let prev = req.prev_key.trim();
            let missing_prev = || AppError::not_found(format!("{iid} 의 {sec} 에 고칠 '{prev}' 항목이 없습니다"));
            if sec == "errors" {
                let status_num = p
                    .get("status")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|t| t.trim().parse::<u64>().ok())))
                    .ok_or_else(|| AppError::bad("오류 응답의 HTTP 상태 코드(status)가 필요합니다"))?;
                // HTTP 상태 범위(100~599) 밖의 번호(0, 4040 등)는 오류 응답으로 쓰지 않는다(빠른 반영 칸도 같은 범위만 보낸다)
                if !(100..=599).contains(&status_num) {
                    return Err(AppError::bad(format!("오류 응답의 HTTP 상태 코드(status)는 100~599 사이의 숫자여야 합니다: {status_num}")));
                }
                // 고칠 항목: prevKey 가 있으면 그 상태의 항목만, 없으면 같은 상태의 항목. 그 객체를 바탕으로 온 키만 바꾼다(폼 밖의 키를 지우지 않게)
                let lookup = if prev.is_empty() { status_num.to_string() } else { prev.to_string() };
                let at = single(&positions(arr, |e| status_of(e) == lookup), &twice("같은 상태의 오류 응답이"))?;
                if !prev.is_empty() && at.is_none() {
                    return Err(missing_prev());
                }
                if positions(arr, |e| status_of(e) == status_num.to_string()).iter().any(|&i| Some(i) != at) {
                    return Err(AppError::conflict(format!("이미 있는 오류 상태입니다: {status_num}")));
                }
                let mut entry = item_at(arr, at);
                put(&mut entry, &ERROR_ORDER, "status", json!(status_num));
                // 코드와 조건은 온 것만 바꾼다. 새 항목은 조건이 있어야 하고, 코드가 없으면 빈 글로 둔다
                match p.get("code").and_then(Value::as_str) {
                    Some(code) => put(&mut entry, &ERROR_ORDER, "code", json!(code.trim())),
                    None if at.is_none() => put(&mut entry, &ERROR_ORDER, "code", json!("")),
                    None => {}
                }
                match p.get("when").and_then(Value::as_str).map(str::trim) {
                    Some(when) if !when.is_empty() => put(&mut entry, &ERROR_ORDER, "when", json!(when)),
                    None if at.is_some() => {}
                    _ => return Err(AppError::bad("오류 발생 조건(when)을 적으십시오")),
                }
                store_item(arr, at, entry);
                Ok(format!("{iid} 오류 응답 {status_num} 반영"))
            } else {
                let fname = p.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if fname.is_empty() {
                    return Err(AppError::bad("필드 이름(name)을 적으십시오"));
                }
                // 고칠 항목: prevKey 가 있으면 그 이름의 항목만, 없으면 같은 이름의 항목. 매개변수는 이름과 위치(in)로 찾는다.
                // [편집]으로 불러온 매개변수는 원래 위치(prevIn)가 함께 오므로 (원래 이름, 원래 위치)의 행만 고친다
                // (위치를 옮겨도 새 위치에 있던 다른 매개변수를 고르지 않게. 그 행이 없으면 404).
                // 그 객체를 바탕으로 온 키만 바꾼다. example·internal 처럼 폼 밖의 키는 남는다
                let lookup = if prev.is_empty() { fname } else { prev };
                let same_name = positions(arr, |e| s(e, "name") == lookup);
                let given_in = (sec == "params").then(|| p.get("in").and_then(Value::as_str).map(param_loc)).flatten();
                let prev_in = Some(req.prev_in.trim()).filter(|x| sec == "params" && !prev.is_empty() && !x.is_empty()).map(param_loc);
                let at = match (prev_in, given_in) {
                    (Some(ploc), _) => match single(&positions(arr, |e| s(e, "name") == prev && param_in(e) == ploc), &twice("이름과 위치가 같은 매개변수가"))? {
                        Some(i) => Some(i),
                        None => return Err(AppError::not_found(format!("{iid} 의 {sec} 에 고칠 '{prev}({ploc})' 항목이 없습니다"))),
                    },
                    (None, Some(loc)) => match single(&positions(arr, |e| s(e, "name") == lookup && param_in(e) == loc), &twice("이름과 위치가 같은 매개변수가"))? {
                        Some(i) => Some(i),
                        // 그 위치에는 없고 이름이 같은 매개변수가 하나뿐이면 그 매개변수의 위치를 옮긴다
                        None if same_name.len() == 1 => Some(same_name[0]),
                        None => None,
                    },
                    (None, None) if sec == "params" => single(&same_name, PARAM_NEEDS_IN)?,
                    (None, None) => single(&same_name, &twice("같은 이름의 항목이"))?,
                };
                if !prev.is_empty() && at.is_none() {
                    return Err(missing_prev());
                }
                let mut item = item_at(arr, at);
                let fresh = at.is_none();
                put(&mut item, &FIELD_ORDER, "name", json!(fname));
                let mut required = p.get("required").and_then(Value::as_bool);
                if sec == "params" {
                    let loc = given_in.unwrap_or_else(|| param_loc(item.get("in").and_then(Value::as_str).unwrap_or("query")));
                    if fresh || given_in.is_some() {
                        put(&mut item, &FIELD_ORDER, "in", json!(loc));
                    }
                    // 이름을 바꾸거나 위치를 옮겨 다른 매개변수와 겹치면 막는다(같은 이름·위치 둘이 되지 않게)
                    if positions(arr, |e| s(e, "name") == fname && param_in(e) == loc).iter().any(|&i| Some(i) != at) {
                        return Err(AppError::conflict(format!("이미 있는 매개변수입니다: {fname}({loc})")));
                    }
                    // 경로 매개변수는 늘 필수
                    if loc == "path" {
                        required = Some(true);
                    }
                } else if positions(arr, |e| s(e, "name") == fname).iter().any(|&i| Some(i) != at) {
                    // 이름을 바꿔 다른 항목과 겹치면 막는다(같은 이름 둘이 되지 않게)
                    return Err(AppError::conflict(format!("이미 있는 이름입니다: {fname}")));
                }
                if let Some(ftype) = p.get("type").and_then(Value::as_str).map(str::trim) {
                    put(&mut item, &FIELD_ORDER, "type", json!(if ftype.is_empty() { "string" } else { ftype }));
                } else if fresh {
                    put(&mut item, &FIELD_ORDER, "type", json!("string"));
                }
                if let Some(req_flag) = required {
                    put(&mut item, &FIELD_ORDER, "required", json!(req_flag));
                } else if fresh {
                    put(&mut item, &FIELD_ORDER, "required", json!(false));
                }
                // 설명: 새 항목은 늘 둔다(빈 글이어도 형제 줄과 같은 모양). 기존 항목은 빈 글로 지우지 않는다
                let desc = p.get("desc").and_then(Value::as_str).map(str::trim);
                match desc {
                    Some(d) if !d.is_empty() => put(&mut item, &FIELD_ORDER, "desc", json!(d)),
                    _ if fresh => put(&mut item, &FIELD_ORDER, "desc", json!(desc.unwrap_or(""))),
                    _ => {}
                }
                match p.get("example") {
                    Some(Value::Null) => {
                        item.shift_remove("example");
                    }
                    Some(ex) => put(&mut item, &FIELD_ORDER, "example", ex.clone()),
                    None => {}
                }
                put_internal_note(&mut item, &FIELD_ORDER, p.get("internalNote").and_then(Value::as_str));
                store_item(arr, at, item);
                Ok(format!("{iid} {sec}.{fname} 항목 반영"))
            }
        }
        "remove_field" => {
            let iid = req.interface_id.trim();
            let sec = req.section.trim();
            let key = req.key.trim();
            if key.is_empty() || !matches!(sec, "params" | "request" | "response" | "errors") {
                return Err(AppError::bad("삭제할 항목의 section 과 key 가 필요합니다"));
            }
            let ifaces = model.get_mut("interfaces").and_then(Value::as_array_mut).ok_or_else(|| AppError::bad("interfaces 목록이 없습니다"))?;
            let target = ifaces.iter_mut().find(|i| s(i, "id") == iid).ok_or_else(|| AppError::not_found(format!("없는 인터페이스입니다: {iid}")))?;
            let map = ensure_object(target);
            if let Some(b) = basis {
                map.insert("basis".into(), b);
            }
            let not_found = || AppError::not_found(format!("{iid} 의 {sec} 에 '{key}' 항목이 없습니다"));
            // 계약이나 그 목록이 아예 없어도 지울 것이 없으므로 같은 답
            let arr = map.get_mut("contract").and_then(|c| c.get_mut(sec)).and_then(Value::as_array_mut).ok_or_else(not_found)?;
            // 지울 항목 하나: 오류는 상태 번호, 매개변수는 이름(과 보냈으면 위치 in), 나머지는 이름으로 찾는다. 둘 이상이면 409
            let given_in = (sec == "params").then(|| req.payload.get("in").and_then(Value::as_str).map(param_loc)).flatten();
            let found = if sec == "errors" {
                positions(arr, |e| status_of(e) == key)
            } else {
                positions(arr, |e| s(e, "name") == key && given_in.is_none_or(|loc| param_in(e) == loc))
            };
            let ambiguous = match (sec, given_in) {
                ("errors", _) => twice("같은 상태의 오류 응답이"),
                ("params", None) => PARAM_NEEDS_IN.to_string(),
                ("params", Some(_)) => twice("이름과 위치가 같은 매개변수가"),
                _ => twice("같은 이름의 항목이"),
            };
            let at = single(&found, &ambiguous)?.ok_or_else(not_found)?;
            arr.remove(at);
            Ok(format!("{iid} {sec}.{key} 항목 삭제"))
        }
        "update_entity" => {
            let eid = req.entity_id.trim();
            if eid.is_empty() {
                return Err(AppError::bad("엔티티 번호(entityId)가 필요합니다"));
            }
            let root_map = ensure_object(model);
            let ents = ensure_array(root_map.entry("entities").or_insert_with(|| json!([])));
            let name = req.payload.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let table = req.payload.get("table").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let desc = req.payload.get("desc").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let cols = req.payload.get("columns").and_then(Value::as_array).cloned();

            if let Some(existing) = ents.iter_mut().find(|e| s(e, "id") == eid) {
                let emap = ensure_object(existing);
                if !name.is_empty() {
                    emap.insert("name".into(), json!(name));
                }
                if !table.is_empty() {
                    emap.insert("table".into(), json!(table));
                }
                if !desc.is_empty() {
                    emap.insert("desc".into(), json!(desc));
                }
                if let Some(c) = cols {
                    if c.is_empty() {
                        return Err(AppError::bad("엔티티에는 최소 1개의 컬럼이 필요합니다"));
                    }
                    emap.insert("columns".into(), Value::Array(c));
                }
                if let Some(b) = basis {
                    emap.insert("basis".into(), b);
                }
            } else {
                if name.is_empty() && table.is_empty() {
                    return Err(AppError::bad("새 엔티티의 이름(name) 또는 테이블명(table)이 필요합니다"));
                }
                // 설명은 지어 넣지 않는다(원본의 설명은 회의용 보기와 OpenAPI 에 그대로 나온다)
                if desc.is_empty() {
                    return Err(AppError::bad("새 엔티티의 설명(desc)을 적으십시오(누가 어떤 데이터를 남기는 테이블인지)"));
                }
                let final_cols = cols.filter(|c| !c.is_empty()).unwrap_or_else(|| {
                    vec![json!({ "name": "id", "type": "uuid", "pk": true, "desc": "고유 식별자" })]
                });
                let mut new_ent = json!({
                    "id": eid,
                    "name": if name.is_empty() { table.clone() } else { name },
                    "table": if table.is_empty() { spec::safe_ident(&req.entity_id) } else { table },
                    "desc": desc,
                    "columns": final_cols,
                });
                if let Some(b) = basis {
                    ensure_object(&mut new_ent).insert("basis".into(), b);
                }
                ents.push(new_ent);
            }
            if !req.interface_id.trim().is_empty()
                && let Some(ifaces) = root_map.get_mut("interfaces").and_then(Value::as_array_mut)
                && let Some(iface) = ifaces.iter_mut().find(|i| s(i, "id") == req.interface_id.trim())
            {
                let imap = ensure_object(iface);
                let link_arr = ensure_array(imap.entry("entities").or_insert_with(|| json!([])));
                if !link_arr.iter().any(|x| x.as_str() == Some(eid)) {
                    link_arr.push(json!(eid));
                }
            }
            Ok(format!("데이터 모델 {eid} 갱신"))
        }
        "upsert_column" => {
            let eid = req.entity_id.trim();
            if eid.is_empty() {
                return Err(AppError::bad("컬럼을 반영할 엔티티 번호(entityId)가 필요합니다"));
            }
            let p = &req.payload;
            let cname = p.get("name").and_then(Value::as_str).unwrap_or("").trim();
            if cname.is_empty() {
                return Err(AppError::bad("컬럼 이름(name)을 적으십시오"));
            }

            let root_map = ensure_object(model);
            let ents = ensure_array(root_map.entry("entities").or_insert_with(|| json!([])));
            let ent = ents.iter_mut().find(|e| s(e, "id") == eid).ok_or_else(|| AppError::not_found(format!("없는 엔티티입니다: {eid}")))?;
            let emap = ensure_object(ent);
            if let Some(b) = basis {
                emap.insert("basis".into(), b);
            }
            let cols = ensure_array(emap.entry("columns").or_insert_with(|| json!([])));
            let prev = req.prev_key.trim();
            // 고칠 컬럼: prevKey 가 있으면 그 이름의 컬럼만, 없으면 같은 이름의 컬럼. 그 객체를 바탕으로 온 키만 바꾼다(pk·ref·unique 처럼 폼에 없는 키는 남는다)
            let lookup = if prev.is_empty() { cname } else { prev };
            let at = single(&positions(cols, |c| s(c, "name") == lookup), &twice("같은 이름의 컬럼이"))?;
            if !prev.is_empty() && at.is_none() {
                return Err(AppError::not_found(format!("{eid} 에 고칠 '{prev}' 컬럼이 없습니다")));
            }
            // 이름을 바꿔 다른 컬럼과 겹치면 막는다(같은 이름 컬럼 둘이 되지 않게. DDL 은 같은 이름 컬럼 하나를 버린다)
            if positions(cols, |c| s(c, "name") == cname).iter().any(|&i| Some(i) != at) {
                return Err(AppError::conflict(format!("이미 있는 컬럼입니다: {eid}.{cname}")));
            }
            let mut col = item_at(cols, at);
            let fresh = at.is_none();
            put(&mut col, &COLUMN_ORDER, "name", json!(cname));
            match p.get("type").and_then(Value::as_str).map(str::trim) {
                Some(t) => put(&mut col, &COLUMN_ORDER, "type", json!(if t.is_empty() { "string" } else { t })),
                None if fresh => put(&mut col, &COLUMN_ORDER, "type", json!("string")),
                None => {}
            }
            // 참거짓 표시는 온 것만: 참이면 넣고 거짓이면 뺀다(원본은 거짓을 적지 않는 모양)
            for flag in ["pk", "nullable", "unique"] {
                match p.get(flag).and_then(Value::as_bool) {
                    Some(true) => put(&mut col, &COLUMN_ORDER, flag, json!(true)),
                    Some(false) => {
                        col.shift_remove(flag);
                    }
                    None => {}
                }
            }
            // 기본 키는 NULL 을 받지 않고 늘 유일하다
            if col.get("pk").and_then(Value::as_bool) == Some(true) {
                col.shift_remove("nullable");
                col.shift_remove("unique");
            }
            match p.get("ref").and_then(Value::as_str).map(str::trim) {
                Some("") => {
                    col.shift_remove("ref");
                }
                Some(r) => put(&mut col, &COLUMN_ORDER, "ref", json!(r)),
                None => {}
            }
            let desc = p.get("desc").and_then(Value::as_str).map(str::trim);
            match desc {
                Some(d) if !d.is_empty() => put(&mut col, &COLUMN_ORDER, "desc", json!(d)),
                _ if fresh => put(&mut col, &COLUMN_ORDER, "desc", json!(desc.unwrap_or(""))),
                _ => {}
            }
            put_internal_note(&mut col, &COLUMN_ORDER, p.get("internalNote").and_then(Value::as_str));
            store_item(cols, at, col);
            Ok(format!("데이터 모델 {eid}.{cname} 컬럼 반영"))
        }
        other => Err(AppError::bad(format!("지원하지 않는 계약 편집 명령입니다: {other}"))),
    }
}

/// `PATCH /p/{slug}/api/backend/contract`
pub async fn patch_contract(
    State(state): State<Shared>,
    user: AuthUser,
    Path(slug): Path<String>,
    Json(body): Json<PatchBackendContractRequest>,
) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_WORK, "API 계약 편집")?;
    let folder = match (ctx.design_source, &ctx.folder) {
        ("folder", Some(f)) => FsPath::new(f).to_path_buf(),
        ("git", _) => {
            return Err(AppError::conflict(
                "Git 저장소 연동 프로젝트는 로컬 작업 공간에서 수정 후 PR로 제출합니다. [지시문 복사]로 에이전트에게 전달하십시오",
            ))
        }
        _ => return Err(AppError::conflict("이 프로젝트에는 설계 작업 폴더가 없습니다")),
    };
    let guard = state.project_lock(ctx.id).write_owned().await;
    let design_dir = folder.join("design");
    if !design_dir.join("model.json").is_file() {
        return Err(AppError::conflict("작업본(design/model.json)이 없습니다"));
    }
    // 근거는 서버가 세션 기록에서 정한다(없는 근거·내부 메모 코멘트는 여기서 막는다)
    let basis = match body.basis.as_ref().filter(|b| !b.is_null()) {
        Some(raw) => resolve_basis(&rv_of(&ctx, &user)?, Some(raw), &check::CheckPolicy::load(&design_dir))?,
        None => None,
    };

    // 파일을 쓰는 일부터 감사 기록까지는 따로 도는 작업에서 끝낸다. 요청이 도중에 끊겨 이 핸들러가 버려져도
    // 작업은 끝까지 가서, 작업본은 바뀌었는데 기록이 빠지는 일이 없다. 잠금도 그 작업이 쥐고 있다가 놓는다
    let job_state = state.clone();
    let (project, user_id, show_work) = (ctx.id, user.id, ctx.settings.show_work);
    let job = tokio::spawn(async move {
        let _guard = guard;
        let audit_basis = basis.clone().unwrap_or(Value::Null);
        let written = tokio::task::spawn_blocking(move || {
            let written = write_contract_patch(&design_dir, body, basis)?;
            // 구성도(SVG)도 함께 최신 상태로 맞춤
            let _ = figures::sync(&design_dir, false);
            Ok::<_, AppError>(written)
        })
        .await
        .map_err(|e| AppError::from(anyhow::anyhow!("계약 편집 작업이 끝나지 못했습니다: {e}")))??;
        // 작업본이 아직 보이지 않던 프로젝트라면 바로 확인할 수 있게 showWork 활성화
        if !show_work {
            let _ = sqlx::query("update projects set settings = settings || $2 where id = $1")
                .bind(project)
                .bind(json!({ "showWork": true }))
                .execute(&job_state.db)
                .await;
        }
        job_state
            .audit(Some(user_id), Some(project), "design.backend_contract", json!({ "summary": written.action, "basis": audit_basis }))
            .await;
        Ok::<_, AppError>(written)
    });
    let written = job.await.map_err(|e| AppError::from(anyhow::anyhow!("계약 편집 작업이 끝나지 못했습니다: {e}")))??;

    let spec_bundle = spec::generate_bundle_from_model(&written.candidate);
    Ok(Json(json!({
        "passed": true,
        "action": written.action,
        "checkSummary": written.report.summary(),
        "preexistingErrors": written.preexisting,
        // 서식을 살리지 못하면 쓰지 않고 409 로 돌려주므로, 반영된 편집은 늘 바뀐 자리만 고친 것이다
        "formatPreserved": true,
        "coverage": spec_bundle.coverage,
        "openapiJson": spec_bundle.openapi_json,
        "openapiYaml": spec_bundle.openapi_yaml,
        "ddlSql": spec_bundle.ddl_sql,
    })))
}

/// 작업본에 계약 편집을 쓴 결과
struct ContractWrite {
    candidate: Value,
    action: String,
    /// 쓰고 난 뒤의 검사 결과
    report: check::Report,
    /// 편집 전부터 있던 검사 오류 가운데 지금도 남은 것
    preexisting: Vec<String>,
}

/// 계약 편집을 작업본(`design/model.json`)에 쓴다.
/// - 원본 글의 서식을 살려 바뀐 자리만 고친다. 못 하면 원본을 건드리지 않고 409(파일 전체를 다시 쓰지 않는다)
/// - 편집 전부터 있던 검사 오류로는 막지 않는다. 이 편집으로 새 오류가 생기면 원본 바이트로 되돌리고 422
/// - 읽기부터 검사·되돌림까지 그 작업본의 실제 파일 잠금(`model_file_lock`)을 쥔다
fn write_contract_patch(design_dir: &FsPath, req: PatchBackendContractRequest, basis: Option<Value>) -> AppResult<ContractWrite> {
    let model_path = design_dir.join("model.json");
    let file_lock = model_file_lock(&model_path);
    let _held = file_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let original = String::from_utf8(fs::read(&model_path)?).map_err(|_| AppError::bad("model.json 파싱 실패: UTF-8 글이 아닙니다"))?;
    let mut candidate: Value = serde_json::from_str(&original).map_err(|e| AppError::bad(format!("model.json 파싱 실패: {e}")))?;
    let action = apply_contract_patch(&mut candidate, req, basis)?;

    let text = render_model(&original, &candidate)?;
    let before = check::check(design_dir, check::Options { work: true });
    replace_model_file(&model_path, text.as_bytes())?;

    let report = check::check(design_dir, check::Options { work: true });
    let fresh = new_check_errors(&before.errors, &report.errors);
    if !fresh.is_empty() {
        replace_model_file(&model_path, original.as_bytes())?;
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("설계 정합성 검사에서 새 오류가 생겨 반영하지 않았습니다({}건): {}", fresh.len(), fresh.iter().take(3).copied().collect::<Vec<_>>().join(" · ")),
        ));
    }
    // 새 오류가 없으므로 남은 오류는 모두 편집 전부터 있던 것
    let preexisting = report.errors.clone();
    Ok(ContractWrite { candidate, action, report, preexisting })
}

/// 고친 값을 원본 글의 서식을 살려 글로 만든다. 살리지 못하면 쓰지 않고 409 로 그 까닭을 돌려준다.
/// 파일 전체를 다시 쓰면 바뀐 자리를 알 수 없게 되고, 편집과 무관한 항목의 같은 키(앞의 값)까지 말없이 사라지므로 그렇게 하지 않는다
fn render_model(original: &str, candidate: &Value) -> AppResult<String> {
    match json_edit::patch_preserving_format(original, candidate) {
        // 다시 읽어 값이 같을 때만 쓴다(서식을 살리다 값이 바뀌지 않게)
        Ok(text) if serde_json::from_str::<Value>(&text).is_ok_and(|v| v == *candidate) => Ok(text),
        Ok(_) => Err(AppError::conflict("작업본(design/model.json)을 고친 글이 고친 값과 달라 반영하지 않았습니다. 원본은 그대로입니다")),
        Err(err) => Err(AppError::conflict(format!("작업본(design/model.json)을 바뀐 자리만 고치지 못해 반영하지 않았습니다. 원본은 그대로입니다: {err}"))),
    }
}

/// 작업본 파일마다 하나인 프로세스 전역 잠금. 열쇠는 링크를 따라간 실제 경로다.
/// 프로젝트 잠금은 프로젝트마다 따로라, 같은 실제 파일을 링크로 쓰거나 같은 폴더로 등록한 두 프로젝트의 편집이
/// 서로의 읽기·쓰기·되돌림 사이에 끼지 않게 이 잠금으로 차례를 정한다
fn model_file_lock(path: &FsPath) -> std::sync::Arc<std::sync::Mutex<()>> {
    type Locks = std::sync::Mutex<HashMap<std::path::PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>;
    static LOCKS: std::sync::OnceLock<Locks> = std::sync::OnceLock::new();
    let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut locks = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.entry(key).or_default().clone()
}

/// 옆 파일에 다 쓴 뒤 이름을 바꿔 한 번에 갈아 끼운다(쓰다 멈춰도 반쯤 쓴 원본이 남지 않게).
/// 링크로 둔 작업본은 링크가 가리키는 실제 파일을 갈아 끼우고(링크는 링크로 남는다), 원래 파일의 권한을 새 파일에 옮긴다.
/// 옆 파일 이름에는 프로세스 번호와 증가 번호를 붙여 새로 만든다(`model.json.<프로세스>.<번호>.tmp`). 이미 있는 이름은
/// 남(다른 편집, 다른 서버)의 것이라 지우거나 덮지 않고 다음 번호를 쓴다. 실패하면 자기가 만든 옆 파일만 지운다
fn replace_model_file(path: &FsPath, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let perms = fs::metadata(&target).map(|m| m.permissions()).ok();
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "model.json".into());
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    // 다 쓰기 전에는 남이 읽지 못하게 만들고, 쓴 뒤에 원래 권한을 준다
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut tries = 0;
    let (tmp, mut file) = loop {
        let tmp = target.with_file_name(format!("{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        match open.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 64 => tries += 1,
            Err(e) => return Err(e),
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let done = written
        .and_then(|()| perms.map_or(Ok(()), |p| fs::set_permissions(&tmp, p)))
        .and_then(|()| fs::rename(&tmp, &target));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// `파일:행: 내용` 모양의 검사 오류를 (`파일: 내용`, 행)으로 나눈다
fn split_line_no(err: &str) -> Option<(String, u64)> {
    let (place, rest) = err.split_once(':')?;
    let (line, tail) = rest.split_once(':')?;
    if place.is_empty() || place.contains(char::is_whitespace) || line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((format!("{place}:{tail}"), line.parse().ok()?))
}

/// 편집 뒤 검사 오류 가운데 편집 전에 없던 것.
/// - 글자가 같으면 같은 오류
/// - 행 번호만 다른 오류(`model.json:12: 내부 표기 …`)는 앞쪽 줄이 늘거나 줄어 밀린 것이므로, 번호가 가장 가까운 것끼리 짝짓는다
fn new_check_errors<'a>(before: &[String], after: &'a [String]) -> Vec<&'a str> {
    let mut taken = vec![false; after.len()];
    let mut moved = Vec::new();
    for old in before {
        match (0..after.len()).find(|&i| !taken[i] && after[i] == *old) {
            Some(i) => taken[i] = true,
            None => moved.extend(split_line_no(old)),
        }
    }
    for (key, line) in moved {
        let nearest = (0..after.len())
            .filter(|&i| !taken[i])
            .filter_map(|i| split_line_no(&after[i]).filter(|(k, _)| *k == key).map(|(_, l)| (i, l.abs_diff(line))))
            .min_by_key(|&(_, gap)| gap);
        if let Some((i, _)) = nearest {
            taken[i] = true;
        }
    }
    after.iter().zip(taken).filter(|(_, t)| !t).map(|(e, _)| e.as_str()).collect()
}

// ---- 3. Mock 시뮬레이션 & 로컬 백엔드(`127.0.0.1`) 실호출 + Contract Drift 진단 ----

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct SimulateBackendRequest {
    pub version: String,
    pub view: String,
    pub interface_id: String,
    /// `mock` · `live`
    pub mode: String,
    /// `ok` · `empty` · `400` · `401` · `403` · `500`
    pub scenario: String,
    /// `live` 일 때 호출할 루프백 서버 주소(예: `http://127.0.0.1:18080`)
    pub base_url: String,
    pub path_params: BTreeMap<String, String>,
    pub query_params: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Value>,
    /// `live` 에서 일부러 보낸 오류 요청의 기대 상태(계약에 선언한 오류 가운데 고른 것). 없으면 성공 경로를 확인하는 호출이다
    pub expect_error: Option<u16>,
}

/// 로컬 백엔드 실호출을 받을지. 요청은 서버가 보내므로 '로컬'은 서버 컴퓨터다.
/// - 서버가 이 컴퓨터에서만 접속되게(루프백) 떠 있으면 서버 컴퓨터가 곧 사용자의 컴퓨터라 받는다
/// - 다른 컴퓨터에서도 접속되는 서버(공유 서버)는 서버 관리자가 `--allow-live-backend` 로 켰을 때만 받는다
pub fn live_backend_allowed(bind: SocketAddr, allow: bool) -> bool {
    bind.ip().is_loopback() || allow
}

/// Host 머리글이 이 컴퓨터를 가리키는지(127.0.0.1, localhost, [::1]. 포트는 보지 않음)
fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// 프록시가 붙이는 머리글. 하나라도 있으면 요청이 다른 컴퓨터에서 왔을 수 있다
const PROXY_HEADERS: [&str; 19] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-forwarded-port",
    "x-forwarded-server",
    "x-forwarded-prefix",
    "x-forwarded-scheme",
    "x-forwarded-ssl",
    "x-original-forwarded-for",
    "x-original-host",
    "x-real-ip",
    "x-client-ip",
    "x-cluster-client-ip",
    "true-client-ip",
    "cf-connecting-ip",
    "fastly-client-ip",
    "x-envoy-external-address",
    "via",
];

/// 머리글 이름을 흔히 쓰는 꼴로 쓴다(`x-forwarded-for` → `X-Forwarded-For`, `cf-connecting-ip` → `CF-Connecting-IP`)
fn header_title(name: &str) -> String {
    name.split('-')
        .map(|part| match part {
            "ip" | "cf" => part.to_ascii_uppercase(),
            _ => {
                let mut chars = part.chars();
                chars.next().map(|first| first.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// 요청이 다른 컴퓨터에서 왔을 수 있는 까닭. 서버가 루프백에만 떠 있어도 같은 컴퓨터의 프록시(https) 뒤라면 다른 컴퓨터에서 온다
/// - https 뒤에 두는 설정(`--cookie-secure`)이 켜져 있음
/// - 프록시가 붙이는 머리글(`PROXY_HEADERS`)이 있음(처음 찾은 머리글)
/// - Host 가 이 컴퓨터를 가리키는 이름이 아님(받은 Host)
///
/// 한계: Host 를 `127.0.0.1:<포트>` 로 바꾸고 아무 머리글도 붙이지 않는 프록시(nginx 의 `proxy_pass` 기본 설정) 뒤에서는
/// 같은 컴퓨터에서 온 요청과 구별할 수 없다. 그래서 프록시 뒤에 둘 때는 `--cookie-secure` 를 반드시 켠다(README)
fn reached_from_elsewhere(headers: &HeaderMap, cookie_secure: bool) -> Option<LiveBlocked> {
    if cookie_secure {
        return Some(LiveBlocked::CookieSecure);
    }
    if let Some(h) = PROXY_HEADERS.iter().find(|h| headers.contains_key(**h)) {
        return Some(LiveBlocked::Proxy(h));
    }
    match headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        Some(host) if !is_loopback_host(host) => Some(LiveBlocked::Host(host.chars().take(80).collect())),
        _ => None,
    }
}

/// 이 요청에 로컬 백엔드 실호출을 막는 까닭(서버 설정: 듣는 주소, 관리자 스위치, https 설정, 그리고 요청이 온 길). 받으면 없다
fn live_backend_block(cfg: &Config, headers: &HeaderMap) -> Option<LiveBlocked> {
    if cfg.allow_live_backend {
        None
    } else if !live_backend_allowed(cfg.bind, false) {
        Some(LiveBlocked::Shared)
    } else {
        reached_from_elsewhere(headers, cfg.cookie_secure)
    }
}

/// 로컬 백엔드 실호출을 막는 까닭(화면에 보이는 글과 응답 상태). 무엇 때문에 막았는지 사실대로 알린다
#[derive(Debug, Clone, PartialEq, Eq)]
enum LiveBlocked {
    /// 설계 작업 권한이 없음
    NeedsWork,
    /// 공유 서버(다른 컴퓨터에서 접속되는 주소에 떠 있음)
    Shared,
    /// https 프록시 뒤에 두는 설정(`--cookie-secure`)이 켜져 있음
    CookieSecure,
    /// 요청에 프록시가 붙이는 머리글이 있음(그 머리글 이름)
    Proxy(&'static str),
    /// Host 머리글이 이 컴퓨터를 가리키지 않음(받은 Host)
    Host(String),
}

impl LiveBlocked {
    /// 백엔드 번들의 `liveBlockedReason`(설계 작업자에게만 보임). `port` 는 서버가 듣는 포트
    fn reason(&self, port: u16) -> String {
        match self {
            Self::NeedsWork => LIVE_NEEDS_WORK.to_string(),
            Self::Shared => LIVE_OFF_ON_SHARED.to_string(),
            Self::CookieSecure => "이 서버는 https 프록시 뒤에 두는 설정(--cookie-secure)으로 떠 있어, 다른 컴퓨터에서 온 요청일 수 있으므로 로컬 백엔드 실호출을 막았습니다(서버 관리자가 --allow-live-backend 로 켤 수 있음)".to_string(),
            Self::Proxy(h) => format!(
                "FEEDEV 에 프록시를 거쳐 접속해({} 머리글) 다른 컴퓨터에서 온 요청일 수 있어 로컬 백엔드 실호출을 막았습니다. 프록시 없이 http://127.0.0.1:{port} 로 열거나, 서버 관리자가 --allow-live-backend 로 켜십시오",
                header_title(h)
            ),
            Self::Host(host) => format!(
                "FEEDEV 에 이 컴퓨터가 아닌 주소(Host: {host})로 접속해 다른 컴퓨터에서 온 요청일 수 있어 로컬 백엔드 실호출을 막았습니다. http://127.0.0.1:{port} 로 열거나, 서버 관리자가 --allow-live-backend 로 켜십시오"
            ),
        }
    }
    /// 실호출 요청을 거절할 때의 오류
    fn error(&self, port: u16) -> AppError {
        match self {
            Self::NeedsWork => AppError::forbidden("로컬 백엔드 실호출 권한이 없습니다(설계 작업 권한이 있어야 합니다)"),
            Self::Shared => AppError::forbidden(
                "이 서버는 다른 컴퓨터에서도 접속되도록 떠 있어 로컬 백엔드 실호출이 꺼져 있습니다. 실호출은 서버가 보내므로 사용자의 컴퓨터가 아니라 서버 컴퓨터의 127.0.0.1 로 갑니다. 서버를 이 컴퓨터에서만 접속되게(127.0.0.1) 띄우거나, 서버 관리자가 --allow-live-backend 로 켜십시오",
            ),
            Self::CookieSecure => AppError::forbidden(
                "이 서버는 https 프록시 뒤에 두는 설정(--cookie-secure)으로 떠 있어, 다른 컴퓨터에서 온 요청일 수 있으므로 로컬 백엔드 실호출을 막았습니다. 실호출은 서버가 보내므로 서버 컴퓨터의 127.0.0.1 로 갑니다. 이 컴퓨터에서만 쓰는 서버면 --cookie-secure 없이 띄우거나, 서버 관리자가 --allow-live-backend 로 켜십시오",
            ),
            Self::Proxy(_) | Self::Host(_) => AppError::forbidden(self.reason(port)),
        }
    }
}

/// 실호출 관문: 백엔드 번들의 `liveAllowed`·`liveBlockedReason` 과 실호출 요청(`simulate` mode=live)이 함께 쓴다.
/// `can_work` 는 이 사람에게 이 프로젝트의 설계 작업 권한이 있는지
fn live_gate(cfg: &Config, can_work: bool, headers: &HeaderMap) -> Result<(), LiveBlocked> {
    if !can_work {
        return Err(LiveBlocked::NeedsWork);
    }
    match live_backend_block(cfg, headers) {
        Some(blocked) => Err(blocked),
        None => Ok(()),
    }
}

/// 실호출을 막은 시도도 감사 기록에 남긴다(누가 어느 주소로 보내려 했는지)
fn rejected_live_detail(body: &SimulateBackendRequest, reason: &str) -> Value {
    json!({
        "rejected": true,
        "reason": reason,
        "interface": body.interface_id.chars().take(80).collect::<String>(),
        "baseUrl": body.base_url.trim().chars().take(200).collect::<String>(),
    })
}

/// 감사 기록을 따로 도는 작업으로 남긴다. 요청이 도중에 끊겨 핸들러가 버려져도 기록은 끝까지 쓴다
async fn audit_detached(state: &Shared, user: uuid::Uuid, project: uuid::Uuid, action: &'static str, detail: Value) {
    let st = state.clone();
    let _ = tokio::spawn(async move { st.audit(Some(user), Some(project), action, detail).await }).await;
}

/// Host 머리글(`127.0.0.1:4320`, `[::1]:4320`)의 포트. 포트를 적지 않았으면 없다
fn host_port(host: &str) -> Option<u16> {
    host.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok())
}

/// 루프백(`http://127.0.0.1:<port>` 또는 `http://localhost:<port>`)만 허용하고 외부 망·자기 자신 호출을 차단한다.
/// `own_ports`: 서버 자신의 포트(실제로 듣는 포트, Host 머리글의 포트)
pub fn validate_local_backend_base(raw: &str, own_ports: &[u16]) -> AppResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::bad("연결할 로컬 백엔드 주소(예: http://127.0.0.1:8080)를 입력하십시오"));
    }
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| AppError::bad("로컬 백엔드 실호출은 http://127.0.0.1:<포트> 또는 http://localhost:<포트> 주소만 허용합니다"))?;
    // 게이트웨이의 기본 경로는 허용하되 인코딩된 구분자, 빈 구간, 상위 경로 등은 받지 않는다.
    let (authority, prefix) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    for segment in prefix.split('/').skip(1) {
        if matches!(segment, "" | "." | "..") || !segment.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')) {
            return Err(AppError::bad("기본 경로를 확인하세요. 예시 주소는 http://127.0.0.1:8080/api 입니다"));
        }
    }
    let (host, port_str) = authority
        .split_once(':')
        .ok_or_else(|| AppError::bad("로컬 백엔드 포트를 명시하십시오(예: http://127.0.0.1:8080)"))?;
    if !matches!(host, "127.0.0.1" | "localhost") {
        return Err(AppError::bad("보안 정책상 루프백(127.0.0.1 또는 localhost) 외 외부 서버로는 요청을 보낼 수 없습니다"));
    }
    let port: u16 = port_str.parse().ok().filter(|p| *p > 0).ok_or_else(|| AppError::bad("유효한 포트 번호(1~65535)가 아닙니다"))?;
    if own_ports.contains(&port) {
        return Err(AppError::bad("FEEDEV 서버 자신의 포트로 실호출을 보낼 수 없습니다. 대상 백엔드 포트를 지정하십시오"));
    }
    Ok(format!("http://127.0.0.1:{port}{prefix}"))
}

fn percent_encode_segment(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn resolve_request_path(template: &str, path_params: &BTreeMap<String, String>, query_params: &BTreeMap<String, String>) -> String {
    build_request_path(template, path_params, query_params, false)
}

/// 화면·저장·감사 기록에 두는 보낸 요청 주소. 보낸 주소(`resolve_request_path`)와 같되, 이름이 비밀값 꼴(`secret_name`: token·password·apikey 등)인
/// 경로값·쿼리 값 자리에는 값 대신 `SECRET_HIDDEN` 을 둔다. 보낼 때는 실제 값을 쓴다
/// (토큰을 쿼리로 받는 레거시의 `?access_token=…` 이 동작 비교 결과·저장·감사 기록에 남지 않게. JSON 본문의 비밀값 칸·머리글 값과 같은 규칙)
fn shown_request_path(template: &str, path_params: &BTreeMap<String, String>, query_params: &BTreeMap<String, String>) -> String {
    build_request_path(template, path_params, query_params, true)
}

/// `hide` 이면 비밀값 이름의 경로값·쿼리 값을 가린다(보여 주는 주소). 비운 경로값은 보낸 것과 같이 `sample-1` 을 둔다(비밀값이 아니다)
fn build_request_path(template: &str, path_params: &BTreeMap<String, String>, query_params: &BTreeMap<String, String>, hide: bool) -> String {
    let base_template = template.split('?').next().unwrap_or(template);
    let mut segs = Vec::new();
    for seg in base_template.split('/') {
        if seg.is_empty() {
            continue;
        }
        let pname = seg
            .strip_prefix(':')
            .map(|x| x.chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect::<String>())
            .or_else(|| seg.strip_prefix('{').and_then(|x| x.strip_suffix('}')).map(str::to_string));
        if let Some(pn) = pname.filter(|x| !x.is_empty()) {
            let given = path_params.get(&pn).map(String::as_str).filter(|v| !v.is_empty());
            match given {
                Some(_) if hide && secret_name(&pn) => segs.push(SECRET_HIDDEN.to_string()),
                _ => segs.push(percent_encode_segment(given.unwrap_or("sample-1"))),
            }
        } else {
            segs.push(seg.to_string());
        }
    }
    let mut built = format!("/{}", segs.join("/"));
    let non_empty_q: Vec<String> = query_params
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        .map(|(k, v)| {
            let value = if hide && secret_name(k.trim()) { SECRET_HIDDEN.to_string() } else { percent_encode_segment(v.trim()) };
            format!("{}={value}", percent_encode_segment(k.trim()))
        })
        .collect();
    if !non_empty_q.is_empty() {
        built.push('?');
        built.push_str(&non_empty_q.join("&"));
    }
    built
}

/// 계약 타입 글자를 견줄 꼴로 바꾼다: 앞뒤 빈칸을 떼고 소문자로(`" String[] "` → `string[]`).
/// Mock(예시 값·목록 고르기)과 진단(타입 비교·목록 고르기)이 모두 이것으로 견주어, 손으로 쓴 타입 글자 때문에 둘이 어긋나지 않게 한다
fn contract_type(ty: &str) -> String {
    ty.trim().to_ascii_lowercase()
}

/// 글자 목록(`string[]`) 타입인지. 글자 목록은 원소 필드(`item.*`)를 담는 목록이 아니다
fn is_text_list_type(ty: &str) -> bool {
    contract_type(ty) == "string[]"
}

fn value_matches_contract_type(val: &Value, expected: &str) -> bool {
    if val.is_null() {
        return true;
    }
    match contract_type(expected).as_str() {
        "int" | "integer" | "i32" | "i64" | "bigint" | "smallint" => val.is_i64() || val.is_u64(),
        "number" | "float" | "double" | "decimal" | "numeric" => val.is_number(),
        "bool" | "boolean" => val.is_boolean(),
        "array" | "list" | "string[]" => val.is_array(),
        "object" | "json" | "jsonb" | "map" => val.is_object(),
        _ => val.is_string(),
    }
}

fn is_array_type(ty: &str) -> bool {
    matches!(contract_type(ty).as_str(), "array" | "list" | "string[]")
}

/// `YYYY-MM-DD` 날짜
fn is_ymd(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
        && chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").is_ok()
}

/// 실제 값으로 계약 타입을 짐작한다(미선언 필드를 1-클릭으로 계약에 넣을 때 쓴다)
fn infer_contract_type(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::String(t) if t.len() == 36 && uuid::Uuid::try_parse(t).is_ok() => "uuid",
        Value::String(t) if is_ymd(t) => "date",
        Value::String(t) if chrono::DateTime::parse_from_rfc3339(t).is_ok() => "timestamptz",
        Value::String(_) | Value::Null => "string",
    }
}

/// 목록이 흔히 드는 키. 계약에 목록(`items`, 배열 필드, `item.*`)이 있을 때만 이 키로 찾는다
const LIST_KEYS: [&str; 10] = ["items", "articles", "comments", "tags", "users", "rows", "results", "data", "list", "records"];
/// 응답을 흔히 감싸는 봉투 키(RealWorld `{ "article": {...} }`, SI 계열 `{ "code", "message", "data": {...} }` 등)
const ENVELOPE_KEYS: [&str; 8] = ["data", "result", "article", "user", "profile", "comment", "item", "payload"];

/// 응답 계약 필드 하나
struct DeclaredField<'a> {
    definition: &'a Value,
    /// 계약에 적힌 이름. 보고에 그대로 쓴다(`item.id`)
    name: &'a str,
    /// 응답에서 찾는 이름(목록 원소 필드는 `item.` 을 뗀 것)
    key: &'a str,
    ty: &'a str,
    required: bool,
    /// 목록 원소 필드(`item.x`)
    item: bool,
}

/// 응답 본문의 생김새: 목록(본문 또는 봉투 안), 단건 봉투
#[derive(Default)]
struct BodyShape<'a> {
    /// 본문을 감싼 봉투의 키(`{ "article": {...} }` 의 article, `{ "code", "data": { "items": [...] } }` 의 data)
    envelope_key: Option<&'a str>,
    /// 봉투 안 객체. 최상위 필드를 본문 다음으로 여기서 찾는다
    envelope: Option<&'a Map<String, Value>>,
    /// 목록이 든 키(본문, 봉투가 있으면 봉투 안). 본문 자체가 배열이면 없다
    list_key: Option<&'a str>,
    /// 목록(배열 값)
    list: Option<&'a Value>,
    /// 오류를 알리는 응답이라 이름이 다른 목록으로 짐작하지 않은 배열과 그 근거(`("result", "code: COMMON400")`). 목록이 누락이면 요약에 알린다
    withheld: Option<(&'a str, String)>,
}

/// 원소가 모두 객체인 목록(빈 목록 포함)
fn records(a: &[Value]) -> bool {
    a.iter().all(Value::is_object)
}

/// 목록 응답의 계약인지: 원소 필드(`item.*`)가 있거나 이름이 items 인 배열 필드가 있다.
/// 단건 응답의 계약(`{ article: {..., tagList} }` 등)에서는 목록을 짐작해 찾지 않는다(다른 배열이 그 필드를 맡아 드리프트를 놓치지 않게)
fn list_contract(fields: &[DeclaredField]) -> bool {
    fields.iter().any(|f| f.item || (f.key == "items" && is_array_type(f.ty)))
}

/// 목록 응답에서 목록 옆에 오는 건수·이어 받기 필드의 이름인지(`totalCount`, `nextCursor`, `page`, `hasNext` 등).
/// 이 밖의 계약 필드가 든 객체는 단건 응답으로 본다(주문 상세의 `orderId` 옆 `orderLines` 를 목록으로 짐작하지 않게)
fn list_meta(key: &str) -> bool {
    let low = key.to_ascii_lowercase();
    low.ends_with("count")
        || low.contains("cursor")
        || low.contains("page")
        || matches!(
            low.as_str(),
            "total" | "totalelements" | "totalitems" | "totalresults" | "totalrecords" | "totalrows" | "next" | "prev" | "previous" | "offset" | "limit" | "size" | "hasnext" | "hasmore" | "hasprevious" | "first" | "last"
        )
}

/// 오류 본문을 감싸는 키(`{ "error": { "code", "details": [...] } }`). 이 키의 객체는 오류를 설명하는 필드만 맡을 때 봉투로 보지 않고, 그 안의 배열은 목록으로 짐작하지 않는다
fn error_key(key: &str) -> bool {
    matches!(key.to_ascii_lowercase().as_str(), "error" | "errors" | "err" | "fault" | "exception")
}

/// 키 이름을 견줄 꼴로 바꾼다: 소문자, 글자·숫자만(`result_code`·`resultCode` → resultcode)
fn key_form(key: &str) -> String {
    key.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// 이름·값을 소문자 낱말로 나눈다(camelCase·snake_case·kebab-case·빈칸, 글자와 숫자 사이, 대문자 낱말의 끝):
/// `fieldErrors` → [field, errors], `error_list` → [error, list], `COMMON400` → [common, 400], `HTTPStatus` → [http, status]
fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() {
            let p = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if (p.is_lowercase() && c.is_uppercase()) || p.is_numeric() != c.is_numeric() || (p.is_uppercase() && c.is_uppercase() && next_lower) {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 실패를 뜻하는 낱말이 있는지(`ERR_001`, `INVALID_CURSOR`, `NOT_FOUND`, `fail`). 바로 앞에 no·non 이 있으면 세지 않는다(`NO_ERROR`)
fn failure_words(w: &[String]) -> bool {
    w.iter().enumerate().any(|(i, x)| {
        let negated = i > 0 && matches!(w[i - 1].as_str(), "no" | "non" | "without");
        let next = w.get(i + 1).map(String::as_str);
        !negated
            && (matches!(
                x.as_str(),
                "error" | "errors" | "err" | "fail" | "failed" | "failure" | "fault" | "invalid" | "illegal" | "unauthorized" | "unauthenticated" | "forbidden" | "denied" | "exception" | "timeout" | "expired" | "notfound" | "badrequest"
            ) || (x == "not" && matches!(next, Some("found" | "allowed")))
                || (x == "bad" && next == Some("request")))
    })
}

/// 성공을 뜻하는 낱말이 있는지(`OK`, `SUCCESS_0000`, `NORMAL_SERVICE`, `NONE`)
fn success_words(w: &[String]) -> bool {
    w.iter().any(|x| matches!(x.as_str(), "ok" | "success" | "successful" | "succeeded" | "succeed" | "normal" | "none"))
}

/// 결과 코드·상태 값이 뜻하는 것
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    Success,
    Failure,
    /// 성공인지 실패인지 모름(`1000`, `"S"`, `"C001"`, 업무 상태 `"ACTIVE"`). 실패로 보지 않는다
    Unknown,
}

/// 숫자 코드: 0·200번대는 성공, 음수와 4·5 로 시작하는 세~다섯 자리(400·4001·40013)는 실패, 나머지(1·1000·20000)는 모름
fn number_outcome(n: i64) -> Outcome {
    if n < 0 {
        return Outcome::Failure;
    }
    if n == 0 || (200..300).contains(&n) {
        return Outcome::Success;
    }
    let digits = n.to_string();
    if (3..=5).contains(&digits.len()) && matches!(digits.as_bytes()[0], b'4' | b'5') {
        Outcome::Failure
    } else {
        Outcome::Unknown
    }
}

/// 정수로 읽을 수 있는 숫자(`400`, `400.0`)
fn whole_number(n: &serde_json::Number) -> Option<i64> {
    n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 1e15).map(|f| f as i64))
}

/// 결과 코드 값(`code`, `resultCode` 등)이 뜻하는 것. 없음(null·빈 글)은 성공. 글은 낱말로 본다: 성공 낱말(ok·success·normal·none)이 있으면 성공,
/// 실패 낱말(error·fail·invalid 등)이 있거나 E·F 한 글자로 시작하면(`E400`, `F`) 실패, 아니면 끝 숫자로 본다
/// (`"0000"`·`"COMMON200"`·`"S0000"`·`"INFO-000"` 은 성공, `"COMMON400"`·`"MEMBER4001"` 은 실패, `"S"`·`"C001"`·`"EVENT"` 는 모름)
fn code_outcome(v: &Value) -> Outcome {
    match v {
        Value::Null => Outcome::Success,
        Value::Number(n) => whole_number(n).map_or(Outcome::Unknown, number_outcome),
        Value::String(t) => {
            let w = words(t);
            if w.is_empty() || success_words(&w) {
                Outcome::Success
            } else if failure_words(&w) || matches!(w[0].as_str(), "e" | "f") {
                Outcome::Failure
            } else {
                match w.iter().rev().find(|x| x.bytes().all(|b| b.is_ascii_digit())) {
                    Some(d) if d.bytes().all(|b| b == b'0') => Outcome::Success,
                    Some(d) => d.parse::<i64>().map_or(Outcome::Unknown, number_outcome),
                    None => Outcome::Unknown,
                }
            }
        }
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => Outcome::Unknown,
    }
}

/// 상태 값(`status`): 숫자(글자로 적은 숫자 포함)는 숫자 코드로 본다. 글은 error·fail 낱말일 때만 실패(`"error"`, `"FAILED"`)이고
/// 업무 상태(`"ACTIVE"`, `"PUBLISHED"`, 만료·거절 같은 `"EXPIRED"`·`"DENIED"`)는 모름이다
fn status_outcome(v: &Value) -> Outcome {
    match v {
        Value::Null => Outcome::Success,
        Value::Number(n) => whole_number(n).map_or(Outcome::Unknown, number_outcome),
        Value::String(t) if !t.trim().is_empty() && t.trim().bytes().all(|b| b.is_ascii_digit()) => t.trim().parse::<i64>().map_or(Outcome::Unknown, number_outcome),
        Value::String(t) => {
            let w = words(t);
            if w.is_empty() || success_words(&w) {
                Outcome::Success
            } else if w.iter().any(|x| matches!(x.as_str(), "error" | "errors" | "fail" | "failed" | "failure")) && failure_words(&w) {
                Outcome::Failure
            } else {
                Outcome::Unknown
            }
        }
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => Outcome::Unknown,
    }
}

/// 응답의 결과 코드·상태를 담는 키(`code`, `status`, `resultCode`, `statusCode`, `returnCode`, `responseCode`, `errorCode`, `errcode` 등).
/// 업무 값의 코드(`regionCode`, `categoryCode`, `inviteCode`)는 아니다
fn code_key(key: &str) -> bool {
    matches!(
        key_form(key).as_str(),
        "code" | "status" | "statuscode" | "resultcode" | "returncode" | "responsecode" | "rspcode" | "retcode" | "rescode" | "errorcode" | "errcode"
    )
}

/// 응답의 결과 메시지를 담는 키(`message`, `msg`, `detail`, `resultMsg`, `returnMessage`, `errorMessage`, `errmsg` 등).
/// 업무 글(`welcomeMessage`, `lastMessage`, `emptyMessage`)은 아니다
fn message_key(key: &str) -> bool {
    matches!(
        key_form(key).as_str(),
        "message"
            | "msg"
            | "detail"
            | "resultmsg"
            | "resultmessage"
            | "returnmsg"
            | "returnmessage"
            | "responsemsg"
            | "responsemessage"
            | "rspmsg"
            | "retmsg"
            | "resmsg"
            | "statusmsg"
            | "statusmessage"
            | "errormsg"
            | "errormessage"
            | "errmsg"
    )
}

/// 성공 여부를 참·거짓으로 밝히는 키(`success`, `isSuccess`, `ok`, `succeeded`)
fn success_flag_key(key: &str) -> bool {
    matches!(key_form(key).as_str(), "success" | "issuccess" | "ok" | "succeeded" | "successful" | "issucceeded")
}

/// 오류를 설명하는 필드의 이름(결과 코드·상태·메시지, 오류 키, `reason`, `details`). 오류 봉투나 실패를 알리는 본문의 객체가 이런 계약 필드만 맡으면 봉투로 보지 않는다
fn error_detail_key(key: &str) -> bool {
    code_key(key) || message_key(key) || error_key(key) || matches!(key_form(key).as_str(), "reason" | "details")
}

/// 결과 코드 키의 값이 뜻하는 것. 오류 코드 키(`errorCode`, `errcode`)는 '오류 없음'(`no_error`)이면 성공, 아니면 실패다
fn result_outcome(key: &str, v: &Value) -> Outcome {
    match key_form(key).as_str() {
        "errorcode" | "errcode" => {
            if no_error(v) {
                Outcome::Success
            } else {
                Outcome::Failure
            }
        }
        "status" => status_outcome(v),
        _ => code_outcome(v),
    }
}

/// 오류 키(error·errors 등)·오류 코드 키의 값이 '오류 없음'인지: null·false·0·빈 글·빈 목록·빈 객체, 0 으로만 된 글(`"0"`·`"0000"`),
/// none·ok·success 같은 글, 결과 코드가 모두 성공인 객체(`{ code: 0, message: "OK" }`)
fn no_error(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => true,
        Value::Bool(true) => false,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(t) => {
            let t = t.trim();
            t.is_empty() || t.bytes().all(|b| b == b'0') || matches!(t.to_ascii_lowercase().as_str(), "none" | "null" | "nil" | "false" | "ok" | "success" | "normal")
        }
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty() || (m.keys().any(|k| code_key(k)) && m.iter().filter(|(k, _)| code_key(k)).all(|(k, v)| result_outcome(k, v) == Outcome::Success)),
    }
}

/// 성공 여부·상태가 실패를 말하는 값인지(`success: false`, `isSuccess: false`, `status: "failed"`, `result: "FAIL"`)
fn failure_flag(key: &str, v: &Value) -> bool {
    if success_flag_key(key) {
        return v == &Value::Bool(false);
    }
    matches!(key_form(key).as_str(), "status" | "result") && v.as_str().is_some_and(|t| matches!(t.trim().to_ascii_lowercase().as_str(), "error" | "fail" | "failed" | "failure"))
}

/// 판정의 근거로 요약에 붙일 짧은 글(`code: E400`, `success: false`, `error: {…}`)
fn cue(key: &str, v: &Value) -> String {
    let shown = match v {
        Value::String(t) if t.trim().chars().count() > 24 => format!("{}…", t.trim().chars().take(24).collect::<String>()),
        Value::String(t) => t.trim().to_string(),
        Value::Array(_) => "[…]".to_string(),
        Value::Object(_) => "{…}".to_string(),
        other => other.to_string(),
    };
    format!("{key}: {shown}")
}

/// 오류를 알리는 본문이면 그 근거. 오류 키(error·errors 등)에 '오류 없음'이 아닌 값이 있다(`{ error: { code: "E" } }`, `{ ok: false, error: "invalid_auth" }`).
/// 또는 성공 여부가 false 이거나 status·result 가 error·fail 글인데(`failure_flag`) 본문에 업무 내용(오류 키가 아닌 이름의 비지 않은 목록·객체)이 없다
/// (`{ success: false, notices: [] }`). 업무 내용이 있으면 그 값은 업무 상태로 본다(실패한 작업 목록 `{ status: "failed", jobs: [...] }`, 점검 결과 `{ ok: false, checks: [...] }`)
fn error_mark(obj: &Map<String, Value>) -> Option<String> {
    if let Some((k, v)) = obj.iter().find(|(k, v)| error_key(k) && !no_error(v)) {
        return Some(cue(k, v));
    }
    let business = obj.iter().any(|(k, v)| {
        !error_key(k)
            && match v {
                Value::Array(a) => !a.is_empty(),
                Value::Object(m) => !m.is_empty(),
                _ => false,
            }
    });
    if business {
        return None;
    }
    obj.iter().find(|(k, v)| failure_flag(k, v)).map(|(k, v)| cue(k, v))
}

/// 결과 코드·상태와 메시지를 함께 든 평평한 오류 본문이면 그 근거(`{ code: "E400", message, details: [...] }`, `{ status: 500, message }`, `{ errcode: 40013, errmsg }`).
/// 성공 여부가 true 이면(`isSuccess: true`) 오류 본문이 아니다. 결과 코드는 실패를 뜻할 때만 센다(`result_outcome`): 성공 코드(`"0000"`, `"COMMON200"`, `"S0000"`)는
/// 세지 않고, 모르는 코드(`1000`, `"S"`)는 메시지가 실패를 말할 때만 센다(`{ resultCode: "99", resultMsg: "ERROR" }`). 상태(`status`)는 모르면 세지 않는다
fn flat_error(obj: &Map<String, Value>) -> Option<String> {
    if !obj.keys().any(|k| message_key(k)) || obj.iter().any(|(k, v)| success_flag_key(k) && v == &Value::Bool(true)) {
        return None;
    }
    let failing_message = obj.iter().find(|(k, v)| message_key(k) && v.as_str().is_some_and(|t| failure_words(&words(t))));
    obj.iter().filter(|(k, _)| code_key(k)).find_map(|(k, v)| match result_outcome(k, v) {
        Outcome::Failure => Some(cue(k, v)),
        Outcome::Unknown if key_form(k) != "status" => failing_message.map(|(mk, mv)| format!("{}, {}", cue(k, v), cue(mk, mv))),
        _ => None,
    })
}

/// 오류를 알리는 객체면 그 근거(`error_mark`, `flat_error`). 그 객체의 배열은 이름이 다른 목록으로 짐작하지 않는다
fn error_reason(obj: &Map<String, Value>) -> Option<String> {
    error_mark(obj).or_else(|| flat_error(obj))
}

/// 오류 항목(오류 목록의 원소)에 드는 키(`{ field, message }`, `{ code, reason }`, `{ propertyPath, message }`, `{ loc, msg }`)
fn error_item_key(key: &str) -> bool {
    matches!(
        key_form(key).as_str(),
        "field"
            | "fieldname"
            | "message"
            | "msg"
            | "code"
            | "reason"
            | "path"
            | "propertypath"
            | "property"
            | "param"
            | "parameter"
            | "loc"
            | "location"
            | "rejectedvalue"
            | "defaultmessage"
            | "errorcode"
            | "errormessage"
            | "errmsg"
            | "errcode"
            | "pointer"
            | "objectname"
            | "error"
            | "detail"
            | "status"
    )
}

/// 오류 목록·오류 상세가 드는 배열인지. 이름을 낱말로 나눠 끝 낱말로 본다(끝 낱말이 list·array·items·details·messages·info 같은 그릇이면 그 앞 낱말).
/// 이름 안의 글자로 보지 않는다(`defaults` 의 fault, `errorCodes`·`errorLogs`·`failedJobs` 는 업무 목록):
/// - error(s)·err 이면 오류 목록이다(`errors`, `fieldErrors`, `validationErrors`, `error_list`, `errorDetails`). 낱말에 invalid 가 있어도 그렇다(`invalidParams`)
/// - exception(s)·violation(s)·fault(s)·detail(s) 처럼 업무 목록에도 쓰는 이름이면 원소가 모두 오류 항목 키로만 된 객체일 때만 오류 목록이다
///   (`violations: [{ field }]` 는 오류 목록, `violations: [{ id, place }]`·`exceptions: [{ date, reason }]`·`details: [{ productId, qty }]` 는 업무 목록)
fn error_list(key: &str, items: &[Value]) -> bool {
    let w = words(key);
    if w.iter().any(|x| x == "invalid") {
        return true;
    }
    let holder = |x: &str| matches!(x, "list" | "array" | "items" | "set" | "details" | "detail" | "messages" | "info" | "infos" | "entries");
    let noun = match w.as_slice() {
        [.., prev, last] if holder(last) => prev.as_str(),
        [.., last] => last.as_str(),
        [] => return false,
    };
    match noun {
        "error" | "errors" | "err" | "errs" => true,
        "exception" | "exceptions" | "violation" | "violations" | "fault" | "faults" | "detail" | "details" => {
            !items.is_empty() && items.iter().all(|v| v.as_object().is_some_and(|o| !o.is_empty() && o.keys().all(|k| error_item_key(k))))
        }
        _ => false,
    }
}

/// 원소 필드 없는 목록 계약(이름이 items 인 배열 필드)인데 객체에 items 가 없을 때, 이름이 다른 목록(`notices` 등)의 후보:
/// 원소가 객체인 배열이 하나뿐이면 그것(빈 배열은 그 객체의 배열이 그것 하나뿐일 때만). 그 배열이 오류 목록(`error_list`)이면 후보가 아니다.
/// 목록·건수·이어 받기가 아닌 계약 필드가 그 객체에 있으면(단건 응답) 후보가 없다. 오류를 알리는 객체인지(`error_reason`)는 부르는 쪽이 본다
fn list_candidate<'a>(obj: &'a Map<String, Value>, fields: &[DeclaredField]) -> Option<&'a str> {
    let wants_items = fields.iter().all(|f| !f.item) && fields.iter().any(|f| f.key == "items" && is_array_type(f.ty));
    if !wants_items || obj.contains_key("items") || obj.keys().any(|k| fields.iter().any(|f| f.key == k) && !list_meta(k)) {
        return None;
    }
    let arrays: Vec<(&'a str, &'a [Value])> = obj.iter().filter_map(|(k, v)| v.as_array().map(|a| (k.as_str(), a.as_slice()))).collect();
    let filled: Vec<(&'a str, &'a [Value])> = arrays.iter().filter(|(_, a)| !a.is_empty() && records(a)).copied().collect();
    match (filled.as_slice(), arrays.as_slice()) {
        ([(k, a)], _) if !error_list(k, a) => Some(*k),
        ([], [(k, [])]) if !error_list(k, &[]) => Some(*k),
        _ => None,
    }
}

/// 객체 하나에서 계약의 목록을 고른다. 목록 응답의 계약(`list_contract`)이 아니면 고르지 않는다.
/// - 원소 필드(`item.*`)가 있으면 원소가 객체인 배열만 후보(글자 목록 `string[]` 으로 선언한 것은 빼고):
///   이름이 items → 첫 원소에 `item.*` 키가 있음 → 계약의 배열 필드 → 흔한 목록 키
/// - 원소 필드가 없으면 이름으로만: 계약의 배열 필드(원소가 객체인 것 먼저) → 흔한 목록 키(원소가 객체인 것 먼저).
///   이름이 다른 객체 배열 하나를 목록으로 짐작하지 않는다(단건 응답의 하위 목록·오류 본문의 배열과 구별하지 못함)
fn pick_list<'a>(obj: &'a Map<String, Value>, fields: &[DeclaredField]) -> Option<&'a str> {
    if !list_contract(fields) {
        return None;
    }
    let item_keys: Vec<&str> = fields.iter().filter(|f| f.item).map(|f| f.key).collect();
    let declared_array = |k: &str| fields.iter().any(|f| !f.item && f.key == k && is_array_type(f.ty));
    let arrays: Vec<(&'a str, &'a [Value])> = obj.iter().filter_map(|(k, v)| v.as_array().map(|a| (k.as_str(), a.as_slice()))).collect();
    let find = |test: &dyn Fn(&str, &[Value]) -> bool| arrays.iter().find(|(k, a)| test(k, a)).map(|(k, _)| *k);
    let filled_records = |a: &[Value]| !a.is_empty() && records(a);
    let common = |k: &str| LIST_KEYS.contains(&k);
    if item_keys.is_empty() {
        return find(&|k, a| declared_array(k) && filled_records(a))
            .or_else(|| find(&|k, _| declared_array(k)))
            .or_else(|| find(&|k, a| common(k) && filled_records(a)))
            .or_else(|| find(&|k, _| common(k)));
    }
    let text_list = |k: &str| fields.iter().any(|f| !f.item && f.key == k && is_text_list_type(f.ty));
    let candidate = |k: &str, a: &[Value]| records(a) && !text_list(k);
    let has_item_key = |a: &[Value]| a.first().and_then(Value::as_object).is_some_and(|o| item_keys.iter().any(|k| o.contains_key(*k)));
    find(&|k, a| k == "items" && candidate(k, a))
        .or_else(|| find(&|k, a| candidate(k, a) && has_item_key(a)))
        .or_else(|| find(&|k, a| declared_array(k) && candidate(k, a)))
        .or_else(|| find(&|k, a| common(k) && candidate(k, a) && !a.is_empty()))
        .or_else(|| find(&|k, a| common(k) && candidate(k, a)))
}

/// 본문에서 목록을 찾고, 없으면 봉투(흔한 봉투 키, 또는 하나뿐인 객체 값) 안에서 같은 규칙으로 찾는다. 그래도 없으면 원소 필드 없는
/// 목록 계약에서 이름이 다른 목록을 짐작한다(`list_candidate`). 목록이 없으면 단건 봉투를 찾는다.
/// 최상위에서 고른 배열의 원소에 계약의 원소 필드(`item.*`) 키가 하나도 없고 봉투 안 목록의 원소에 있으면 봉투 쪽이 목록이다
fn body_shape<'a>(body: &'a Value, fields: &[DeclaredField<'a>]) -> BodyShape<'a> {
    let obj = match body {
        Value::Array(_) => return BodyShape { list: Some(body), ..Default::default() },
        Value::Object(m) => m,
        _ => return BodyShape::default(),
    };
    // 계약의 최상위 필드인 키는 봉투가 아니다
    let top = |key: &str| fields.iter().any(|f| !f.item && f.key == key);
    let item_keys: Vec<&str> = fields.iter().filter(|f| f.item).map(|f| f.key).collect();
    let has_item_key = |list: Option<&Value>| {
        list.and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_object).is_some_and(|o| item_keys.iter().any(|k| o.contains_key(*k)))
    };
    let named = ENVELOPE_KEYS.into_iter().filter(|k| !top(k)).filter_map(|k| obj.get_key_value(k)).filter_map(|(k, v)| v.as_object().map(|m| (k.as_str(), m)));
    let mut objects = obj.iter().filter(|(_, v)| v.is_object());
    let only_object = match (objects.next(), objects.next()) {
        (Some((k, v)), None) if !top(k) => v.as_object().map(|m| (k.as_str(), m)),
        _ => None,
    };
    let candidates: Vec<(&'a str, &'a Map<String, Value>)> = named.chain(only_object).collect();
    // 봉투 안의 목록({ data: { items: [...] } }, { code, data: { list: [...] } })
    let in_envelope = candidates.iter().find_map(|(k, inner)| pick_list(inner, fields).map(|lk| (*k, *inner, lk)));
    match (pick_list(obj, fields), in_envelope) {
        (Some(k), Some((ek, inner, lk))) if !item_keys.is_empty() && !has_item_key(obj.get(k)) && has_item_key(inner.get(lk)) => {
            return BodyShape { envelope_key: Some(ek), envelope: Some(inner), list_key: Some(lk), list: inner.get(lk), withheld: None };
        }
        (Some(k), _) => return BodyShape { list_key: Some(k), list: obj.get(k), ..Default::default() },
        (None, Some((ek, inner, lk))) => return BodyShape { envelope_key: Some(ek), envelope: Some(inner), list_key: Some(lk), list: inner.get(lk), withheld: None },
        (None, None) => {}
    }
    // 이름이 다른 목록 짐작: 계약의 다른 최상위 필드(건수 등)가 함께 든 객체를 먼저, 그다음 본문, 그다음 봉투.
    // 본문이 오류를 알리면(`error_mark`: error 에 값이 있음, 업무 내용 없이 success: false 등) 어디서도 짐작하지 않고, 오류를 알리는 객체(`error_reason`) 안에서도
    // 짐작하지 않으며, 오류 본문의 봉투(error) 안은 보지 않는다. 짐작하지 않은 후보와 그 근거는 남겨 요약에 알린다(withheld)
    let holds = |m: &Map<String, Value>| fields.iter().any(|f| !f.item && m.contains_key(f.key));
    let alarm = error_mark(obj);
    let spots: Vec<(Option<&'a str>, &'a Map<String, Value>)> = std::iter::once((None, obj)).chain(candidates.iter().filter(|(k, _)| !error_key(k)).map(|&(k, m)| (Some(k), m))).collect();
    let mut withheld: Option<(&'a str, String)> = None;
    let guessed = spots.iter().filter(|(_, m)| holds(m)).chain(spots.iter()).find_map(|&(k, m)| {
        let lk = list_candidate(m, fields)?;
        match alarm.clone().or_else(|| error_reason(m)) {
            Some(why) => {
                withheld.get_or_insert((lk, why));
                None
            }
            None => Some((k, m, lk)),
        }
    });
    match guessed {
        Some((None, _, lk)) => return BodyShape { list_key: Some(lk), list: obj.get(lk), ..Default::default() },
        Some((Some(ek), inner, lk)) => return BodyShape { envelope_key: Some(ek), envelope: Some(inner), list_key: Some(lk), list: inner.get(lk), withheld: None },
        None => {}
    }
    // 단건 봉투: 흔한 봉투 키 가운데 처음 객체인 것, 아니면 계약의 최상위 필드가 본문에 하나도 없고 하나뿐인 객체 값에 있으면 그 객체
    // (봉투 키 이름과 상관없이: `{ success, response: {...}, error }`, `{ resultCode, resultMsg, body: {...} }`), 아니면 키가 하나뿐인 본문의 객체 값.
    // 하나뿐인 객체가 오류 봉투(error·exception 등)이거나 본문이 오류·실패를 알리면, 그 객체가 맡는 계약 필드가 오류를 설명하는 이름(message·code·status 등)뿐일 때는
    // 봉투로 보지 않는다(200 으로 온 오류 본문의 message·code 가 계약 필드를 맡지 않게). 다른 계약 필드도 맡으면 봉투다
    // (결제 실패 건 `{ status: "FAILED", payment: { paymentId, ... } }`, `{ success: false, coupon: {...} }`, 예외 추적 API 의 `{ exception: { id, type, message }, occurrences }`)
    let doubtful = alarm.is_some() || obj.iter().any(|(k, v)| failure_flag(k, v));
    let resource = |m: &Map<String, Value>| fields.iter().any(|f| !f.item && m.contains_key(f.key) && !error_detail_key(f.key));
    let holding = only_object.filter(|(k, m)| !holds(obj) && holds(m) && (!(error_key(k) || doubtful) || resource(m)));
    let single = || match obj.iter().next() {
        Some((k, v)) if obj.len() == 1 && v.is_object() && !top(k) => v.as_object().map(|m| (k.as_str(), m)),
        _ => None,
    };
    match candidates.iter().copied().find(|(k, _)| ENVELOPE_KEYS.contains(k)).or(holding).or_else(single) {
        Some((k, m)) => BodyShape { envelope_key: Some(k), envelope: Some(m), withheld, ..Default::default() },
        None => BodyShape { withheld, ..Default::default() },
    }
}

/// 최상위 필드를 본문에서, 없으면 봉투 안에서 찾는다
fn find_top<'a>(body: Option<&'a Map<String, Value>>, shape: &BodyShape<'a>, key: &str) -> Option<&'a Value> {
    body.and_then(|m| m.get(key)).or_else(|| shape.envelope.and_then(|r| r.get(key)))
}

/// 계약의 `totalCount` 를 다른 이름으로 보낸 것(`count`, `total`, `<목록>Count`). 찾은 키와 값.
/// 목록을 찾지 못했으면(목록 계약이 아님) 계약의 배열 필드 이름으로 `<이름>Count` 를 본다(`[articles, totalCount]` + `articlesCount`).
/// 계약에 따로 선언한 최상위 키는 별칭이 아니고, 값이 정수일 때만 받는다(검색 API 의 `total: { value }` 등은 건수가 아님)
fn count_alias<'a>(body: Option<&'a Map<String, Value>>, shape: &BodyShape<'a>, fields: &[DeclaredField]) -> Option<(String, &'a Value)> {
    let declared = |k: &str| fields.iter().any(|f| !f.item && f.key == k);
    let lists: Vec<String> = match shape.list_key {
        Some(k) => vec![format!("{k}Count")],
        None => fields.iter().filter(|f| !f.item && is_array_type(f.ty)).map(|f| format!("{}Count", f.key)).collect(),
    };
    ["count".to_string(), "total".to_string()]
        .into_iter()
        .chain(lists)
        .filter(|k| !declared(k))
        .find_map(|k| find_top(body, shape, &k).filter(|v| v.is_i64() || v.is_u64()).map(|v| (k, v)))
}

/// 목록 첫 원소의 키 가운데 계약의 원소 필드(`item.x`)에 없는 것. 원소 필드를 하나도 적지 않았으면 견주지 않는다
fn extra_item_keys<'a>(first: Option<&'a Map<String, Value>>, item_keys: &HashSet<&str>, out: &mut Vec<(String, &'a Value)>) {
    if item_keys.is_empty() {
        return;
    }
    for (k, v) in first.into_iter().flatten() {
        if !item_keys.contains(k.as_str()) {
            out.push((format!("item.{k}"), v));
        }
    }
}

/// 계약이 기대하는 성공 상태 코드(`contract.successStatus`, 없으면 만드는 POST 는 201, 그 밖에는 200)
fn expected_status(iface: &Value) -> u16 {
    let method = s(iface, "method").to_ascii_uppercase();
    let path = s(iface, "path");
    iface
        .get("contract")
        .and_then(|c| c.get("successStatus"))
        .and_then(|v| v.as_u64().map(|n| n as u16))
        .unwrap_or(if method == "POST" && !path.ends_with("/login") && !path.ends_with("/favorite") && !path.ends_with("/follow") {
            201
        } else {
            200
        })
}

/// 실제 백엔드 응답 JSON 과 `interface.contract` 를 비교해 필드 누락·미정의(Shadow) 필드·타입 불일치를 진단한다
pub fn analyze_contract_drift(iface: &Value, actual_status: u16, actual_body: &Value) -> ContractDriftReport {
    let contract = iface.get("contract");
    let expected_status = expected_status(iface);

    let Some(c) = contract else {
        let status_ok = (200..300).contains(&actual_status);
        return ContractDriftReport {
            checked: false,
            passed: status_ok,
            expected_status,
            actual_status,
            matched_fields: Vec::new(),
            missing_fields: Vec::new(),
            undeclared_fields: Vec::new(),
            undeclared_types: BTreeMap::new(),
            type_mismatches: Vec::new(),
            summary: format!("HTTP {actual_status} 응답 수신 (상세 response 계약이 아직 정의되지 않음)"),
            name_variants: Vec::new(),
            optional_missing: Vec::new(),
            warnings: Vec::new(),
        };
    };

    // 4xx/5xx 응답은 contract.errors 에 선언되어 있는지 확인.
    // 선언하지 않은 인증·권한 오류(401·403)는 로그인 없이 쓰는 API(auth: public)면 실패, 로그인이 필요한 API 면 확인 못 함(경고)으로 사실대로 알린다
    if actual_status >= 400 {
        let declared = list(c, "errors").iter().any(|e| status_of(e) == actual_status.to_string());
        let auth_error = match actual_status {
            401 => Some("인증 오류"),
            403 => Some("권한 오류"),
            _ => None,
        };
        let (checked, passed, summary) = match auth_error {
            _ if declared => (true, true, format!("선언된 오류 상태 코드({actual_status})와 일치함")),
            Some(what) if public_api(c) => (true, false, format!("로그인 없이 쓰는 API 인데 {what}({actual_status})가 돌아옴")),
            Some(what) => (false, false, format!("계약에 선언하지 않은 {what}({actual_status})")),
            None => (true, false, format!("계약에 정의되지 않은 오류 상태 코드({actual_status})가 반환됨")),
        };
        return ContractDriftReport {
            checked,
            passed,
            expected_status,
            actual_status,
            matched_fields: Vec::new(),
            missing_fields: Vec::new(),
            undeclared_fields: Vec::new(),
            undeclared_types: BTreeMap::new(),
            type_mismatches: Vec::new(),
            summary,
            name_variants: Vec::new(),
            optional_missing: Vec::new(),
            warnings: Vec::new(),
        };
    }

    // 성공도 오류도 아닌 응답(1xx·3xx: 리디렉트, 인증 페이지로 보냄)은 필드를 견주지 않고 상태만 알린다(필드 누락이 까닭인 것처럼 안내하지 않게)
    if !(200..300).contains(&actual_status) {
        return ContractDriftReport {
            checked: true,
            passed: false,
            expected_status,
            actual_status,
            matched_fields: Vec::new(),
            missing_fields: Vec::new(),
            undeclared_fields: Vec::new(),
            undeclared_types: BTreeMap::new(),
            type_mismatches: Vec::new(),
            summary: format!("계약 불일치 감지: 성공 상태 코드가 아닌 HTTP {actual_status} 응답 (기대: {expected_status})"),
            name_variants: Vec::new(),
            optional_missing: Vec::new(),
            warnings: Vec::new(),
        };
    }

    let res_fields = list(c, "response");
    if res_fields.is_empty() {
        return ContractDriftReport {
            checked: true,
            passed: (200..300).contains(&actual_status),
            expected_status,
            actual_status,
            matched_fields: Vec::new(),
            missing_fields: Vec::new(),
            undeclared_fields: Vec::new(),
            undeclared_types: BTreeMap::new(),
            type_mismatches: Vec::new(),
            summary: format!("HTTP {actual_status} 응답 확인"),
            name_variants: Vec::new(),
            optional_missing: Vec::new(),
            warnings: Vec::new(),
        };
    }

    // 계약 필드: `item.x` 는 목록 원소 필드, 나머지는 최상위 필드
    let fields: Vec<DeclaredField> = res_fields
        .iter()
        .filter_map(|f| {
            let name = s(f, "name");
            let (key, item) = match name.strip_prefix("item.") {
                Some(sub) => (sub, true),
                None => (name, false),
            };
            let required = f.get("required").and_then(Value::as_bool).unwrap_or(false);
            (!key.is_empty()).then_some(DeclaredField { definition: f, name, key, ty: s(f, "type"), required, item })
        })
        .collect();

    // 목록(`{ items: [...] }`, `{ articles: [...] }`, `{ data: { list: [...] } }`, 본문 자체가 배열) 또는 단건 봉투(`{ article: {...} }`)
    let shape = body_shape(actual_body, &fields);
    let body_obj = actual_body.as_object();
    // 목록이 없을 때 원소 필드(item.*)를 찾는 레코드(예전 계약 호환): 봉투 안 객체, 봉투가 없으면 본문
    let record = shape.envelope.or(body_obj);
    let elements: Option<&[Value]> = shape.list.and_then(Value::as_array).map(Vec::as_slice);
    let first_item = elements.and_then(<[Value]>::first).and_then(Value::as_object);

    // 목록이 계약과 다른 이름으로 왔으면(`items` ↔ `articles`, 본문 자체가 배열) 그 목록을 맡을 계약 필드 하나.
    // 목록 응답의 계약에서만 맡긴다(단건 응답의 배열 필드는 그 이름이 본문이나 봉투에 있는지만 본다). 글자 목록(string[])은 맡지 않는다
    let list_claimed = shape.list_key.is_some_and(|k| fields.iter().any(|f| !f.item && f.key == k));
    let list_owner: Option<&str> = if list_contract(&fields) && shape.list.is_some() && !list_claimed {
        let unseen: Vec<&DeclaredField> = fields.iter().filter(|f| !f.item && find_top(body_obj, &shape, f.key).is_none()).collect();
        unseen
            .iter()
            .find(|f| f.key == "items")
            .or_else(|| unseen.iter().find(|f| is_array_type(f.ty) && !is_text_list_type(f.ty)))
            .map(|f| f.key)
    } else {
        None
    };

    let mut matched_fields = Vec::new();
    let mut missing_fields = Vec::new();
    let mut type_mismatches = Vec::new();
    // 응답에서 찾지 못한 계약 필드(필수·선택). 표기만 다른 이름을 짝짓고, 남은 선택 필드는 정보로 알린다
    let mut unfound: Vec<&DeclaredField> = Vec::new();
    let mut count_key: Option<String> = None;
    for f in &fields {
        let found = if f.item {
            match elements {
                // 빈 목록이면 원소 필드는 확인할 수 없다(누락·불일치로 세지 않음)
                Some([]) => continue,
                Some(_) => first_item.and_then(|o| o.get(f.key)),
                // 목록이 없으면 레코드에서 찾는다(예전 계약 호환)
                None => record.and_then(|r| r.get(f.key)),
            }
        } else {
            find_top(body_obj, &shape, f.key)
                .or_else(|| if list_owner == Some(f.key) { shape.list } else { None })
                .or_else(|| {
                    if f.key != "totalCount" {
                        return None;
                    }
                    let (k, v) = count_alias(body_obj, &shape, &fields)?;
                    count_key = Some(k);
                    Some(v)
                })
        };
        let checked = if f.item && f.definition["nullable"].is_boolean() && let Some(rows) = elements {
            fields::check_items(f.definition, rows, f.key, f.required)
        } else {
            found.map(|v| fields::check(f.definition, v, f.name))
        };
        match checked {
            Some(Ok(())) => matched_fields.push(f.name.to_string()),
            Some(Err(fields::Issue::Missing(path))) => missing_fields.push(path),
            Some(Err(fields::Issue::Type(issue))) => type_mismatches.push(issue),
            None => {
                if f.required {
                    missing_fields.push(f.name.to_string());
                }
                unfound.push(f);
            }
        }
    }

    // 실제 응답에 있으나 계약에 없는 필드(1-클릭 계약 역동기화용). 본문에 나온 순서, 목록 원소 필드는 `item.` 을 붙인다
    let item_keys: HashSet<&str> = fields.iter().filter(|f| f.item).map(|f| f.key).collect();
    let mut known: HashSet<&str> = fields.iter().filter(|f| !f.item).map(|f| f.key).collect();
    known.extend(count_key.as_deref());
    if elements.is_none() {
        // 목록이 없으면 원소 필드를 레코드에서 찾았다
        known.extend(item_keys.iter().copied());
    }
    let mut extra: Vec<(String, &Value)> = Vec::new();
    match body_obj {
        Some(m) => {
            for (k, v) in m {
                if shape.envelope_key == Some(k.as_str()) {
                    for (ek, ev) in shape.envelope.into_iter().flatten() {
                        if shape.list_key == Some(ek.as_str()) {
                            extra_item_keys(first_item, &item_keys, &mut extra);
                        } else if !known.contains(ek.as_str()) {
                            extra.push((ek.clone(), ev));
                        }
                    }
                } else if shape.envelope_key.is_none() && shape.list_key == Some(k.as_str()) {
                    extra_item_keys(first_item, &item_keys, &mut extra);
                } else if !known.contains(k.as_str()) {
                    extra.push((k.clone(), v));
                }
            }
        }
        // 본문 자체가 목록
        None => extra_item_keys(first_item, &item_keys, &mut extra),
    }
    let mut undeclared_fields = Vec::new();
    let mut undeclared_types = BTreeMap::new();
    for (name, v) in extra {
        if !undeclared_types.contains_key(&name) {
            undeclared_types.insert(name.clone(), infer_contract_type(v).to_string());
            undeclared_fields.push(name);
        }
    }

    // 표기만 다른 이름(total_amount ↔ totalAmount): 계약 이름은 응답에 없고 같은 낱말의 다른 표기가 미선언으로 왔으면 짝짓는다.
    // 짝지은 응답 이름은 미선언에서 뺀다(1-클릭 등록으로 두 이름이 함께 남지 않게). 필수 필드면 누락 대신 이름 표기 차이로 세어 실패로 본다.
    // 목록 원소 필드(item.x)는 목록 원소의 이름과만 견준다. 목록이 없어 원소 필드를 레코드에서 찾은 계약은 최상위 이름과 견준다
    let mut name_variants = Vec::new();
    for f in &unfound {
        let want = loose_name(f.key);
        if want.is_empty() {
            continue;
        }
        let item_level = f.item && elements.is_some();
        let Some(pos) = undeclared_fields.iter().position(|u| {
            let (u_item, u_key) = match u.strip_prefix("item.") {
                Some(k) => (true, k),
                None => (false, u.as_str()),
            };
            u_item == item_level && u_key != f.key && loose_name(u_key) == want
        }) else {
            continue;
        };
        let actual = undeclared_fields.remove(pos);
        let actual_type = undeclared_types.remove(&actual).unwrap_or_default();
        if f.required {
            missing_fields.retain(|m| m != f.name);
        }
        name_variants.push(NameVariant { declared: f.name.to_string(), actual, required: f.required, actual_type });
    }
    let optional_missing: Vec<String> = unfound.iter().filter(|f| !f.required && !name_variants.iter().any(|v| v.declared == f.name)).map(|f| f.name.to_string()).collect();
    let variant_text = |list: &[&NameVariant]| list.iter().map(|v| format!("{} ↔ {}", v.declared, v.actual)).collect::<Vec<_>>().join(", ");
    let required_variants: Vec<&NameVariant> = name_variants.iter().filter(|v| v.required).collect();
    let optional_variants: Vec<&NameVariant> = name_variants.iter().filter(|v| !v.required).collect();
    let mut warnings = Vec::new();
    if !optional_variants.is_empty() {
        warnings.push(format!("이름 표기 차이(선택 필드): {}", variant_text(&optional_variants)));
    }

    let status_ok = (200..300).contains(&actual_status);
    let passed = missing_fields.is_empty() && type_mismatches.is_empty() && required_variants.is_empty() && status_ok;
    let mut summary = if passed && undeclared_fields.is_empty() && name_variants.is_empty() {
        format!("계약 일치 통과 (HTTP {actual_status} · 검증 필드 {}개 일치)", matched_fields.len())
    } else if passed && undeclared_fields.is_empty() {
        format!("필수 계약 통과 · 이름 표기 차이 {}건 ({})", name_variants.len(), variant_text(&optional_variants))
    } else if passed {
        format!(
            "필수 계약 통과 · 미선언 응답 필드 {}건 감지 ({})",
            undeclared_fields.len(),
            undeclared_fields.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        )
    } else if missing_fields.is_empty() && type_mismatches.is_empty() && !required_variants.is_empty() && status_ok {
        format!("계약 불일치 감지: 이름 표기 차이 {}건 ({})", required_variants.len(), variant_text(&required_variants))
    } else if missing_fields.is_empty() && type_mismatches.is_empty() && required_variants.is_empty() {
        format!("계약 불일치 감지: 성공 상태 코드가 아닌 HTTP {actual_status} 응답 (기대: {expected_status})")
    } else {
        let mut s = format!(
            "계약 불일치 감지: 누락 {}건 · 타입 불일치 {}건",
            missing_fields.len(),
            type_mismatches.len()
        );
        if !required_variants.is_empty() {
            s.push_str(&format!(" · 이름 표기 차이 {}건 ({})", required_variants.len(), variant_text(&required_variants)));
        }
        s
    };
    // 미선언 필드와 함께 온 선택 필드의 이름 표기 차이도 요약에 남긴다(위에서 이름 표기 차이를 말하지 않은 갈래)
    if passed && !undeclared_fields.is_empty() && !optional_variants.is_empty() {
        summary.push_str(&format!(" · 이름 표기 차이 {}건 ({})", optional_variants.len(), variant_text(&optional_variants)));
    }
    // 목록이 계약과 다른 이름으로 왔으면(articles, notices …) 어느 것을 계약의 목록으로 봤는지 알린다
    if let Some((owner, key)) = list_owner.zip(shape.list_key).filter(|(owner, key)| owner != key) {
        summary.push_str(&format!(" · 목록 이름이 다름: {key} 를 {owner} 로 봄"));
    }
    if item_keys.is_empty() && first_item.is_some() {
        summary.push_str(" · 목록 원소 필드는 계약에 없어 비교하지 않음");
    }
    // 오류를 알리는 응답이라 이름이 다른 목록을 짐작하지 않아 items 가 누락으로 나왔으면 그 근거를 알린다(판정을 사람이 알아보게)
    if let Some((list_key, why)) = shape.withheld.as_ref().filter(|_| missing_fields.iter().any(|f| f == "items")) {
        summary.push_str(&format!(" · 오류를 알리는 응답({why})으로 보아 {list_key} 를 items 로 보지 않음"));
    }

    ContractDriftReport {
        checked: true,
        passed,
        expected_status,
        actual_status,
        matched_fields,
        missing_fields,
        undeclared_fields,
        undeclared_types,
        type_mismatches,
        summary,
        name_variants,
        optional_missing,
        warnings,
    }
}

/// 3xx 응답이 어디로 보냈는지 사람 말로(로그인 페이지로 보냄 · 인증 필요). `location` 은 응답의 Location 머리글
fn redirect_note(location: Option<&str>) -> String {
    let Some(loc) = location.map(str::trim).filter(|l| !l.is_empty()) else { return "다른 주소로 보냄(Location 머리글 없음)".to_string() };
    let low = loc.to_ascii_lowercase();
    let login = ["login", "signin", "sign-in", "sign_in", "logon", "/auth", "sso", "/cas/", "oauth"].iter().any(|w| low.contains(w));
    if login { format!("로그인 페이지로 보냄 · 인증 필요(Location: {loc})") } else { format!("다른 주소로 보냄(Location: {loc})") }
}

/// 실호출 판정을 무엇을 확인하려던 호출인지에 맞춘다(`read_live_body` 의 판정 위에 얹는다).
/// - 성공 경로(`expect` 없음): 4xx·5xx·3xx 는 계약에 선언한 오류여도 통과가 아니다. '성공 경로 미확인'으로 알리고 기대 상태를 함께 적는다
///   (예시 경로값이 레거시 타입과 맞지 않아 온 400 을 '선언된 오류와 일치'로 통과시키지 않게). 3xx 는 Location 으로 풀어 쓴다
/// - 성공 상태가 계약과 다른 2xx(201 기대 · 200 응답)는 경고로 요약에 덧붙인다(필드 판정은 그대로)
/// - 오류 요청(`expect` = 일부러 보낸 오류의 상태): 그 상태가 계약에 선언한 오류로 오면 통과, 아니면 실패
fn judge_live(iface: &Value, status: u16, expect: Option<u16>, location: Option<&str>, mut drift: ContractDriftReport) -> ContractDriftReport {
    let expected = expected_status(iface);
    let contract = iface.get("contract");
    let declared = |code: u16| contract.is_some_and(|c| list(c, "errors").iter().any(|e| status_of(e) == code.to_string()));
    let clear = |d: &mut ContractDriftReport| {
        d.matched_fields.clear();
        d.missing_fields.clear();
        d.undeclared_fields.clear();
        d.undeclared_types.clear();
        d.type_mismatches.clear();
        d.name_variants.clear();
        d.optional_missing.clear();
    };
    match expect {
        None if (300..400).contains(&status) => {
            clear(&mut drift);
            drift.checked = false;
            drift.passed = false;
            drift.summary = format!("성공 경로 미확인(HTTP {status} · {}) · 기대 상태 {expected}", redirect_note(location));
        }
        None if status >= 400 => {
            drift.passed = false;
            let head = format!("성공 경로 미확인(오류 {status}) · 기대 상태 {expected}");
            if declared(status) {
                // 계약이 약속한 오류라도 성공 요청으로 보냈으면 확인한 것이 아니다(경로값·본문·인증이 맞지 않았을 수 있다)
                drift.checked = false;
                drift.summary = format!("{head} · 계약에 선언한 오류지만 성공 요청으로 보낸 호출입니다. 경로값·요청 본문·인증 머리글을 확인하십시오");
            } else {
                drift.summary = format!("{head} · {}", drift.summary);
            }
        }
        None => {
            let said = drift.summary.contains("성공 상태(");
            if (200..300).contains(&status) && status != expected && !said {
                let w = format!("성공 상태가 다름(기대 {expected} · 응답 {status})");
                drift.summary.push_str(&format!(" · {w}"));
                drift.warnings.push(w);
            }
        }
        Some(code) if status == code => {
            clear(&mut drift);
            drift.checked = true;
            if declared(code) {
                drift.passed = true;
                drift.summary = format!("선언된 오류 상태 코드({code})와 일치함 · 일부러 보낸 오류 요청");
            } else {
                drift.passed = false;
                drift.summary = format!("기대한 오류({code})가 왔지만 계약 errors 에 선언하지 않은 상태입니다");
            }
        }
        Some(code) => {
            clear(&mut drift);
            drift.passed = false;
            if status >= 400 {
                drift.checked = true;
                let what = if declared(status) { "계약에 선언한 다른 오류" } else { "계약에 없는 오류" };
                drift.summary = format!("기대한 오류({code}) 대신 HTTP {status}({what})");
            } else {
                drift.checked = false;
                let how = if (300..400).contains(&status) { format!(" · {}", redirect_note(location)) } else { String::new() };
                drift.summary = format!("기대한 오류({code}) 대신 HTTP {status} 응답{how} · 레거시가 이 요청을 오류로 처리하지 않았습니다");
            }
        }
    }
    drift
}

/// 실호출에는 인증, accept·accept-language, x-* 를 넘긴다. 중복 방지 키는 단건 쓰기에만 허용한다. 나머지(cookie·host·content-length 등)는 버리고
/// 버린 이름을 돌려준다(화면에 '보내지 않은 머리글'로 알린다. 세션 쿠키로 로그인하는 레거시를 재현할 수 없는 까닭이 보이게)
fn forwarded_headers(headers: &BTreeMap<String, String>, single_write: bool) -> (Vec<(HeaderName, HeaderValue)>, Vec<String>) {
    let mut sent = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    for (hk, hv) in headers {
        let low = hk.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        let allowed = matches!(low.as_str(), "authorization" | "accept" | "accept-language")
            || low.starts_with("x-")
            || (single_write && low == "idempotency-key" && !hv.trim().is_empty());
        match (allowed, HeaderName::from_bytes(low.as_bytes()), HeaderValue::from_str(hv.trim())) {
            (true, Ok(name), Ok(value)) => sent.push((name, value)),
            _ => {
                let name: String = low.chars().take(60).collect();
                if !dropped.contains(&name) {
                    dropped.push(name);
                }
            }
        }
    }
    (sent, dropped)
}

/// `POST /p/{slug}/api/backend/simulate`
pub async fn simulate_api(
    State(state): State<Shared>,
    user: AuthUser,
    headers_in: HeaderMap,
    Path(slug): Path<String>,
    Json(body): Json<SimulateBackendRequest>,
) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let is_live = body.mode == "live";
    // 실호출 관문(권한, 공유 서버·프록시 뒤). 막은 시도도 기록에 남긴다
    if is_live && let Err(blocked) = live_gate(&state.cfg, ctx.can(perm::DESIGN_WORK), &headers_in) {
        let port = state.cfg.bind.port();
        audit_detached(&state, user.id, ctx.id, "design.backend_live_call", rejected_live_detail(&body, &blocked.reason(port))).await;
        return Err(blocked.error(port));
    }

    let (iface, entities, trace_steps) = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let rv = rv_of(&ctx, &user)?;
        let ver = if body.version.trim().is_empty() {
            rv.list_versions()?
                .last()
                .and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| "work".into())
        } else {
            body.version.trim().to_string()
        };
        let internal_view = body.view == "internal" && rv.internal;
        let model = rv.model(&ver, internal_view)?;
        let iface = list(&model, "interfaces")
            .iter()
            .find(|i| s(i, "id") == body.interface_id.trim())
            .cloned()
            .ok_or_else(|| AppError::not_found(format!("없는 인터페이스입니다: {}", body.interface_id)))?;
        let entities = list(&model, "entities").to_vec();
        let steps: Vec<Value> = list(&model, "actions")
            .iter()
            .find(|a| s(a, "interface") == s(&iface, "id"))
            .map(|a| {
                list(a, "steps")
                    .iter()
                    .enumerate()
                    .map(|(idx, st)| json!({ "step": idx + 1, "node": s(st, "node"), "text": s(st, "text") }))
                    .collect()
            })
            .unwrap_or_default();
        (iface, entities, steps)
    };

    let method_str = s(&iface, "method").to_ascii_uppercase();
    let resolved_path = resolve_request_path(s(&iface, "path"), &body.path_params, &body.query_params);
    // 보여 주는 보낸 경로: 비밀값 이름의 경로값·쿼리 값을 가린 것. 감사 기록과, 화면의 [결과 복사](코멘트·이슈에 붙이는 글)가 쓴다(보낼 때는 실제 값)
    let shown_path = shown_request_path(s(&iface, "path"), &body.path_params, &body.query_params);

    if !is_live {
        let linked = infer_entities_for_interface(&iface, &entities);
        let samples = build_interface_samples(&iface, &entities, &linked);
        let scen = match body.scenario.as_str() {
            "empty" | "400" | "401" | "403" | "500" => body.scenario.as_str(),
            _ => "ok",
        };
        let picked = &samples["responses"][scen];
        let status_code = picked.get("status").and_then(Value::as_u64).unwrap_or(200) as u16;
        let resp_body = picked.get("body").cloned().unwrap_or_else(|| json!({}));
        let drift = analyze_contract_drift(&iface, status_code, &resp_body);
        return Ok(Json(json!({
            "mode": "mock",
            "interfaceId": s(&iface, "id"),
            "method": method_str,
            "url": resolved_path,
            "shownPath": shown_path,
            "status": status_code,
            // 네트워크 호출이 없으므로 걸린 시간을 지어내지 않는다
            "durationMs": Value::Null,
            "headers": {
                "content-type": "application/json",
                "x-feedev-mode": "contract-mock",
                "x-feedev-interface": s(&iface, "id"),
                "x-feedev-service": s(&iface, "service"),
            },
            "requestBody": body.body.unwrap_or_else(|| samples["request"]["body"].clone()),
            "responseBody": resp_body,
            "contractCheck": drift,
            "traceSteps": trace_steps,
        })));
    }

    // ---- 실제 로컬 백엔드(`127.0.0.1`) HTTP 호출 ----
    // 서버 자신에게 되돌아오는 호출 차단: 실제로 듣는 포트(프록시 뒤에서도 맞음)와 Host 머리글의 포트
    let mut own_ports = vec![state.cfg.bind.port()];
    own_ports.extend(headers_in.get(header::HOST).and_then(|v| v.to_str().ok()).and_then(host_port));
    let clean_base = match validate_local_backend_base(&body.base_url, &own_ports) {
        Ok(base) => base,
        Err(err) => {
            audit_detached(&state, user.id, ctx.id, "design.backend_live_call", rejected_live_detail(&body, &err.message)).await;
            return Err(err);
        }
    };
    let full_url = format!("{clean_base}{resolved_path}");

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(LIVE_TIMEOUT)
        .no_proxy()
        .build()
        .map_err(|e| AppError::bad(format!("HTTP 클라이언트 초기화 실패: {e}")))?;

    let req_method = reqwest::Method::from_bytes(method_str.as_bytes()).map_err(|_| AppError::bad(format!("지원하지 않는 메서드: {method_str}")))?;
    let mut req_builder = client.request(req_method, &full_url).header(header::ACCEPT, "application/json");

    // 안전한 요청 헤더만 전달 (FEEDEV 세션 쿠키 절대 전달 금지!). 버린 머리글 이름은 결과에 알린다
    let (sent_headers, dropped_headers) = forwarded_headers(&body.headers, matches!(method_str.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"));
    for (hname, hval) in sent_headers {
        req_builder = req_builder.header(hname, hval);
    }

    let sent_body = if matches!(method_str.as_str(), "POST" | "PUT" | "PATCH") {
        if let Some(b) = &body.body.as_ref().filter(|v| !v.is_null()) {
            req_builder = req_builder.json(*b);
            (*b).clone()
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };

    // 보내기와 결과 기록은 따로 도는 작업에서 끝낸다. 요청이 도중에 끊겨 이 핸들러가 버려져도 작업은 끝까지 가서
    // 백엔드에 간 호출의 기록이 빠지지 않는다. 보내기 전에 '시도'를 먼저 남긴다(서버가 도중에 죽어도 보낸 사실은 남게)
    let job_state = state.clone();
    let (user_id, project) = (user.id, ctx.id);
    // 감사 기록의 주소는 비밀값 이름의 경로값·쿼리 값을 가린 것이다(기록은 DB 에 남는다. 보낼 때와 응답에는 실제 주소)
    let audit_url = format!("{clean_base}{shown_path}");
    let base_detail = json!({ "interface": s(&iface, "id"), "method": method_str, "url": audit_url });
    let job = tokio::spawn(async move {
        let mut attempt = base_detail.clone();
        attempt["phase"] = json!("attempt");
        job_state.audit(Some(user_id), Some(project), "design.backend_live_call", attempt).await;
        let started = Instant::now();
        let outcome = send_live(req_builder).await;
        let duration_ms = started.elapsed().as_millis() as u64;
        // 실호출은 성공·실패 모두 감사 기록에 남긴다(누가 어느 주소로 보냈는지)
        let mut detail = base_detail;
        detail["phase"] = json!("result");
        detail["durationMs"] = json!(duration_ms);
        match &outcome {
            Ok(live) => {
                detail["status"] = json!(live.status);
                detail["truncated"] = json!(live.truncated);
            }
            Err(fail) => {
                detail["status"] = json!(fail.status);
                detail["error"] = json!(fail.message);
            }
        }
        job_state.audit(Some(user_id), Some(project), "design.backend_live_call", detail).await;
        (outcome, duration_ms)
    });
    let (outcome, duration_ms) = job.await.map_err(|e| AppError::from(anyhow::anyhow!("로컬 백엔드 실호출 작업이 끝나지 못했습니다: {e}")))?;
    let live = outcome.map_err(|fail| AppError::new(StatusCode::BAD_GATEWAY, format!("로컬 백엔드({clean_base}) {}", fail.message)))?;

    let content_type = live.headers.get("content-type").map(String::as_str).unwrap_or("");
    let read = read_live_body(&iface, live.status, content_type, &live.body, live.truncated);
    let drift = judge_live(&iface, live.status, body.expect_error, live.headers.get("location").map(String::as_str), read.drift);
    Ok(Json(json!({
        "mode": "live",
        "interfaceId": s(&iface, "id"),
        "method": method_str,
        "url": full_url,
        // 보낸 경로에서 비밀값 이름의 경로값·쿼리 값을 가린 것(이 컴퓨터 주소 없음). [결과 복사]가 쓴다
        "shownPath": shown_path,
        "status": live.status,
        "durationMs": duration_ms,
        // 응답 머리글(Location 은 값까지, Set-Cookie 는 쿠키 이름만)
        "headers": live.headers,
        // 보내지 않은(버린) 요청 머리글 이름(cookie 등)
        "droppedHeaders": dropped_headers,
        // 일부러 보낸 오류 요청의 기대 상태(없으면 성공 경로를 확인한 호출)
        "expectError": body.expect_error,
        "requestBody": sent_body,
        "responseBody": read.body,
        // JSON 이 아니거나 잘린 본문의 앞부분(글자). JSON 으로 읽었으면 null
        "responseText": read.text,
        // responseText 의 글자 수 한도와, 그 한도에서 글자를 실제로 잘랐는지(웹이 '앞 N자만 보임'을 사실대로 적게.
        // 정확히 한도만큼인 글이나 이모지처럼 UTF-16 으로 길어지는 글은 잘리지 않았다)
        "responseTextLimit": RESPONSE_TEXT_LIMIT,
        "responseTextCut": read.text.is_some() && live_text_cut(&live.body),
        "truncated": live.truncated,
        "contractCheck": drift,
        "traceSteps": trace_steps,
    })))
}

/// 글자로 돌려주는 본문(`responseText`)이 한도(RESPONSE_TEXT_LIMIT 글자)에서 잘렸는지: 읽은 본문의 글자(유니코드 스칼라)가 한도보다 많다
fn live_text_cut(raw: &[u8]) -> bool {
    String::from_utf8_lossy(raw).chars().nth(RESPONSE_TEXT_LIMIT).is_some()
}

/// 실호출 응답 본문을 읽은 결과
struct LiveBody {
    /// JSON 으로 읽은 본문(읽지 못했거나 잘렸으면 null)
    body: Value,
    /// JSON 이 아니거나 잘린 본문의 앞부분(글자). JSON 으로 읽었으면 없다
    text: Option<String>,
    drift: ContractDriftReport,
}

/// 실호출 응답 본문을 읽고 계약과 견준다. 본문이 JSON 이 아니거나 256KiB 에서 잘렸으면 계약 필드를 비교하지 않는다
/// (그렇지 않으면 못 읽은 본문 때문에 거짓 '누락'·미선언 필드가 나와 1-클릭 등록·불일치 코멘트로 이어진다).
/// - 성공(2xx)이 아닌 응답은 본문 모양과 상관없이 상태만 견준다(선언한 오류 상태인지, 성공 상태가 아닌지). 본문 글자는 그대로 돌려준다.
///   계약에 선언하지 않은 인증·권한 오류(로그인이 필요한 API)에는 보낸 인증 머리글을 확인하라고 덧붙인다
/// - 본문이 없는 HEAD·204·205 응답은 필드를 견주지 않고 계약이 약속한 것과 맞는지 본다(`empty_body_drift`)
fn read_live_body(iface: &Value, status: u16, content_type: &str, raw: &[u8], truncated: bool) -> LiveBody {
    let text = || Some(String::from_utf8_lossy(raw).chars().take(RESPONSE_TEXT_LIMIT).collect::<String>());
    if !(200..300).contains(&status) {
        let mut drift = analyze_contract_drift(iface, status, &Value::Null);
        if matches!(status, 401 | 403) && iface.get("contract").is_some() && !drift.checked {
            drift.summary.push_str(if status == 401 {
                " · 인증 머리글(Authorization)을 확인하십시오"
            } else {
                " · 인증 머리글(Authorization)과 그 계정의 역할을 확인하십시오"
            });
        }
        let parsed = if truncated || raw.is_empty() { None } else { serde_json::from_slice::<Value>(raw).ok() };
        return match parsed {
            Some(body) => LiveBody { body, text: None, drift },
            None => LiveBody { body: Value::Null, text: if raw.is_empty() { None } else { text() }, drift },
        };
    }
    if truncated {
        let why = format!("응답이 {}KiB 를 넘어 잘려 계약 필드를 비교하지 않음", LIVE_BODY_LIMIT / 1024);
        return LiveBody { body: Value::Null, text: text(), drift: unchecked_drift(iface, status, &why) };
    }
    if raw.is_empty() {
        let head = s(iface, "method").eq_ignore_ascii_case("HEAD");
        let drift = if head || matches!(status, 204 | 205) { empty_body_drift(iface, status, head) } else { analyze_contract_drift(iface, status, &Value::Null) };
        return LiveBody { body: Value::Null, text: None, drift };
    }
    match serde_json::from_slice::<Value>(raw) {
        Ok(body) => {
            let drift = analyze_contract_drift(iface, status, &body);
            LiveBody { body, text: None, drift }
        }
        Err(_) => {
            let ct: String = content_type.trim().chars().take(80).collect();
            let why = format!("JSON 이 아닌 응답(content-type: {})이라 계약 필드를 비교하지 않음", if ct.is_empty() { "없음" } else { ct.as_str() });
            LiveBody { body: Value::Null, text: text(), drift: unchecked_drift(iface, status, &why) }
        }
    }
}

/// 본문이 없는 성공 응답(HEAD, 204)의 진단. 필드를 견주지 않고 계약이 약속한 것과 맞는지 본다.
/// - 계약이 없으면 계약이 아직 없다는 진단(`analyze_contract_drift` 와 같음)
/// - HEAD 는 본문이 없는 요청이라 필드 비교만 건너뛰고 상태는 통과(2xx)
/// - 204 는 필수 응답 필드가 없으면 통과, 있으면 그 필드를 누락으로 알리고 실패(불일치 코멘트로 이어지게)
/// - 기대 성공 상태(`successStatus`, 없으면 메서드의 기본)와 다르면 요약에 함께 적는다
fn empty_body_drift(iface: &Value, status: u16, head: bool) -> ContractDriftReport {
    let Some(c) = iface.get("contract") else { return analyze_contract_drift(iface, status, &Value::Null) };
    let expected = expected_status(iface);
    let other = if status == expected { String::new() } else { format!(" · 계약의 성공 상태({expected})와 다름") };
    let required: Vec<String> = if head {
        Vec::new()
    } else {
        list(c, "response").iter().filter(|f| f.get("required").and_then(Value::as_bool).unwrap_or(false)).map(|f| s(f, "name").to_string()).filter(|n| !n.is_empty()).collect()
    };
    let (passed, summary) = if head {
        (true, format!("HEAD 응답({status}) 확인 · 본문이 없는 요청이라 계약 필드는 비교하지 않음{other}"))
    } else if required.is_empty() {
        (true, format!("본문 없는 응답({status}) 확인{other}"))
    } else {
        (false, format!("계약 불일치 감지: 본문이 없는 응답({status})인데 계약은 필수 필드 {} 를 약속함{other}", required.join(", ")))
    };
    ContractDriftReport {
        checked: true,
        passed,
        expected_status: expected,
        actual_status: status,
        matched_fields: Vec::new(),
        missing_fields: required,
        undeclared_fields: Vec::new(),
        undeclared_types: BTreeMap::new(),
        type_mismatches: Vec::new(),
        summary,
        name_variants: Vec::new(),
        optional_missing: Vec::new(),
        warnings: Vec::new(),
    }
}

/// 계약 필드를 비교하지 못한 응답의 진단: 확인 안 함(checked=false), 통과 아님, 누락·미선언 없음, 까닭은 요약에
fn unchecked_drift(iface: &Value, status: u16, why: &str) -> ContractDriftReport {
    ContractDriftReport {
        checked: false,
        passed: false,
        expected_status: expected_status(iface),
        actual_status: status,
        matched_fields: Vec::new(),
        missing_fields: Vec::new(),
        undeclared_fields: Vec::new(),
        undeclared_types: BTreeMap::new(),
        type_mismatches: Vec::new(),
        summary: format!("HTTP {status} · {why}"),
        name_variants: Vec::new(),
        optional_missing: Vec::new(),
        warnings: Vec::new(),
    }
}

/// 실호출 응답: 상태, 머리글, 본문(앞 256KiB), 잘렸는지
struct LiveResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
    truncated: bool,
}

/// 실호출이 실패한 까닭. 응답 머리를 받은 뒤 본문을 읽다 실패했으면 상태 코드가 있다
struct LiveFailure {
    status: Option<u16>,
    message: String,
    /// 서버는 받았지만 `LIVE_TIMEOUT` 안에 응답하지 않았는지(연결 실패와 다음 할 일이 다르다)
    timed_out: bool,
}

/// 실호출 요청 하나를 기다리는 시간(실호출·동작 비교)
const LIVE_TIMEOUT: Duration = Duration::from_secs(5);

/// 실호출 실패 글. reqwest 의 글('error sending request for url (…)')만으로는 연결 거부인지 시간 초과인지 알 수 없어 까닭을 앞에 적는다.
/// reqwest 글 끝의 보낸 주소(' for url (…)')는 뗀다(`without_request_url`): 쿼리·경로에 든 비밀값(`?access_token=…`)이 실패 글을 거쳐
/// 화면·동작 비교 저장·감사 기록에 남지 않게. 어느 서버로 보냈는지는 글 앞의 주소와 화면의 AS-IS·TO-BE 주소가 알린다
fn live_failure(status: Option<u16>, what: &str, e: &reqwest::Error) -> LiveFailure {
    let timed_out = e.is_timeout();
    let text = without_request_url(e);
    let message = if timed_out {
        format!("응답 시간 초과({}초 안에 응답하지 않음): {text}", LIVE_TIMEOUT.as_secs())
    } else if e.is_connect() {
        format!("{what}(그 주소·포트에서 듣는 서버가 없음): {text}")
    } else {
        format!("{what}: {text}")
    };
    LiveFailure { status, message, timed_out }
}

/// reqwest 오류 글에서 보낸 주소(' for url (…)')를 뗀 글
fn without_request_url(e: &reqwest::Error) -> String {
    let text = e.to_string();
    match e.url() {
        Some(url) => text.replace(&format!(" for url ({url})"), ""),
        None => text,
    }
}

/// 화면에 돌려줄 실호출 응답 머리글. 값은 앞 200자까지. Set-Cookie 는 값(세션 열쇠)을 버리고 쿠키 이름만 모아 한 줄로 둔다
/// (`JSESSIONID, remember-me (값은 보이지 않음)`). Location 은 값까지 둔다(3xx 가 어디로 보냈는지 보이게)
fn live_headers(map: &reqwest::header::HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut cookies: Vec<String> = Vec::new();
    for (k, v) in map {
        let Ok(text) = v.to_str() else { continue };
        if k == reqwest::header::SET_COOKIE {
            let name: String = text.split(['=', ';']).next().unwrap_or("").trim().chars().take(60).collect();
            if !name.is_empty() && !cookies.contains(&name) {
                cookies.push(name);
            }
            continue;
        }
        out.insert(k.as_str().to_string(), text.chars().take(200).collect::<String>());
    }
    if !cookies.is_empty() {
        out.insert("set-cookie".into(), format!("{} (값은 보이지 않음)", cookies.join(", ")));
    }
    out
}

/// 로컬 백엔드에 요청을 보낸다. 본문은 조각으로 읽다 256KiB 에서 멈춘다(그 뒤는 받지 않고 연결을 끊는다)
async fn send_live(req: reqwest::RequestBuilder) -> Result<LiveResponse, LiveFailure> {
    let mut resp = req.send().await.map_err(|e| live_failure(None, "연결 실패", &e))?;
    let status = resp.status().as_u16();
    let headers = live_headers(resp.headers());
    let mut body = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = resp.chunk().await.map_err(|e| live_failure(Some(status), "응답 읽기 실패", &e))? {
        let room = LIVE_BODY_LIMIT - body.len();
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            truncated = true;
            break;
        }
        body.extend_from_slice(&chunk);
    }
    Ok(LiveResponse { status, headers, body, truncated })
}

// ---- 4. 동작 비교: 같은 요청을 AS-IS(기존 시스템)·TO-BE(새 시스템) 두 서버에 나란히 보내 응답끼리 견준다 ----
// 실호출(`simulate` mode=live)과 같은 관문·검사를 따른다: 설계 작업 권한, 공유 서버·프록시 뒤면 막음, 루프백 주소만, 서버 자신의 포트는 막음,
// Authorization·Accept·X-* 머리글만 넘기고 버린 머리글은 알림. 결과는 저장해(equivalence_checks) 다시 들어와도 보이고,
// 개요·구현 화면의 요약(`GET /api/projects/{slug}/equivalence`)은 이름 대조 이관률(추적)과 따로 센다

/// 값 비교에서 기본으로 빼는 칸(시각류). 이름은 표기와 상관없이 견준다(`created_at`·`createdAt`·`CREATED_AT`).
/// 뺀 칸도 있는지와 타입은 견준다(빈 값 null 과 값의 차이는 값 차이로 보아 뺀다)
pub const DEFAULT_COMPARE_IGNORE: [&str; 9] = ["createdAt", "updatedAt", "modifiedAt", "timestamp", "lastModified", "regDate", "modDate", "regDt", "modDt"];
/// 동작 비교의 감사 기록 이름(보낸 시도·결과·막은 시도)
const COMPARE_AUDIT: &str = "design.backend_compare";
/// 한 번에 견줄 API 수의 한도(모든 API 비교)
const COMPARE_MAX_APIS: usize = 200;
/// 모든 API 비교에 쓰는 시간 한도. 넘으면 남은 API 는 견주지 않고 건너뛴다(요청 하나는 5초 한도, 두 서버에는 함께 보낸다)
const COMPARE_BUDGET: Duration = Duration::from_secs(120);
/// 한 API 결과에 담는 차이 수의 한도
const COMPARE_MAX_DIFFS: usize = 200;
/// 목록은 앞에서부터 이만큼만 원소끼리 견준다(길이 차이는 따로 알린다)
const COMPARE_MAX_ITEMS: usize = 50;
/// 저장·화면에 두는 응답 본문(JSON)의 크기 한도. 넘으면 앞부분 글자만 둔다
const COMPARE_BODY_KEEP: usize = 64 * 1024;
/// 버전·API 마다 남기는 결과 수(오래된 것부터 지운다)
const COMPARE_KEEP_PER_API: i64 = 5;
/// 값을 견주지 않은 칸 목록의 한도
const COMPARE_MAX_IGNORED: usize = 50;
/// 비밀값으로 보는 칸 이름의 조각(표기 무시: `access_token`·`accessToken` → `accesstoken`). 이 칸의 값은 저장하지도 화면에 돌려주지도 않는다.
/// 견주기는 실제 값으로 한다(로그인 응답의 토큰처럼 늘 다른 칸은 '값 비교에서 뺄 칸'에 적는다)
const SECRET_NAME_PARTS: [&str; 10] = ["password", "passwd", "pwd", "secret", "token", "apikey", "credential", "privatekey", "jwt", "sessionid"];
/// 가린 비밀값 자리에 두는 글
const SECRET_HIDDEN: &str = "(비밀값 · 저장하지 않음)";
/// 저장한 동작 비교 결과를 가린 규칙의 판(`equivalence_checks.secrets_rule`). 가리는 규칙을 넓히면 올린다.
/// 서버가 시작할 때 이보다 낮은 판으로 저장한 결과를 다시 가려 써 둔다(`rehide_saved_secrets`)
const SECRETS_RULE: i16 = 1;

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct CompareBackendRequest {
    pub version: String,
    /// 내부용 보기에서만 한다(`internal`, 비우면 내부용). 회의용 보기에서는 이 컴퓨터 주소와 실제 응답 본문을 감춘다
    pub view: String,
    /// 견줄 API. `all` 이면 비우고 그 버전의 모든 API 를 계약의 예시 요청으로 견준다
    pub interface_id: String,
    pub all: bool,
    /// 모든 API 비교에서 쓰기 요청(POST·PUT·PATCH·DELETE)도 보낼지. 끄면 그 API 는 건너뛴다(두 서버의 데이터가 바뀌지 않게)
    pub include_writes: bool,
    /// 기존 시스템이 듣는 루프백 주소(예: `http://127.0.0.1:18080`)
    pub as_is_url: String,
    /// 새 시스템이 듣는 루프백 주소(예: `http://127.0.0.1:3000`)
    pub to_be_url: String,
    /// 한 API 를 견줄 때 보낼 요청(실행 칸의 값). 모든 API 비교는 계약의 예시 요청을 쓰고 머리글만 이 값을 쓴다
    pub path_params: BTreeMap<String, String>,
    pub query_params: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Value>,
    /// 값 비교에서 뺄 칸(이름이면 어느 깊이에서나, 점 경로면 그 자리만). 보내지 않으면 시각류(DEFAULT_COMPARE_IGNORE)
    pub ignore_fields: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EquivalenceQuery {
    pub version: String,
    pub view: String,
}

/// 값 비교에서 뺄 칸. 이름만 적으면(`createdAt`) 어느 깊이에서나, 점 경로로 적으면(`article.id`·`articles[].id`) 그 자리만 뺀다.
/// 표기(`created_at`·`createdAt`)와 목록 번호(`[0]`)는 보지 않는다
struct IgnoreRules {
    names: HashSet<String>,
    paths: HashSet<String>,
}

impl IgnoreRules {
    fn new(listed: &[String]) -> Self {
        let mut names = HashSet::new();
        let mut paths = HashSet::new();
        for raw in listed {
            let key = path_key(raw);
            if key.is_empty() {
                continue;
            }
            if key.contains('.') {
                paths.insert(key);
            } else {
                names.insert(key);
            }
        }
        Self { names, paths }
    }

    /// `path` 는 값의 자리(`articles[0].createdAt`), `key` 는 그 값을 담은 칸 이름(목록 원소면 그 목록의 칸 이름)
    fn ignores(&self, path: &str, key: Option<&str>) -> bool {
        key.is_some_and(|k| self.names.contains(&loose_name(k))) || self.paths.contains(&path_key(path))
    }
}

/// 사람이 적은 '값 비교에서 뺄 칸'을 다듬는다: 앞뒤 빈칸을 떼고 빈 것·겹친 것을 빼고, 50개·칸마다 120자까지
fn clean_ignore_list(raw: Option<&[String]>) -> Vec<String> {
    let Some(raw) = raw else { return DEFAULT_COMPARE_IGNORE.iter().map(|s| s.to_string()).collect() };
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        let item: String = item.trim().chars().take(120).collect();
        if !item.is_empty() && !out.contains(&item) && out.len() < 50 {
            out.push(item);
        }
    }
    out
}

/// 자리를 견줄 꼴로: 목록 번호를 떼고 칸마다 표기를 지운다(`Articles[0].created_at` → `articles.createdat`)
fn path_key(path: &str) -> String {
    path.split('.').map(|seg| loose_name(seg.split('[').next().unwrap_or(""))).filter(|seg| !seg.is_empty()).collect::<Vec<_>>().join(".")
}

/// 자리의 목록 번호를 `[]` 로 바꾼다(`articles[0].title` → `articles[].title`). 같은 칸의 차이를 한 번만 세려고
fn path_shape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_index = false;
    for ch in path.chars() {
        match ch {
            '[' => {
                in_index = true;
                out.push_str("[]");
            }
            ']' if in_index => in_index = false,
            _ if in_index => {}
            _ => out.push(ch),
        }
    }
    out
}

fn join_key(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

/// 값의 종류(차이 목록에 쓰는 이름)
fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// 차이 목록에 둘 짧은 값: 글은 앞 120자, 묶음(객체·목록)은 크기만
fn brief(v: &Value) -> Value {
    match v {
        Value::String(t) => {
            let cut: String = t.chars().take(120).collect();
            if cut.len() < t.len() { json!(format!("{cut}…")) } else { json!(t) }
        }
        Value::Array(items) => json!(format!("목록 {}개", items.len())),
        Value::Object(m) => json!(format!("객체(칸 {}개)", m.len())),
        other => other.clone(),
    }
}

/// 값이 같은지. 숫자는 표기와 상관없이 값으로 견준다(1 과 1.0)
fn same_scalar(a: &Value, b: &Value) -> bool {
    a == b || (a.is_number() && b.is_number() && a.as_f64().is_some_and(|x| b.as_f64() == Some(x)))
}

/// 두 응답을 견준 차이를 모은다
struct DiffWalk<'r> {
    rules: &'r IgnoreRules,
    diffs: Vec<Value>,
    /// 값이 달랐지만 견주지 않은 칸(자리 꼴, 목록 번호는 `[]`)
    ignored: Vec<String>,
    /// 차이가 한도를 넘어 뒤는 세지 않았는지
    cut: bool,
}

impl DiffWalk<'_> {
    fn push(&mut self, kind: &str, path: &str, as_is: Value, to_be: Value) {
        if self.diffs.len() < COMPARE_MAX_DIFFS {
            self.diffs.push(json!({ "kind": kind, "path": path, "asIs": as_is, "toBe": to_be }));
        } else {
            self.cut = true;
        }
    }

    fn skip(&mut self, path: &str) {
        let shape = path_shape(path);
        if self.ignored.len() < COMPARE_MAX_IGNORED && !self.ignored.contains(&shape) {
            self.ignored.push(shape);
        }
    }

    /// 본문(JSON)을 칸마다 견준다. 객체는 이름으로 짝짓고(표기만 다른 이름은 '이름 다름'으로 짝지어 값도 견준다),
    /// 목록은 길이와 앞 원소들을 차례로 견준다. 값은 종류가 다르면 '타입 다름', 같으면 값을 견준다(뺄 칸이면 값은 견주지 않음)
    fn walk(&mut self, a: &Value, b: &Value, path: &str, key: Option<&str>) {
        if self.cut {
            return;
        }
        match (a, b) {
            (Value::Object(ma), Value::Object(mb)) => {
                let only_b: Vec<&str> = mb.keys().map(String::as_str).filter(|k| !ma.contains_key(*k)).collect();
                let mut taken: HashSet<&str> = HashSet::new();
                for (ka, va) in ma {
                    let child = join_key(path, ka);
                    if let Some(vb) = mb.get(ka) {
                        self.walk(va, vb, &child, Some(ka));
                        continue;
                    }
                    let loose = loose_name(ka);
                    match only_b.iter().copied().find(|kb| !taken.contains(kb) && loose_name(kb) == loose) {
                        Some(kb) => {
                            taken.insert(kb);
                            self.push("name", &child, json!(ka), json!(kb));
                            self.walk(va, &mb[kb], &child, Some(ka));
                        }
                        None => self.push("missing", &child, brief(va), Value::Null),
                    }
                }
                for kb in only_b {
                    if !taken.contains(kb) {
                        self.push("extra", &join_key(path, kb), Value::Null, brief(&mb[kb]));
                    }
                }
            }
            (Value::Array(la), Value::Array(lb)) => {
                if la.len() != lb.len() {
                    self.push("length", path, json!(la.len()), json!(lb.len()));
                }
                for (i, (va, vb)) in la.iter().zip(lb).take(COMPARE_MAX_ITEMS).enumerate() {
                    self.walk(va, vb, &format!("{path}[{i}]"), key);
                }
            }
            _ => {
                let scalar = |v: &Value| !v.is_object() && !v.is_array();
                let comparable = a.is_null() || b.is_null() || json_kind(a) == json_kind(b);
                if scalar(a) && scalar(b) && comparable && self.rules.ignores(path, key) {
                    if !same_scalar(a, b) {
                        self.skip(path);
                    }
                } else if json_kind(a) != json_kind(b) {
                    self.push("type", path, json!(json_kind(a)), json!(json_kind(b)));
                } else if !same_scalar(a, b) {
                    self.push("value", path, brief(a), brief(b));
                }
            }
        }
    }
}

/// 견줄 꼴로 읽은 응답 본문
enum BodyForm {
    Empty,
    Json(Value),
    Text(String),
    /// 글이 아닌 본문(UTF-8 이 아니거나 NUL 이 듦: 파일 내려받기 등)의 바이트 수. 바이트끼리 견준다
    /// (글자로 바꾸면 깨진 바이트가 모두 같은 대체 글자가 되어, 다른 파일이 같다고 나온다)
    Binary(usize),
}

impl BodyForm {
    fn read(raw: &[u8]) -> Self {
        if raw.iter().all(u8::is_ascii_whitespace) {
            return Self::Empty;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(raw) {
            return Self::Json(v);
        }
        if looks_binary(raw) { Self::Binary(raw.len()) } else { Self::Text(String::from_utf8_lossy(raw).into_owned()) }
    }
    fn name(&self) -> &'static str {
        match self {
            Self::Empty => "본문 없음",
            Self::Json(_) => "JSON",
            Self::Text(_) => "글",
            Self::Binary(_) => "이진 파일",
        }
    }
}

/// 글로 보일 수 없는 본문인지: UTF-8 이 아니거나 NUL 이 있다. 한도(256KiB)에서 끊겨 끝 글자가 반쯤 남은 것은 글로 본다
fn looks_binary(raw: &[u8]) -> bool {
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t,
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&raw[..e.valid_up_to()]).unwrap_or(""),
        Err(_) => return true,
    };
    text.contains('\0')
}

/// 화면에 글 대신 보일 이진 본문 알림
fn binary_note(bytes: usize) -> String {
    format!("(이진 본문 {bytes}바이트 · 글로 보이지 않음)")
}

/// 비밀값으로 보는 칸 이름인지(`SECRET_NAME_PARTS`)
fn secret_name(name: &str) -> bool {
    let loose = loose_name(name);
    SECRET_NAME_PARTS.iter().any(|part| loose.contains(part))
}

/// 비밀값 칸의 값(글·숫자)을 가린다. 칸 이름·있는지·참거짓·빈 값은 남긴다. `inside` 는 비밀값 칸 안인지(그 안은 모두 가린다)
fn hide_secrets(v: &mut Value, inside: bool) {
    match v {
        Value::Object(map) => {
            for (k, child) in map.iter_mut() {
                hide_secrets(child, inside || secret_name(k));
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| hide_secrets(item, inside)),
        Value::String(_) | Value::Number(_) if inside => *v = json!(SECRET_HIDDEN),
        _ => {}
    }
}

/// 차이 목록에서 비밀값 칸 자리(`user.token`, `items[0].password`)의 두 값을 가린다.
/// Location 차이는 두 주소의 쿼리·조각에서 비밀값 이름의 값을 가린다(`/cb?token=…` → `/cb?token=(비밀값 · 저장하지 않음)`)
fn hide_secret_diffs(diffs: &mut [Value]) {
    for d in diffs.iter_mut() {
        if s(d, "kind") == "header" && s(d, "path") == "location" {
            for side in ["asIs", "toBe"] {
                if let Some(text) = d[side].as_str() {
                    d[side] = json!(hide_secret_text(text));
                }
            }
            continue;
        }
        if !matches!(s(d, "kind"), "value" | "missing" | "extra") {
            continue;
        }
        let secret = s(d, "path").split('.').any(|seg| secret_name(seg.split('[').next().unwrap_or("")));
        if secret {
            for side in ["asIs", "toBe"] {
                if d[side].is_string() || d[side].is_number() {
                    d[side] = json!(SECRET_HIDDEN);
                }
            }
        }
    }
}

/// 칸 이름으로 보는 글자 수의 한도(그보다 긴 따옴표 글·낱말은 칸 이름으로 보지 않는다)
const SECRET_KEY_MAX: usize = 128;

/// 따옴표 글의 끝: (닫는 따옴표 다음 자리, 닫혔는지). 닫지 않았으면(한도에서 잘림) 글 끝이다. `\` 뒤 글자는 건너뛴다
fn quoted_end(b: &[u8], start: usize) -> (usize, bool) {
    let quote = b[start];
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            c if c == quote => return (i + 1, true),
            _ => i += 1,
        }
    }
    (b.len(), false)
}

/// 그 자리 뒤(빈칸·줄바꿈 건너뜀)에 ':' 이 오는지. 따옴표 글이나 낱말이 칸 이름인지 볼 때 쓴다
fn colon_follows(b: &[u8], mut i: usize) -> bool {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    b.get(i) == Some(&b':')
}

/// 칸 이름에 쓰는 글자(폼·쿼리의 `user[password]`, 퍼센트 부호로 적은 `access%5Ftoken` 도)
fn secret_key_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'[' | b']' | b'%')
}

/// `sep`('=' 또는 ':') 바로 앞의 칸 이름(앞의 빈칸은 건너뜀): 따옴표로 묶은 이름(`"access_token"`)이나 이름 글자가 이어진 낱말.
/// (칸 이름이 시작하는 자리(따옴표로 묶었으면 여는 따옴표), 칸 이름)
fn key_before(text: &str, sep: usize) -> Option<(usize, &str)> {
    let b = text.as_bytes();
    let mut end = sep;
    while end > 0 && matches!(b[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    let last = *b.get(end.checked_sub(1)?)?;
    if last == b'"' || last == b'\'' {
        let close = end - 1;
        let floor = close.saturating_sub(SECRET_KEY_MAX);
        let mut j = close;
        while j > floor {
            j -= 1;
            if b[j] == last && (j == 0 || b[j - 1] != b'\\') {
                return Some((j, &text[j + 1..close]));
            }
        }
        return None;
    }
    let mut start = end;
    while start > 0 && end - start < SECRET_KEY_MAX && secret_key_byte(b[start - 1]) {
        start -= 1;
    }
    (start < end).then(|| (start, &text[start..end]))
}

/// 그 자리가 든 줄의 처음과 끝(줄바꿈 글자 자리. 마지막 줄이면 글 끝)
fn line_bounds(b: &[u8], at: usize) -> (usize, usize) {
    let start = b[..at].iter().rposition(|&c| c == b'\n').map_or(0, |p| p + 1);
    let end = b[at..].iter().position(|&c| c == b'\n').map_or(b.len(), |p| at + p);
    (start, end)
}

/// `from`..`end` 에서 끝의 빈칸(줄바꿈 글자 포함)을 뺀 끝
fn trim_end_at(b: &[u8], from: usize, mut end: usize) -> usize {
    while end > from && b[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

/// 빈칸을 뺀 자리를 가릴 자리에 더한다(비었거나 이미 가린 글은 그대로)
fn push_trimmed(text: &str, from: usize, to: usize, spans: &mut Vec<(usize, usize)>) {
    let b = text.as_bytes();
    let mut start = from;
    while start < to && b[start].is_ascii_whitespace() {
        start += 1;
    }
    let end = trim_end_at(b, start, to);
    if start < end && !text[start..end].starts_with(SECRET_HIDDEN) {
        spans.push((start, end));
    }
}

/// YAML 여러 줄 글의 머리(`|`, `>-`, `|2` 등. 뒤에 주석이 와도 된다)인지
fn block_scalar_header(rest: &[u8]) -> bool {
    let Some((&first, tail)) = rest.split_first() else { return false };
    if !matches!(first, b'|' | b'>') {
        return false;
    }
    let mut i = 0;
    while i < tail.len() && matches!(tail[i], b'+' | b'-' | b'1'..=b'9') {
        i += 1;
    }
    while i < tail.len() && matches!(tail[i], b' ' | b'\t') {
        i += 1;
    }
    i == tail.len() || tail[i] == b'#'
}

/// 비밀값 칸 이름 줄(끝 자리 `from`) 다음에 오는 그 값의 줄들(YAML)의 끝: 칸 이름 자리(`col`)보다 더 들여쓴 줄과 같은 자리의 `- ` 목록 줄.
/// 빈 줄은 사이에 끼어도 된다. 값 줄이 없으면 `from` 이다
fn yaml_block_end(b: &[u8], from: usize, col: usize) -> usize {
    let n = b.len();
    let mut end = from;
    let mut at = from;
    while at < n {
        let start = at + 1;
        let line_end = b[start..].iter().position(|&c| c == b'\n').map_or(n, |p| start + p);
        let mut k = start;
        while k < line_end && matches!(b[k], b' ' | b'\t') {
            k += 1;
        }
        if k < trim_end_at(b, k, line_end) {
            let item = b[k] == b'-' && (k + 1 >= line_end || b[k + 1].is_ascii_whitespace());
            if k - start < col || (k - start == col && !item) {
                break;
            }
            end = line_end;
        }
        at = line_end;
    }
    end
}

/// YAML 줄에서 칸 이름 뒤 ':' 자리(`user: kim`, `"user": kim`). 칸 이름이 없으면(값만 있는 줄) 없다
fn yaml_key_colon(b: &[u8], k: usize, end: usize) -> Option<usize> {
    let ends_key = |p: usize| b[p] == b':' && (p + 1 >= end || matches!(b[p + 1], b' ' | b'\t'));
    if matches!(b.get(k), Some(b'"' | b'\'')) {
        let (mut p, closed) = quoted_end(b, k);
        if !closed || p > end {
            return None;
        }
        while p < end && matches!(b[p], b' ' | b'\t') {
            p += 1;
        }
        return (p < end && ends_key(p)).then_some(p);
    }
    for p in k..end {
        if ends_key(p) {
            return (p > k).then_some(p);
        }
        // 주석 뒤는 보지 않는다
        if b[p] == b'#' && p > k && matches!(b[p - 1], b' ' | b'\t') {
            return None;
        }
    }
    None
}

/// 비밀값 칸의 YAML 값 줄들(`from` 뒤부터 `to` 까지)의 값을 가린다. 여러 줄 글(`scalar`)이면 줄마다 통째로,
/// 아니면 목록 표시(`- `)와 칸 이름(`user:`)은 남기고 그 값만(JSON 묶음 안처럼 참거짓·null 은 남김)
fn hide_yaml_block(text: &str, from: usize, to: usize, scalar: bool, spans: &mut Vec<(usize, usize)>) {
    let b = text.as_bytes();
    let mut at = from;
    while at < to {
        let start = at + 1;
        let line_end = b[start..to].iter().position(|&c| c == b'\n').map_or(to, |p| start + p);
        at = line_end;
        let mut k = start;
        while k < line_end && matches!(b[k], b' ' | b'\t') {
            k += 1;
        }
        let end = trim_end_at(b, k, line_end);
        if !scalar {
            while k < end && b[k] == b'-' && (k + 1 >= end || matches!(b[k + 1], b' ' | b'\t')) {
                k += 1;
                while k < end && matches!(b[k], b' ' | b'\t') {
                    k += 1;
                }
            }
            if let Some(colon) = yaml_key_colon(b, k, end) {
                k = colon + 1;
                while k < end && matches!(b[k], b' ' | b'\t') {
                    k += 1;
                }
            }
            if matches!(&text[k..end], "true" | "false" | "null" | "~") {
                continue;
            }
        }
        push_trimmed(text, k, end, spans);
    }
}

/// 꼬리표가 끝나는 '>' 다음 자리(속성 값의 따옴표 안은 건너뜀). 없으면 글 끝
fn tag_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        match b[i] {
            b'>' => return i + 1,
            b'"' | b'\'' => i = quoted_end(b, i).0,
            _ => i += 1,
        }
    }
    b.len()
}

/// 이름 뒤(`from`)가 '>' 까지 속성 꼴(이름, '=', 따옴표 값, '/')뿐인지. 글 속의 `a<tokenLimit && b>0` 같은 비교를 꼬리표로 보지 않는다
fn tag_like(b: &[u8], mut i: usize) -> bool {
    while i < b.len() {
        match b[i] {
            b'>' => return true,
            b'"' | b'\'' => i = quoted_end(b, i).0,
            c if c.is_ascii_whitespace() || c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':' | b'=' | b'/') => i += 1,
            _ => return false,
        }
    }
    false
}

/// XML 꼬리표 이름 글자
fn tag_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':')
}

/// 꼬리표 차례가 없음(`XmlLinks`·`XmlCloses`)
const XML_NONE: usize = usize::MAX;

/// 꼬리표가 기다리는 것(`XmlWaits` 의 묶음 번호): 따옴표 밖의 '>', `"` 안의 닫는 `"`, 그 안에서 `\` 다음 글자, `'` 안의 닫는 `'`, 그 안에서 `\` 다음 글자,
/// 주석 끝 `-->`, CDATA 끝 `]]>`, 다음 '<'
const XML_TAG: usize = 0;
const XML_DQ: usize = 1;
const XML_DQ_ESC: usize = 2;
const XML_SQ: usize = 3;
const XML_SQ_ESC: usize = 4;
const XML_COMMENT: usize = 5;
const XML_CDATA: usize = 6;
const XML_NEXT: usize = 7;

/// 같은 것을 기다리는 꼬리표 묶음들(`XmlLinks::new`). 묶음마다 처음·끝 꼬리표를 두고 그 사이를 `link` 로 이어, 묶음째 옮기고 붙인다
struct XmlWaits {
    first: [usize; 8],
    last: [usize; 8],
    /// 꼬리표(차례)마다 같은 묶음의 다음 꼬리표
    link: Vec<usize>,
}

impl XmlWaits {
    /// 새 꼬리표 `k` 를 묶음 `to` 끝에 넣는다
    fn push(&mut self, to: usize, k: usize) {
        debug_assert_eq!(k, self.link.len());
        self.link.push(XML_NONE);
        if self.first[to] == XML_NONE {
            self.first[to] = k;
        } else {
            self.link[self.last[to]] = k;
        }
        self.last[to] = k;
    }

    /// 묶음 `from` 을 묶음 `to` 끝에 붙인다(`from` 은 빈다)
    fn join(&mut self, to: usize, from: usize) {
        if self.first[from] == XML_NONE {
            return;
        }
        if self.first[to] == XML_NONE {
            self.first[to] = self.first[from];
        } else {
            self.link[self.last[to]] = self.first[from];
        }
        self.last[to] = self.last[from];
        self.first[from] = XML_NONE;
    }

    /// 두 묶음을 맞바꾼다
    fn swap(&mut self, a: usize, b: usize) {
        self.first.swap(a, b);
        self.last.swap(a, b);
    }

    /// 묶음 `g` 의 꼬리표마다
    fn each(&self, g: usize, mut f: impl FnMut(usize)) {
        let mut k = self.first[g];
        while k != XML_NONE {
            f(k);
            k = self.link[k];
        }
    }
}

/// 글 속 '<' 마다, 닫는 꼬리표 찾기가 그 자리의 꼬리표(주석·CDATA·처리 지시 등도)를 읽은 뒤 다음에 닿는 '<' 와 그 꼬리표가 '/>' 로 끝나는지.
/// 다음에 닿는 '<' 는 그 꼬리표 자리로만 정해진다(찾는 이름·깊이와 상관없다). 꼬리표마다 끝을 따로 찾지 않고 글을 한 번만 훑는다:
/// 같은 것(따옴표 밖의 '>', 닫는 따옴표, `\` 다음 글자, 주석·CDATA 끝, 다음 '<')을 기다리는 꼬리표들을 묶어 두고 글자마다 묶음째 넘긴다.
/// 읽는 규칙은 꼬리표 끝(`tag_end`)·따옴표 글 끝(`quoted_end`)과 같다
struct XmlLinks {
    /// '<' 자리(앞에서부터)
    at: Vec<usize>,
    /// 다음에 닿는 '<' 의 차례(`at` 의 번호). 글 끝까지 없거나 닫지 않은 주석·CDATA 면 `XML_NONE`
    next: Vec<usize>,
    /// 꼬리표가 '/>' 로 끝나는지('>' 를 못 만나고 글이 끝났으면 글이 '/>' 로 끝나는지)
    empty: Vec<bool>,
}

impl XmlLinks {
    fn new(text: &str) -> Self {
        let b = text.as_bytes();
        let mut links = XmlLinks { at: Vec::new(), next: Vec::new(), empty: Vec::new() };
        let mut waits = XmlWaits { first: [XML_NONE; 8], last: [XML_NONE; 8], link: Vec::new() };
        for (i, &c) in b.iter().enumerate() {
            if c == b'\\' {
                // 따옴표 안의 `\` 는 다음 글자를 건너뛰게 한다(건너뛸 차례였으면 이 `\` 를 건너뛴다)
                waits.swap(XML_DQ, XML_DQ_ESC);
                waits.swap(XML_SQ, XML_SQ_ESC);
            } else {
                match c {
                    // 따옴표 밖에서 '>' 를 기다리던 꼬리표는 여기서 끝나고 다음 '<' 를 기다린다
                    b'>' => {
                        let empty = i > 0 && b[i - 1] == b'/';
                        waits.each(XML_TAG, |k| links.empty[k] = empty);
                        waits.join(XML_NEXT, XML_TAG);
                    }
                    // 따옴표 밖이면 따옴표 글로 들어가고, 그 따옴표 글 안이면 나온다
                    b'"' => waits.swap(XML_TAG, XML_DQ),
                    b'\'' => waits.swap(XML_TAG, XML_SQ),
                    _ => {}
                }
                // `\` 다음 글자를 건너뛴 따옴표 글은 다시 닫는 따옴표를 기다린다
                waits.join(XML_DQ, XML_DQ_ESC);
                waits.join(XML_SQ, XML_SQ_ESC);
            }
            // 주석·CDATA 끝을 기다리던 꼬리표는 그 끝 다음부터 다음 '<' 를 기다린다
            if c == b'-' && b[i..].starts_with(b"-->") {
                waits.join(XML_NEXT, XML_COMMENT);
            }
            if c == b']' && b[i..].starts_with(b"]]>") {
                waits.join(XML_NEXT, XML_CDATA);
            }
            if c == b'<' {
                // 다음 '<' 를 기다리던 꼬리표는 여기에 닿는다
                let here = links.at.len();
                waits.each(XML_NEXT, |k| links.next[k] = here);
                waits.first[XML_NEXT] = XML_NONE;
                // 이 꼬리표를 읽기 시작한다(이름 글자는 꼬리표 끝 찾기에 상관없다)
                links.at.push(i);
                links.next.push(XML_NONE);
                links.empty.push(false);
                let wait = if b[i..].starts_with(b"<!--") {
                    XML_COMMENT
                } else if b[i..].starts_with(b"<![CDATA[") {
                    XML_CDATA
                } else {
                    XML_TAG
                };
                waits.push(wait, here);
            }
        }
        // '>' 를 못 만나고 글이 끝난 꼬리표는 글 끝에서 끝난다
        let empty = b.ends_with(b"/>");
        for wait in [XML_TAG, XML_DQ, XML_DQ_ESC, XML_SQ, XML_SQ_ESC] {
            waits.each(wait, |k| links.empty[k] = empty);
        }
        links
    }

    /// 꼬리표 `k` 가 닫는 꼬리표 찾기의 깊이를 바꾸면 그 이름과 변화(여는 +1, 닫는 -1). 주석·CDATA, 이름 없는 꼬리표, 스스로 닫는 여는 꼬리표는 바꾸지 않는다
    fn change<'a>(&self, text: &'a str, k: usize) -> Option<(&'a str, isize)> {
        let b = text.as_bytes();
        let t = self.at[k];
        if b[t..].starts_with(b"<!--") || b[t..].starts_with(b"<![CDATA[") {
            return None;
        }
        let close = b.get(t + 1) == Some(&b'/');
        let start = if close { t + 2 } else { t + 1 };
        let mut end = start;
        while end < b.len() && tag_name_byte(b[end]) {
            end += 1;
        }
        let change = if close { -1 } else if self.empty[k] { 0 } else { 1 };
        (end > start && change != 0).then_some((&text[start..end], change))
    }
}

/// 글 하나를 가리는 동안 비밀값 이름 요소의 짝이 되는 닫는 꼬리표를 찾는다. 찾는 자리는 그 자리부터 꼬리표를 차례로 읽어 같은 이름의 깊이를 세다가
/// 0 이 되는 첫 닫는 꼬리표다(같은 이름 요소가 안에 또 있으면 센다. 주석·CDATA 는 건너뛰고 속성 따옴표 안의 '>'·'<' 는 꼬리표로 보지 않는다).
/// 처음 찾을 때 꼬리표마다 다음에 닿는 꼬리표를 만들고(`XmlLinks`), 찾는 자리에서 그것을 따라 처음 지나는 꼬리표들만 길로 남긴다(꼬리표마다 한 길에만).
/// 길에는 이름마다 그 이름 꼬리표를 지난 뒤의 깊이 합(여는 +1, 닫는 -1)을 남기고, 닫는 꼬리표는 (이름, 깊이 합)으로 찾아 둔다.
/// 그래서 닫는 꼬리표가 없는 꼬리표가 많은 글(`--password <password>` 도움말, `Bearer <token>` 자리표시)이나 서로 다른 비밀값 이름이 많은 글도
/// 다시 훑지 않는다. 걸리는 시간은 글 길이에, 남기는 것은 꼬리표 수에 비례한다
#[derive(Default)]
struct XmlCloses<'a> {
    /// 처음 찾을 때 만든다
    links: Option<XmlLinks>,
    /// 꼬리표(차례)마다 든 길. 아직 지나지 않았으면 `XML_NONE`
    path: Vec<usize>,
    /// 길마다 끝에서 이어지는 꼬리표(앞서 남긴 다른 길의). 글 끝이나 닫지 않은 주석·CDATA 에서 끝났으면 없다
    joins: Vec<Option<usize>>,
    /// (길, 이름) → 그 길에서 그 이름의 여는·닫는 꼬리표(차례)와 그 꼬리표를 지난 뒤의 깊이 합(길의 처음을 0 으로)
    depths: HashMap<(usize, &'a str), Vec<(usize, isize)>>,
    /// (길, 이름, 깊이 합) → 그 길에서 지난 뒤의 깊이 합이 그 값인 그 이름의 닫는 꼬리표(차례)
    closes: HashMap<(usize, &'a str, isize), Vec<usize>>,
}

impl<'a> XmlCloses<'a> {
    /// `from` 부터 이름이 `name` 인 요소의 짝이 되는 닫는 꼬리표 자리. 없으면(잘린 본문 등) 없다(같은 글을 두고 되풀이해 부른다)
    fn find(&mut self, text: &'a str, from: usize, name: &'a str) -> Option<usize> {
        let links = self.links.get_or_insert_with(|| XmlLinks::new(text));
        if self.path.len() < links.at.len() {
            self.path = vec![XML_NONE; links.at.len()];
        }
        // 그 자리부터 처음 닿는 '<'
        let mut k = links.at.partition_point(|&t| t < from);
        if k == links.at.len() {
            return None;
        }
        // 처음 지나는 꼬리표들은 새 길로 남긴다(앞서 남긴 길의 꼬리표에 닿거나 끝날 때까지)
        if self.path[k] == XML_NONE {
            let id = self.joins.len();
            let mut j = k;
            let joined = loop {
                if self.path[j] != XML_NONE {
                    break Some(j);
                }
                self.path[j] = id;
                if let Some((tag, change)) = links.change(text, j) {
                    let steps = self.depths.entry((id, tag)).or_default();
                    let sum = steps.last().map_or(0, |&(_, sum)| sum) + change;
                    steps.push((j, sum));
                    if change < 0 {
                        self.closes.entry((id, tag, sum)).or_default().push(j);
                    }
                }
                j = links.next[j];
                if j == XML_NONE {
                    break None;
                }
            };
            self.joins.push(joined);
        }
        // 길을 따라 깊이가 0 이 되는 닫는 꼬리표를 찾는다. 들어선 자리의 깊이 합보다 깊이만큼 낮아지는 첫 닫는 꼬리표다(깊이 합은 꼬리표마다 하나씩만 바뀐다).
        // 그 길에 없으면 길 끝의 깊이로 이어지는 길에서 찾는다
        let mut depth = 1isize;
        loop {
            let p = self.path[k];
            let (before, end) = self.depths.get(&(p, name)).map_or((0, 0), |steps| {
                let j = steps.partition_point(|&(q, _)| q < k);
                (if j == 0 { 0 } else { steps[j - 1].1 }, steps[steps.len() - 1].1)
            });
            if let Some(found) = self.closes.get(&(p, name, before - depth))
                && let Some(&close) = found.get(found.partition_point(|&q| q < k))
            {
                return Some(links.at[close]);
            }
            depth += end - before;
            k = self.joins[p]?;
        }
    }
}

/// 꼬리표 안(`from`..`to`)의 속성 값을 모두 가린다(속성 이름은 남김)
fn hide_attr_values(text: &str, from: usize, to: usize, spans: &mut Vec<(usize, usize)>) {
    let b = text.as_bytes();
    let mut i = from;
    while i < to {
        if b[i] != b'=' {
            i = if matches!(b[i], b'"' | b'\'') { quoted_end(b, i).0.min(to) } else { i + 1 };
            continue;
        }
        let mut v = i + 1;
        while v < to && b[v].is_ascii_whitespace() {
            v += 1;
        }
        if text[v..to].starts_with(SECRET_HIDDEN) {
            i = v + SECRET_HIDDEN.len();
        } else if v < to && matches!(b[v], b'"' | b'\'') {
            let (end, closed) = quoted_end(b, v);
            let inner_end = (if closed { end - 1 } else { end }).min(to);
            if v + 1 < inner_end {
                spans.push((v + 1, inner_end));
            }
            i = end.min(to);
        } else {
            let mut end = v;
            while end < to && !b[end].is_ascii_whitespace() && b[end] != b'>' {
                end += 1;
            }
            // 스스로 닫는 꼬리표의 '/' 는 값이 아니다
            if end > v && b[end - 1] == b'/' && b.get(end) == Some(&b'>') {
                end -= 1;
            }
            if v < end {
                spans.push((v, end));
            }
            i = end.max(v + 1);
        }
    }
}

/// 비밀값 이름 요소 안(`from`..`to`)의 글을 모두 가린다: 글 조각, 자식 요소의 속성 값, CDATA·주석의 글. 요소 이름은 남긴다(JSON 묶음 안처럼)
fn hide_xml_inner(text: &str, from: usize, to: usize, spans: &mut Vec<(usize, usize)>) {
    let b = text.as_bytes();
    let mut p = from;
    while p < to {
        let lt = text[p..to].find('<').map_or(to, |at| p + at);
        push_trimmed(text, p, lt, spans);
        if lt >= to {
            break;
        }
        let rest = &text[lt..to];
        let wrapped = if rest.starts_with("<![CDATA[") {
            Some(("<![CDATA[".len(), "]]>"))
        } else if rest.starts_with("<!--") {
            Some(("<!--".len(), "-->"))
        } else {
            None
        };
        if let Some((open, close)) = wrapped {
            let start = lt + open;
            let end = text[start..to].find(close).map_or(to, |at| start + at);
            push_trimmed(text, start, end, spans);
            p = if end >= to { to } else { end + close.len() };
            continue;
        }
        let end = tag_end(b, lt + 1).min(to);
        hide_attr_values(text, lt + 1, end, spans);
        p = end.max(lt + 1);
    }
}

/// 글 본문(JSON 으로 읽지 못했거나 한도에서 잘린 본문)과 Location 에서 비밀값 이름(`secret_name`)의 값을 가린다. JSON 본문의 `hide_secrets` 와 같은 규칙을 글 꼴에 쓴다:
/// - `"access_token": "…"`·`password: …`(JSON·자바스크립트·YAML 꼴). 값이 묶음(`{…}`·`[…]`)이면 그 안의 글·숫자를 모두 가린다(칸 이름은 남김).
///   묶음 밖의 ':' 값은 줄 끝까지 가린다(`password: abc,def`)
/// - 구분자 뒤에서 줄이 바뀌면 다음 줄의 값까지 본다: 따옴표 글·묶음이면 그것을(`"password":` 뒤 줄바꿈), 아니면 칸 이름 자리보다 더 들여쓴 줄들과
///   같은 자리의 `- ` 목록 줄을(YAML 목록·묶음) 가린다. `|`·`>` 로 여는 YAML 여러 줄 글은 그 줄들을 통째로 가린다
/// - `access_token=…&…`(폼 본문, 주소의 쿼리·조각, 쿠키 꼴). '&' 가 없는 줄(설정 파일 꼴)의 '=' 값은 줄 끝까지 가린다(`db.password=my secret pass`)
/// - `<token>…</token>`(XML). 이름이 비밀값인 요소는 짝이 되는 닫는 꼬리표까지 안의 글(자식 요소의 글·속성 값, CDATA)을 모두 가린다(요소 이름은 남김)
///
/// 참거짓·null·빈 값은 남긴다. 이미 가린 자리는 그대로 두어 여러 번 거쳐도 같다. 글자 수 자르기는 이것을 거친 뒤에 한다
fn hide_secret_text(text: &str) -> String {
    let mut closes = XmlCloses::default();
    hide_secret_text_with(text, |from, name| closes.find(text, from, name))
}

/// `hide_secret_text` 의 본체. `close_of(from, 이름)` 은 그 자리부터 그 이름 요소의 짝이 되는 닫는 꼬리표 자리를 찾는다(`XmlCloses::find`)
fn hide_secret_text_with<'a>(text: &'a str, mut close_of: impl FnMut(usize, &'a str) -> Option<usize>) -> String {
    let b = text.as_bytes();
    let n = b.len();
    // 가릴 자리(앞에서부터 차례로, 겹치지 않음)
    let mut spans: Vec<(usize, usize)> = Vec::new();
    // 값을 모두 가리는 비밀값 묶음({…}·[…]) 안의 깊이(0 이면 묶음 밖)
    let mut nest = 0usize;
    // 비밀값 묶음 밖에서 연 묶음의 깊이(어림: 따옴표 안의 괄호도 센다). 0 이면 ':' 값을 줄 끝까지 본다
    let mut depth = 0usize;
    // 이름이 비밀값인 XML 여는 꼬리표 안이면 그 이름의 자리(닫는 '>' 뒤부터 짝이 되는 닫는 꼬리표까지 가린다)
    let mut secret_tag: Option<(usize, usize)> = None;
    // 꼬리표로 시작하는 글(XML·HTML)인지. 짝이 되는 닫는 꼬리표가 없으면(잘린 본문) 글 끝까지 그 요소 안으로 본다
    let markup = text.trim_start().starts_with('<');
    // 마지막으로 본 줄(처음, 끝, '&' 가 들었는지). 긴 한 줄에서 같은 줄을 다시 찾지 않게 기억한다
    let mut line = (1usize, 0usize, false);
    let mut i = 0;
    while i < n {
        if nest > 0 {
            match b[i] {
                b'{' | b'[' => {
                    nest += 1;
                    i += 1;
                }
                b'}' | b']' => {
                    nest -= 1;
                    i += 1;
                }
                b'"' | b'\'' => {
                    let (end, closed) = quoted_end(b, i);
                    let inner = (i + 1, if closed { end - 1 } else { end });
                    if inner.0 < inner.1 && !colon_follows(b, end) {
                        spans.push(inner);
                    }
                    i = end;
                }
                c if c.is_ascii_whitespace() || matches!(c, b',' | b':') => i += 1,
                _ if text[i..].starts_with(SECRET_HIDDEN) => i += SECRET_HIDDEN.len(),
                _ => {
                    let mut end = i;
                    while end < n && !b[end].is_ascii_whitespace() && !matches!(b[end], b',' | b':' | b'{' | b'}' | b'[' | b']' | b'"' | b'\'') {
                        end += 1;
                    }
                    if !matches!(&text[i..end], "true" | "false" | "null") && !colon_follows(b, end) {
                        spans.push((i, end));
                    }
                    i = end;
                }
            }
            continue;
        }
        match b[i] {
            sep @ (b'=' | b':') if key_before(text, i).is_some_and(|(_, key)| secret_name(key)) => {
                let mut v = i + 1;
                while v < n && matches!(b[v], b' ' | b'\t') {
                    v += 1;
                }
                if text[v..].starts_with(SECRET_HIDDEN) {
                    i = v + SECRET_HIDDEN.len();
                    continue;
                }
                if !(line.0 <= i && i < line.1) {
                    let (start, end) = line_bounds(b, i);
                    line = (start, end, b[start..end].contains(&b'&'));
                }
                let (line_start, line_end, amp) = line;
                let rest_end = trim_end_at(b, v, line_end);
                let scalar = sep == b':' && block_scalar_header(&b[v..rest_end]);
                if v >= rest_end || scalar {
                    // 값이 다음 줄에 있다. 다음 줄이 따옴표 글(칸 이름이 아닌)·묶음으로 시작하면 그것이 값이고,
                    // 아니면 칸 이름 자리보다 더 들여쓴 줄들이 값이다(YAML 목록·묶음·여러 줄 글)
                    let mut w = line_end;
                    while w < n && b[w].is_ascii_whitespace() {
                        w += 1;
                    }
                    let next_value = !scalar
                        && match b.get(w) {
                            Some(b'"' | b'\'') => !colon_follows(b, quoted_end(b, w).0),
                            Some(b'{' | b'[') => true,
                            _ => false,
                        };
                    if next_value {
                        v = w;
                    } else {
                        let col = key_before(text, i).map_or(i, |(at, _)| at).saturating_sub(line_start);
                        let end = yaml_block_end(b, line_end, col);
                        hide_yaml_block(text, line_end, end, scalar, &mut spans);
                        i = end.max(i + 1);
                        continue;
                    }
                }
                i = match b[v] {
                    b'"' | b'\'' => {
                        let (end, closed) = quoted_end(b, v);
                        let inner_end = if closed { end - 1 } else { end };
                        if v + 1 < inner_end {
                            spans.push((v + 1, inner_end));
                        }
                        end
                    }
                    b'{' | b'[' => {
                        nest = 1;
                        v + 1
                    }
                    _ => {
                        // 따옴표 없는 값의 끝. 폼·주소(`=`)는 값 안의 구분 글자를 퍼센트 부호로 적으므로 빈칸·`&`·`#`·`;` 에서 끝나고,
                        // '&' 가 없는 줄(설정 파일 꼴)은 줄 끝까지 본다. JSON·YAML(`:`)은 묶음 안이면 `,`·`}`·`]` 에서, 묶음 밖이면 줄 끝에서 끝난다.
                        // 따옴표·꼬리표 글자는 값을 담은 글이나 꼬리표의 끝으로 본다(모르면 넓게 가린다)
                        let to_eol = if sep == b'=' { !amp } else { depth == 0 };
                        let stop = |c: u8| match (sep, to_eol) {
                            (b'=', false) => c.is_ascii_whitespace() || matches!(c, b'&' | b'#' | b';' | b'"' | b'\'' | b'<' | b'>'),
                            (b'=', true) => matches!(c, b'\n' | b'\r' | b'"' | b'\'' | b'<' | b'>'),
                            (_, false) => matches!(c, b'\n' | b'\r' | b',' | b'}' | b']' | b'"' | b'\'' | b'<'),
                            (_, true) => matches!(c, b'\n' | b'\r' | b'<'),
                        };
                        let mut end = v;
                        while end < n && !stop(b[end]) {
                            end += 1;
                        }
                        let end = trim_end_at(b, v, end);
                        if end > v && !matches!(&text[v..end], "true" | "false" | "null") {
                            spans.push((v, end));
                        }
                        end.max(v)
                    }
                };
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'<' => {
                // XML 여는 꼬리표의 이름(`<token>`, `<ns:accessToken a="1">`). 속성은 위의 '=' 규칙이 가린다
                let mut end = i + 1;
                while end < n && tag_name_byte(b[end]) {
                    end += 1;
                }
                let name = &text[i + 1..end];
                let secret = name.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') && secret_name(name.rsplit(':').next().unwrap_or(name)) && tag_like(b, end);
                secret_tag = secret.then_some((i + 1, end));
                i = end;
            }
            b'>' if secret_tag.is_some() => {
                let Some((name_start, name_end)) = secret_tag.take() else { continue };
                i += 1;
                // 스스로 닫는 꼬리표(`<token/>`)는 담은 글이 없다
                if i >= 2 && b[i - 2] == b'/' {
                    continue;
                }
                let end = match close_of(i, &text[name_start..name_end]) {
                    Some(close) => close,
                    None if markup => n,
                    None => text[i..].find('<').map_or(n, |at| i + at),
                };
                hide_xml_inner(text, i, end, &mut spans);
                i = end;
            }
            _ => i += 1,
        }
    }
    let mut out = String::with_capacity(n + spans.len() * SECRET_HIDDEN.len());
    let mut copied = 0;
    for (from, to) in spans {
        out.push_str(&text[copied..from]);
        out.push_str(SECRET_HIDDEN);
        copied = to;
    }
    out.push_str(&text[copied..]);
    out
}

/// PostgreSQL 의 jsonb·text 는 NUL(U+0000) 글자를 받지 못한다(받으면 저장이 통째로 실패한다).
/// 저장할 값의 글과 칸 이름에 든 NUL 을 대체 글자(U+FFFD)로 바꾼다
fn without_nul(v: Value) -> Value {
    let clean = |t: String| if t.contains('\0') { t.replace('\0', "\u{FFFD}") } else { t };
    match v {
        Value::String(t) => Value::String(clean(t)),
        Value::Array(items) => Value::Array(items.into_iter().map(without_nul).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, child)| (clean(k), without_nul(child))).collect()),
        other => other,
    }
}

/// 응답의 미디어 형식(`application/json; charset=utf-8` → `application/json`)
fn media_type(headers: &BTreeMap<String, String>) -> String {
    headers.get("content-type").map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase()).unwrap_or_default()
}

/// Location 의 이 컴퓨터 주소 부분을 뗀다(두 서버는 포트가 달라 `http://127.0.0.1:18080/login` 과 `http://127.0.0.1:3000/login` 은 같은 곳)
fn location_path(headers: &BTreeMap<String, String>) -> Option<String> {
    let loc = headers.get("location")?.trim();
    for scheme in ["http://", "https://"] {
        if let Some(rest) = loc.strip_prefix(scheme) {
            let (host, tail) = match rest.find(['/', '?', '#']) {
                Some(at) => (&rest[..at], &rest[at..]),
                None => (rest, "/"),
            };
            if is_loopback_host(host) {
                return Some(if tail.starts_with('/') { tail.to_string() } else { format!("/{tail}") });
            }
        }
    }
    Some(loc.to_string())
}

/// 두 응답을 견준 결과
struct Compared {
    /// `same` · `different` · `error`
    verdict: &'static str,
    diffs: Vec<Value>,
    ignored: Vec<String>,
    cut: bool,
    notes: Vec<String>,
    /// 다른 점 한 줄 요약(값은 넣지 않음). 같으면 빈 글이고, 같지만 성공(2xx)이 아니면 '성공 경로 미확인(…)'(F-2)
    line: String,
}

/// 두 응답을 견준다: 상태, 머리글 일부(content-type 의 형식, Location 의 경로), 본문(칸 이름·타입·값).
/// 한쪽이라도 응답을 받지 못했거나 본문이 한도에서 잘렸으면 견주지 못한 것(`error`)이다
fn compare_responses(a: &Result<LiveResponse, LiveFailure>, b: &Result<LiveResponse, LiveFailure>, rules: &IgnoreRules) -> Compared {
    let failed = |verdict_notes: Vec<String>, line: String| Compared { verdict: "error", diffs: Vec::new(), ignored: Vec::new(), cut: false, notes: verdict_notes, line };
    let (la, lb) = match (a, b) {
        (Ok(la), Ok(lb)) => (la, lb),
        _ => {
            let mut notes = Vec::new();
            let mut parts = Vec::new();
            let (mut down, mut slow) = (false, false);
            for (who, side) in [("AS-IS(기존 시스템)", a), ("TO-BE(새 시스템)", b)] {
                if let Err(fail) = side {
                    notes.push(format!("{who}: {}", fail.message));
                    let short = who.split('(').next().unwrap_or(who);
                    parts.push(if fail.timed_out {
                        format!("{short} 응답 시간 초과")
                    } else if fail.status.is_some() {
                        format!("{short} 응답 읽기 실패")
                    } else {
                        format!("{short} 연결 실패")
                    });
                    slow |= fail.timed_out;
                    down |= !fail.timed_out;
                }
            }
            if down {
                notes.push("두 주소에 서버가 떠 있는지, 주소·포트가 맞는지 확인한 뒤 다시 견주십시오".into());
            }
            if slow {
                notes.push(format!(
                    "요청 하나는 {}초까지 기다립니다. 서버가 막 떠서 느렸으면 한 번 더 견주고, 늘 느리면 경로값·쿼리로 조회 범위를 줄여 견주십시오",
                    LIVE_TIMEOUT.as_secs()
                ));
            }
            return failed(notes, parts.join(" · "));
        }
    };
    if la.truncated || lb.truncated {
        let kib = LIVE_BODY_LIMIT / 1024;
        return failed(vec![format!("응답이 {kib}KiB 를 넘어 본문을 끝까지 받지 않았으므로 견주지 못했습니다")], format!("응답이 커서({kib}KiB 넘음) 견주지 못함"));
    }
    let mut walk = DiffWalk { rules, diffs: Vec::new(), ignored: Vec::new(), cut: false };
    if la.status != lb.status {
        walk.push("status", "", json!(la.status), json!(lb.status));
    }
    let (ta, tb) = (media_type(&la.headers), media_type(&lb.headers));
    if ta != tb {
        walk.push("header", "content-type", json!(ta), json!(tb));
    }
    let (pa, pb) = (location_path(&la.headers), location_path(&lb.headers));
    if pa != pb {
        walk.push("header", "location", json!(pa), json!(pb));
    }
    match (BodyForm::read(&la.body), BodyForm::read(&lb.body)) {
        (BodyForm::Json(x), BodyForm::Json(y)) => walk.walk(&x, &y, "", None),
        (BodyForm::Empty, BodyForm::Empty) => {}
        (BodyForm::Text(x), BodyForm::Text(y)) => {
            if x.trim() != y.trim() {
                walk.push("body", "", json!(format!("글 {}자", x.chars().count())), json!(format!("글 {}자", y.chars().count())));
            }
        }
        (BodyForm::Binary(x), BodyForm::Binary(y)) => {
            if la.body != lb.body {
                walk.push("body", "", json!(format!("이진 {x}바이트")), json!(format!("이진 {y}바이트")));
            }
        }
        (x, y) => walk.push("body", "", json!(x.name()), json!(y.name())),
    }
    let verdict = if walk.diffs.is_empty() && !walk.cut { "same" } else { "different" };
    let mut notes = Vec::new();
    // 두 시스템이 같은 응답이지만 성공(2xx)이 아니면(로그인으로 보낸 3xx, 같은 오류) 같은 동작으로 세되 성공 경로를 확인한 것이 아니다(F-2).
    // 요약 줄을 '성공 경로 미확인'으로 시작해 데스크톱 카드·웹이 같음과 나눠 세고 통과율에 넣지 않게 한다(단일 실호출 judge_live 와 같은 기준)
    let unconfirmed = if verdict == "same" { unconfirmed_success(la) } else { None };
    if let Some((_, note)) = &unconfirmed {
        notes.push(note.clone());
    }
    if !walk.ignored.is_empty() {
        notes.push(format!("값이 달랐지만 견주지 않은 칸: {}", walk.ignored.join(", ")));
    }
    let line = match unconfirmed {
        Some((head, _)) => head,
        None => diff_line(&walk.diffs, walk.cut),
    };
    Compared { verdict, diffs: walk.diffs, ignored: walk.ignored, cut: walk.cut, notes, line }
}

/// 요약 줄의 앞머리: 두 시스템이 같은 응답을 냈지만 성공(2xx)이 아닌 결과(F-2)
const UNCONFIRMED: &str = "성공 경로 미확인";

/// 같은 응답이지만 성공(2xx)이 아닐 때의 (요약 줄, 메모). 2xx 면 없다.
/// 3xx 는 어디로 보냈는지를 단일 실호출과 같은 말(`redirect_note`)로 적되 Location 의 경로만 쓴다(이 컴퓨터 주소·쿼리는 뺀다. 요약은 데스크톱 카드에도 간다)
fn unconfirmed_success(live: &LiveResponse) -> Option<(String, String)> {
    let status = live.status;
    if (200..300).contains(&status) {
        return None;
    }
    if (300..400).contains(&status) {
        let place = location_path(&live.headers).map(|loc| loc.split(['?', '#']).next().unwrap_or("").to_string()).filter(|p| !p.is_empty());
        let how = redirect_note(place.as_deref());
        return Some((
            format!("{UNCONFIRMED}(HTTP {status} · {how})"),
            format!(
                "두 서버 모두 HTTP {status}({how})를 돌려줬습니다. 같은 동작이지만 성공 경로를 확인한 것은 아닙니다. 쿠키(Cookie)는 넘기지 않으므로 세션으로 로그인하는 레거시는 Authorization 으로 인증하는 길로 다시 견주십시오"
            ),
        ));
    }
    if status >= 400 {
        return Some((
            format!("{UNCONFIRMED}(HTTP {status} · 두 시스템 모두 같은 오류)"),
            format!("두 서버 모두 HTTP {status} 를 돌려줬습니다. 같은 동작이지만 성공 경로를 확인한 것은 아닙니다(경로값·요청 본문·인증 머리글을 확인하십시오)"),
        ));
    }
    Some((format!("{UNCONFIRMED}(HTTP {status})"), format!("두 서버 모두 HTTP {status} 를 돌려줬습니다. 같은 동작이지만 성공 경로를 확인한 것은 아닙니다")))
}

/// 저장된 결과의 요약 줄(F-2): 같음인데 기존 시스템의 상태가 2xx 가 아니면 '성공 경로 미확인'으로 시작한다.
/// 이 규칙 전에 저장된 결과(요약 줄이 빈 글)는 읽을 때 채운다(데스크톱 카드·웹이 같은 기준으로 나눠 세게)
fn stored_diff_summary(verdict: &str, as_is_status: Option<u16>, summary: String) -> String {
    match as_is_status {
        Some(code) if verdict == "same" && !(200..300).contains(&code) && !summary.starts_with(UNCONFIRMED) => format!("{UNCONFIRMED}(HTTP {code})"),
        _ => summary,
    }
}

/// 다른 점 한 줄 요약. 값은 넣지 않고 무엇이 어디서 다른지만 적는다(`상태 200 ↔ 404 · 값 다름: article.title · 새 시스템에 없음: article.favoritesCount`)
fn diff_line(diffs: &[Value], cut: bool) -> String {
    const GROUPS: [(&str, &str); 9] = [
        ("status", "상태"),
        ("header", "머리글 다름"),
        ("name", "이름 다름"),
        ("missing", "새 시스템에 없음"),
        ("extra", "새 시스템에만 있음"),
        ("type", "타입 다름"),
        ("value", "값 다름"),
        ("length", "목록 길이 다름"),
        ("body", "본문 다름"),
    ];
    let shown = |p: &str| if p.is_empty() { "(본문)".to_string() } else { path_shape(p) };
    let text = |v: &Value| match v {
        Value::String(t) => t.clone(),
        other => other.to_string(),
    };
    let mut parts: Vec<String> = Vec::new();
    for (kind, label) in GROUPS {
        let mut items: Vec<String> = Vec::new();
        for d in diffs.iter().filter(|d| s(d, "kind") == kind) {
            let path = s(d, "path");
            let item = match kind {
                "status" => format!("{} ↔ {}", text(&d["asIs"]), text(&d["toBe"])),
                "header" => path.to_string(),
                "name" => format!("{} ↔ {}", shown(path), text(&d["toBe"])),
                "type" | "length" => format!("{}({} ↔ {})", shown(path), text(&d["asIs"]), text(&d["toBe"])),
                "body" => format!("{} ↔ {}", text(&d["asIs"]), text(&d["toBe"])),
                _ => shown(path),
            };
            if !items.contains(&item) {
                items.push(item);
            }
        }
        if items.is_empty() {
            continue;
        }
        if kind == "status" {
            parts.push(format!("{label} {}", items[0]));
            continue;
        }
        let more = if items.len() > 3 { format!(" 외 {}건", items.len() - 3) } else { String::new() };
        parts.push(format!("{label}: {}{more}", items.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
    }
    if cut {
        parts.push(format!("차이가 많아 앞 {COMPARE_MAX_DIFFS}건만 셈"));
    }
    let line = parts.join(" · ");
    if line.chars().count() > 400 { format!("{}…", line.chars().take(400).collect::<String>()) } else { line }
}

/// 화면·저장에 둘 한쪽 응답: 상태, 걸린 시간, 머리글 일부(content-type·Location), 본문(JSON 은 64KiB 까지, 넘거나 글이면 앞 16K자,
/// 이진 파일은 크기만). 비밀값(`SECRET_NAME_PARTS` 이름의 값)은 본문의 꼴(JSON·한도에서 잘린 본문·글)과 Location 의 쿼리·조각에서 모두 가린다.
/// 글자 수 자르기는 가린 뒤에 한다
fn side_json(outcome: &Result<LiveResponse, LiveFailure>, duration_ms: u64) -> Value {
    let live = match outcome {
        Ok(live) => live,
        Err(fail) => {
            return json!({ "status": fail.status, "durationMs": duration_ms, "headers": {}, "body": null, "text": null, "truncated": false, "bodyCut": false, "error": fail.message });
        }
    };
    let mut headers = Map::new();
    if let Some(v) = live.headers.get("content-type") {
        headers.insert("content-type".into(), json!(v));
    }
    if let Some(v) = live.headers.get("location") {
        headers.insert("location".into(), json!(hide_secret_text(v)));
    }
    let clip = |t: &str| t.chars().take(RESPONSE_TEXT_LIMIT).collect::<String>();
    let (body, text, cut) = if live.truncated {
        let text = if looks_binary(&live.body) { binary_note(live.body.len()) } else { clip(&hide_secret_text(&String::from_utf8_lossy(&live.body))) };
        (Value::Null, Some(text), true)
    } else {
        match BodyForm::read(&live.body) {
            BodyForm::Empty => (Value::Null, None, false),
            BodyForm::Json(mut v) => {
                hide_secrets(&mut v, false);
                let size = serde_json::to_vec(&v).map(|b| b.len()).unwrap_or(usize::MAX);
                if size <= COMPARE_BODY_KEEP { (v, None, false) } else { (Value::Null, Some(clip(&serde_json::to_string_pretty(&v).unwrap_or_default())), true) }
            }
            BodyForm::Text(t) => {
                let t = hide_secret_text(&t);
                (Value::Null, Some(clip(&t)), t.chars().nth(RESPONSE_TEXT_LIMIT).is_some())
            }
            BodyForm::Binary(n) => (Value::Null, Some(binary_note(n)), false),
        }
    };
    json!({ "status": live.status, "durationMs": duration_ms, "headers": headers, "body": body, "text": text, "truncated": live.truncated, "bodyCut": cut, "error": "" })
}

/// 저장한 동작 비교 결과를 돌려주기 전에 비밀값을 다시 가린다(가리는 규칙이 넓어지기 전에 저장된 결과도 같은 규칙으로 보이게).
/// 두 응답의 본문·글·Location, 차이 목록, 보낸 요청 본문. 이미 가린 결과는 그대로다
fn hide_saved_secrets(detail: &mut Value) {
    for side in ["asIs", "toBe"] {
        let Some(saved) = detail.get_mut(side).and_then(Value::as_object_mut) else { continue };
        if let Some(body) = saved.get_mut("body") {
            hide_secrets(body, false);
        }
        if let Some(text) = saved.get("text").and_then(Value::as_str) {
            let hidden = hide_secret_text(text);
            saved.insert("text".into(), json!(hidden));
        }
        if let Some(location) = saved.get("headers").and_then(|h| h.get("location")).and_then(Value::as_str) {
            let hidden = hide_secret_text(location);
            saved["headers"]["location"] = json!(hidden);
        }
    }
    if let Some(sent) = detail.get_mut("request").and_then(|r| r.get_mut("body")) {
        match sent {
            Value::String(text) => *text = hide_secret_text(text),
            other => hide_secrets(other, false),
        }
    }
    if let Some(diffs) = detail.get_mut("differences").and_then(Value::as_array_mut) {
        hide_secret_diffs(diffs);
    }
}

/// 견줄 API 하나와 보낼 요청
struct CompareTarget {
    id: String,
    method: String,
    /// 설계의 경로 틀(`/api/articles/{slug}`)
    path: String,
    /// 값을 넣은 경로와 쿼리(`/api/articles/hello?page=1`). 보낼 때만 쓴다
    resolved: String,
    /// 결과·저장에 두는 보낸 주소: `resolved` 에서 비밀값 이름의 경로값·쿼리 값을 가린 것(`shown_request_path`)
    shown: String,
    body: Option<Value>,
    /// 보내지 않은 까닭(쓰기 요청, 맞지 않는 메서드)
    skip: Option<String>,
}

/// 계약 예시 요청의 경로값·쿼리 값을 글로(`1` → "1", null → "")
fn text_map(v: &Value) -> BTreeMap<String, String> {
    v.as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    let text = match v {
                        Value::String(t) => t.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    (k.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn has_body(method: &str) -> bool {
    matches!(method, "POST" | "PUT" | "PATCH")
}

/// 동작 비교는 내부용 보기에서만 한다(이 컴퓨터 주소와 실제 응답 본문을 다룬다. 회의용 보기에서는 감춘다)
fn compare_view_ok(rv: &Rv, view: &str) -> AppResult<()> {
    if !rv.internal {
        return Err(AppError::forbidden("동작 비교는 내부용 보기 권한이 있어야 합니다"));
    }
    let view = view.trim();
    if !view.is_empty() && view != "internal" {
        return Err(AppError::bad("회의용 보기에서는 동작 비교를 하지 않습니다(이 컴퓨터 주소와 실제 응답 본문을 감춥니다). [내부용]으로 바꾼 뒤 하십시오"));
    }
    Ok(())
}

/// 볼 버전: 적은 버전, 없으면 가장 최근 버전(작업본이 보이면 작업본). 실호출과 같다
fn pick_version(rv: &Rv, raw: &str) -> AppResult<String> {
    let wanted = raw.trim();
    if !wanted.is_empty() {
        return Ok(wanted.to_string());
    }
    Ok(rv.list_versions()?.last().and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| "work".into()))
}

/// 동작 비교를 막은 시도의 감사 기록(누가 어느 주소로 보내려 했는지)
fn rejected_compare_detail(body: &CompareBackendRequest, reason: &str) -> Value {
    json!({
        "rejected": true,
        "reason": reason,
        "interface": if body.all { "*".to_string() } else { body.interface_id.chars().take(80).collect::<String>() },
        "asIsUrl": body.as_is_url.trim().chars().take(200).collect::<String>(),
        "toBeUrl": body.to_be_url.trim().chars().take(200).collect::<String>(),
    })
}

/// 보낸 요청을 받는 데 걸린 시간과 함께
async fn timed_live(req: reqwest::RequestBuilder) -> (Result<LiveResponse, LiveFailure>, u64) {
    let started = Instant::now();
    let out = send_live(req).await;
    (out, started.elapsed().as_millis() as u64)
}

/// 견주지 않고 건너뛴 API 의 결과(저장하지 않는다)
fn skipped_json(t: &CompareTarget, why: &str) -> Value {
    json!({ "interfaceId": t.id, "method": t.method, "path": t.path, "url": t.shown, "verdict": "skipped", "diffSummary": why, "differences": [], "notes": [why] })
}

/// `POST /p/{slug}/api/backend/equivalence` — 같은 요청을 AS-IS·TO-BE 에 나란히 보내 응답끼리 견주고 저장한다
pub async fn compare_api(
    State(state): State<Shared>,
    user: AuthUser,
    headers_in: HeaderMap,
    Path(slug): Path<String>,
    Json(body): Json<CompareBackendRequest>,
) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    let port = state.cfg.bind.port();
    // 실호출과 같은 관문(권한, 공유 서버·프록시 뒤). 막은 시도도 기록에 남긴다
    if let Err(blocked) = live_gate(&state.cfg, ctx.can(perm::DESIGN_WORK), &headers_in) {
        audit_detached(&state, user.id, ctx.id, COMPARE_AUDIT, rejected_compare_detail(&body, &blocked.reason(port))).await;
        return Err(blocked.error(port));
    }
    let (ver, interfaces, entities) = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let rv = rv_of(&ctx, &user)?;
        compare_view_ok(&rv, &body.view)?;
        let ver = pick_version(&rv, &body.version)?;
        let model = rv.model(&ver, true)?;
        (ver, list(&model, "interfaces").to_vec(), list(&model, "entities").to_vec())
    };

    // 견줄 API 와 보낼 요청: 한 API 는 실행 칸의 값, 모든 API 는 계약의 예시 요청(쓰기 요청은 켰을 때만)
    let mut targets: Vec<CompareTarget> = Vec::new();
    let mut capped = false;
    if body.all {
        let listed: Vec<&Value> = interfaces.iter().filter(|i| !s(i, "id").is_empty()).collect();
        capped = listed.len() > COMPARE_MAX_APIS;
        for iface in listed.into_iter().take(COMPARE_MAX_APIS) {
            let method = s(iface, "method").trim().to_ascii_uppercase();
            let linked = infer_entities_for_interface(iface, &entities);
            let samples = build_interface_samples(iface, &entities, &linked);
            let req = &samples["request"];
            let (sample_path, sample_query) = (text_map(&req["pathParams"]), text_map(&req["queryParams"]));
            let resolved = resolve_request_path(s(iface, "path"), &sample_path, &sample_query);
            let shown = shown_request_path(s(iface, "path"), &sample_path, &sample_query);
            let write = has_body(&method) || method == "DELETE";
            let skip = if reqwest::Method::from_bytes(method.as_bytes()).is_err() || method.is_empty() {
                Some(format!("메서드({method})가 맞지 않아 건너뜀"))
            } else if write && !body.include_writes {
                Some("쓰기 요청이라 보내지 않음([쓰기 요청도 보내기]를 켜면 보냄)".to_string())
            } else {
                None
            };
            let sample_body = if has_body(&method) { req.get("body").filter(|v| !v.is_null()).cloned() } else { None };
            targets.push(CompareTarget { id: s(iface, "id").to_string(), method, path: s(iface, "path").to_string(), resolved, shown, body: sample_body, skip });
        }
    } else {
        let wanted = body.interface_id.trim();
        if wanted.is_empty() {
            return Err(AppError::bad("견줄 API(interfaceId)를 고르거나, 모든 API 비교(all)를 켜십시오"));
        }
        let iface = interfaces.iter().find(|i| s(i, "id") == wanted).ok_or_else(|| AppError::not_found(format!("없는 인터페이스입니다: {wanted}")))?;
        let method = s(iface, "method").trim().to_ascii_uppercase();
        if reqwest::Method::from_bytes(method.as_bytes()).is_err() || method.is_empty() {
            return Err(AppError::bad(format!("지원하지 않는 메서드: {method}")));
        }
        let resolved = resolve_request_path(s(iface, "path"), &body.path_params, &body.query_params);
        let shown = shown_request_path(s(iface, "path"), &body.path_params, &body.query_params);
        let sent = if has_body(&method) { body.body.clone().filter(|v| !v.is_null()) } else { None };
        targets.push(CompareTarget { id: wanted.to_string(), method, path: s(iface, "path").to_string(), resolved, shown, body: sent, skip: None });
    }

    // 두 주소: 루프백만, 서버 자신에게 되돌아오는 포트는 막는다. 같은 주소면 견줄 것이 없다
    let mut own_ports = vec![port];
    own_ports.extend(headers_in.get(header::HOST).and_then(|v| v.to_str().ok()).and_then(host_port));
    let checked = validate_local_backend_base(&body.as_is_url, &own_ports)
        .map_err(|e| AppError::bad(format!("AS-IS 주소(기존 시스템): {}", e.message)))
        .and_then(|a| validate_local_backend_base(&body.to_be_url, &own_ports).map(|b| (a, b)).map_err(|e| AppError::bad(format!("TO-BE 주소(새 시스템): {}", e.message))))
        .and_then(|(a, b)| if a == b { Err(AppError::bad("AS-IS 주소와 TO-BE 주소가 같습니다. 새 시스템(TO-BE)이 듣는 주소를 따로 적으십시오")) } else { Ok((a, b)) });
    let (as_is, to_be) = match checked {
        Ok(pair) => pair,
        Err(err) => {
            audit_detached(&state, user.id, ctx.id, COMPARE_AUDIT, rejected_compare_detail(&body, &err.message)).await;
            return Err(err);
        }
    };

    let ignore = clean_ignore_list(body.ignore_fields.as_deref());
    let rules = IgnoreRules::new(&ignore);
    // 안전한 요청 머리글만 넘긴다(FEEDEV 세션 쿠키는 넘기지 않음). 값은 저장하지 않고 이름만 남긴다
    let single_write = !body.all && targets.first().is_some_and(|t| matches!(t.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"));
    let (sent_headers, dropped_headers) = forwarded_headers(&body.headers, single_write);
    let header_names: Vec<String> = sent_headers.iter().map(|(n, _)| n.as_str().to_string()).collect();

    // 보내기·견주기·저장·기록은 따로 도는 작업에서 끝낸다(요청이 도중에 끊겨도 두 서버에 간 호출의 결과와 기록이 남게)
    let job_state = state.clone();
    let (user_id, user_name, project) = (user.id, user.name.clone(), ctx.id);
    let job_ver = ver.clone();
    let (job_as_is, job_to_be) = (as_is.clone(), to_be.clone());
    let job_ignore = ignore.clone();
    let job = tokio::spawn(async move {
        let sending: Vec<&str> = targets.iter().filter(|t| t.skip.is_none()).map(|t| t.id.as_str()).collect();
        let attempt = json!({
            "phase": "attempt", "version": job_ver, "asIsUrl": job_as_is, "toBeUrl": job_to_be,
            "count": sending.len(), "interfaces": sending.iter().take(50).collect::<Vec<_>>(),
        });
        job_state.audit(Some(user_id), Some(project), COMPARE_AUDIT, attempt).await;
        let started = Instant::now();
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(LIVE_TIMEOUT).no_proxy().build();
        let mut results: Vec<Value> = Vec::new();
        for t in &targets {
            if let Some(why) = &t.skip {
                results.push(skipped_json(t, why));
                continue;
            }
            if started.elapsed() > COMPARE_BUDGET {
                results.push(skipped_json(t, &format!("시간 한도({}초)를 넘어 견주지 못함", COMPARE_BUDGET.as_secs())));
                continue;
            }
            let (Ok(client), Ok(method)) = (client.as_ref(), reqwest::Method::from_bytes(t.method.as_bytes())) else {
                results.push(skipped_json(t, "요청을 만들지 못해 건너뜀"));
                continue;
            };
            let build = |base: &str| {
                let mut req = client.request(method.clone(), format!("{base}{}", t.resolved)).header(header::ACCEPT, "application/json");
                for (name, value) in &sent_headers {
                    req = req.header(name.clone(), value.clone());
                }
                if let Some(b) = &t.body {
                    req = req.json(b);
                }
                req
            };
            let ((out_a, ms_a), (out_b, ms_b)) = tokio::join!(timed_live(build(&job_as_is)), timed_live(build(&job_to_be)));
            let mut compared = compare_responses(&out_a, &out_b, &rules);
            // 견주기는 실제 값으로 했다. 돌려주고 저장하는 값에서는 비밀값 칸(비밀번호·토큰류)을 가린다
            hide_secret_diffs(&mut compared.diffs);
            let sent_body = t.body.as_ref().map(|b| {
                let mut b = b.clone();
                hide_secrets(&mut b, false);
                let text = b.to_string();
                if text.len() <= COMPARE_BODY_KEEP { b } else { json!(text.chars().take(RESPONSE_TEXT_LIMIT).collect::<String>()) }
            });
            // 돌려주고 저장하는 보낸 주소는 비밀값 이름의 경로값·쿼리 값을 가린 것(t.shown)이다. 실패 글에도 보낸 주소는 없다(live_failure)
            results.push(json!({
                "interfaceId": t.id,
                "method": t.method,
                "path": t.path,
                "url": t.shown,
                "verdict": compared.verdict,
                "asIsUrl": job_as_is,
                "toBeUrl": job_to_be,
                "request": { "method": t.method, "url": t.shown, "headers": header_names, "body": sent_body },
                "asIs": side_json(&out_a, ms_a),
                "toBe": side_json(&out_b, ms_b),
                "differences": compared.diffs,
                "differencesCut": compared.cut,
                "ignored": compared.ignored,
                "ignoreFields": job_ignore,
                "notes": compared.notes,
                "diffSummary": compared.line,
                "checkedAt": Utc::now().to_rfc3339(),
                "checkedBy": user_name,
            }));
        }
        let saved = save_comparisons(&job_state, project, user_id, &job_ver, &results).await;
        if let Err(err) = &saved {
            err.report("동작 비교 저장");
        }
        let count = |v: &str| results.iter().filter(|r| s(r, "verdict") == v).count();
        let done = json!({
            "phase": "result", "version": job_ver, "asIsUrl": job_as_is, "toBeUrl": job_to_be, "durationMs": started.elapsed().as_millis() as u64,
            "same": count("same"), "different": count("different"), "errors": count("error"), "skipped": count("skipped"), "saved": saved.is_ok(),
        });
        job_state.audit(Some(user_id), Some(project), COMPARE_AUDIT, done).await;
        (results, saved.is_ok())
    });
    let (results, saved) = job.await.map_err(|e| AppError::from(anyhow::anyhow!("동작 비교 작업이 끝나지 못했습니다: {e}")))?;
    if !saved {
        return Err(AppError::from(anyhow::anyhow!("동작 비교 결과를 저장하지 못했습니다")));
    }
    let (summary, _) = load_equivalence(&state, &ctx, &user, Some(ver.as_str()), false).await?;
    Ok(Json(json!({
        "version": ver,
        "asIsUrl": as_is,
        "toBeUrl": to_be,
        "ignoreFields": ignore,
        // 보내지 않은(버린) 요청 머리글 이름(cookie 등)
        "droppedHeaders": dropped_headers,
        // 모든 API 비교에서 한도(200개)를 넘는 API 는 견주지 않았다
        "capped": capped,
        "results": results,
        "summary": summary,
    })))
}

/// 견준 결과를 저장한다(건너뛴 API 는 저장하지 않는다). 버전·API 마다 최근 `COMPARE_KEEP_PER_API` 건만 남긴다
async fn save_comparisons(state: &AppState, project: Uuid, user: Uuid, version: &str, results: &[Value]) -> AppResult<()> {
    let mut saved = false;
    for r in results {
        if !matches!(s(r, "verdict"), "same" | "different" | "error") {
            continue;
        }
        // 응답 본문에 NUL 이 든 글(이진 파일·`\u0000`)이 있어도 저장이 실패하지 않게
        let r = &without_nul(r.clone());
        let verdict = s(r, "verdict");
        let at = s(r, "checkedAt").parse::<DateTime<Utc>>().unwrap_or_else(|_| Utc::now());
        let status = |side: &str| r[side]["status"].as_u64().and_then(|n| i32::try_from(n).ok());
        sqlx::query(
            "insert into equivalence_checks (id, project_id, version, interface_id, method, path, verdict, as_is_status, to_be_status, diff_summary, detail, checked_by, checked_at, secrets_rule) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(version)
        .bind(s(r, "interfaceId"))
        .bind(s(r, "method"))
        .bind(s(r, "path"))
        .bind(verdict)
        .bind(status("asIs"))
        .bind(status("toBe"))
        .bind(s(r, "diffSummary"))
        .bind(r.clone())
        .bind(user)
        .bind(at)
        .bind(SECRETS_RULE)
        .execute(&state.db)
        .await?;
        saved = true;
    }
    if saved {
        sqlx::query(
            "delete from equivalence_checks e using ( \
               select id, row_number() over (partition by interface_id order by checked_at desc, id desc) as rn \
               from equivalence_checks where project_id = $1 and version = $2 \
             ) old where e.id = old.id and old.rn > $3",
        )
        .bind(project)
        .bind(version)
        .bind(COMPARE_KEEP_PER_API)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

/// 가리는 규칙이 넓어지기 전에 저장한 동작 비교 결과(`secrets_rule` 이 지금 판보다 낮은 것)를 지금 규칙으로 다시 가려 써 둔다.
/// 읽을 때도 가리지만(`load_equivalence`), DB 에 원문이 남지 않게 서버가 시작할 때 한 번 한다. 몇 건씩 나눠 다 할 때까지 하고, 다시 쓴 건수를 돌려준다.
/// 이미 가린 결과는 그대로이고 판을 보고 고르므로 여러 번(서버 여럿이 함께) 돌려도 같다
pub async fn rehide_saved_secrets(db: &sqlx::PgPool) -> AppResult<u64> {
    let mut rewritten = 0;
    loop {
        let rows = sqlx::query("select id, detail from equivalence_checks where secrets_rule < $1 order by id limit 50").bind(SECRETS_RULE).fetch_all(db).await?;
        if rows.is_empty() {
            return Ok(rewritten);
        }
        for row in rows {
            let mut detail: Value = row.get("detail");
            hide_saved_secrets(&mut detail);
            rewritten += sqlx::query("update equivalence_checks set detail = $2, secrets_rule = $3 where id = $1 and secrets_rule < $3")
                .bind(row.get::<Uuid, _>("id"))
                .bind(without_nul(detail))
                .bind(SECRETS_RULE)
                .execute(db)
                .await?
                .rows_affected();
        }
    }
}

/// 그 버전 설계의 API 번호(설계 차례). 읽을 수 없으면 없다.
/// 작업본은 내부용 보기 권한이 있으면 작업본 보이기와 상관없이 읽는다(구현 파이프라인과 같다)
fn design_api_ids(ctx: &ProjectCtx, user: &AuthUser, version: &str) -> Option<Vec<String>> {
    let rv = rv_of(ctx, user).ok()?;
    let model = if version == "work" && rv.internal {
        let path = ctx.design.as_ref()?.root.join("design").join("model.json");
        serde_json::from_str::<Value>(&fs::read_to_string(path).ok()?).ok()?
    } else {
        rv.model(version, true).ok()?
    };
    Some(list(&model, "interfaces").iter().map(|i| s(i, "id").to_string()).filter(|id| !id.is_empty()).collect())
}

/// 저장한 동작 비교를 읽는다: 그 버전(주지 않으면 가장 최근 결과의 버전, 결과가 없으면 가장 최근 설계 버전)에서 API 마다 가장 최근 결과.
/// 설계를 읽을 수 있으면 그 버전 설계에 있는 API 만 설계 차례로 세고, 전체(total)는 그 설계의 API 수다.
/// `with_detail` 이 거짓이면(요약만 쓰는 곳) 결과 전체(두 응답 본문 등)는 DB 에서 읽지 않는다
async fn load_equivalence(state: &Shared, ctx: &ProjectCtx, user: &AuthUser, version: Option<&str>, with_detail: bool) -> AppResult<(EquivalenceSummary, Vec<Value>)> {
    let version = match version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => v.to_string(),
        None => {
            let latest: Option<String> =
                sqlx::query_scalar("select version from equivalence_checks where project_id = $1 order by checked_at desc limit 1").bind(ctx.id).fetch_optional(&state.db).await?;
            match latest {
                Some(v) => v,
                None => {
                    let _guard = state.project_lock(ctx.id).read_owned().await;
                    rv_of(ctx, user).ok().and_then(|rv| pick_version(&rv, "").ok()).unwrap_or_default()
                }
            }
        }
    };
    let rows = sqlx::query(
        "select distinct on (e.interface_id) e.interface_id, e.method, e.path, e.verdict, e.as_is_status, e.to_be_status, e.diff_summary, \
         case when $3 then e.detail else '{}'::jsonb end as detail, e.checked_at, coalesce(u.name, '') as user_name \
         from equivalence_checks e left join users u on u.id = e.checked_by \
         where e.project_id = $1 and e.version = $2 order by e.interface_id, e.checked_at desc, e.id desc",
    )
    .bind(ctx.id)
    .bind(&version)
    .bind(with_detail)
    .fetch_all(&state.db)
    .await?;
    let ids = if version.is_empty() {
        None
    } else {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        design_api_ids(ctx, user, &version)
    };
    let mut found: Vec<(EquivalenceItem, Value)> = rows
        .iter()
        .map(|r| {
            let checked_at = r.get::<DateTime<Utc>, _>("checked_at").to_rfc3339();
            let verdict: String = r.get("verdict");
            let as_is_status = r.get::<Option<i32>, _>("as_is_status").and_then(|n| u16::try_from(n).ok());
            // 같지만 성공(2xx)이 아닌 결과는 요약 줄이 '성공 경로 미확인'으로 시작한다(F-2. 이 규칙 전에 저장된 결과도)
            let diff_summary = stored_diff_summary(&verdict, as_is_status, r.get("diff_summary"));
            let mut detail: Value = r.get("detail");
            hide_saved_secrets(&mut detail);
            if let Some(map) = detail.as_object_mut() {
                map.insert("checkedAt".into(), json!(checked_at));
                map.insert("checkedBy".into(), json!(r.get::<String, _>("user_name")));
                if map.contains_key("diffSummary") {
                    map.insert("diffSummary".into(), json!(diff_summary));
                }
            }
            let item = EquivalenceItem {
                interface_id: r.get("interface_id"),
                method: r.get("method"),
                path: r.get("path"),
                verdict,
                as_is_status,
                to_be_status: r.get::<Option<i32>, _>("to_be_status").and_then(|n| u16::try_from(n).ok()),
                diff_summary,
                checked_at: checked_at.clone(),
            };
            (item, detail)
        })
        .collect();
    let total = match &ids {
        Some(ids) => {
            found.retain(|(item, _)| ids.contains(&item.interface_id));
            found.sort_by_key(|(item, _)| ids.iter().position(|id| *id == item.interface_id).unwrap_or(usize::MAX));
            ids.len()
        }
        None => found.len(),
    };
    let count = |v: &str| found.iter().filter(|(item, _)| item.verdict == v).count() as u32;
    let summary = EquivalenceSummary {
        version,
        total: total as u32,
        same: count("same"),
        different: count("different"),
        errors: count("error"),
        last_checked_at: found.iter().map(|(item, _)| item.checked_at.clone()).max().unwrap_or_default(),
        items: found.iter().map(|(item, _)| item.clone()).collect(),
    };
    Ok((summary, found.into_iter().map(|(_, detail)| detail).collect()))
}

/// `GET /p/{slug}/api/backend/equivalence?version=&view=internal` — 저장한 동작 비교 결과(웹 실행 칸이 다시 보인다).
/// 결과에는 이 컴퓨터 주소와 실제 응답 본문이 있으므로 실호출과 같은 관문을 지나고, 내부용 보기에서만 준다
pub async fn saved_comparisons(
    State(state): State<Shared>,
    user: AuthUser,
    headers_in: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<EquivalenceQuery>,
) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    live_gate(&state.cfg, ctx.can(perm::DESIGN_WORK), &headers_in).map_err(|blocked| blocked.error(state.cfg.bind.port()))?;
    let version = {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let rv = rv_of(&ctx, &user)?;
        compare_view_ok(&rv, &q.view)?;
        pick_version(&rv, &q.version)?
    };
    let (summary, results) = load_equivalence(&state, &ctx, &user, Some(&version), true).await?;
    Ok(Json(json!({ "version": summary.version, "summary": summary, "results": results })))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EquivalenceDeleteQuery {
    pub version: String,
    pub view: String,
    /// 지울 API 번호(비우면 그 버전의 모든 API)
    pub interface: String,
}

/// `DELETE /p/{slug}/api/backend/equivalence?version=<v>[&interface=<id>]&view=internal` — 저장한 동작 비교 기록을 지운다(F-3).
/// 그 버전의 기록을 모두, 또는 `interface` 를 주면 그 API 의 기록만 지우고 `{"deleted": n}` 을 돌려준다.
/// 저장된 결과를 받는 길(GET)과 같은 관문·권한(설계 작업 권한, 실호출 관문, 내부용 보기)을 지난다. 지운 일은 감사 기록에 남긴다.
/// 잘못 견준 기록(틀린 TO-BE 주소로 모두 오류 등)을 지우고 다시 견주게 한다. 지우면 요약·통과율도 남은 기록으로 다시 센다
pub async fn delete_comparisons(
    State(state): State<Shared>,
    user: AuthUser,
    headers_in: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<EquivalenceDeleteQuery>,
) -> AppResult<Json<Value>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    live_gate(&state.cfg, ctx.can(perm::DESIGN_WORK), &headers_in).map_err(|blocked| blocked.error(state.cfg.bind.port()))?;
    {
        let _guard = state.project_lock(ctx.id).read_owned().await;
        let rv = rv_of(&ctx, &user)?;
        compare_view_ok(&rv, &q.view)?;
    }
    let version: String = q.version.trim().chars().take(80).collect();
    if version.is_empty() {
        return Err(AppError::bad("지울 동작 비교 기록의 버전(version)을 적으십시오"));
    }
    let interface: String = q.interface.trim().chars().take(80).collect();
    let done = if interface.is_empty() {
        sqlx::query("delete from equivalence_checks where project_id = $1 and version = $2").bind(ctx.id).bind(&version).execute(&state.db).await?
    } else {
        sqlx::query("delete from equivalence_checks where project_id = $1 and version = $2 and interface_id = $3")
            .bind(ctx.id)
            .bind(&version)
            .bind(&interface)
            .execute(&state.db)
            .await?
    };
    let deleted = done.rows_affected();
    let detail = json!({ "phase": "delete", "version": version, "interface": if interface.is_empty() { "*".to_string() } else { interface }, "deleted": deleted });
    audit_detached(&state, user.id, ctx.id, COMPARE_AUDIT, detail).await;
    Ok(Json(json!({ "deleted": deleted })))
}

/// `GET /api/projects/{slug}/equivalence` — 동작 비교 요약(가장 최근 버전, API 마다 가장 최근 결과).
/// 이름 대조 이관률(추적)과 따로 센다. 주소·본문은 넣지 않는다. 설계 원본이 없으면 빈 요약이다
pub async fn equivalence_summary(State(state): State<Shared>, user: AuthUser, Path(slug): Path<String>) -> AppResult<Json<EquivalenceSummary>> {
    let ctx = project_ctx(&state, &user, &slug).await?;
    ctx.require(perm::DESIGN_INTERNAL, "동작 비교 결과 보기")?;
    let (summary, _) = load_equivalence(&state, &ctx, &user, None, false).await?;
    Ok(Json(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch_req(v: Value) -> PatchBackendContractRequest {
        serde_json::from_value(v).unwrap()
    }

    /// 이 요청에 로컬 백엔드 실호출을 받을지
    fn live_backend_open(cfg: &Config, headers: &HeaderMap) -> bool {
        live_backend_block(cfg, headers).is_none()
    }

    /// 폴더에 남은 옆 파일(`*.tmp`) 이름
    fn leftover_tmp(dir: &FsPath) -> Vec<String> {
        fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".tmp")).collect()
    }

    #[test]
    fn sample_keeps_contract_headers_out_of_the_query() {
        let iface = json!({"method":"GET","path":"/terms","contract":{"auth":"public","params":[
            {"in":"header","name":"X-Auto-Poll","example":"true"},
            {"in":"header","name":"Authorization","example":"placeholder"},
            {"in":"query","name":"page","example":1}
        ]}});
        let sample = build_interface_samples(&iface, &[], &[]);
        let request = &sample["request"];
        assert_eq!(request["queryParams"], json!({"page":1}));
        assert_eq!(request["headers"]["x-auto-poll"], "true");
        assert!(request["headers"].get("authorization").is_none());
    }

    #[test]
    fn live_base_supports_local_gateway_paths_only() {
        assert_eq!(validate_local_backend_base("http://localhost:3000/api/v1.2/", &[]).unwrap(), "http://127.0.0.1:3000/api/v1.2");
        for suffix in ["/../api", "/api/.", "/api//v1", "//host/api", "/a%2fb", "/a?x=1", "/a#x", "/a@host", "/a b", r"/a\b"] {
            assert!(validate_local_backend_base(&format!("http://localhost:3000{suffix}"), &[]).is_err(), "{suffix}");
        }
        assert!(validate_local_backend_base("http://localhost:4320/api", &[4320]).is_err());
        assert!(validate_local_backend_base("http://localhost:3000@external.invalid/api", &[]).is_err());
    }

    #[test]
    fn live_forwards_idempotency_key_only_on_single_writes() {
        let headers = BTreeMap::from([("Idempotency-Key".into(), " retry-1 ".into())]);
        let (sent, dropped) = forwarded_headers(&headers, true);
        assert!(dropped.is_empty());
        assert_eq!(sent[0].0, "idempotency-key");
        assert_eq!(sent[0].1, "retry-1");
        let (sent, dropped) = forwarded_headers(&headers, false);
        assert!(sent.is_empty());
        assert_eq!(dropped, ["idempotency-key"]);
        for v in [" ", "bad\r\nvalue"] {
            assert!(forwarded_headers(&BTreeMap::from([("idempotency-key".into(), v.into())]), true).0.is_empty());
        }
    }

    #[test]
    fn mock_no_content_does_not_invent_a_payload() {
        let iface = json!({"method":"POST","path":"/confirm","contract":{"successStatus":204,"response":[]}});
        let samples = build_interface_samples(&iface, &[], &[]);
        for kind in ["ok", "empty"] {
            assert_eq!(samples["responses"][kind], json!({"status":204,"body":null}));
        }
    }

    #[test]
    fn blocks_non_loopback_and_own_ports_in_live_backend_validator() {
        assert_eq!(validate_local_backend_base("http://127.0.0.1:18080/", &[4320]).unwrap(), "http://127.0.0.1:18080");
        assert_eq!(validate_local_backend_base("http://localhost:3000", &[4320]).unwrap(), "http://127.0.0.1:3000");
        assert!(validate_local_backend_base("https://api.example.com", &[]).is_err());
        assert!(validate_local_backend_base("http://169.254.169.254:80", &[]).is_err());
        assert!(validate_local_backend_base("http://127.0.0.1:4320", &[4320]).is_err());
        // 프록시 뒤라 Host 머리글의 포트(8443)가 서버가 듣는 포트(4320)와 달라도 둘 다 막는다
        assert!(validate_local_backend_base("http://localhost:4320", &[4320, 8443]).is_err());
        assert!(validate_local_backend_base("http://127.0.0.1:8443", &[4320, 8443]).is_err());
        assert_eq!(validate_local_backend_base("http://127.0.0.1:18080", &[4320, 8443]).unwrap(), "http://127.0.0.1:18080");
        assert_eq!(host_port("127.0.0.1:4320"), Some(4320));
        assert_eq!(host_port("[::1]:4320"), Some(4320));
        assert_eq!(host_port("feedev.example.com"), None);
        assert_eq!(host_port("[::1]"), None);
    }

    #[test]
    fn live_backend_needs_a_loopback_server_or_the_admin_switch() {
        let at = |a: &str| a.parse::<SocketAddr>().unwrap();
        assert!(live_backend_allowed(at("127.0.0.1:4320"), false));
        assert!(live_backend_allowed(at("[::1]:4320"), false));
        assert!(!live_backend_allowed(at("0.0.0.0:4320"), false));
        assert!(!live_backend_allowed(at("[::]:4320"), false));
        assert!(!live_backend_allowed(at("192.168.0.10:4320"), false));
        assert!(!live_backend_allowed(at("10.0.0.5:4320"), false));
        // 서버 관리자가 켜면 공유 서버에서도 받는다
        assert!(live_backend_allowed(at("0.0.0.0:4320"), true));
        assert!(live_backend_allowed(at("192.168.0.10:4320"), true));
    }

    #[test]
    fn loopback_server_behind_a_proxy_counts_as_shared() {
        let cfg = |bind: &str, allow: bool, cookie_secure: bool| Config {
            shell_dir: std::path::PathBuf::new(),
            cookie_secure,
            data_dir: std::path::PathBuf::new(),
            setup_token: None,
            bind: bind.parse().unwrap(),
            allow_live_backend: allow,
        };
        let headers = |pairs: &[(&'static str, &'static str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, HeaderValue::from_static(v));
            }
            h
        };
        let local = cfg("127.0.0.1:4320", false, false);
        // 같은 컴퓨터의 브라우저·데스크톱 앱
        assert!(live_backend_open(&local, &headers(&[("host", "127.0.0.1:4320")])));
        assert!(live_backend_open(&local, &headers(&[("host", "localhost:4320")])));
        assert!(live_backend_open(&local, &headers(&[("host", "[::1]:4320")])));
        assert!(live_backend_open(&local, &headers(&[])));
        // 루프백에 떠 있어도 https 프록시 뒤라면 다른 컴퓨터에서 온다
        assert!(!live_backend_open(&cfg("127.0.0.1:4320", false, true), &headers(&[("host", "127.0.0.1:4320")])));
        assert!(!live_backend_open(&local, &headers(&[("host", "127.0.0.1:4320"), ("x-forwarded-for", "203.0.113.7")])));
        assert!(!live_backend_open(&local, &headers(&[("host", "127.0.0.1:4320"), ("forwarded", "for=203.0.113.7")])));
        assert!(!live_backend_open(&local, &headers(&[("host", "feedev.example.com")])));
        // Host 를 루프백으로 바꾸고 X-Forwarded-For 없이 다른 표시만 붙이는 프록시도 공유로 본다
        for h in PROXY_HEADERS {
            assert!(!live_backend_open(&local, &headers(&[("host", "127.0.0.1:4320"), (h, "https")])), "{h}");
        }
        // 다른 컴퓨터에서도 접속되는 주소에 떠 있으면 Host 와 상관없이 닫힘
        assert!(!live_backend_open(&cfg("0.0.0.0:4320", false, false), &headers(&[("host", "127.0.0.1:4320")])));
        // 서버 관리자가 켜면 열림
        assert!(live_backend_open(&cfg("0.0.0.0:4320", true, true), &headers(&[("host", "feedev.example.com"), ("x-forwarded-for", "203.0.113.7")])));
        assert!(is_loopback_host("app.localhost:4320") && is_loopback_host("LOCALHOST") && is_loopback_host("127.0.0.2:80") && is_loopback_host("[::1]"));
        assert!(!is_loopback_host("10.0.0.1:4320") && !is_loopback_host("[2001:db8::1]:443") && !is_loopback_host("localhost.example.com"));
    }

    #[test]
    fn readme_lists_exactly_the_proxy_headers_the_live_gate_reads() {
        // README 의 실호출 관문 설명은 코드가 보는 머리글을 빠짐없이, 그것만 적는다('X-Forwarded-*' 처럼 넓게 적지 않음)
        let readme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
        let line = readme.lines().find(|l| l.starts_with("- 프록시 뒤인지는")).expect("README 실호출 관문 줄");
        let listed = line.split_once("머리글(코드가 보는 ").and_then(|(_, rest)| rest.split_once(')')).map(|(inside, _)| inside).expect("머리글 목록");
        let names: Vec<&str> = listed.split('`').skip(1).step_by(2).collect();
        let code: Vec<String> = PROXY_HEADERS.iter().map(|h| header_title(h)).collect();
        assert_eq!(names, code, "{listed}");
        assert!(listed.starts_with(&format!("{}개:", PROXY_HEADERS.len())), "{listed}");
        assert!(!line.contains("X-Forwarded-*"), "{line}");
    }

    #[test]
    fn live_gate_decides_both_the_bundle_flag_and_the_live_request() {
        let cfg = |bind: &str, allow: bool, cookie_secure: bool| Config {
            shell_dir: std::path::PathBuf::new(),
            cookie_secure,
            data_dir: std::path::PathBuf::new(),
            setup_token: None,
            bind: bind.parse().unwrap(),
            allow_live_backend: allow,
        };
        let mut local = HeaderMap::new();
        local.insert("host", HeaderValue::from_static("127.0.0.1:4320"));
        let mut proxied = local.clone();
        proxied.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        assert_eq!(live_gate(&cfg("127.0.0.1:4320", false, false), true, &local), Ok(()));
        // 설계 작업 권한이 없으면 어디서든 막는다(관리자 스위치보다 먼저)
        assert_eq!(live_gate(&cfg("127.0.0.1:4320", true, false), false, &local), Err(LiveBlocked::NeedsWork));
        // 막은 까닭을 나눈다: 프록시 머리글(그 이름), https 프록시 설정, 이 컴퓨터가 아닌 Host, 공유 주소에 뜬 서버
        assert_eq!(live_gate(&cfg("127.0.0.1:4320", false, false), true, &proxied), Err(LiveBlocked::Proxy("x-forwarded-for")));
        assert_eq!(live_gate(&cfg("127.0.0.1:4320", false, true), true, &local), Err(LiveBlocked::CookieSecure));
        let mut far = HeaderMap::new();
        far.insert("host", HeaderValue::from_static("feedev.example.com"));
        assert_eq!(live_gate(&cfg("127.0.0.1:4320", false, false), true, &far), Err(LiveBlocked::Host("feedev.example.com".into())));
        assert_eq!(live_gate(&cfg("0.0.0.0:4320", false, false), true, &local), Err(LiveBlocked::Shared));
        assert_eq!(live_gate(&cfg("0.0.0.0:4320", false, false), true, &proxied), Err(LiveBlocked::Shared));
        assert_eq!(live_gate(&cfg("0.0.0.0:4320", true, true), true, &proxied), Ok(()));
        // 번들의 까닭 글과 요청 거절의 상태
        assert_eq!(LiveBlocked::Shared.reason(4320), LIVE_OFF_ON_SHARED);
        assert_eq!(LiveBlocked::NeedsWork.reason(4320), LIVE_NEEDS_WORK);
        // 같은 컴퓨터의 프록시 머리글로 막았으면 서버 설정 탓이라 하지 않고, 그 머리글과 프록시 없이 여는 주소를 알린다
        let proxy = LiveBlocked::Proxy("x-forwarded-for").reason(4320);
        assert_eq!(proxy, "FEEDEV 에 프록시를 거쳐 접속해(X-Forwarded-For 머리글) 다른 컴퓨터에서 온 요청일 수 있어 로컬 백엔드 실호출을 막았습니다. 프록시 없이 http://127.0.0.1:4320 로 열거나, 서버 관리자가 --allow-live-backend 로 켜십시오");
        assert!(!proxy.contains("다른 컴퓨터에서도 접속되도록 떠 있어") && !proxy.contains("(127.0.0.1) 띄우거나"), "{proxy}");
        assert_eq!(LiveBlocked::Proxy("x-forwarded-for").error(4320).message, proxy);
        assert!(LiveBlocked::CookieSecure.reason(4320).contains("--cookie-secure") && LiveBlocked::CookieSecure.error(4320).message.contains("--cookie-secure 없이 띄우거나"));
        let host = LiveBlocked::Host("feedev.example.com".into()).reason(4320);
        assert!(host.contains("Host: feedev.example.com") && host.contains("http://127.0.0.1:4320 로 열거나"), "{host}");
        assert!(LiveBlocked::Proxy("cf-connecting-ip").reason(4320).contains("(CF-Connecting-IP 머리글)"));
        assert!(LiveBlocked::Proxy("x-real-ip").reason(4320).contains("(X-Real-IP 머리글)"));
        for b in [LiveBlocked::Shared, LiveBlocked::NeedsWork, LiveBlocked::CookieSecure, LiveBlocked::Proxy("via"), LiveBlocked::Host("h".into())] {
            assert_eq!(b.error(4320).status, StatusCode::FORBIDDEN, "{b:?}");
        }
        let body = SimulateBackendRequest { interface_id: "IF-EX-01".into(), base_url: " http://127.0.0.1:9 ".into(), ..Default::default() };
        assert_eq!(rejected_live_detail(&body, "막음"), json!({ "rejected": true, "reason": "막음", "interface": "IF-EX-01", "baseUrl": "http://127.0.0.1:9" }));
    }

    #[test]
    fn detects_live_contract_match_missing_and_undeclared_fields_with_envelope_unwrapping() {
        let iface = json!({
            "id": "IF-AR-01",
            "method": "GET",
            "path": "/api/articles/{slug}",
            "contract": {
                "response": [
                    { "name": "slug", "type": "string", "required": true },
                    { "name": "title", "type": "string", "required": true },
                    { "name": "favoritesCount", "type": "integer", "required": true }
                ]
            }
        });
        // RealWorld 봉투 `{ "article": { ... } }` + 미선언 필드 `readingTimeMinutes`
        let live_ok = json!({
            "article": {
                "slug": "how-to-train",
                "title": "How to train",
                "favoritesCount": 5,
                "readingTimeMinutes": 3
            }
        });
        let rep = analyze_contract_drift(&iface, 200, &live_ok);
        assert!(rep.passed);
        assert_eq!(rep.matched_fields.len(), 3);
        assert_eq!(rep.undeclared_fields, vec!["readingTimeMinutes"]);
        assert_eq!(rep.undeclared_types["readingTimeMinutes"], "integer");
        assert_eq!(rep.summary, "필수 계약 통과 · 미선언 응답 필드 1건 감지 (readingTimeMinutes)");

        // 필수 필드 누락 + 타입 불일치
        let live_bad = json!({
            "article": {
                "slug": "how-to-train",
                "favoritesCount": "five"
            }
        });
        let rep_bad = analyze_contract_drift(&iface, 200, &live_bad);
        assert!(!rep_bad.passed);
        assert_eq!(rep_bad.missing_fields, vec!["title"]);
        assert_eq!(rep_bad.type_mismatches.len(), 1);
        assert_eq!(rep_bad.summary, "계약 불일치 감지: 누락 1건 · 타입 불일치 1건");
    }

    /// 새 프로젝트 예시와 같은 목록 계약: items(배열, 필수) · nextCursor · totalCount(필수)
    fn list_iface() -> Value {
        json!({
            "id": "IF-EX-01",
            "method": "GET",
            "path": "/notices",
            "contract": {
                "response": [
                    { "name": "items", "type": "array", "required": true },
                    { "name": "nextCursor", "type": "string", "required": false },
                    { "name": "totalCount", "type": "integer", "required": true }
                ]
            }
        })
    }

    #[test]
    fn list_contract_compares_top_level_fields_not_the_first_element() {
        let iface = list_iface();
        let row = json!({ "id": "00000000-0000-4000-8000-000000000001", "title": "점검 안내", "body": "본문", "published_at": "2026-11-28", "pinned": true });
        // 원소의 키(id, title, body …)는 최상위 계약 필드와 견주지 않는다
        let rep = analyze_contract_drift(&iface, 200, &json!({ "items": [row], "nextCursor": null, "totalCount": 1 }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.matched_fields, vec!["items", "nextCursor", "totalCount"]);
        assert!(rep.undeclared_fields.is_empty(), "{:?}", rep.undeclared_fields);
        assert!(rep.undeclared_types.is_empty());
        assert_eq!(rep.summary, "계약 일치 통과 (HTTP 200 · 검증 필드 3개 일치) · 목록 원소 필드는 계약에 없어 비교하지 않음");

        // 최상위에 새로 생긴 필드는 잡는다(본문에 나온 순서)
        let rep = analyze_contract_drift(&iface, 200, &json!({ "items": [row], "nextCursor": null, "totalCount": 1, "readingTime": 4, "pageSize": 3 }));
        assert!(rep.passed);
        assert_eq!(rep.undeclared_fields, vec!["readingTime", "pageSize"]);
        assert_eq!(rep.undeclared_types["readingTime"], "integer");
        assert_eq!(rep.undeclared_types["pageSize"], "integer");
        assert_eq!(rep.summary, "필수 계약 통과 · 미선언 응답 필드 2건 감지 (readingTime, pageSize) · 목록 원소 필드는 계약에 없어 비교하지 않음");

        // 목록이 빠지면 누락
        let rep = analyze_contract_drift(&iface, 200, &json!({ "totalCount": 0 }));
        assert!(!rep.passed);
        assert_eq!(rep.missing_fields, vec!["items"]);
    }

    #[test]
    fn list_element_fields_follow_a_renamed_list_and_count() {
        let iface = json!({
            "id": "IF-AR-02",
            "method": "GET",
            "path": "/api/articles",
            "contract": {
                "response": [
                    { "name": "items", "type": "array", "required": true },
                    { "name": "totalCount", "type": "integer", "required": true },
                    { "name": "item.id", "type": "string", "required": true },
                    { "name": "item.title", "type": "string", "required": false }
                ]
            }
        });
        // RealWorld: 목록은 articles, 건수는 articlesCount
        let body = json!({ "articles": [{ "id": "AR-1", "slug": "how-to-train", "title": "How to train", "readingTimeMinutes": 3 }], "articlesCount": 1 });
        let rep = analyze_contract_drift(&iface, 200, &body);
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.matched_fields, vec!["items", "totalCount", "item.id", "item.title"]);
        assert_eq!(rep.undeclared_fields, vec!["item.slug", "item.readingTimeMinutes"]);
        assert_eq!(rep.undeclared_types["item.readingTimeMinutes"], "integer");
        assert_eq!(rep.undeclared_types["item.slug"], "string");

        // 원소 필드 타입이 다르면 불일치, 필수 원소 필드가 빠지면 누락
        let rep = analyze_contract_drift(&iface, 200, &json!({ "articles": [{ "title": 7 }], "articlesCount": 1 }));
        assert!(!rep.passed);
        assert_eq!(rep.missing_fields, vec!["item.id"]);
        assert_eq!(rep.type_mismatches, vec!["item.title (기대: string)"]);

        // 빈 목록이면 원소 필드는 확인할 수 없으므로 통과
        let rep = analyze_contract_drift(&iface, 200, &json!({ "items": [], "totalCount": 0 }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.matched_fields, vec!["items", "totalCount"]);
        assert!(rep.missing_fields.is_empty() && rep.undeclared_fields.is_empty());
        assert_eq!(rep.summary, "계약 일치 통과 (HTTP 200 · 검증 필드 2개 일치)");

        // 본문 자체가 배열이면 그것이 목록(items 를 맡음). 건수는 없으므로 누락
        let rep = analyze_contract_drift(&iface, 200, &json!([{ "id": "AR-1", "title": "제목", "tags": ["a"] }]));
        assert_eq!(rep.matched_fields, vec!["items", "item.id", "item.title"]);
        assert_eq!(rep.missing_fields, vec!["totalCount"]);
        assert_eq!(rep.undeclared_fields, vec!["item.tags"]);
        assert_eq!(rep.undeclared_types["item.tags"], "array");
        assert!(!rep.passed);

        // 건수 계약이 없으면 배열 본문만으로 통과
        let only_items = json!({ "method": "GET", "path": "/tags", "contract": { "response": [
            { "name": "items", "type": "array", "required": true },
            { "name": "item.id", "type": "string", "required": true }
        ]}});
        let rep = analyze_contract_drift(&only_items, 200, &json!([{ "id": "T-1" }, { "id": "T-2" }]));
        assert!(rep.passed, "{rep:?}");
        assert!(rep.undeclared_fields.is_empty());
    }

    #[test]
    fn non_success_status_and_unwrapped_record_keep_old_behaviour() {
        let iface = list_iface();
        // 계약에 선언한 오류 상태는 통과, 선언하지 않은 것은 실패(지금과 같음)
        let with_errors = json!({ "method": "GET", "path": "/x", "contract": { "response": [{ "name": "id", "type": "string" }], "errors": [{ "status": 404, "code": "NOT_FOUND", "when": "없을 때" }] } });
        assert!(analyze_contract_drift(&with_errors, 404, &json!({})).passed);
        assert!(!analyze_contract_drift(&with_errors, 409, &json!({})).passed);
        // 2xx 가 아닌 성공 외 응답은 필드가 맞아도 실패이고, 까닭을 요약에 적는다
        let rep = analyze_contract_drift(&iface, 302, &json!({ "items": [], "totalCount": 0 }));
        assert!(!rep.passed);
        assert_eq!(rep.summary, "계약 불일치 감지: 성공 상태 코드가 아닌 HTTP 302 응답 (기대: 200)");
        // 목록이 없는 응답의 item.* 필드는 레코드에서 찾는다(예전 계약 호환). 찾은 키는 미선언으로 세지 않는다
        let legacy = json!({ "method": "GET", "path": "/api/user", "contract": { "response": [
            { "name": "item.email", "type": "email", "required": true },
            { "name": "token", "type": "string", "required": true }
        ]}});
        let rep = analyze_contract_drift(&legacy, 200, &json!({ "user": { "email": "user1@demo.example", "token": "t", "bio": null } }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.undeclared_fields, vec!["bio"]);
        assert_eq!(rep.undeclared_types["bio"], "string");
        // JSON 이 아닌(객체도 배열도 아닌) 본문은 필수 필드가 모두 누락
        let rep = analyze_contract_drift(&iface, 200, &Value::Null);
        assert_eq!(rep.missing_fields, vec!["items", "totalCount"]);
    }

    #[test]
    fn starter_template_mock_responses_match_their_own_contract() {
        let model: Value = serde_json::from_str(include_str!("../template/design/model.json")).unwrap();
        let entities = list(&model, "entities");
        let iface = list(&model, "interfaces").iter().find(|i| s(i, "id") == "IF-EX-01").expect("예시 인터페이스");
        let linked = infer_entities_for_interface(iface, entities);
        let samples = build_interface_samples(iface, entities, &linked);
        for scenario in ["ok", "empty"] {
            let picked = &samples["responses"][scenario];
            let status = picked["status"].as_u64().unwrap() as u16;
            let rep = analyze_contract_drift(iface, status, &picked["body"]);
            assert!(rep.passed, "{scenario}: {rep:?}");
            assert!(rep.missing_fields.is_empty() && rep.type_mismatches.is_empty(), "{scenario}: {rep:?}");
            assert!(rep.undeclared_fields.is_empty(), "{scenario}: {:?}", rep.undeclared_fields);
        }
    }

    #[test]
    fn guesses_contract_types_from_values() {
        let cases = [
            (json!(3), "integer"),
            (json!(-3), "integer"),
            (json!(3.5), "number"),
            (json!(true), "boolean"),
            (json!([1]), "array"),
            (json!({ "a": 1 }), "object"),
            (Value::Null, "string"),
            (json!("00000000-0000-4000-8000-000000000001"), "uuid"),
            (json!("2026-11-28"), "date"),
            (json!("2026-13-28"), "string"),
            (json!("2026-11-28T09:00:00Z"), "timestamptz"),
            (json!("2026-11-28T09:00:00.120+09:00"), "timestamptz"),
            (json!("2026-11-28T09:00:00"), "string"),
            (json!("how-to-train"), "string"),
        ];
        for (v, want) in cases {
            assert_eq!(infer_contract_type(&v), want, "{v}");
        }
    }

    #[test]
    fn removing_a_missing_contract_item_is_not_found() {
        let mut model = json!({ "interfaces": [
            { "id": "IF-01", "method": "GET", "path": "/a" },
            { "id": "IF-02", "method": "GET", "path": "/b", "contract": { "response": [{ "name": "id", "type": "string" }] } }
        ]});
        let remove = |iid: &str, sec: &str, key: &str| patch_req(json!({ "op": "remove_field", "interfaceId": iid, "section": sec, "key": key }));
        // 계약이 아예 없을 때
        let err = apply_contract_patch(&mut model, remove("IF-01", "response", "id"), None).unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.message, "IF-01 의 response 에 'id' 항목이 없습니다");
        // 계약은 있으나 그 목록이 없을 때
        let err = apply_contract_patch(&mut model, remove("IF-02", "params", "id"), None).unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.message, "IF-02 의 params 에 'id' 항목이 없습니다");
        // 목록에 그 항목이 없을 때
        assert_eq!(apply_contract_patch(&mut model, remove("IF-02", "response", "nope"), None).unwrap_err().status, StatusCode::NOT_FOUND);
        // 있으면 지운다
        assert_eq!(apply_contract_patch(&mut model, remove("IF-02", "response", "id"), None).unwrap(), "IF-02 response.id 항목 삭제");
        assert_eq!(model["interfaces"][1]["contract"]["response"], json!([]));
    }

    #[test]
    fn only_errors_new_to_the_edit_are_new_even_when_line_numbers_shift() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let before = s(&["RL-EX-09: 화면 항목·호출 단계 어디에도 연결되지 않은 동작 조건", "model.json:120: 내부 표기 'Claude'"]);
        // 앞쪽에 줄이 늘어 원래 오류의 행 번호만 바뀌면 새 오류가 아니다
        let shifted = s(&["RL-EX-09: 화면 항목·호출 단계 어디에도 연결되지 않은 동작 조건", "model.json:127: 내부 표기 'Claude'"]);
        assert!(new_check_errors(&before, &shifted).is_empty());
        // 같은 표기가 새로 하나 더 생기면 그것만 새 오류(가까운 번호끼리 짝지음)
        let added = s(&["RL-EX-09: 화면 항목·호출 단계 어디에도 연결되지 않은 동작 조건", "model.json:40: 내부 표기 'Claude'", "model.json:127: 내부 표기 'Claude'"]);
        assert_eq!(new_check_errors(&before, &added), vec!["model.json:40: 내부 표기 'Claude'"]);
        // 다른 오류는 글자 그대로 견준다
        let other = s(&["IF-EX-01: 쓰는 동작이 없는 인터페이스"]);
        assert_eq!(new_check_errors(&before, &other), vec!["IF-EX-01: 쓰는 동작이 없는 인터페이스"]);
        assert!(new_check_errors(&before, &[]).is_empty());
        assert_eq!(split_line_no("docs/02-요구사항.md:3: 원본에 없는 번호 RQ-1"), Some(("docs/02-요구사항.md: 원본에 없는 번호 RQ-1".to_string(), 3)));
        assert_eq!(split_line_no("문서 보기: 기능의 행 수 2이 원본의 항목 수 3과 다름"), None);
    }

    #[test]
    fn contract_edit_keeps_the_work_file_format_and_refuses_when_it_cannot() {
        let root = std::env::temp_dir().join(format!("feedev-contract-format-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        crate::design::scaffold(&root, "시험").unwrap();
        let design = root.join("design");
        let model_path = design.join("model.json");
        let before = fs::read_to_string(&model_path).unwrap();
        let out = write_contract_patch(&design, patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "readingTime", "type": "integer", "desc": "읽는 데 걸리는 시간(분)" }
        })), None)
        .unwrap();
        let after = fs::read_to_string(&model_path).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&after).unwrap(), out.candidate);
        // 통째로 다시 쓰지 않는다: 원래 줄은 거의 그대로 남고, 늘어난 줄은 몇 줄뿐
        let old_lines: Vec<&str> = before.lines().collect();
        let new_lines: Vec<&str> = after.lines().collect();
        let changed = old_lines.iter().filter(|l| !new_lines.contains(l)).count();
        assert!(changed <= 2 && new_lines.len() <= old_lines.len() + 3, "바뀐 원래 줄 {changed} · 줄 수 {} → {}", old_lines.len(), new_lines.len());
        // 새 줄은 형제 줄과 같은 키 차례·서식
        assert!(new_lines.contains(&r#"        {"name":"readingTime","type":"integer","required":false,"desc":"읽는 데 걸리는 시간(분)"}"#), "{after}");
        // 코멘트 근거(basis)가 붙는 편집: 근거는 계약을 닫는 줄 끝에 한 줄로 붙고, 늘어나는 줄은 새 필드 한 줄뿐
        let basis = json!({ "session": "S-01", "comment": "C-001", "label": "화면 협의 1차(2026-11-17) 발주처 의견" });
        write_contract_patch(&design, patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "pageSize", "type": "integer", "desc": "한 번에 보인 건수" }
        })), Some(basis))
        .unwrap();
        let with_basis = fs::read_to_string(&model_path).unwrap();
        assert_eq!(with_basis.lines().count(), new_lines.len() + 1, "{with_basis}");
        assert!(with_basis.contains(r#"      ]},"basis":{"session":"S-01","comment":"C-001","label":"화면 협의 1차(2026-11-17) 발주처 의견"}}"#), "{with_basis}");
        // 아주 작거나 큰 실수(example)도 서식을 살려 고친다(float_roundtrip 이 없으면 다시 읽은 값이 어긋나 거부됐다)
        let lines_before = with_basis.lines().count();
        write_contract_patch(&design, patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "ratio", "type": "number", "desc": "비율 예시", "example": 4.0e-23 }
        })), None)
        .unwrap();
        let with_float = fs::read_to_string(&model_path).unwrap();
        assert_eq!(with_float.lines().count(), lines_before + 1, "{with_float}");
        assert_eq!(serde_json::from_str::<Value>(&with_float).unwrap()["interfaces"][0]["contract"]["response"].as_array().unwrap().last().unwrap()["example"], json!(4.0e-23));

        // 같은 키가 편집과 무관한 항목에만 있으면 서식을 살려 고치고, 그 글자(앞의 같은 키)도 남는다
        let dup_line = r#"{"id":"RL-EX-01","name":"목록 정렬","text":"올린 날이 늦은 공지부터 보임","status":"설계 기준","internal":{"note":"첫째 메모"},"internal":{"note":"둘째 메모"}}"#;
        let current = fs::read_to_string(&model_path).unwrap();
        let rule_line = current.lines().find(|l| l.contains(r#""id":"RL-EX-01""#)).unwrap().trim().trim_end_matches(',').to_string();
        let seeded = current.replacen(&rule_line, dup_line, 1);
        fs::write(&model_path, &seeded).unwrap();
        write_contract_patch(&design, patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "servedAt", "type": "timestamptz", "desc": "응답을 만든 시각" }
        })), None)
        .unwrap();
        let kept = fs::read_to_string(&model_path).unwrap();
        assert!(kept.contains(dup_line), "편집과 무관한 항목의 같은 키 글자가 남아야 함\n{kept}");
        assert_eq!(kept.lines().count(), seeded.lines().count() + 1);
        // 고치는 객체에 같은 키가 있으면 409 이고 파일은 한 글자도 바뀌지 않는다(전체를 다시 쓰지 않는다)
        let iface_line = kept.lines().find(|l| l.contains(r#""id":"IF-EX-01""#)).unwrap().to_string();
        let dup_iface = iface_line.replacen(r#""id":"IF-EX-01","#, r#""id":"IF-EX-01","internal":{"note":"앞 메모"},"internal":{"note":"뒤 메모"},"#, 1);
        fs::write(&model_path, kept.replacen(&iface_line, &dup_iface, 1)).unwrap();
        let bytes = fs::read(&model_path).unwrap();
        let err = write_contract_patch(&design, patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "etag", "type": "string", "desc": "응답 버전 표시" },
            "basis": null
        })), Some(json!({ "session": "S-01", "comment": "C-002", "label": "화면 협의 1차(2026-11-17) 우리 의견" })))
        .err()
        .expect("같은 키가 있는 객체를 고치면 막아야 함");
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert!(err.message.contains("같은 키") && err.message.contains("원본은 그대로"), "{}", err.message);
        assert_eq!(fs::read(&model_path).unwrap(), bytes);
        assert_eq!(leftover_tmp(&design), Vec::<String>::new());
        fs::remove_dir_all(root).unwrap();

        // 서식을 살릴 수 없는 원본(한 객체에 같은 키가 두 번)이면 쓰지 않고 그 까닭을 409 로 돌려준다
        let err = render_model(r#"{"a":1,"a":2}"#, &json!({ "a": 3 })).unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    #[test]
    fn contract_edit_is_blocked_only_by_new_check_errors_and_restores_the_original() {
        let root = std::env::temp_dir().join(format!("feedev-contract-edit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        crate::design::scaffold(&root, "시험").unwrap();
        let design = root.join("design");
        let model_path = design.join("model.json");

        // 작업본에 원래 있던 오류 두 건: 어디에도 연결되지 않은 동작 조건, 인터페이스보다 뒤(actions)에 있는 내부 표기
        let mut model: Value = serde_json::from_str(&fs::read_to_string(&model_path).unwrap()).unwrap();
        model["rules"].as_array_mut().unwrap().push(json!({ "id": "RL-EX-09", "name": "쓰지 않는 조건", "text": "어디에도 연결되지 않은 예시 조건", "status": "설계 기준" }));
        model["actions"][0]["result"] = json!("공지 목록 표시(Claude 확인)");
        fs::write(&model_path, format!("{}\n", serde_json::to_string_pretty(&model).unwrap())).unwrap();
        let before = check::check(&design, check::Options { work: true });
        assert_eq!(before.errors.len(), 2, "{:#?}", before.errors);

        // 상관없는 응답 필드 추가는 반영된다. 원래 오류는 남은 것으로 알려 준다
        let add = patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "readingTime", "type": "integer", "required": false, "desc": "읽는 데 걸리는 시간(분)" }
        }));
        let out = write_contract_patch(&design, add, None).unwrap();
        assert_eq!(out.action, "IF-EX-01 response.readingTime 항목 반영");
        assert_eq!(out.preexisting.len(), 2, "{:#?}", out.preexisting);
        assert!(out.preexisting.iter().any(|e| e.starts_with("RL-EX-09: ")));
        // 필드가 늘어 뒤쪽 내부 표기의 행 번호가 밀렸어도 원래 있던 오류로 본다
        let moved = out.preexisting.iter().find(|e| e.starts_with("model.json:")).expect("내부 표기 오류");
        assert!(!before.errors.contains(moved), "행 번호가 밀리지 않아 시험이 되지 않음: {moved}");
        assert_eq!(out.report.summary(), "검사 실패 2건");
        let saved: Value = serde_json::from_str(&fs::read_to_string(&model_path).unwrap()).unwrap();
        assert_eq!(saved, out.candidate);
        assert!(list(&saved["interfaces"][0]["contract"], "response").iter().any(|f| s(f, "name") == "readingTime"));

        // 새 오류를 만드는 편집은 막고 원본 바이트 그대로 되돌린다. 원래 오류는 메시지에 넣지 않는다
        let kept = fs::read(&model_path).unwrap();
        let leak = patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "badField", "type": "string", "desc": "Claude 가 임의로 넣은 설명" }
        }));
        let err = write_contract_patch(&design, leak, None).err().expect("새 오류는 막아야 함");
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(err.message.starts_with("설계 정합성 검사에서 새 오류가 생겨 반영하지 않았습니다(1건): model.json:"), "{}", err.message);
        assert!(!err.message.contains("RL-EX-09"), "{}", err.message);
        let shifted_old = out.preexisting.iter().find(|e| e.starts_with("model.json:")).unwrap();
        assert!(!err.message.contains(shifted_old.as_str()), "원래 있던 표기를 새 오류로 잘못 짚음: {}", err.message);
        assert_eq!(fs::read(&model_path).unwrap(), kept);
        assert_eq!(leftover_tmp(&design), Vec::<String>::new());

        // 없는 항목 지우기는 404 이고 파일을 건드리지 않는다
        let err = write_contract_patch(&design, patch_req(json!({ "op": "remove_field", "interfaceId": "IF-EX-01", "section": "request", "key": "nope" })), None).err().unwrap();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(fs::read(&model_path).unwrap(), kept);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn editing_an_existing_column_or_field_keeps_the_keys_the_form_does_not_send() {
        let root = std::env::temp_dir().join(format!("feedev-contract-merge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        crate::design::scaffold(&root, "시험").unwrap();
        let design = root.join("design");
        let model_path = design.join("model.json");
        let edit = |req: Value| write_contract_patch(&design, patch_req(req), None).unwrap();
        let column = |m: &Value, name: &str| list(&m["entities"][0], "columns").iter().find(|c| s(c, "name") == name).cloned().unwrap();
        // 웹 '컬럼 반영'과 같은 본문(pk·ref 를 보내지 않음)으로 기본 키 컬럼의 설명만 고친다
        let out = edit(json!({ "op": "upsert_column", "entityId": "ENT-EX-01", "payload": { "name": "id", "type": "uuid", "nullable": false, "desc": "공지마다 하나인 번호" } }));
        assert_eq!(column(&out.candidate, "id"), json!({ "name": "id", "type": "uuid", "pk": true, "desc": "공지마다 하나인 번호" }));
        let ddl = spec::generate_bundle_from_model(&out.candidate).ddl_sql;
        assert!(ddl.contains("PRIMARY KEY"), "{ddl}");
        // 참조(ref)·유일(unique)이 있는 컬럼을 만든 뒤 설명만 고쳐도 남는다
        edit(json!({ "op": "upsert_column", "entityId": "ENT-EX-01", "payload": { "name": "author_id", "type": "uuid", "unique": true, "ref": "users.id", "desc": "올린 사람" } }));
        let out = edit(json!({ "op": "upsert_column", "entityId": "ENT-EX-01", "payload": { "name": "author_id", "type": "uuid", "nullable": false, "desc": "공지를 올린 담당자" } }));
        assert_eq!(column(&out.candidate, "author_id"), json!({ "name": "author_id", "type": "uuid", "unique": true, "ref": "users.id", "desc": "공지를 올린 담당자" }));
        // 거짓으로 보낸 표시는 뺀다. 빈 ref 는 참조를 지운다. NULL 허용은 정해 둔 차례 자리에 들어간다
        let out = edit(json!({ "op": "upsert_column", "entityId": "ENT-EX-01", "payload": { "name": "author_id", "unique": false, "ref": "", "nullable": true } }));
        assert_eq!(column(&out.candidate, "author_id"), json!({ "name": "author_id", "type": "uuid", "nullable": true, "desc": "공지를 올린 담당자" }));
        // 기본 키는 NULL·유일 표시를 두지 않는다
        let out = edit(json!({ "op": "upsert_column", "entityId": "ENT-EX-01", "payload": { "name": "id", "nullable": true, "unique": true } }));
        assert_eq!(column(&out.candidate, "id"), json!({ "name": "id", "type": "uuid", "pk": true, "desc": "공지마다 하나인 번호" }));

        // 응답 필드: example·internal 처럼 폼 밖의 키가 있는 항목을 웹 본문({name,in,type,required,desc})으로 고쳐도 남는다
        edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response", "payload": { "name": "totalCount", "type": "integer", "required": true, "desc": "전체 공지 건수", "example": 42, "internalNote": "건수 계산 방식 확인 필요" } }));
        let out = edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response", "payload": { "name": "totalCount", "in": "query", "type": "integer", "required": true, "desc": "조건에 맞는 공지 건수" } }));
        let total = list(&out.candidate["interfaces"][0]["contract"], "response").iter().find(|f| s(f, "name") == "totalCount").cloned().unwrap();
        assert_eq!(total, json!({ "name": "totalCount", "type": "integer", "required": true, "desc": "조건에 맞는 공지 건수", "example": 42, "internal": { "note": "건수 계산 방식 확인 필요" } }));
        // 빈 설명은 기존 설명을 지우지 않고, example: null 은 예시를 뺀다
        let out = edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response", "payload": { "name": "totalCount", "type": "integer", "desc": "", "example": null } }));
        let total = list(&out.candidate["interfaces"][0]["contract"], "response").iter().find(|f| s(f, "name") == "totalCount").cloned().unwrap();
        assert_eq!(total, json!({ "name": "totalCount", "type": "integer", "required": true, "desc": "조건에 맞는 공지 건수", "internal": { "note": "건수 계산 방식 확인 필요" } }));
        // 경로 매개변수는 필수를 거짓으로 보내도 필수로 남는다
        edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "params", "payload": { "name": "noticeId", "in": "path", "type": "uuid", "required": true, "desc": "공지 번호" } }));
        let out = edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "params", "payload": { "name": "noticeId", "type": "uuid", "required": false, "desc": "읽을 공지 번호" } }));
        let p = list(&out.candidate["interfaces"][0]["contract"], "params").iter().find(|f| s(f, "name") == "noticeId").cloned().unwrap();
        assert_eq!(p, json!({ "name": "noticeId", "in": "path", "type": "uuid", "required": true, "desc": "읽을 공지 번호" }));
        // 1-클릭 등록의 출처 메모는 internal.note 에만 들어간다(회의용 보기·고객 원본에는 없다)
        let out = edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response", "payload": { "name": "readingTime", "type": "integer", "required": false, "desc": "", "internalNote": "실호출 응답에서 발견(2026-11-29)" } }));
        let rt = list(&out.candidate["interfaces"][0]["contract"], "response").iter().find(|f| s(f, "name") == "readingTime").cloned().unwrap();
        assert_eq!(rt, json!({ "name": "readingTime", "type": "integer", "required": false, "desc": "", "internal": { "note": "실호출 응답에서 발견(2026-11-29)" } }));
        let text = fs::read_to_string(&model_path).unwrap();
        assert!(text.contains(r#"{"name":"readingTime","type":"integer","required":false,"desc":"","internal":{"note":"실호출 응답에서 발견(2026-11-29)"}}"#), "{text}");
        // 새 엔티티는 설명을 지어 넣지 않고 적으라고 한다
        let err = write_contract_patch(&design, patch_req(json!({ "op": "update_entity", "entityId": "ENT-EX-02", "payload": { "name": "Subscriber", "table": "notice_subscribers" } })), None).err().unwrap();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(err.message.contains("설명(desc)"), "{}", err.message);
        // 오류 응답 항목도 그 객체를 바탕으로 고친다
        edit(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "errors", "payload": { "status": 500, "code": "UPSTREAM_FAILURE", "when": "데이터베이스가 응답하지 않을 때" } }));
        let errors = list(&fs::read_to_string(&model_path).map(|t| serde_json::from_str::<Value>(&t).unwrap()).unwrap()["interfaces"][0]["contract"], "errors").to_vec();
        assert_eq!(errors[1], json!({ "status": 500, "code": "UPSTREAM_FAILURE", "when": "데이터베이스가 응답하지 않을 때" }));
        fs::remove_dir_all(root).unwrap();
        // 차례 자리 넣기: 이미 있는 키는 제자리, 없는 키는 앞서는 키 뒤, 차례에 없는 키는 끝
        let mut m: Map<String, Value> = serde_json::from_value(json!({ "name": "a", "desc": "d", "x-extra": 1 })).unwrap();
        put(&mut m, &COLUMN_ORDER, "type", json!("string"));
        put(&mut m, &COLUMN_ORDER, "nullable", json!(true));
        put(&mut m, &COLUMN_ORDER, "desc", json!("e"));
        put(&mut m, &COLUMN_ORDER, "zzz", json!(0));
        assert_eq!(m.keys().map(String::as_str).collect::<Vec<_>>(), ["name", "type", "nullable", "desc", "x-extra", "zzz"]);
    }

    /// 목록 계약 [items(array,필수), totalCount(integer,필수), item.id(필수), item.title]
    fn items_iface() -> Value {
        json!({ "id": "IF-AR-03", "method": "GET", "path": "/api/posts", "contract": { "response": [
            { "name": "items", "type": "array", "required": true },
            { "name": "totalCount", "type": "integer", "required": true },
            { "name": "item.id", "type": "string", "required": true },
            { "name": "item.title", "type": "string", "required": false }
        ]}})
    }

    #[test]
    fn list_inside_an_envelope_and_unrelated_arrays_are_not_mistaken_for_the_list() {
        let iface = items_iface();
        // 평면 목록
        let rep = analyze_contract_drift(&iface, 200, &json!({ "items": [{ "id": "P-1", "title": "제목" }], "totalCount": 1 }));
        assert!(rep.passed && rep.undeclared_fields.is_empty(), "{rep:?}");
        // envelope_items: { data: { items, totalCount } }
        let rep = analyze_contract_drift(&iface, 200, &json!({ "data": { "items": [{ "id": "P-1", "title": "제목", "views": 3 }], "totalCount": 1 } }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.matched_fields, vec!["items", "totalCount", "item.id", "item.title"]);
        assert_eq!(rep.undeclared_fields, vec!["item.views"]);
        // envelope_list: SI 계열 { code, message, data: { list, totalCount } }. 목록 이름이 달라도 items 를 맡는다
        let rep = analyze_contract_drift(&iface, 200, &json!({ "code": "0000", "message": "성공", "data": { "list": [{ "id": "P-1", "title": "제목" }], "totalCount": 1 } }));
        assert!(rep.passed, "{rep:?}");
        assert!(rep.missing_fields.is_empty(), "{rep:?}");
        assert_eq!(rep.undeclared_fields, vec!["code", "message"]);
        assert_eq!(rep.undeclared_types["code"], "string");
        // two_arrays: 글자 목록 tags 가 앞에 있어도 원소가 객체인 items 가 목록
        let two = json!({ "method": "GET", "path": "/api/posts", "contract": { "response": [
            { "name": "tags", "type": "array" }, { "name": "items", "type": "array", "required": true }, { "name": "item.id", "type": "string", "required": true }
        ]}});
        let rep = analyze_contract_drift(&two, 200, &json!({ "tags": ["a", "b"], "items": [{ "id": "P-1", "title": "제목" }] }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.undeclared_fields, vec!["item.title"]);
        // legacy_with_unrelated_array: 예전 꼴 [item.email, token] 에 원소가 글자인 배열이 섞여도 목록으로 고르지 않는다
        let legacy = json!({ "method": "GET", "path": "/api/user", "contract": { "response": [
            { "name": "item.email", "type": "email", "required": true }, { "name": "token", "type": "string", "required": true }
        ]}});
        let rep = analyze_contract_drift(&legacy, 200, &json!({ "user": { "email": "user1@demo.example", "token": "t" }, "roles": ["a"] }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.undeclared_fields, vec!["roles"]);
        // 봉투 안 빈 목록은 원소 필드를 확인할 수 없으므로 통과
        let rep = analyze_contract_drift(&iface, 200, &json!({ "result": { "items": [], "totalCount": 0 } }));
        assert!(rep.passed && rep.missing_fields.is_empty(), "{rep:?}");
        // 봉투 안 목록의 원소 필드가 빠지면 누락
        let rep = analyze_contract_drift(&iface, 200, &json!({ "data": { "items": [{ "title": "제목" }], "totalCount": 1 } }));
        assert_eq!(rep.missing_fields, vec!["item.id"]);
    }

    #[test]
    fn total_count_aliases_must_be_undeclared_integers() {
        let make = |fields: Value| json!({ "method": "GET", "path": "/x", "contract": { "response": fields } });
        // ① 선택 totalCount + 따로 선언한 total(number): total 은 별칭이 아니라 그 필드 자체
        let a = make(json!([{ "name": "items", "type": "array" }, { "name": "totalCount", "type": "integer" }, { "name": "total", "type": "number" }]));
        let rep = analyze_contract_drift(&a, 200, &json!({ "items": [], "total": 3.5 }));
        assert!(rep.passed, "{rep:?}");
        assert!(rep.type_mismatches.is_empty() && !rep.matched_fields.contains(&"totalCount".to_string()), "{rep:?}");
        // ② 필수 totalCount 가 없고 count 를 따로 선언: 누락을 놓치지 않는다
        let b = make(json!([{ "name": "items", "type": "array" }, { "name": "totalCount", "type": "integer", "required": true }, { "name": "count", "type": "integer" }]));
        let rep = analyze_contract_drift(&b, 200, &json!({ "items": [], "count": 2 }));
        assert!(!rep.passed);
        assert_eq!(rep.missing_fields, vec!["totalCount"]);
        assert!(!rep.matched_fields.contains(&"totalCount".to_string()));
        // ③ 검색 API 의 total: { value, relation } 은 건수가 아니다. 선택 totalCount 는 없는 것으로 보고 total 은 미선언으로 알린다
        let c = make(json!([{ "name": "id", "type": "string" }, { "name": "totalCount", "type": "integer" }]));
        let rep = analyze_contract_drift(&c, 200, &json!({ "id": "S-1", "total": { "value": 3, "relation": "eq" } }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.undeclared_fields, vec!["total"]);
        // ④ count: '3'(글자)은 별칭으로 받지 않는다. 선택이면 통과하고 count 는 미선언
        let rep = analyze_contract_drift(&c, 200, &json!({ "id": "S-1", "count": "3" }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.undeclared_fields, vec!["count"]);
        // 정수 별칭은 지금처럼 받는다(articlesCount, 봉투 안 total)
        let rep = analyze_contract_drift(&items_iface(), 200, &json!({ "articles": [{ "id": "A-1" }], "articlesCount": 1 }));
        assert!(rep.passed && rep.undeclared_fields.is_empty(), "{rep:?}");
        let rep = analyze_contract_drift(&items_iface(), 200, &json!({ "data": { "list": [{ "id": "A-1" }], "total": 1 } }));
        assert!(rep.passed && rep.undeclared_fields.is_empty(), "{rep:?}");
    }

    #[test]
    fn non_json_or_truncated_live_bodies_are_not_compared() {
        let iface = list_iface();
        // 프런트 개발 서버 포트를 잘못 적어 index.html 이 온 경우
        let html = read_live_body(&iface, 200, "text/html; charset=utf-8", b"<!doctype html><html><body>app</body></html>", false);
        assert!(!html.drift.checked && !html.drift.passed);
        assert!(html.drift.missing_fields.is_empty() && html.drift.undeclared_fields.is_empty() && html.drift.undeclared_types.is_empty());
        assert_eq!(html.drift.summary, "HTTP 200 · JSON 이 아닌 응답(content-type: text/html; charset=utf-8)이라 계약 필드를 비교하지 않음");
        assert_eq!(html.body, Value::Null);
        assert!(html.text.as_deref().is_some_and(|t| t.starts_with("<!doctype html>")));
        // 256KiB 에서 잘린 JSON
        let mut big = br#"{"items":[{"id":"x"}],"totalCount":1,"pad":""#.to_vec();
        big.resize(LIVE_BODY_LIMIT, b'a');
        let cut = read_live_body(&iface, 200, "application/json", &big, true);
        assert!(!cut.drift.checked && !cut.drift.passed && cut.drift.undeclared_fields.is_empty());
        assert!(cut.drift.summary.contains("256KiB 를 넘어 잘려"), "{}", cut.drift.summary);
        assert_eq!(cut.text.as_ref().map(|t| t.chars().count()), Some(RESPONSE_TEXT_LIMIT));
        // JSON 은 지금처럼 견주고 글자는 돌려주지 않는다
        let ok = read_live_body(&iface, 200, "application/json", br#"{"items":[],"totalCount":0}"#, false);
        assert!(ok.drift.checked && ok.drift.passed && ok.text.is_none());
        assert_eq!(ok.body, json!({ "items": [], "totalCount": 0 }));
        // 본문이 없는 204 는 필드를 견주지 않고 계약과 맞는지 본다. 목록 계약(필수 items·totalCount, 기대 200)에 온 204 는
        // 약속한 필수 필드가 없으므로 누락으로 알리고 실패, 기대 상태와 다른 것도 요약에 적는다. 본문이 비어 온 200 은 JSON null 로 견준다
        let empty = read_live_body(&iface, 204, "", b"", false);
        assert!(empty.drift.checked && !empty.drift.passed && empty.text.is_none() && empty.drift.missing_fields == ["items", "totalCount"], "{:?}", empty.drift);
        assert_eq!(empty.drift.summary, "계약 불일치 감지: 본문이 없는 응답(204)인데 계약은 필수 필드 items, totalCount 를 약속함 · 계약의 성공 상태(200)와 다름");
        let blank = read_live_body(&iface, 200, "", b"", false);
        assert!(blank.drift.checked && !blank.drift.passed && blank.drift.missing_fields == ["items", "totalCount"], "{:?}", blank.drift);
        // 응답 필드 없는 DELETE 계약 + 204: 통과(정상 응답을 의심하게 만들지 않음). 기대 상태(204)를 적었으면 덧말도 없다
        let delete = |response: Value, extra: Value| {
            let mut contract = json!({ "auth": "bearer", "response": response, "errors": [] });
            contract.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({ "id": "IF-EX-09", "method": "DELETE", "path": "/notices/:id", "contract": contract })
        };
        let rep = read_live_body(&delete(json!([]), json!({})), 204, "", b"", false).drift;
        assert!(rep.checked && rep.passed && rep.missing_fields.is_empty(), "{rep:?}");
        assert_eq!(rep.summary, "본문 없는 응답(204) 확인 · 계약의 성공 상태(200)와 다름");
        let rep = read_live_body(&delete(json!([]), json!({ "successStatus": 204 })), 204, "", b"", false).drift;
        assert!(rep.checked && rep.passed && rep.summary == "본문 없는 응답(204) 확인", "{rep:?}");
        // 선택 응답 필드만 있으면 통과
        let rep = read_live_body(&delete(json!([{ "name": "deleted", "type": "boolean", "required": false }]), json!({})), 204, "", b"", false).drift;
        assert!(rep.checked && rep.passed, "{rep:?}");
        // AS-IS 분석의 DELETE 계약 [deleted(boolean, 필수)] + 204: 실패, 누락 deleted(불일치 코멘트로 이어짐)
        let rep = read_live_body(&delete(json!([{ "name": "deleted", "type": "boolean", "required": true }]), json!({})), 204, "", b"", false).drift;
        assert!(rep.checked && !rep.passed && rep.missing_fields == ["deleted"], "{rep:?}");
        assert!(rep.summary.starts_with("계약 불일치 감지: 본문이 없는 응답(204)인데 계약은 필수 필드 deleted 를 약속함"), "{}", rep.summary);
        // 계약이 없는 인터페이스의 204: 계약이 아직 없다는 글(필드를 비교하지 않는다는 말로 가리지 않음)
        let bare = json!({ "id": "IF-BK-01", "method": "DELETE", "path": "/x" });
        let rep = read_live_body(&bare, 204, "", b"", false).drift;
        assert!(!rep.checked && rep.passed && rep.summary == "HTTP 204 응답 수신 (상세 response 계약이 아직 정의되지 않음)", "{rep:?}");
        // HEAD 는 본문이 없는 요청이라 필드 비교만 건너뛰고 상태는 통과(필수 필드가 있는 계약이어도)
        let head = json!({ "id": "IF-EX-01", "method": "HEAD", "path": "/notices", "contract": list_iface()["contract"].clone() });
        let rep = read_live_body(&head, 200, "", b"", false).drift;
        assert!(rep.checked && rep.passed && rep.missing_fields.is_empty() && rep.summary.starts_with("HEAD 응답(200) 확인"), "{rep:?}");
        let rep = read_live_body(&head, 204, "", b"", false).drift;
        assert!(rep.checked && rep.passed && rep.summary.ends_with("계약의 성공 상태(200)와 다름"), "{rep:?}");
    }

    #[test]
    fn non_success_live_responses_compare_only_the_status() {
        let mut iface = list_iface();
        iface["contract"]["errors"] = json!([{ "status": 401, "code": "AUTH_REQUIRED", "when": "토큰이 없을 때" }, { "status": 500, "code": "UPSTREAM_FAILURE", "when": "일시 오류" }]);
        // JSON 이 아닌 오류 응답(passport 기본 'Unauthorized', HTML 오류 페이지)도 선언한 오류 상태인지 본다. 본문 글자는 돌려준다
        let unauth = read_live_body(&iface, 401, "text/plain; charset=utf-8", b"Unauthorized", false);
        assert!(unauth.drift.checked && unauth.drift.passed, "{:?}", unauth.drift);
        assert_eq!(unauth.drift.summary, "선언된 오류 상태 코드(401)와 일치함");
        assert_eq!(unauth.text.as_deref(), Some("Unauthorized"));
        let html = read_live_body(&iface, 500, "text/html", b"<html><body>Internal Server Error</body></html>", false);
        assert!(html.drift.checked && html.drift.passed && html.text.is_some(), "{:?}", html.drift);
        let undeclared = read_live_body(&iface, 503, "text/html", b"<html>busy</html>", false);
        assert!(undeclared.drift.checked && !undeclared.drift.passed, "{:?}", undeclared.drift);
        assert_eq!(undeclared.drift.summary, "계약에 정의되지 않은 오류 상태 코드(503)가 반환됨");
        // 오류 상태의 JSON 본문은 그대로 돌려주고 상태만 견준다(빈 본문도 같다)
        let json_err = read_live_body(&iface, 401, "application/json", br#"{"error":"x"}"#, false);
        assert!(json_err.drift.passed && json_err.body == json!({ "error": "x" }) && json_err.text.is_none());
        assert!(read_live_body(&iface, 401, "", b"", false).drift.passed);
        // 리디렉트(302)는 빈 본문이든 글자 본문이든 필드를 견주지 않고 성공 상태가 아님을 알린다(필드 누락으로 안내하지 않음)
        for (raw, ct) in [(b"".as_slice(), ""), (b"Found. Redirecting to /login".as_slice(), "text/plain")] {
            let rep = read_live_body(&iface, 302, ct, raw, false).drift;
            assert!(rep.checked && !rep.passed && rep.missing_fields.is_empty() && rep.undeclared_fields.is_empty(), "{rep:?}");
            assert_eq!(rep.summary, "계약 불일치 감지: 성공 상태 코드가 아닌 HTTP 302 응답 (기대: 200)");
        }

        // 오류를 선언하지 않은 계약(errors=[])의 401·403 은 '선언된'으로 보지 않는다
        let mut bare = list_iface();
        bare["contract"]["errors"] = json!([]);
        // 로그인이 필요한 API(auth 가 public 이 아님): 확인 못 함(경고). 실호출이면 인증 머리글을 확인하라고 덧붙인다
        for (status, raw, ct) in [(401, b"Unauthorized".as_slice(), "text/plain"), (401, b"".as_slice(), ""), (401, br#"{"error":"x"}"#.as_slice(), "application/json")] {
            let rep = read_live_body(&bare, status, ct, raw, false).drift;
            assert!(!rep.checked && !rep.passed, "{rep:?}");
            assert_eq!(rep.summary, "계약에 선언하지 않은 인증 오류(401) · 인증 머리글(Authorization)을 확인하십시오");
        }
        let rep = read_live_body(&bare, 403, "", b"", false).drift;
        assert!(!rep.checked && !rep.passed, "{rep:?}");
        assert_eq!(rep.summary, "계약에 선언하지 않은 권한 오류(403) · 인증 머리글(Authorization)과 그 계정의 역할을 확인하십시오");
        // 계약 Mock(고객·회의용 보기에서도 보임)의 같은 판정에는 영어 머리글 이름을 붙이지 않는다
        let rep = analyze_contract_drift(&bare, 401, &json!({ "error": { "code": "AUTH_REQUIRED" } }));
        assert!(!rep.checked && !rep.passed && rep.summary == "계약에 선언하지 않은 인증 오류(401)", "{rep:?}");
        // 로그인 없이 쓰는 API(auth: public): 인증·권한 오류가 오면 실패
        let mut public = bare.clone();
        public["contract"]["auth"] = json!("public");
        for (status, what) in [(401, "인증 오류"), (403, "권한 오류")] {
            let rep = read_live_body(&public, status, "text/plain", b"Unauthorized", false).drift;
            assert!(rep.checked && !rep.passed, "{rep:?}");
            assert_eq!(rep.summary, format!("로그인 없이 쓰는 API 인데 {what}({status})가 돌아옴"));
        }
        // 선언하면 공개 API 여도 통과(글자로 적은 상태 번호도 같다)
        public["contract"]["errors"] = json!([{ "status": "401", "code": "AUTH_REQUIRED", "when": "토큰이 만료됐을 때" }]);
        let rep = read_live_body(&public, 401, "", b"", false).drift;
        assert!(rep.checked && rep.passed && rep.summary == "선언된 오류 상태 코드(401)와 일치함", "{rep:?}");
        // 401·403 이 아닌 선언하지 않은 오류는 지금처럼 실패
        let rep = read_live_body(&bare, 500, "application/json", br#"{"error":"x"}"#, false).drift;
        assert!(rep.checked && !rep.passed && rep.summary == "계약에 정의되지 않은 오류 상태 코드(500)가 반환됨", "{rep:?}");
        // 계약이 없는 API 의 401 은 계약이 아직 없다는 글 그대로(인증 머리글 덧말 없음)
        let rep = read_live_body(&json!({ "id": "IF-BK-01", "method": "GET", "path": "/x" }), 401, "", b"", false).drift;
        assert_eq!(rep.summary, "HTTP 401 응답 수신 (상세 response 계약이 아직 정의되지 않음)");
    }

    #[test]
    fn single_resource_contracts_compare_array_fields_by_name() {
        let make = |fields: Value| json!({ "id": "IF-T-02", "method": "GET", "path": "/t", "contract": { "response": fields } });
        let r = |n: &str, t: &str, req: bool| json!({ "name": n, "type": t, "required": req });
        let art = json!({ "slug": "how-to-train", "title": "How to train", "description": "d", "body": "b", "favoritesCount": 0 });
        let with = |extra: Value| {
            let mut a = art.clone();
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            a
        };
        // #1 RealWorld 단건 봉투: 계약의 tagList 를 tags 로 바꾸면 누락 + 미선언(다른 배열이 tagList 를 맡지 않음)
        let rw = make(json!([r("slug", "string", true), r("title", "string", true), r("tagList", "array", true)]));
        let rep = analyze_contract_drift(&rw, 200, &json!({ "article": with(json!({ "tags": ["dragons", "training"] })) }));
        assert!(!rep.passed && rep.missing_fields == ["tagList"] && rep.undeclared_fields.contains(&"tags".to_string()), "{rep:?}");
        let rep = analyze_contract_drift(&rw, 200, &with(json!({ "tags": ["dragons"] })));
        assert!(!rep.passed && rep.missing_fields == ["tagList"] && rep.undeclared_fields.contains(&"tags".to_string()), "{rep:?}");
        let rep = analyze_contract_drift(&rw, 200, &json!({ "article": with(json!({ "tagList": ["dragons"] })) }));
        assert!(rep.passed && rep.matched_fields == ["slug", "title", "tagList"], "{rep:?}");
        // #6 봉투 없이 tagList 대신 객체 배열 comments 만 있으면 누락
        let rep = analyze_contract_drift(&rw, 200, &with(json!({ "comments": [{ "id": 1, "body": "c" }] })));
        assert!(!rep.passed && rep.missing_fields == ["tagList"] && rep.undeclared_fields.contains(&"comments".to_string()), "{rep:?}");
        // #2 주문 상세: 계약 items 를 orderLines 로 바꾸면 누락 + 미선언(이름이 다른 객체 배열 하나를 목록으로 짐작하지 않음)
        let order = make(json!([r("orderId", "integer", true), r("items", "array", true), r("totalPrice", "integer", false)]));
        let rep = analyze_contract_drift(&order, 200, &json!({ "data": { "orderId": 1, "orderLines": [{ "sku": "A", "qty": 1 }], "totalPrice": 100 } }));
        assert!(!rep.passed && rep.missing_fields == ["items"] && rep.undeclared_fields == ["orderLines"], "{rep:?}");
        let rep = analyze_contract_drift(&order, 200, &json!({ "data": { "orderId": 1, "items": [{ "sku": "A", "qty": 1 }], "totalPrice": 100 } }));
        assert!(rep.passed && rep.undeclared_fields.is_empty(), "{rep:?}");
        // #4 목록만 적은 계약에 200 으로 온 오류 본문: 오류 본문의 배열이 items 를 맡지 않는다
        let only = make(json!([r("items", "array", true)]));
        let rep = analyze_contract_drift(&only, 200, &json!({ "error": { "code": "E", "details": [{ "field": "a" }] } }));
        assert!(!rep.passed && rep.missing_fields == ["items"], "{rep:?}");
        // #5 단건 봉투 옆의 최상위 객체 배열(links)이 봉투를 가리지 않는다
        let opt = make(json!([r("slug", "string", true), r("title", "string", true), r("tagList", "array", false)]));
        let rep = analyze_contract_drift(&opt, 200, &json!({ "data": { "slug": "s", "title": "t", "tagList": ["dragons"] }, "links": [{ "rel": "self", "href": "/x" }] }));
        assert!(rep.passed && rep.matched_fields == ["slug", "title", "tagList"] && rep.undeclared_fields == ["links"], "{rep:?}");
        // #3 예전 꼴 [item.email, token]: 봉투 안 객체 배열(permissions)은 목록이 아니다
        let legacy = make(json!([r("item.email", "email", true), r("token", "string", true)]));
        let rep = analyze_contract_drift(&legacy, 200, &json!({ "user": { "email": "user1@demo.example", "token": "t", "permissions": [{ "code": "READ" }] } }));
        assert!(rep.passed && rep.undeclared_fields == ["permissions"], "{rep:?}");
        // #7 (판정 7 변형) 예전 꼴 + 최상위 객체 배열 roles: 원소에 item.* 키가 없는 배열은 목록이 아니다
        let rep = analyze_contract_drift(&legacy, 200, &json!({ "user": { "email": "user1@demo.example", "token": "t" }, "roles": [{ "id": 1, "name": "ADMIN" }] }));
        assert!(rep.passed && rep.undeclared_fields == ["roles"], "{rep:?}");
        // #8 (판정 7 변형) 목록 계약 + 봉투 안 목록 + 최상위 객체 배열 links: 봉투 안 목록을 고른다
        let rep = analyze_contract_drift(&items_iface(), 200, &json!({ "data": { "items": [{ "id": "P-1", "title": "t" }], "totalCount": 1 }, "links": [{ "rel": "self", "href": "/x" }] }));
        assert!(rep.passed && rep.matched_fields == ["items", "totalCount", "item.id", "item.title"] && rep.undeclared_fields == ["links"], "{rep:?}");
        // 예전 꼴 + 글자 목록(string[]) roles: 글자 목록은 원소 필드를 담는 목록이 아니다(Mock 과 같은 규칙)
        let roles = make(json!([r("item.email", "email", true), r("token", "string", true), r("roles", "string[]", true)]));
        let rep = analyze_contract_drift(&roles, 200, &json!({ "token": "t", "email": "user1@demo.example", "roles": ["a"] }));
        assert!(rep.passed && rep.undeclared_fields.is_empty(), "{rep:?}");
    }

    #[test]
    fn envelopes_and_renamed_lists_are_found_apart_from_the_list_search() {
        let make = |fields: Value| json!({ "id": "IF-T-03", "method": "GET", "path": "/t", "contract": { "response": fields } });
        let r = |n: &str, t: &str, req: bool| json!({ "name": n, "type": t, "required": req });
        let rows = json!([{ "id": 1, "title": "t1" }, { "id": 2, "title": "t2" }]);
        // ① 흔한 봉투 키가 아닌 이름으로 싸고 옆에 다른 값을 둔 응답: 목록 계약이 아니어도 계약 필드가 든 하나뿐인 객체를 봉투로 본다
        let spring = make(json!([r("content", "array", true), r("totalElements", "integer", true), r("totalPages", "integer", false)]));
        let rep = analyze_contract_drift(&spring, 200, &json!({ "success": true, "response": { "content": rows, "totalElements": 2, "totalPages": 1 }, "error": null }));
        assert!(rep.passed && rep.missing_fields.is_empty() && rep.undeclared_fields == ["success", "error"], "{rep:?}");
        let article = make(json!([r("slug", "string", true), r("title", "string", true), r("tagList", "array", false)]));
        let rep = analyze_contract_drift(&article, 200, &json!({ "success": true, "response": { "slug": "s", "title": "t", "tagList": ["a"] }, "error": null }));
        assert!(rep.passed && rep.matched_fields == ["slug", "title", "tagList"] && rep.undeclared_fields == ["success", "error"], "{rep:?}");
        let drf = make(json!([r("count", "integer", true), r("next", "string", false), r("results", "array", true)]));
        let rep = analyze_contract_drift(&drf, 200, &json!({ "resultCode": "00", "resultMsg": "OK", "body": { "count": 2, "next": null, "results": rows } }));
        assert!(rep.passed && rep.missing_fields.is_empty() && rep.undeclared_fields == ["resultCode", "resultMsg"], "{rep:?}");
        // 봉투 안에 계약 필드가 없으면 봉투로 보지 않는다(누락은 누락)
        let rep = analyze_contract_drift(&article, 200, &json!({ "success": true, "response": { "id": 1 }, "error": null }));
        assert!(!rep.passed && rep.missing_fields == ["slug", "title"], "{rep:?}");
        // 200 으로 온 오류 본문: 하나뿐인 객체가 오류 봉투(error·exception)이면 그 안의 message·code 가 계약 필드를 맡지 않는다(누락은 누락)
        let message = make(json!([r("message", "string", true)]));
        let code_message = make(json!([r("code", "string", true), r("message", "string", true)]));
        let rep = analyze_contract_drift(&message, 200, &json!({ "success": false, "response": null, "error": { "status": 403, "message": "권한이 없습니다" } }));
        assert!(!rep.passed && rep.missing_fields == ["message"] && rep.undeclared_fields == ["success", "response", "error"], "{rep:?}");
        let rep = analyze_contract_drift(&code_message, 200, &json!({ "data": null, "error": { "code": "E500", "message": "서버 오류" } }));
        assert!(!rep.passed && rep.missing_fields == ["code", "message"] && rep.undeclared_fields == ["data", "error"], "{rep:?}");
        let rep = analyze_contract_drift(&message, 200, &json!({ "result": "FAIL", "exception": { "message": "NullPointerException" } }));
        assert!(!rep.passed && rep.missing_fields == ["message"], "{rep:?}");
        // 본문이 실패를 알리면(success: false) 오류 키가 아닌 하나뿐인 객체도 봉투로 보지 않는다
        let rep = analyze_contract_drift(&message, 200, &json!({ "success": false, "response": { "message": "권한이 없습니다" }, "error": null }));
        assert!(!rep.passed && rep.missing_fields == ["message"], "{rep:?}");
        // 대조: 오류 본문이 계약 필드를 최상위에 두면 그대로 견준다(오류 봉투를 거르는 규칙이 최상위 필드를 막지 않음)
        let rep = analyze_contract_drift(&code_message, 200, &json!({ "code": "E500", "message": "서버 오류" }));
        assert!(rep.passed && rep.matched_fields == ["code", "message"], "{rep:?}");

        // ② 원소 필드 없는 목록 계약(템플릿 IF-EX-01)에 목록 이름이 LIST_KEYS 밖인 응답: 원소가 객체인 배열 하나를 items 로 보고 알린다
        let tpl = list_iface();
        let rep = analyze_contract_drift(&tpl, 200, &json!({ "notices": rows, "totalCount": 2 }));
        assert!(rep.passed && rep.matched_fields == ["items", "totalCount"] && rep.undeclared_fields.is_empty(), "{rep:?}");
        assert_eq!(rep.summary, "계약 일치 통과 (HTTP 200 · 검증 필드 2개 일치) · 목록 이름이 다름: notices 를 items 로 봄 · 목록 원소 필드는 계약에 없어 비교하지 않음");
        for body in [json!({ "notices": rows, "noticesCount": 2 }), json!({ "announcements": rows, "total": 2 }), json!({ "notices": [], "totalCount": 0 }), json!({ "code": "0000", "message": "성공", "data": { "notices": rows, "totalCount": 2 } })] {
            let rep = analyze_contract_drift(&tpl, 200, &body);
            assert!(rep.passed && rep.missing_fields.is_empty(), "{body}: {rep:?}");
            assert!(rep.summary.contains("목록 이름이 다름: ") && rep.summary.contains(" 를 items 로 봄"), "{body}: {}", rep.summary);
        }
        // ISOS 꼴 [items] 만 적은 계약 + 다른 이름의 목록
        let only_items = make(json!([r("items", "array", true)]));
        assert!(analyze_contract_drift(&only_items, 200, &json!({ "practitioners": rows })).passed);
        // 흔한 목록 키(articles)로 왔을 때도 어느 것을 목록으로 봤는지 알린다
        let rep = analyze_contract_drift(&tpl, 200, &json!({ "articles": rows, "articlesCount": 2 }));
        assert!(rep.passed && rep.summary.contains("목록 이름이 다름: articles 를 items 로 봄"), "{rep:?}");
        // 짐작하지 않는 것: 단건 응답(목록·건수·이어 받기가 아닌 계약 필드가 함께 든 객체. 봉투가 없어도), 원소가 객체인 배열이 둘, 오류 봉투 안
        let order = make(json!([r("orderId", "integer", true), r("items", "array", true), r("totalPrice", "integer", false)]));
        let rep = analyze_contract_drift(&order, 200, &json!({ "orderId": 1, "orderLines": [{ "sku": "A", "qty": 1 }], "totalPrice": 100 }));
        assert!(!rep.passed && rep.missing_fields == ["items"] && rep.undeclared_fields == ["orderLines"], "{rep:?}");
        let rep = analyze_contract_drift(&tpl, 200, &json!({ "notices": rows, "banners": [{ "id": "B-1" }], "totalCount": 2 }));
        assert!(!rep.passed && rep.missing_fields == ["items"], "{rep:?}");
        let rep = analyze_contract_drift(&only_items, 200, &json!({ "error": { "code": "E", "details": [{ "field": "a" }] } }));
        assert!(!rep.passed && rep.missing_fields == ["items"], "{rep:?}");
        let rep = analyze_contract_drift(&tpl, 200, &json!({ "errors": { "details": [{ "field": "a" }] }, "totalCount": 0 }));
        assert!(!rep.passed && rep.missing_fields == ["items"], "{rep:?}");
        // 200 으로 온 오류 본문의 오류 배열(최상위 errors·error, 평평한 오류 본문의 details, 봉투 안 errors 등)은 items 를 맡지 않는다
        for (contract, body) in [
            (&only_items, json!({ "errors": [{ "field": "keyword", "message": "검색어가 짧습니다" }] })),
            (&tpl, json!({ "errors": [{ "code": "INVALID_CURSOR" }], "totalCount": 0 })),
            (&only_items, json!({ "code": "E400", "message": "잘못된 요청", "details": [{ "field": "a" }] })),
            (&only_items, json!({ "error": [{ "code": "E" }] })),
            (&only_items, json!({ "data": { "errors": [{ "field": "a" }] } })),
            (&only_items, json!({ "fieldErrors": [{ "field": "a", "reason": "짧음" }] })),
            (&only_items, json!({ "violations": [{ "field": "a" }] })),
            (&only_items, json!({ "type": "about:blank", "title": "Bad Request", "status": 400, "invalidParams": [{ "name": "a" }] })),
            // 이름이 오류가 아니어도 코드·메시지 옆의 배열, 실패를 알리는 본문의 배열은 짐작하지 않는다
            (&only_items, json!({ "code": "E400", "message": "잘못된 요청", "fields": [{ "name": "a" }] })),
            (&only_items, json!({ "success": false, "notices": [] })),
            (&tpl, json!({ "error": { "code": "E" }, "data": { "notices": rows, "totalCount": 2 } })),
        ] {
            let rep = analyze_contract_drift(contract, 200, &body);
            assert!(!rep.passed && rep.missing_fields.contains(&"items".to_string()), "{body}: {rep:?}");
            assert!(!rep.summary.contains("목록 이름이 다름"), "{body}: {}", rep.summary);
        }
        // 미선언 목록에서도 오류 배열을 빼지 않는다(불일치 코멘트에 그대로 보임)
        let rep = analyze_contract_drift(&only_items, 200, &json!({ "errors": [{ "field": "keyword" }] }));
        assert_eq!(rep.undeclared_fields, ["errors"], "{rep:?}");
        // 대조: 빈 오류 배열(errors: [])이나 null 오류 옆의 목록은 그대로 짐작한다
        let rep = analyze_contract_drift(&tpl, 200, &json!({ "notices": rows, "errors": [], "totalCount": 2 }));
        assert!(rep.passed && rep.summary.contains("목록 이름이 다름: notices 를 items 로 봄"), "{rep:?}");
        let rep = analyze_contract_drift(&only_items, 200, &json!({ "success": true, "response": { "notices": rows }, "error": null }));
        assert!(rep.passed && rep.summary.contains("목록 이름이 다름: notices 를 items 로 봄") && rep.undeclared_fields == ["success", "error"], "{rep:?}");
        // 대조: 코드·상태가 성공을 뜻하는 평평한 본문(국내 SI·공공 API 꼴)의 목록은 그대로 짐작한다(코드·메시지가 있다고 오류 본문으로 보지 않음)
        for (contract, body) in [
            (&only_items, json!({ "code": "0000", "message": "정상 처리", "notices": rows })),
            (&tpl, json!({ "resultCode": "00", "resultMsg": "OK", "notices": rows, "totalCount": 2 })),
            (&only_items, json!({ "status": 200, "message": "success", "notices": rows })),
            (&only_items, json!({ "code": "SUCCESS", "message": "", "notices": rows })),
            (&only_items, json!({ "error": 0, "msg": "ok", "notices": rows })),
        ] {
            let rep = analyze_contract_drift(contract, 200, &body);
            assert!(rep.passed && rep.missing_fields.is_empty() && rep.summary.contains("목록 이름이 다름: notices 를 items 로 봄"), "{body}: {rep:?}");
        }
        // 코드·상태가 오류를 뜻하면(숫자 4xx·5xx, 성공이 아닌 코드 글, error 가 0 이 아님) 짐작하지 않는다
        for body in [
            json!({ "code": 400, "message": "잘못된 요청", "fields": [{ "name": "a" }] }),
            json!({ "resultCode": "99", "resultMsg": "ERROR", "notices": rows }),
            json!({ "status": 500, "message": "서버 오류", "notices": rows }),
            json!({ "error": 1, "msg": "fail", "notices": rows }),
        ] {
            let rep = analyze_contract_drift(&only_items, 200, &body);
            assert!(!rep.passed && rep.missing_fields == ["items"] && !rep.summary.contains("목록 이름이 다름"), "{body}: {rep:?}");
        }

        // ③ 목록 계약이 아니어도(목록을 찾지 못함) 계약의 배열 필드 이름으로 <이름>Count 별칭을 받는다
        let articles = make(json!([r("articles", "array", true), r("totalCount", "integer", true)]));
        let rep = analyze_contract_drift(&articles, 200, &json!({ "articles": rows, "articlesCount": 2 }));
        assert!(rep.passed && rep.matched_fields == ["articles", "totalCount"] && rep.undeclared_fields.is_empty(), "{rep:?}");
        // 별칭도 정수일 때만
        let rep = analyze_contract_drift(&articles, 200, &json!({ "articles": rows, "articlesCount": "2" }));
        assert!(!rep.passed && rep.missing_fields == ["totalCount"], "{rep:?}");
    }

    #[test]
    fn words_split_names_and_codes_for_the_error_judgement() {
        let w = |t: &str| words(t);
        assert_eq!(w("fieldErrors"), ["field", "errors"]);
        assert_eq!(w("error_list"), ["error", "list"]);
        assert_eq!(w("COMMON400"), ["common", "400"]);
        assert_eq!(w("HTTPStatus"), ["http", "status"]);
        assert_eq!(w("INFO-000"), ["info", "000"]);
        assert_eq!(w("defaults"), ["defaults"]);
        assert!(w("").is_empty() && w(" - ").is_empty());
        // 결과 코드 값: 성공·실패·모름
        for (v, want) in [
            (json!("0000"), Outcome::Success),
            (json!("COMMON200"), Outcome::Success),
            (json!("S0000"), Outcome::Success),
            (json!("SUCCESS_0000"), Outcome::Success),
            (json!("INFO-000"), Outcome::Success),
            (json!(200), Outcome::Success),
            (json!(null), Outcome::Success),
            (json!("NO_ERROR"), Outcome::Unknown),
            (json!(1000), Outcome::Unknown),
            (json!(20000), Outcome::Unknown),
            (json!("S"), Outcome::Unknown),
            (json!("EVENT"), Outcome::Unknown),
            (json!("99"), Outcome::Unknown),
            (json!("E400"), Outcome::Failure),
            (json!("ERR_001"), Outcome::Failure),
            (json!("COMMON400"), Outcome::Failure),
            (json!("MEMBER4001"), Outcome::Failure),
            (json!("INVALID_CURSOR"), Outcome::Failure),
            (json!("NOT_FOUND"), Outcome::Failure),
            (json!(400), Outcome::Failure),
            (json!(40013), Outcome::Failure),
            (json!(-1), Outcome::Failure),
        ] {
            assert_eq!(code_outcome(&v), want, "{v}");
        }
        // 업무 상태는 실패가 아니고, 숫자·실패 글만 실패
        assert_eq!(status_outcome(&json!("ACTIVE")), Outcome::Unknown);
        assert_eq!(status_outcome(&json!("PUBLISHED")), Outcome::Unknown);
        assert_eq!(status_outcome(&json!("EXPIRED")), Outcome::Unknown);
        assert_eq!(status_outcome(&json!("DENIED")), Outcome::Unknown);
        assert_eq!(status_outcome(&json!("NO_ERROR")), Outcome::Unknown);
        assert_eq!(status_outcome(&json!("FAILED")), Outcome::Failure);
        assert_eq!(status_outcome(&json!("error")), Outcome::Failure);
        assert_eq!(status_outcome(&json!("500")), Outcome::Failure);
        // 오류 키 값의 '오류 없음'
        for v in [json!(null), json!(false), json!(0), json!("0"), json!("0000"), json!(""), json!("NONE"), json!([]), json!({}), json!({ "code": 0, "message": "OK" })] {
            assert!(no_error(&v), "{v}");
        }
        for v in [json!(1), json!("invalid_auth"), json!(true), json!([{ "code": "E" }]), json!({ "code": "E" }), json!({ "message": "x" }), json!({ "status": 403 })] {
            assert!(!no_error(&v), "{v}");
        }
    }

    #[test]
    fn business_codes_names_and_states_do_not_stop_the_renamed_list() {
        let make = |fields: Value| json!({ "id": "IF-T-04", "method": "GET", "path": "/t", "contract": { "response": fields } });
        let r = |n: &str, t: &str, req: bool| json!({ "name": n, "type": t, "required": req });
        let rows = json!([{ "id": 1, "title": "t1" }, { "id": 2, "title": "t2" }]);
        let tpl = list_iface();
        let only_items = make(json!([r("items", "array", true)]));
        let guessed = |contract: &Value, body: Value, list: &str| {
            let rep = analyze_contract_drift(contract, 200, &body);
            assert!(rep.passed && rep.missing_fields.is_empty(), "{body}: {rep:?}");
            assert!(rep.summary.contains(&format!("목록 이름이 다름: {list} 를 items 로 봄")), "{body}: {}", rep.summary);
            rep
        };
        // ① 성공을 밝힌 공통 응답(isSuccess·success: true)과 성공·모르는 결과 코드(COMMON200, 1000, S0000, INFO-000, 20000, "S", SUCCESS_0000)의 목록은 짐작한다
        let rep = guessed(&only_items, json!({ "isSuccess": true, "code": "COMMON200", "message": "성공입니다.", "result": rows }), "result");
        assert_eq!(rep.undeclared_fields, ["isSuccess", "code", "message"]);
        guessed(&only_items, json!({ "isSuccess": true, "code": 1000, "message": "요청에 성공하였습니다.", "result": rows }), "result");
        guessed(&tpl, json!({ "isSuccess": true, "code": 1000, "message": "요청에 성공하였습니다.", "result": rows, "totalCount": 2 }), "result");
        guessed(&only_items, json!({ "success": true, "code": "S000", "message": "성공", "notices": rows }), "notices");
        guessed(&only_items, json!({ "code": 1, "msg": "success", "notices": rows }), "notices");
        guessed(&tpl, json!({ "resultCode": "S0000", "resultMessage": "성공", "notices": rows, "totalCount": 2 }), "notices");
        guessed(&only_items, json!({ "code": "INFO-000", "message": "정상 처리되었습니다.", "notices": rows }), "notices");
        guessed(&only_items, json!({ "code": 20000, "message": "success", "notices": rows }), "notices");
        guessed(&only_items, json!({ "returnCode": "S", "returnMessage": "정상", "noticeList": rows }), "noticeList");
        guessed(&tpl, json!({ "data": { "code": "COMMON200", "message": "성공", "notices": rows, "totalCount": 2 } }), "notices");
        guessed(&only_items, json!({ "status": "OK", "statusCode": "SUCCESS_0000", "message": "정상", "notices": rows }), "notices");
        // ② 이름 끝이 code·message 인 업무 필드(regionCode, categoryCode, roomCode, inviteCode, emptyMessage, lastMessage, welcomeMessage)와 업무 상태(ACTIVE, PUBLISHED)는 결과 코드·메시지가 아니다
        guessed(&tpl, json!({ "resultCode": "00", "resultMsg": "OK", "regionCode": "11", "notices": rows, "totalCount": 2 }), "notices");
        guessed(&tpl, json!({ "categoryCode": "EVENT", "emptyMessage": "등록된 공지가 없습니다", "notices": rows, "totalCount": 2 }), "notices");
        guessed(&only_items, json!({ "status": "ACTIVE", "message": "모집 중", "members": [{ "id": "M1" }] }), "members");
        guessed(&only_items, json!({ "resultCode": "0000", "resultMessage": "성공", "errorCode": "NONE", "notices": rows }), "notices");
        guessed(&only_items, json!({ "status": "PUBLISHED", "detail": "게시판 설명", "posts": rows }), "posts");
        guessed(&only_items, json!({ "status": "EXPIRED", "message": "만료된 쿠폰", "coupons": [{ "id": "C1" }] }), "coupons");
        guessed(&only_items, json!({ "roomCode": "R-1", "lastMessage": "안녕하세요", "messages": [{ "id": 1, "text": "안녕하세요" }] }), "messages");
        guessed(&tpl, json!({ "inviteCode": "AB12CD", "welcomeMessage": "환영합니다", "members": [{ "id": "M1" }], "totalCount": 1 }), "members");
        // ③ 오류 낱말이 이름 안에만 있거나(defaults 의 fault) 끝 낱말이 아닌 업무 목록(errorCodes, errorLogs), 원소가 업무 레코드인 exceptions·violations·details 는 짐작한다
        guessed(&only_items, json!({ "defaults": [{ "key": "theme", "value": "dark" }] }), "defaults");
        guessed(&tpl, json!({ "defaultTemplates": [{ "id": "T1", "name": "기본 공지" }], "totalCount": 1 }), "defaultTemplates");
        guessed(&only_items, json!({ "errorLogs": [{ "id": "L1", "at": "2026-11-29T09:00:00Z" }] }), "errorLogs");
        guessed(&tpl, json!({ "errorCodes": [{ "code": "E401", "message": "로그인이 필요합니다" }], "totalCount": 1 }), "errorCodes");
        guessed(&tpl, json!({ "exceptions": [{ "date": "2026-12-25", "reason": "성탄절" }], "totalCount": 1 }), "exceptions");
        guessed(&tpl, json!({ "violations": [{ "id": "V1", "place": "정문" }], "totalCount": 1 }), "violations");
        guessed(&only_items, json!({ "details": [{ "productId": "P1", "qty": 1 }] }), "details");
        // ④ 업무 값인 status·result·ok(실패한 작업 목록, 검사·점검 결과)와 '오류 없음'을 뜻하는 error 값('0', { code: 0 })은 짐작을 막지 않는다
        guessed(&tpl, json!({ "status": "failed", "jobs": [{ "jobId": "J1" }], "totalCount": 1 }), "jobs");
        guessed(&tpl, json!({ "data": { "status": "FAILED", "jobs": [{ "jobId": "J1" }], "totalCount": 1 } }), "jobs");
        guessed(&tpl, json!({ "result": "FAIL", "checks": [{ "id": "CK1", "ok": false }], "totalCount": 1 }), "checks");
        guessed(&tpl, json!({ "ok": false, "checks": [{ "id": "CK1", "passed": false }], "totalCount": 1 }), "checks");
        guessed(&tpl, json!({ "status": "error", "logs": [{ "id": "L1", "level": "error" }], "totalCount": 1 }), "logs");
        guessed(&only_items, json!({ "error": "0", "msg": "ok", "notices": rows }), "notices");
        guessed(&tpl, json!({ "error": { "code": 0, "message": "OK" }, "data": { "notices": rows, "totalCount": 2 } }), "notices");
        // 단건: 실패를 알리는 값 옆의 하나뿐인 객체가 업무 계약 필드(paymentId, jobId, couponId, id)를 맡으면 봉투로 본다(오류 키 이름의 단건 자원 exception 도)
        let single = |fields: Value, body: Value, undeclared: &[&str]| {
            let rep = analyze_contract_drift(&make(fields), 200, &body);
            assert!(rep.passed && rep.missing_fields.is_empty() && rep.undeclared_fields == undeclared, "{body}: {rep:?}");
        };
        single(json!([r("paymentId", "string", true), r("amount", "integer", true)]), json!({ "status": "FAILED", "payment": { "paymentId": "P1", "amount": 1000, "failReason": "잔액 부족" } }), &["status", "failReason"]);
        single(json!([r("jobId", "string", true), r("startedAt", "string", true)]), json!({ "status": "failed", "job": { "jobId": "J1", "startedAt": "2026-11-29T09:00:00Z" } }), &["status"]);
        single(json!([r("couponId", "string", true), r("discount", "integer", true)]), json!({ "success": false, "coupon": { "couponId": "C1", "discount": 1000 } }), &["success"]);
        single(json!([r("message", "string", true)]), json!({ "error": "0", "body": { "message": "안녕하세요" } }), &["error"]);
        single(
            json!([r("id", "integer", true), r("type", "string", true), r("message", "string", true)]),
            json!({ "exception": { "id": 1, "type": "NullPointerException", "message": "x is null" }, "occurrences": 12 }),
            &["occurrences"],
        );

        // 대조: 오류 본문은 지금처럼 짐작하지 않고, 짐작하지 않은 까닭을 요약에 알린다
        let withheld = |contract: &Value, body: Value, phrase: &str| {
            let rep = analyze_contract_drift(contract, 200, &body);
            assert!(!rep.passed && rep.missing_fields.contains(&"items".to_string()) && !rep.summary.contains("목록 이름이 다름"), "{body}: {rep:?}");
            assert!(rep.summary.ends_with(phrase), "{body}: {}", rep.summary);
        };
        withheld(&only_items, json!({ "code": "E400", "message": "잘못된 요청", "fields": [{ "name": "a" }] }), " · 오류를 알리는 응답(code: E400)으로 보아 fields 를 items 로 보지 않음");
        withheld(&only_items, json!({ "isSuccess": false, "code": "COMMON400", "message": "잘못된 요청입니다.", "result": [] }), " · 오류를 알리는 응답(isSuccess: false)으로 보아 result 를 items 로 보지 않음");
        withheld(&only_items, json!({ "code": "COMMON400", "message": "잘못된 요청입니다.", "result": [] }), " · 오류를 알리는 응답(code: COMMON400)으로 보아 result 를 items 로 보지 않음");
        withheld(&only_items, json!({ "resultCode": "99", "resultMsg": "ERROR", "notices": rows }), " · 오류를 알리는 응답(resultCode: 99, resultMsg: ERROR)으로 보아 notices 를 items 로 보지 않음");
        withheld(&only_items, json!({ "errcode": 40013, "errmsg": "invalid appid", "item": [] }), " · 오류를 알리는 응답(errcode: 40013)으로 보아 item 를 items 로 보지 않음");
        withheld(&only_items, json!({ "ok": false, "error": "invalid_auth", "channels": [] }), " · 오류를 알리는 응답(error: invalid_auth)으로 보아 channels 를 items 로 보지 않음");
        withheld(&only_items, json!({ "status": "error", "message": "DB 연결 실패", "logs": [] }), " · 오류를 알리는 응답(status: error)으로 보아 logs 를 items 로 보지 않음");
        withheld(&tpl, json!({ "error": { "code": "E" }, "data": { "notices": rows, "totalCount": 2 } }), " · 오류를 알리는 응답(error: {…})으로 보아 notices 를 items 로 보지 않음");
        // 오류 목록의 이름(끝 낱말이 error(s), 그릇 낱말 앞이 error, invalid)과 오류 항목으로만 된 exceptions·violations·details 는 후보가 아니다(까닭 없이 누락)
        for body in [
            json!({ "Errors": [{ "field": "a" }] }),
            json!({ "error_list": [{ "code": "E1" }] }),
            json!({ "errorDetails": [{ "field": "a", "message": "짧음" }] }),
            json!({ "errorMessages": [{ "field": "a", "message": "짧음" }] }),
            json!({ "validationErrors": [{ "field": "a" }] }),
            json!({ "exceptions": [{ "message": "x is null" }] }),
            json!({ "violations": [{ "propertyPath": "a", "message": "짧음" }] }),
            json!({ "details": [{ "field": "a", "reason": "짧음" }] }),
        ] {
            let rep = analyze_contract_drift(&only_items, 200, &body);
            assert!(!rep.passed && rep.missing_fields == ["items"] && !rep.summary.contains("목록 이름이 다름") && !rep.summary.contains("오류를 알리는 응답"), "{body}: {rep:?}");
        }
        // 오류 봉투가 오류를 설명하는 필드(message·code)만 맡거나 실패를 알리는 본문의 객체가 그런 필드만 맡으면 봉투로 보지 않는다(누락은 누락)
        let message = make(json!([r("message", "string", true)]));
        for body in [
            json!({ "success": false, "data": null, "error": { "code": "AUTH", "message": "권한이 없습니다" } }),
            json!({ "success": false, "response": { "message": "권한이 없습니다" }, "error": null }),
            json!({ "result": "FAIL", "exception": { "message": "NullPointerException" } }),
        ] {
            let rep = analyze_contract_drift(&message, 200, &body);
            assert!(!rep.passed && rep.missing_fields == ["message"], "{body}: {rep:?}");
        }
    }

    #[test]
    fn mock_responses_follow_the_declared_types_of_hand_written_contracts() {
        let shapes = [
            ("results:list + item.id", json!([{ "name": "results", "type": "list", "required": true }, { "name": "item.id", "type": "string", "required": true }])),
            ("comments:integer", json!([{ "name": "id", "type": "string", "required": true }, { "name": "comments", "type": "integer", "required": true }])),
            ("item.* + token", json!([{ "name": "item.email", "type": "email", "required": true }, { "name": "token", "type": "string", "required": true }])),
            ("string[]", json!([{ "name": "tags", "type": "string[]", "required": true }, { "name": "totalCount", "type": "integer", "required": true }])),
            ("tags + items + item.id", json!([{ "name": "tags", "type": "array" }, { "name": "items", "type": "array", "required": true }, { "name": "item.id", "type": "string", "required": true }])),
            ("item.* + token + roles:string[]", json!([{ "name": "item.email", "type": "email", "required": true }, { "name": "token", "type": "string", "required": true }, { "name": "roles", "type": "string[]", "required": true }])),
            // 손으로 쓴 타입 글자의 앞뒤 빈칸·대문자: Mock 과 진단이 같은 타입으로 본다
            ("item.* + token + roles:' string[] '", json!([{ "name": "item.email", "type": "email", "required": true }, { "name": "token", "type": "string", "required": true }, { "name": "roles", "type": " string[] ", "required": true }])),
            ("tags:' String[] ' + items:' Array ' + item.id", json!([{ "name": "tags", "type": " String[] ", "required": true }, { "name": "items", "type": " Array ", "required": true }, { "name": "item.id", "type": "string", "required": true }])),
        ];
        for (name, response) in shapes {
            let iface = json!({ "id": "IF-T-01", "name": "시험", "method": "GET", "path": "/t", "contract": { "response": response } });
            let samples = build_interface_samples(&iface, &[], &[]);
            for scenario in ["ok", "empty"] {
                let picked = &samples["responses"][scenario];
                let rep = analyze_contract_drift(&iface, picked["status"].as_u64().unwrap() as u16, &picked["body"]);
                assert!(rep.passed, "{name} {scenario}: {rep:?} {}", picked["body"]);
                assert!(rep.undeclared_fields.is_empty(), "{name} {scenario}: {:?} {}", rep.undeclared_fields, picked["body"]);
            }
            // 빈 데이터의 배열은 null 이 아니라 빈 목록
            for f in list(&iface["contract"], "response").iter().filter(|f| is_array_type(s(f, "type"))) {
                assert_eq!(samples["responses"]["empty"]["body"][s(f, "name")], json!([]), "{name}");
            }
        }
        // 글자 목록은 글자를, 이름이 comments 여도 integer 면 수를 둔다
        let iface = json!({ "method": "GET", "path": "/t", "contract": { "response": [{ "name": "tags", "type": "string[]" }, { "name": "comments", "type": "integer" }] } });
        let ok = &build_interface_samples(&iface, &[], &[])["responses"]["ok"]["body"];
        assert!(ok["tags"].as_array().unwrap().iter().all(Value::is_string), "{ok}");
        assert!(ok["comments"].is_i64(), "{ok}");
        // 빈칸이 붙은 ' string[] ' 도 글자 목록: 원소 필드(item.email)를 담지 않는다
        let iface = json!({ "method": "GET", "path": "/t", "contract": { "response": [{ "name": "item.email", "type": "email" }, { "name": "roles", "type": " string[] " }] } });
        let ok = &build_interface_samples(&iface, &[], &[])["responses"]["ok"]["body"];
        assert!(ok["roles"].as_array().unwrap().iter().all(Value::is_string), "{ok}");
        assert!(ok["email"].is_string(), "{ok}");
        assert_eq!((contract_type(" String[] "), is_text_list_type("\tstring[] "), is_array_type(" LIST ")), ("string[]".to_string(), true, true));
    }

    /// 세션 기록 폴더 하나를 둔 검토 저장소(내부용 보기가 있는 설계 작업자)
    fn review_store(name: &str) -> (std::path::PathBuf, Rv) {
        let root = std::env::temp_dir().join(format!("feedev-basis-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/sessions")).unwrap();
        let rv = Rv {
            root: root.clone(),
            store: root.join("data"),
            repo_data: None,
            internal: true,
            manage: true,
            moderate: true,
            write: true,
            login: "dev@test.example".into(),
            name: "시험 개발자".into(),
            settings: Default::default(),
        };
        let session = |id: &str, status: &str| json!({
            "id": id, "title": "백엔드 API 협의 1차", "date": "2026-11-28", "attendees": "", "owner": "시험 담당", "versionId": "v0.1", "status": status,
            "createdAt": "2026-11-28T00:00:00.000Z", "sharedAt": null, "seq": 3, "log": [],
            "comments": [
                { "id": "C-001", "target": { "type": "interface", "id": "IF-EX-01" }, "kind": "의견", "speaker": "고객", "internal": false, "text": "건수도 보여 주기를 원함" },
                { "id": "C-002", "target": { "type": "interface", "id": "IF-EX-01" }, "kind": "의견", "speaker": "우리", "internal": true, "text": "내부 메모: 원가 문제로 미룸" },
                { "id": "C-003", "target": { "type": "interface", "id": "IF-EX-01" }, "kind": "합의", "speaker": "우리", "text": "응답에 건수를 넣기로 함" },
                { "id": "C-004", "target": { "type": "interface", "id": "IF-EX-01" }, "kind": "의견", "speaker": "고객", "include": false, "text": "검토 후 철회" }
            ]
        });
        // 근거는 확정본에서만: 01 은 확정해 공유한 세션, 02 는 폐기, 03 은 아직 확정 전(진행 중)
        fs::write(root.join("data/sessions/S-20261128-01.json"), session("S-20261128-01", "shared").to_string()).unwrap();
        fs::write(root.join("data/sessions/S-20261128-03.json"), session("S-20261128-03", "open").to_string()).unwrap();
        fs::write(root.join("data/sessions/S-20261128-02.json"), session("S-20261128-02", "discarded").to_string()).unwrap();
        (root, rv)
    }

    #[test]
    fn basis_is_resolved_from_the_session_record_not_from_the_client() {
        let (root, rv) = review_store("resolve");
        let policy = check::CheckPolicy::default();
        let pick = |v: Value| resolve_basis(&rv, Some(&v), &policy);
        // 이름(label)은 클라이언트가 보낸 글(코멘트 본문)을 버리고 세션 이름·일자·발언자로 만든다
        let got = pick(json!({ "session": "S-20261128-01", "comment": "C-001", "label": "내부 메모: 아무 글" })).unwrap();
        assert_eq!(got, Some(json!({ "session": "S-20261128-01", "comment": "C-001", "label": "백엔드 API 협의 1차(2026-11-28) 발주처 의견" })));
        let ours = pick(json!({ "session": "S-20261128-01", "comment": "C-003" })).unwrap().unwrap();
        assert_eq!(ours["label"], "백엔드 API 협의 1차(2026-11-28) 우리 의견");
        // 내부 메모 코멘트는 근거가 되지 않는다(고객 원본에 그 글이 들어가지 않게)
        let err = pick(json!({ "session": "S-20261128-01", "comment": "C-002" })).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(err.message.contains("내부 메모"), "{}", err.message);
        // 확정 전(진행 중) 세션의 코멘트와 공유에서 뺀 코멘트는 근거가 되지 않는다(작업 입력은 확정본뿐)
        let err = pick(json!({ "session": "S-20261128-03", "comment": "C-001" })).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(err.message.contains("확정 전"), "{}", err.message);
        let err = pick(json!({ "session": "S-20261128-01", "comment": "C-004" })).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(err.message.contains("공유에서 뺀 코멘트(C-004)"), "{}", err.message);
        // 없는 세션·코멘트, 폐기한 세션, 반쪽 근거는 400
        for bad in [
            json!({ "session": "S-29991231-99", "comment": "C-999" }),
            json!({ "session": "S-20261128-01", "comment": "C-999" }),
            json!({ "session": "../x", "comment": "C-001" }),
            json!({ "session": "S-20261128-02", "comment": "C-001" }),
            json!({ "session": "S-20261128-01" }),
            json!("S-20261128-01"),
        ] {
            assert_eq!(pick(bad.clone()).unwrap_err().status, StatusCode::BAD_REQUEST, "{bad}");
        }
        // 근거가 없거나 빈 근거면 근거 없이 고친다
        assert_eq!(resolve_basis(&rv, None, &policy).unwrap(), None);
        assert_eq!(pick(Value::Null).unwrap(), None);
        assert_eq!(pick(json!({ "label": "이름만" })).unwrap(), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn basis_label_avoids_internal_words_in_the_session_title() {
        let (root, rv) = review_store("leakword");
        let policy = check::CheckPolicy::default();
        for (id, title) in [("S-20261203-01", "AI 문진 화면 협의 1차"), ("S-20261203-02", "에이전트 연동 협의"), ("S-20261203-03", "GPT 연동 협의"), ("S-20261203-04", "선투입 범위 협의")] {
            let session = json!({
                "id": id, "title": title, "date": "2026-12-03", "attendees": "", "owner": "시험 담당", "versionId": "v0.1", "status": "shared",
                "createdAt": "2026-12-03T00:00:00.000Z", "sharedAt": null, "seq": 1, "log": [],
                "comments": [{ "id": "C-001", "target": { "type": "interface", "id": "IF-EX-01" }, "kind": "의견", "speaker": "고객", "internal": false, "text": "건수도 보여 주기를 원함" }]
            });
            fs::write(root.join(format!("data/sessions/{id}.json")), session.to_string()).unwrap();
            let got = resolve_basis(&rv, Some(&json!({ "session": id, "comment": "C-001" })), &policy).unwrap().unwrap();
            // 세션 이름 대신 번호·일자로 만든 이름은 검사에 걸리지 않는다(편집마다 422 로 막히지 않게)
            assert_eq!(got["label"], format!("피드백 세션 {id}(2026-12-03) 발주처 의견"), "{title}");
            assert!(policy.visible_text_hit(got["label"].as_str().unwrap()).is_none());
        }
        // 내부 표기가 없는 세션 이름은 지금처럼 쓴다
        let plain = resolve_basis(&rv, Some(&json!({ "session": "S-20261128-01", "comment": "C-001" })), &policy).unwrap().unwrap();
        assert_eq!(plain["label"], "백엔드 API 협의 1차(2026-11-28) 발주처 의견");
        // 만든 이름으로 작업본을 고치면 새 검사 오류가 없어 반영된다
        crate::design::scaffold(&root.join("proj"), "시험").unwrap();
        let design = root.join("proj/design");
        let basis = resolve_basis(&rv, Some(&json!({ "session": "S-20261203-01", "comment": "C-001" })), &check::CheckPolicy::load(&design)).unwrap();
        let out = write_contract_patch(&design, patch_req(json!({
            "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response",
            "payload": { "name": "pageSize", "type": "integer", "desc": "한 번에 보인 건수" }
        })), basis)
        .unwrap_or_else(|e| panic!("근거 이름 때문에 막힘: {}", e.message));
        assert_eq!(out.candidate["interfaces"][0]["basis"]["label"], "피드백 세션 S-20261203-01(2026-12-03) 발주처 의견");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn contract_edits_pick_one_item_and_refuse_clashing_names() {
        let base = json!({
            "interfaces": [{ "id": "IF-01", "method": "GET", "path": "/a", "contract": {
                "params": [
                    { "name": "id", "in": "path", "type": "uuid", "required": true, "desc": "공지 번호" },
                    { "name": "id", "in": "query", "type": "string", "required": false, "desc": "추적용 요청 번호" }
                ],
                "response": [{ "name": "a", "type": "string", "desc": "A 설명" }, { "name": "b", "type": "string", "desc": "B 설명" }],
                "errors": [{ "status": 401, "code": "AUTH_REQUIRED", "when": "토큰이 없을 때" }, { "status": 404, "code": "NOT_FOUND", "when": "없을 때" }, { "status": 410, "code": "GONE", "when": "지웠을 때" }]
            }}],
            "entities": [{ "id": "ENT-01", "name": "Notice", "table": "notices", "desc": "공지", "columns": [
                { "name": "id", "type": "uuid", "pk": true, "desc": "번호" }, { "name": "title", "type": "string", "desc": "제목" }, { "name": "body", "type": "string", "desc": "본문" }
            ]}]
        });
        let edit = |model: &mut Value, req: Value| apply_contract_patch(model, patch_req(req), None);
        let section = |m: &Value, sec: &str| m["interfaces"][0]["contract"][sec].clone();
        // prevKey 로 이미 있는 이름으로 바꾸면 409(같은 이름 둘이 되거나 다른 항목을 덮지 않게). 차례가 달라도 같다
        for order in [json!(["a", "b"]), json!(["b", "a"])] {
            let mut m = base.clone();
            let names: Vec<&str> = order.as_array().unwrap().iter().filter_map(Value::as_str).collect();
            m["interfaces"][0]["contract"]["response"] = Value::Array(names.iter().map(|n| json!({ "name": n, "type": "string", "desc": format!("{n} 설명") })).collect());
            let before = m.clone();
            let err = edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "response", "prevKey": "a", "payload": { "name": "b", "type": "integer", "desc": "a 를 b 로 바꿈" } })).unwrap_err();
            assert_eq!(err.status, StatusCode::CONFLICT, "{}", err.message);
            assert!(err.message.contains("이미 있는 이름입니다: b"), "{}", err.message);
            assert_eq!(m, before);
        }
        // 겹치지 않는 이름으로는 그 자리에서 바꾼다. 없는 prevKey 는 404
        let mut m = base.clone();
        edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "response", "prevKey": "a", "payload": { "name": "c", "desc": "A 를 C 로" } })).unwrap();
        assert_eq!(section(&m, "response"), json!([{ "name": "c", "type": "string", "desc": "A 를 C 로" }, { "name": "b", "type": "string", "desc": "B 설명" }]));
        let err = edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "response", "prevKey": "zz", "payload": { "name": "d" } })).unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        // 오류 응답: 404 를 이미 있는 410 으로 바꾸면 409
        let err = edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "errors", "prevKey": "404", "payload": { "status": 410, "code": "GONE", "when": "옮김" } })).unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(section(&m, "errors").as_array().unwrap().len(), 3);
        // 오류 응답도 온 키만 바꾼다: 코드를 보내지 않으면 기존 코드를 지우지 않는다(조건만 고침)
        edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "errors", "payload": { "status": 401, "when": "토큰이 없거나 만료되었을 때(고침)" } })).unwrap();
        assert_eq!(section(&m, "errors")[0], json!({ "status": 401, "code": "AUTH_REQUIRED", "when": "토큰이 없거나 만료되었을 때(고침)" }));
        // HTTP 상태 범위(100~599) 밖의 번호는 받지 않는다(원본은 그대로)
        for status in [json!(0), json!("000"), json!(600), json!(4040), json!(99)] {
            let before = m.clone();
            let err = edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "errors", "payload": { "status": status, "when": "범위 밖" } })).unwrap_err();
            assert_eq!(err.status, StatusCode::BAD_REQUEST, "{status}: {}", err.message);
            assert!(err.message.contains("100~599 사이의 숫자"), "{}", err.message);
            assert_eq!(m, before);
        }
        // 새 오류 응답은 조건이 있어야 하고, 코드가 없으면 빈 글
        assert_eq!(edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "errors", "payload": { "status": 409 } })).unwrap_err().status, StatusCode::BAD_REQUEST);
        edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "errors", "payload": { "status": 409, "when": "이미 있을 때" } })).unwrap();
        assert_eq!(section(&m, "errors")[3], json!({ "status": 409, "code": "", "when": "이미 있을 때" }));
        // 이름이 같은 path·query 매개변수: 위치(in)로 찾아 그 항목만 고친다(path 쪽의 정의가 바뀌지 않음)
        let path_param = section(&base, "params")[0].clone();
        edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "payload": { "name": "id", "in": "query", "type": "string", "required": false, "desc": "추적용 요청 번호(로그 연결)" } })).unwrap();
        assert_eq!(section(&m, "params"), json!([path_param, { "name": "id", "in": "query", "type": "string", "required": false, "desc": "추적용 요청 번호(로그 연결)" }]));
        // 위치를 보내지 않으면 어느 것인지 정할 수 없어 409. 지울 때도 같다
        let err = edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "payload": { "name": "id", "desc": "어느 쪽?" } })).unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert!(err.message.contains("위치(in)"), "{}", err.message);
        assert_eq!(edit(&mut m, json!({ "op": "remove_field", "interfaceId": "IF-01", "section": "params", "key": "id" })).unwrap_err().status, StatusCode::CONFLICT);
        edit(&mut m, json!({ "op": "remove_field", "interfaceId": "IF-01", "section": "params", "key": "id", "payload": { "in": "query" } })).unwrap();
        assert_eq!(section(&m, "params"), json!([path_param]));
        // 이름이 하나뿐인 매개변수는 다른 위치를 보내면 그 위치로 옮긴다(예전과 같음)
        edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "payload": { "name": "id", "in": "query", "type": "uuid" } })).unwrap();
        assert_eq!(section(&m, "params"), json!([{ "name": "id", "in": "query", "type": "uuid", "required": true, "desc": "공지 번호" }]));
        // 같은 이름이 둘 있는(겹친) 목록에서 지우기는 409(둘 다 지우지 않는다)
        m["interfaces"][0]["contract"]["response"] = json!([{ "name": "b", "type": "string" }, { "name": "b", "type": "integer" }]);
        assert_eq!(edit(&mut m, json!({ "op": "remove_field", "interfaceId": "IF-01", "section": "response", "key": "b" })).unwrap_err().status, StatusCode::CONFLICT);
        assert_eq!(section(&m, "response").as_array().unwrap().len(), 2);
        // 컬럼: 이미 있는 이름으로 바꾸면 409, 없는 prevKey 는 404
        let err = edit(&mut m, json!({ "op": "upsert_column", "entityId": "ENT-01", "prevKey": "title", "payload": { "name": "body", "type": "string" } })).unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(m["entities"][0]["columns"].as_array().unwrap().len(), 3);
        assert_eq!(edit(&mut m, json!({ "op": "upsert_column", "entityId": "ENT-01", "prevKey": "nope", "payload": { "name": "x" } })).unwrap_err().status, StatusCode::NOT_FOUND);
        edit(&mut m, json!({ "op": "upsert_column", "entityId": "ENT-01", "prevKey": "title", "payload": { "name": "headline" } })).unwrap();
        assert_eq!(m["entities"][0]["columns"][1], json!({ "name": "headline", "type": "string", "desc": "제목" }));
    }

    #[test]
    fn new_entity_columns_added_one_by_one_get_a_line_each() {
        let root = std::env::temp_dir().join(format!("feedev-contract-columns-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        crate::design::scaffold(&root, "시험").unwrap();
        let design = root.join("design");
        let edit = |req: Value| write_contract_patch(&design, patch_req(req), None).unwrap_or_else(|e| panic!("{}", e.message));
        edit(json!({ "op": "update_entity", "entityId": "ENT-EX-09", "interfaceId": "IF-EX-01", "payload": { "name": "Tag", "table": "tags", "desc": "공지에 붙이는 태그" } }));
        // 웹 '컬럼 반영'과 같은 본문으로 컬럼을 하나씩 넣는다
        for (n, t, d) in [("label", "string", "태그 이름"), ("color", "string", "표시 색"), ("created_at", "timestamptz", "만든 때"), ("sort_order", "integer", "보이는 차례")] {
            edit(json!({ "op": "upsert_column", "entityId": "ENT-EX-09", "payload": { "name": n, "type": t, "nullable": false, "desc": d } }));
        }
        let text = fs::read_to_string(design.join("model.json")).unwrap();
        for n in ["label", "color", "created_at", "sort_order"] {
            let line = text.lines().find(|l| l.contains(&format!("\"name\":\"{n}\""))).unwrap_or_else(|| panic!("{n} 줄 없음\n{text}"));
            assert_eq!(line.matches("{\"name\":").count(), 1, "컬럼마다 한 줄: {line}");
        }
        assert!(text.lines().all(|l| !l.contains("\"columns\":[{")), "한 줄로 자란 컬럼 목록이 없어야 함\n{text}");
        let model: Value = serde_json::from_str(&text).unwrap();
        let tag = list(&model, "entities").iter().find(|e| s(e, "id") == "ENT-EX-09").unwrap();
        assert_eq!(list(tag, "columns").len(), 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn contract_edit_keeps_a_linked_work_file_and_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("feedev-contract-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        crate::design::scaffold(&root, "시험").unwrap();
        let design = root.join("design");
        let model_path = design.join("model.json");
        let mode = |p: &FsPath| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let add = |name: &str, desc: &str| write_contract_patch(&design, patch_req(json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response", "payload": { "name": name, "type": "string", "desc": desc } })), None);
        // 권한 0600 인 작업본: 반영한 편집도, 새 오류로 되돌린 편집도 권한을 바꾸지 않는다
        fs::set_permissions(&model_path, fs::Permissions::from_mode(0o600)).unwrap();
        add("servedAt", "응답을 만든 시각").unwrap();
        assert_eq!(mode(&model_path), 0o600);
        let kept = fs::read(&model_path).unwrap();
        assert_eq!(add("badField", "Claude 가 적은 설명").err().unwrap().status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(fs::read(&model_path).unwrap(), kept);
        assert_eq!(mode(&model_path), 0o600);
        // 링크로 둔 작업본: 링크는 링크로 남고, 편집은 링크가 가리키는 파일에 간다(되돌린 편집 뒤에도)
        let real = design.join("model.real.json");
        fs::rename(&model_path, &real).unwrap();
        std::os::unix::fs::symlink("model.real.json", &model_path).unwrap();
        assert_eq!(add("badField", "Claude 가 적은 설명").err().unwrap().status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(fs::symlink_metadata(&model_path).unwrap().file_type().is_symlink());
        add("etag", "응답 버전 표시").unwrap();
        assert!(fs::symlink_metadata(&model_path).unwrap().file_type().is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("\"name\":\"etag\""));
        assert_eq!(mode(&real), 0o600);
        assert_eq!(leftover_tmp(&design), Vec::<String>::new());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn editing_a_parameter_by_its_original_location_never_overwrites_another() {
        let path_row = json!({ "name": "id", "in": "path", "type": "uuid", "required": true, "desc": "공지 번호" });
        let query_row = json!({ "name": "id", "in": "query", "type": "string", "required": false, "desc": "추적용 요청 번호" });
        let model_with = |params: Value| json!({ "interfaces": [{ "id": "IF-01", "method": "GET", "path": "/notices/:id", "contract": { "params": params } }] });
        let edit = |model: &mut Value, req: Value| apply_contract_patch(model, patch_req(req), None);
        let params = |m: &Value| m["interfaces"][0]["contract"]["params"].clone();
        // 웹 [편집] 본문: 불러온 행의 원래 이름(prevKey)·위치(prevIn)와, 위치만 바꾼 폼 값
        let move_to = |from: &Value, to: &str| {
            json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "prevKey": from["name"], "prevIn": from["in"],
                "payload": { "name": from["name"], "in": to, "type": from["type"], "required": from["required"], "desc": from["desc"] } })
        };
        for order in [json!([path_row, query_row]), json!([query_row, path_row])] {
            // 새 위치에 같은 이름의 다른 매개변수가 있으면 409 이고 아무 행도 바뀌지 않는다(두 방향 모두)
            for (from, to) in [(&path_row, "query"), (&query_row, "path")] {
                let mut m = model_with(order.clone());
                let err = edit(&mut m, move_to(from, to)).unwrap_err();
                assert_eq!(err.status, StatusCode::CONFLICT, "{}", err.message);
                assert_eq!(err.message, format!("이미 있는 매개변수입니다: id({to})"));
                assert_eq!(params(&m), order);
            }
            // 겹침 없는 옮김(query → header)은 고른 행만 옮긴다. path 행의 정의는 그대로
            let mut m = model_with(order.clone());
            edit(&mut m, move_to(&query_row, "header")).unwrap();
            let moved = json!({ "name": "id", "in": "header", "type": "string", "required": false, "desc": "추적용 요청 번호" });
            let want: Vec<Value> = order.as_array().unwrap().iter().map(|r| if *r == query_row { moved.clone() } else { r.clone() }).collect();
            assert_eq!(params(&m), Value::Array(want));
            // 원래 위치의 행만 고친다: path 행의 설명을 고쳐도 query 행은 그대로
            let mut m = model_with(order.clone());
            edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "prevKey": "id", "prevIn": "path", "payload": { "name": "id", "in": "path", "desc": "공지 번호(고침)" } })).unwrap();
            let rows = params(&m);
            assert!(rows.as_array().unwrap().contains(&query_row), "{rows}");
            assert!(rows.as_array().unwrap().iter().any(|r| r["in"] == "path" && r["desc"] == "공지 번호(고침)"), "{rows}");
            // 원래 이름·위치의 행이 없으면 404(다른 행을 고르지 않는다)
            let mut m = model_with(order.clone());
            let err = edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "prevKey": "id", "prevIn": "header", "payload": { "name": "id", "in": "query" } })).unwrap_err();
            assert_eq!(err.status, StatusCode::NOT_FOUND, "{}", err.message);
            assert!(err.message.contains("'id(header)'"), "{}", err.message);
            assert_eq!(params(&m), order);
        }
        // prevIn 없이 prevKey 만 오면 예전 규칙(이름과 보낸 위치로 찾음): 보낸 위치의 행을 고친다
        let mut m = model_with(json!([path_row, query_row]));
        edit(&mut m, json!({ "op": "upsert_field", "interfaceId": "IF-01", "section": "params", "prevKey": "id", "payload": { "name": "id", "in": "query", "desc": "추적용(고침)" } })).unwrap();
        assert_eq!(params(&m)[0], path_row);
        assert_eq!(params(&m)[1]["desc"], "추적용(고침)");

        // 작업본 파일에서도: 409 면 파일은 한 글자도 바뀌지 않는다
        let root = std::env::temp_dir().join(format!("feedev-contract-param-move-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        crate::design::scaffold(&root, "시험").unwrap();
        let design = root.join("design");
        let model_path = design.join("model.json");
        let mut contract = serde_json::from_str::<Value>(&fs::read_to_string(&model_path).unwrap()).unwrap()["interfaces"][0]["contract"].clone();
        contract["params"] = json!([path_row, query_row]);
        write_contract_patch(&design, patch_req(json!({ "op": "update_interface", "interfaceId": "IF-EX-01", "payload": { "path": "/notices/:id", "contract": contract } })), None).unwrap();
        let bytes = fs::read(&model_path).unwrap();
        let file_move = |from: &Value, to: &str| {
            let mut req = move_to(from, to);
            req["interfaceId"] = json!("IF-EX-01");
            write_contract_patch(&design, patch_req(req), None)
        };
        for (from, to) in [(&path_row, "query"), (&query_row, "path")] {
            let err = file_move(from, to).err().expect("겹치는 옮김은 막아야 함");
            assert_eq!(err.status, StatusCode::CONFLICT, "{}", err.message);
            assert_eq!(fs::read(&model_path).unwrap(), bytes);
        }
        let out = file_move(&query_row, "header").unwrap();
        assert_eq!(out.candidate["interfaces"][0]["contract"]["params"][0], path_row);
        assert_eq!(out.candidate["interfaces"][0]["contract"]["params"][1]["in"], "header");
        assert_eq!(leftover_tmp(&design), Vec::<String>::new());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn two_projects_linking_one_work_file_keep_every_concurrent_edit() {
        // 두 프로젝트의 design/model.json 이 같은 실제 파일을 가리키는 링크다. 두 프로젝트에서 동시에 고쳐도
        // 모든 편집이 반영되고(옆 파일 이름이 겹치거나 남의 옆 파일을 지우지 않음), 실제 파일에 모두 남는다
        let root = std::env::temp_dir().join(format!("feedev-contract-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (a, b, shared) = (root.join("a"), root.join("b"), root.join("shared"));
        for dir in [&a, &b, &shared] {
            fs::create_dir_all(dir).unwrap();
        }
        crate::design::scaffold(&a, "시험 가").unwrap();
        crate::design::scaffold(&b, "시험 나").unwrap();
        let real = shared.join("model.json");
        fs::copy(a.join("design/model.json"), &real).unwrap();
        for p in [&a, &b] {
            fs::remove_file(p.join("design/model.json")).unwrap();
            std::os::unix::fs::symlink(&real, p.join("design/model.json")).unwrap();
        }
        let per_project = 6;
        let threads: Vec<_> = [("a", a.join("design")), ("b", b.join("design"))]
            .into_iter()
            .flat_map(|(tag, design)| (0..per_project).map(move |i| (format!("{tag}Field{i}"), design.clone())))
            .map(|(name, design)| {
                std::thread::spawn(move || {
                    let req = json!({ "op": "upsert_field", "interfaceId": "IF-EX-01", "section": "response", "payload": { "name": name, "type": "integer", "desc": "동시 편집 시험 필드" } });
                    write_contract_patch(&design, patch_req(req), None).map(|_| name).map_err(|e| format!("{}: {}", e.status, e.message))
                })
            })
            .collect();
        let results: Vec<Result<String, String>> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        let failed: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        assert!(failed.is_empty(), "실패한 편집: {failed:?}");
        let saved: Value = serde_json::from_str(&fs::read_to_string(&real).unwrap()).unwrap();
        let names: Vec<&str> = list(&saved["interfaces"][0]["contract"], "response").iter().map(|f| s(f, "name")).collect();
        for r in &results {
            let name = r.as_ref().unwrap();
            assert!(names.contains(&name.as_str()), "반영됐다던 {name} 이 파일에 없음: {names:?}");
        }
        for p in [&a, &b] {
            assert!(fs::symlink_metadata(p.join("design/model.json")).unwrap().file_type().is_symlink());
        }
        assert_eq!(leftover_tmp(&shared), Vec::<String>::new());
        fs::remove_dir_all(root).unwrap();
    }

    /// 실호출 응답이 함께 싣는 글자 한도(`responseTextLimit` = RESPONSE_TEXT_LIMIT)는 화면에 돌려주는 글자(`responseText`)를 실제로 자르는 수와 같다.
    /// 웹은 이 수로 '앞 16,384자만 보임'을 적는다(서버가 읽은 양 256KiB 와 섞지 않게). 잘리지 않은 긴 HTML 도, 256KiB 에서 잘린 HTML 도 같은 수에서 끊기고,
    /// 짧은 글은 그대로 돌려준다
    #[test]
    fn live_text_is_cut_at_the_limit_the_response_reports() {
        let iface = list_iface();
        let long_html = format!("<!doctype html>{}", "<p>예시 문단 abcdefghij</p>".repeat(2000));
        assert!(long_html.chars().count() > RESPONSE_TEXT_LIMIT && long_html.len() < LIVE_BODY_LIMIT);
        let read = read_live_body(&iface, 200, "text/html", long_html.as_bytes(), false);
        assert_eq!(read.text.as_ref().map(|t| t.chars().count()), Some(RESPONSE_TEXT_LIMIT));
        assert!(read.text.as_deref().is_some_and(|t| long_html.starts_with(t)));
        let mut cut = long_html.into_bytes();
        cut.resize(LIVE_BODY_LIMIT, b'a');
        let read = read_live_body(&iface, 200, "text/html", &cut, true);
        assert_eq!(read.text.as_ref().map(|t| t.chars().count()), Some(RESPONSE_TEXT_LIMIT));
        let short = read_live_body(&iface, 200, "text/plain", "짧은 글".as_bytes(), false);
        assert_eq!(short.text.as_deref(), Some("짧은 글"));
        assert_eq!(RESPONSE_TEXT_LIMIT, 16 * 1024);
    }

    /// 응답의 responseTextCut 은 글자를 실제로 잘랐을 때만 참이다. 한도는 글자(유니코드 스칼라) 수라,
    /// 정확히 한도만큼인 글과 UTF-16 으로는 한도를 넘지만 글자는 한도보다 적은 글(이모지)은 잘리지 않았다
    #[test]
    fn live_text_cut_counts_characters_not_utf16_units() {
        let iface = list_iface();
        let exact = "b".repeat(RESPONSE_TEXT_LIMIT);
        assert!(!live_text_cut(exact.as_bytes()));
        assert_eq!(read_live_body(&iface, 200, "text/plain", exact.as_bytes(), false).text.as_deref(), Some(exact.as_str()));
        let over = "b".repeat(RESPONSE_TEXT_LIMIT + 1);
        assert!(live_text_cut(over.as_bytes()));
        // 이모지 9000자: UTF-16 으로는 18000 단위(한도보다 많음)지만 글자는 9000자라 잘리지 않음
        let emoji = "😀".repeat(9000);
        assert!(emoji.encode_utf16().count() > RESPONSE_TEXT_LIMIT && !live_text_cut(emoji.as_bytes()));
        assert_eq!(read_live_body(&iface, 200, "text/plain", emoji.as_bytes(), false).text.map(|t| t.chars().count()), Some(9000));
        // 이모지 한도+1자는 잘림, 256KiB 에서 잘린 본문은 늘 잘림(글자가 한도보다 많다)
        assert!(live_text_cut("😀".repeat(RESPONSE_TEXT_LIMIT + 1).as_bytes()));
        assert!(live_text_cut(&vec![b'a'; LIVE_BODY_LIMIT]));
        assert!(!live_text_cut(b""));
    }

    /// 주문 등록 계약: 201 기대, 필수 id, 선택 total_amount(목록 원소는 item.*), 선언한 오류 400
    fn order_iface() -> Value {
        json!({
            "id": "IF-OR-01", "method": "POST", "path": "/api/orders",
            "contract": {
                "response": [
                    { "name": "id", "type": "integer", "required": true },
                    { "name": "order_no", "type": "string", "required": true },
                    { "name": "total_amount", "type": "integer", "required": false },
                    { "name": "memo", "type": "string", "required": false }
                ],
                "errors": [{ "status": 400, "code": "INVALID_INPUT", "when": "필수 입력 누락" }]
            }
        })
    }

    /// 표기만 다른 이름(total_amount ↔ totalAmount)은 미선언 필드가 아니라 이름 표기 차이로 짝짓는다.
    /// 짝지은 응답 이름은 1-클릭 등록 후보(미선언)에서 빠지고, 필수 필드면 누락 대신 이름 표기 차이로 실패, 선택 필드면 경고다.
    /// 짝이 없는 선택 필드는 판정에 넣지 않고 정보(optional_missing)로 알린다
    #[test]
    fn name_spelling_differences_are_paired_not_registered_twice() {
        let iface = order_iface();
        let rep = analyze_contract_drift(&iface, 201, &json!({ "id": 7, "order_no": "O-1", "totalAmount": 15000, "status": "접수" }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.name_variants, vec![NameVariant { declared: "total_amount".into(), actual: "totalAmount".into(), required: false, actual_type: "integer".into() }]);
        assert_eq!(rep.undeclared_fields, vec!["status"], "짝지은 totalAmount 는 미선언에서 빠짐");
        assert!(!rep.undeclared_types.contains_key("totalAmount"));
        assert_eq!(rep.optional_missing, vec!["memo"]);
        assert_eq!(rep.warnings, vec!["이름 표기 차이(선택 필드): total_amount ↔ totalAmount"]);
        assert_eq!(rep.summary, "필수 계약 통과 · 미선언 응답 필드 1건 감지 (status) · 이름 표기 차이 1건 (total_amount ↔ totalAmount)");

        // 필수 필드의 표기 차이(order_no ↔ orderNo)는 누락이 아니라 이름 표기 차이로 세어 실패
        let rep = analyze_contract_drift(&iface, 201, &json!({ "id": 7, "orderNo": "O-1" }));
        assert!(!rep.passed);
        assert!(rep.missing_fields.is_empty(), "{rep:?}");
        assert_eq!(rep.name_variants.len(), 1);
        assert!(rep.name_variants[0].required && rep.name_variants[0].actual == "orderNo");
        assert!(rep.undeclared_fields.is_empty());
        assert_eq!(rep.summary, "계약 불일치 감지: 이름 표기 차이 1건 (order_no ↔ orderNo)");
        assert_eq!(rep.optional_missing, vec!["total_amount", "memo"]);

        // 목록 원소 필드는 원소의 이름과만 짝짓는다(최상위의 totalAmount 와 짝짓지 않음)
        let list = json!({ "method": "GET", "path": "/api/orders", "contract": { "response": [
            { "name": "items", "type": "array", "required": true },
            { "name": "item.id", "type": "integer", "required": true },
            { "name": "item.total_amount", "type": "integer", "required": false }
        ]}});
        let rep = analyze_contract_drift(&list, 200, &json!({ "items": [{ "id": 1, "totalAmount": 100 }], "totalAmount": 100 }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.name_variants.iter().map(|v| (v.declared.as_str(), v.actual.as_str())).collect::<Vec<_>>(), vec![("item.total_amount", "item.totalAmount")]);
        assert_eq!(rep.undeclared_fields, vec!["totalAmount"]);

        // 이름이 같으면(대소문자까지 같으면) 짝이 아니고, 다른 낱말은 짝짓지 않는다
        let rep = analyze_contract_drift(&iface, 201, &json!({ "id": 7, "order_no": "O-1", "amountTotal": 1 }));
        assert!(rep.name_variants.is_empty());
        assert_eq!(rep.undeclared_fields, vec!["amountTotal"]);
    }

    /// 실호출 판정: 성공 경로로 보낸 요청에 온 4xx 는 선언한 오류여도 통과가 아니다('성공 경로 미확인', 기대 상태와 함께).
    /// 일부러 보낸 오류 요청은 그 상태가 선언한 오류로 올 때만 통과. 3xx 는 Location 으로 풀어 쓰고, 성공 상태가 다르면 경고
    #[test]
    fn live_judgement_follows_what_the_call_meant_to_check() {
        let iface = order_iface();
        let judge = |status: u16, expect: Option<u16>, location: Option<&str>, body: Value| {
            let raw = serde_json::to_vec(&body).unwrap();
            let read = read_live_body(&iface, status, "application/json", &raw, false);
            judge_live(&iface, status, expect, location, read.drift)
        };
        // 예시 경로값 때문에 온 400: 계약에 선언한 오류지만 성공 경로를 확인하지 못했다(경고, 통과 아님)
        let rep = judge(400, None, None, json!({ "error": "bad id" }));
        assert!(!rep.checked && !rep.passed, "{rep:?}");
        assert!(rep.summary.starts_with("성공 경로 미확인(오류 400) · 기대 상태 201"), "{}", rep.summary);
        assert!(rep.summary.contains("경로값"), "{}", rep.summary);
        // 선언하지 않은 오류는 실패 그대로(앞에 성공 경로 미확인을 붙임)
        let rep = judge(404, None, None, json!({}));
        assert!(rep.checked && !rep.passed);
        assert_eq!(rep.summary, "성공 경로 미확인(오류 404) · 기대 상태 201 · 계약에 정의되지 않은 오류 상태 코드(404)가 반환됨");
        // 일부러 보낸 오류 요청: 선언한 오류가 오면 통과, 성공이 오면 실패, 다른 오류면 실패
        let rep = judge(400, Some(400), None, json!({}));
        assert!(rep.checked && rep.passed && rep.summary == "선언된 오류 상태 코드(400)와 일치함 · 일부러 보낸 오류 요청", "{rep:?}");
        let rep = judge(201, Some(400), None, json!({ "id": 1, "order_no": "O-1" }));
        assert!(!rep.checked && !rep.passed && rep.summary.starts_with("기대한 오류(400) 대신 HTTP 201 응답"), "{rep:?}");
        assert!(rep.matched_fields.is_empty() && rep.undeclared_fields.is_empty());
        let rep = judge(500, Some(400), None, json!({}));
        assert!(rep.checked && !rep.passed && rep.summary == "기대한 오류(400) 대신 HTTP 500(계약에 없는 오류)", "{rep:?}");
        // 302: 로그인 페이지로 보내면 인증이 필요하다고 풀어 쓰고 Location 을 보인다
        let rep = judge(302, None, Some("/login"), Value::Null);
        assert!(!rep.checked && !rep.passed);
        assert_eq!(rep.summary, "성공 경로 미확인(HTTP 302 · 로그인 페이지로 보냄 · 인증 필요(Location: /login)) · 기대 상태 201");
        let rep = judge(301, None, Some("http://127.0.0.1:5141/api/orders/"), Value::Null);
        assert!(rep.summary.contains("다른 주소로 보냄(Location: http://127.0.0.1:5141/api/orders/)"), "{}", rep.summary);
        // 성공 상태가 다른 2xx(201 기대 · 200 응답)는 필드 판정은 그대로 두고 경고로 요약에 덧붙인다
        let rep = judge(200, None, None, json!({ "id": 1, "order_no": "O-1", "total_amount": 1, "memo": "" }));
        assert!(rep.passed, "{rep:?}");
        assert_eq!(rep.warnings, vec!["성공 상태가 다름(기대 201 · 응답 200)"]);
        assert!(rep.summary.ends_with(" · 성공 상태가 다름(기대 201 · 응답 200)"), "{}", rep.summary);
        let rep = judge(201, None, None, json!({ "id": 1, "order_no": "O-1", "total_amount": 1, "memo": "" }));
        assert!(rep.passed && rep.warnings.is_empty() && rep.summary == "계약 일치 통과 (HTTP 201 · 검증 필드 4개 일치)", "{rep:?}");
    }

    /// 경로 번호의 예시: 초안이 string 으로 적은 id 도 연결 엔티티의 기본 키가 숫자면 숫자, uuid 면 uuid 로 보낸다
    #[test]
    fn path_examples_follow_the_entity_key_type() {
        let ent = |ty: &str| json!({ "id": "ENT-CU", "table": "customers", "columns": [{ "name": "id", "type": ty, "pk": true }, { "name": "name", "type": "string" }] });
        let iface = json!({ "id": "IF-CU-02", "method": "GET", "path": "/api/customers/{id}", "contract": { "params": [{ "name": "id", "in": "path", "type": "string", "required": true }] } });
        let samp = |ty: &str| build_interface_samples(&iface, &[ent(ty)], &["ENT-CU".to_string()]);
        assert_eq!(samp("bigint")["request"]["pathParams"]["id"], json!(1));
        assert_eq!(samp("Long")["request"]["pathParams"]["id"], json!(1));
        assert_eq!(samp("uuid")["request"]["pathParams"]["id"], json!("00000000-0000-4000-8000-000000000001"));
        assert_eq!(samp("string")["request"]["pathParams"]["id"], json!("EX-001"));
        // 계약에 매개변수로 적지 않은 경로 번호(:customerId)도 같은 규칙. 엔티티가 없으면 예전 예시 그대로
        let bare = json!({ "id": "IF-CU-03", "method": "GET", "path": "/api/customers/:customerId/orders" });
        assert_eq!(build_interface_samples(&bare, &[ent("bigint")], &["ENT-CU".to_string()])["request"]["pathParams"]["customerId"], json!(1));
        assert_eq!(build_interface_samples(&bare, &[], &[])["request"]["pathParams"]["customerId"], json!("customerId_예시_1"));
        // 계약이 숫자로 적었으면 계약 타입대로(엔티티와 상관없음)
        let typed = json!({ "id": "IF-CU-04", "method": "GET", "path": "/api/customers/{id}", "contract": { "params": [{ "name": "id", "in": "path", "type": "integer" }] } });
        assert_eq!(build_interface_samples(&typed, &[ent("string")], &["ENT-CU".to_string()])["request"]["pathParams"]["id"], json!(1));
    }

    /// 연결 엔티티가 없는 API 의 예시 레코드 번호(UX-37): 'EX-001' 로 고정하지 않고, 경로 번호가 숫자면 숫자,
    /// 아니면 원본 엔티티의 기본 키 타입(숫자 번호 레거시의 bigint → 숫자, uuid → uuid)을 따른다. 기본 키를 모를 때만 'EX-001'
    #[test]
    fn rows_without_a_linked_entity_follow_the_project_key_type() {
        let ent = |ty: &str| json!({ "id": "ENT-OR", "table": "orders", "columns": [{ "name": "id", "type": ty, "pk": true }, { "name": "memo", "type": "string" }] });
        // 연결 엔티티가 없는 목록 API(계약 응답 필드 없음): 예시 레코드 둘
        let list_if = json!({ "id": "IF-RP-01", "method": "GET", "path": "/api/reports" });
        let ids = |ents: &[Value]| -> Vec<Value> {
            let samp = build_interface_samples(&list_if, ents, &[]);
            samp["responses"]["ok"]["body"]["items"].as_array().unwrap().iter().map(|r| r["id"].clone()).collect()
        };
        assert_eq!(ids(&[ent("bigint")]), vec![json!(1), json!(2)]);
        assert_eq!(ids(&[ent("Long")]), vec![json!(1), json!(2)]);
        assert_eq!(ids(&[ent("uuid")]), vec![json!("00000000-0000-4000-8000-000000000001"), json!("00000000-0000-4000-8000-000000000002")]);
        assert_eq!(ids(&[ent("string")]), vec![json!("EX-001"), json!("EX-002")]);
        assert_eq!(ids(&[]), vec![json!("EX-001"), json!("EX-002")]);
        // 상세 API(경로 번호가 숫자 예시): 엔티티가 없어도 레코드 번호는 경로 번호와 같은 숫자형
        let detail = json!({ "id": "IF-RP-02", "method": "GET", "path": "/api/reports/{id}", "contract": { "params": [{ "name": "id", "in": "path", "type": "integer" }] } });
        let samp = build_interface_samples(&detail, &[], &[]);
        assert_eq!(samp["request"]["pathParams"]["id"], json!(1));
        assert_eq!(samp["responses"]["ok"]["body"]["id"], json!(1));
        // 숫자 예시가 번호가 아닌 경로 값(연도)이면 번호 타입을 정하지 않는다
        let yearly = json!({ "id": "IF-RP-03", "method": "GET", "path": "/api/reports/{year}", "contract": { "params": [{ "name": "year", "in": "path", "type": "integer" }] } });
        assert_eq!(build_interface_samples(&yearly, &[], &[])["responses"]["ok"]["body"]["id"], json!("EX-001"));
    }

    /// 실호출 머리글: 쿠키·Host 는 넘기지 않고 이름을 돌려준다. 응답의 Set-Cookie 는 이름만, Location 은 값까지 보인다
    #[test]
    fn live_headers_report_what_was_not_sent_and_hide_cookie_values() {
        let sent: BTreeMap<String, String> = [("Cookie", "JSESSIONID=abc"), ("Authorization", "Bearer t"), ("Host", "x"), ("X-Trace", "1"), ("Origin", "http://a")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let (pass, dropped) = forwarded_headers(&sent, false);
        let names: Vec<&str> = pass.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, vec!["authorization", "x-trace"]);
        assert_eq!(dropped, vec!["cookie", "host", "origin"]);
        let mut resp = reqwest::header::HeaderMap::new();
        resp.append(reqwest::header::SET_COOKIE, HeaderValue::from_static("JSESSIONID=secret-value; Path=/; HttpOnly"));
        resp.append(reqwest::header::SET_COOKIE, HeaderValue::from_static("remember-me=also-secret"));
        resp.append(reqwest::header::LOCATION, HeaderValue::from_static("/login"));
        let shown = live_headers(&resp);
        assert_eq!(shown["set-cookie"], "JSESSIONID, remember-me (값은 보이지 않음)");
        assert_eq!(shown["location"], "/login");
        assert!(!shown.values().any(|v| v.contains("secret")), "{shown:?}");
    }

    // ---- 동작 비교(AS-IS ↔ TO-BE) ----

    fn live_json(status: u16, body: Value) -> Result<LiveResponse, LiveFailure> {
        let mut headers = BTreeMap::new();
        headers.insert("content-type".to_string(), "application/json; charset=utf-8".to_string());
        Ok(LiveResponse { status, headers, body: serde_json::to_vec(&body).unwrap(), truncated: false })
    }

    fn kinds(c: &Compared) -> Vec<(String, String)> {
        c.diffs.iter().map(|d| (s(d, "kind").to_string(), s(d, "path").to_string())).collect()
    }

    fn default_rules() -> IgnoreRules {
        IgnoreRules::new(&clean_ignore_list(None))
    }

    /// 시각류(기본으로 뺀 칸)만 다르면 같은 동작이다. 값이 달랐던 칸은 '견주지 않은 칸'으로 알린다(빈 값 null 과 값의 차이도 뺀다)
    #[test]
    fn comparison_ignores_timestamps_by_default_but_reports_them() {
        let a = live_json(200, json!({ "article": { "id": 7, "title": "안내", "createdAt": "2026-11-28T09:00:00Z", "updated_at": null }, "items": [{ "createdAt": "a" }, { "createdAt": "b" }] }));
        let b = live_json(200, json!({ "article": { "id": 7.0, "title": "안내", "createdAt": "2026-12-01T10:00:00Z", "updated_at": "2026-12-02T00:00:00Z" }, "items": [{ "createdAt": "c" }, { "createdAt": "d" }] }));
        let c = compare_responses(&a, &b, &default_rules());
        assert_eq!(c.verdict, "same", "{:?}", c.diffs);
        assert!(c.diffs.is_empty() && c.line.is_empty());
        assert_eq!(c.ignored, vec!["article.createdAt", "article.updated_at", "items[].createdAt"]);
        assert!(c.notes.iter().any(|n| n.contains("견주지 않은 칸")), "{:?}", c.notes);
        // 뺀 칸이라도 종류(문자 ↔ 숫자)가 바뀌면 다르다
        let c = compare_responses(&live_json(200, json!({ "createdAt": "2026-11-28" })), &live_json(200, json!({ "createdAt": 1764320400 })), &default_rules());
        assert_eq!(c.verdict, "different");
        assert_eq!(kinds(&c), vec![("type".to_string(), "createdAt".to_string())]);
        // 뺄 칸을 비우면(사람이 지움) 시각도 견준다
        let none = IgnoreRules::new(&clean_ignore_list(Some(&[])));
        let c = compare_responses(&live_json(200, json!({ "createdAt": "a" })), &live_json(200, json!({ "createdAt": "b" })), &none);
        assert_eq!(kinds(&c), vec![("value".to_string(), "createdAt".to_string())]);
    }

    /// 상태·머리글·이름·없는 칸·더한 칸·타입·값·목록 길이를 자리와 함께 알리고, 한 줄 요약에는 값 없이 무엇이 어디서 다른지만 적는다
    #[test]
    fn comparison_lists_each_difference_with_its_place() {
        let a = live_json(200, json!({
            "article": { "slug": "hello", "title": "기존 제목", "favoritesCount": 3, "id": 17 },
            "articlesCount": 2,
            "tags": ["a", "b", "c"],
        }));
        let mut b = live_json(201, json!({
            "article": { "slug": "hello", "title": "새 제목", "id": "17", "tagList": [] },
            "articles_count": 2,
            "tags": ["a", "x"],
        }));
        if let Ok(live) = b.as_mut() {
            live.headers.insert("content-type".into(), "text/json".into());
        }
        let c = compare_responses(&a, &b, &default_rules());
        assert_eq!(c.verdict, "different");
        let got = kinds(&c);
        for want in [
            ("status", ""),
            ("header", "content-type"),
            ("value", "article.title"),
            ("missing", "article.favoritesCount"),
            ("type", "article.id"),
            ("extra", "article.tagList"),
            ("name", "articlesCount"),
            ("length", "tags"),
            ("value", "tags[1]"),
        ] {
            assert!(got.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} 없음: {got:?}");
        }
        // 표기만 다른 이름은 짝지어 값도 견주고(같으니 값 차이 없음), 새 시스템에만 있는 칸으로 따로 세지 않는다
        assert!(!got.iter().any(|(k, p)| k == "extra" && p == "articles_count"), "{got:?}");
        let name = c.diffs.iter().find(|d| s(d, "kind") == "name").unwrap();
        assert_eq!((name["asIs"].clone(), name["toBe"].clone()), (json!("articlesCount"), json!("articles_count")));
        // 차이 목록의 값은 짧게(묶음은 크기만)
        let extra = c.diffs.iter().find(|d| s(d, "kind") == "extra").unwrap();
        assert_eq!(extra["toBe"], json!("목록 0개"));
        // 한 줄 요약: 값(제목 글)은 넣지 않는다
        assert!(c.line.starts_with("상태 200 ↔ 201 · 머리글 다름: content-type · 이름 다름: articlesCount ↔ articles_count"), "{}", c.line);
        assert!(c.line.contains("새 시스템에 없음: article.favoritesCount") && c.line.contains("새 시스템에만 있음: article.tagList"), "{}", c.line);
        assert!(c.line.contains("타입 다름: article.id(number ↔ string)") && c.line.contains("목록 길이 다름: tags(3 ↔ 2)"), "{}", c.line);
        assert!(c.line.contains("값 다름: article.title, tags[]"), "{}", c.line);
        assert!(!c.line.contains("기존 제목") && !c.line.contains("새 제목"), "{}", c.line);
    }

    /// 뺄 칸: 이름은 어느 깊이에서나(표기 무시), 점 경로는 그 자리만(목록 번호 무시)
    #[test]
    fn ignore_rules_match_names_anywhere_and_dotted_paths_in_place() {
        assert_eq!(path_key("Articles[0].created_at"), "articles.createdat");
        assert_eq!(path_key("articles[].createdAt"), "articles.createdat");
        assert_eq!(path_shape("articles[12].author.tags[3]"), "articles[].author.tags[]");
        assert_eq!(clean_ignore_list(Some(&[" id ".into(), "".into(), "id".into(), "articles[].title".into()])), vec!["id", "articles[].title"]);
        let rules = IgnoreRules::new(&clean_ignore_list(Some(&["id".into(), "articles[].title".into()])));
        let a = live_json(200, json!({ "id": 1, "articles": [{ "id": 1, "title": "가" }], "article": { "title": "가" } }));
        let b = live_json(200, json!({ "id": 2, "articles": [{ "id": 9, "title": "나" }], "article": { "title": "나" } }));
        let c = compare_responses(&a, &b, &rules);
        // articles[].title 은 뺐지만 article.title 은 그 자리가 아니라 견준다
        assert_eq!(kinds(&c), vec![("value".to_string(), "article.title".to_string())]);
        assert_eq!(c.ignored, vec!["id", "articles[].id", "articles[].title"]);
    }

    /// 한쪽이 응답하지 않거나 본문이 한도에서 잘렸으면 견주지 못한 것(오류)이다. 두 서버가 같은 오류 상태면 같다고 보되 성공 경로를 확인한 것이 아니라고 알린다
    #[test]
    fn comparison_errors_when_a_side_is_unreachable_or_cut() {
        let down: Result<LiveResponse, LiveFailure> = Err(LiveFailure { status: None, message: "연결 실패: connection refused".into(), timed_out: false });
        let c = compare_responses(&live_json(200, json!({})), &down, &default_rules());
        assert_eq!((c.verdict, c.line.as_str()), ("error", "TO-BE 연결 실패"));
        assert!(c.notes[0].starts_with("TO-BE(새 시스템): 연결 실패"), "{:?}", c.notes);
        let mut big = live_json(200, json!({}));
        if let Ok(live) = big.as_mut() {
            live.truncated = true;
        }
        let c = compare_responses(&big, &live_json(200, json!({})), &default_rules());
        assert_eq!(c.verdict, "error");
        assert!(c.line.contains("견주지 못함"), "{}", c.line);
        let c = compare_responses(&live_json(500, json!({ "error": "x" })), &live_json(500, json!({ "error": "x" })), &default_rules());
        assert_eq!(c.verdict, "same");
        assert!(c.notes.iter().any(|n| n.contains("성공 경로를 확인한 것은 아닙니다")), "{:?}", c.notes);
        // 본문 형식이 다르면(JSON ↔ 글) 다르다. 글끼리는 글자를 견준다
        let text = |t: &str| Ok(LiveResponse { status: 200, headers: BTreeMap::new(), body: t.as_bytes().to_vec(), truncated: false });
        let c = compare_responses(&live_json(200, json!({ "ok": true })), &text("<html>"), &default_rules());
        assert_eq!(kinds(&c), vec![("header".to_string(), "content-type".to_string()), ("body".to_string(), String::new())]);
        assert_eq!(compare_responses(&text("ok\n"), &text("ok"), &default_rules()).verdict, "same");
    }

    /// Location 은 두 서버의 포트가 달라도 같은 곳이면 같다(이 컴퓨터 주소 부분을 떼고 견준다)
    #[test]
    fn redirect_locations_are_compared_without_the_loopback_origin() {
        let redirect = |loc: &str| {
            let mut headers = BTreeMap::new();
            headers.insert("location".to_string(), loc.to_string());
            Ok(LiveResponse { status: 302, headers, body: Vec::new(), truncated: false })
        };
        assert_eq!(compare_responses(&redirect("http://127.0.0.1:18080/login?next=/a"), &redirect("http://localhost:3000/login?next=/a"), &default_rules()).verdict, "same");
        assert_eq!(compare_responses(&redirect("/login"), &redirect("http://127.0.0.1:3000/login"), &default_rules()).verdict, "same");
        let c = compare_responses(&redirect("/login"), &redirect("/signin"), &default_rules());
        assert_eq!(kinds(&c), vec![("header".to_string(), "location".to_string())]);
        assert_eq!(location_path(&BTreeMap::from([("location".to_string(), "https://sso.example.com/x".to_string())])).as_deref(), Some("https://sso.example.com/x"));
    }

    /// 저장·화면에 두는 한쪽 응답: 머리글은 content-type·Location 만, 큰 JSON 본문은 앞부분 글자만
    #[test]
    fn stored_side_keeps_a_small_body_and_two_headers() {
        let mut ok = live_json(200, json!({ "a": 1 }));
        if let Ok(live) = ok.as_mut() {
            live.headers.insert("set-cookie".into(), "SID (값은 보이지 않음)".into());
            live.headers.insert("x-engine".into(), "legacy".into());
        }
        let side = side_json(&ok, 12);
        assert_eq!(side["body"], json!({ "a": 1 }));
        assert_eq!(side["headers"].as_object().unwrap().keys().collect::<Vec<_>>(), vec!["content-type"]);
        assert_eq!((side["status"].clone(), side["durationMs"].clone(), side["bodyCut"].clone()), (json!(200), json!(12), json!(false)));
        let rows: Vec<Value> = (0..3000).map(|i| json!({ "id": i, "title": "x".repeat(40) })).collect();
        let side = side_json(&live_json(200, json!({ "items": rows })), 1);
        assert!(side["body"].is_null() && side["bodyCut"] == json!(true));
        assert_eq!(side["text"].as_str().unwrap().chars().count(), RESPONSE_TEXT_LIMIT);
        let down = side_json(&Err(LiveFailure { status: None, message: "연결 실패".into(), timed_out: false }), 5);
        assert_eq!((down["status"].clone(), down["error"].clone()), (Value::Null, json!("연결 실패")));
    }

    /// 이진 본문(파일 내려받기): 바이트끼리 견주고(깨진 바이트만 달라도 다름), 화면·저장에는 글 대신 크기만 둔다
    #[test]
    fn binary_bodies_are_compared_by_bytes_and_shown_by_size() {
        let raw = |bytes: &[u8]| Ok(LiveResponse { status: 200, headers: BTreeMap::from([("content-type".to_string(), "application/octet-stream".to_string())]), body: bytes.to_vec(), truncated: false });
        // 글자로 바꾸면 둘 다 'PK..\u{FFFD}' 로 같아 보이는 두 파일
        let (a, b) = (raw(b"PK\x03\x04\x00\xff\xfe-x"), raw(b"PK\x03\x04\x00\xfe\xff-x"));
        let c = compare_responses(&a, &b, &default_rules());
        assert_eq!(c.verdict, "different", "{:?}", c.diffs);
        assert_eq!(kinds(&c), vec![("body".to_string(), String::new())]);
        assert!(c.line.contains("이진 9바이트 ↔ 이진 9바이트"), "{}", c.line);
        assert_eq!(compare_responses(&a, &raw(b"PK\x03\x04\x00\xff\xfe-x"), &default_rules()).verdict, "same");
        // NUL 이 든 UTF-8 도 글로 보이지 않는다. 글 ↔ 이진 파일은 본문 형식이 다르다
        assert!(looks_binary(b"a\x00b") && !looks_binary("한글 글".as_bytes()));
        // 256KiB 에서 끊겨 끝 글자가 반만 남은 글은 글이다
        let cut = &"가나다".as_bytes()[..7];
        assert!(!looks_binary(cut));
        let c = compare_responses(&raw(b"plain"), &raw(b"a\x00b"), &default_rules());
        assert!(c.line.contains("본문 다름: 글 ↔ 이진 파일"), "{}", c.line);
        let side = side_json(&a, 3);
        assert_eq!((side["body"].clone(), side["text"].clone()), (Value::Null, json!("(이진 본문 9바이트 · 글로 보이지 않음)")));
    }

    /// 저장 직전에 NUL 을 대체 글자로 바꾼다(PostgreSQL 의 jsonb·text 는 NUL 을 받지 못해 저장이 통째로 실패한다). 칸 이름도 바꾼다
    #[test]
    fn stored_results_never_carry_nul_characters() {
        let got = without_nul(json!({ "a\u{0}b": ["x\u{0}", { "k": "y\u{0}z" }], "n": 1, "t": "그대로" }));
        assert_eq!(got, json!({ "a\u{FFFD}b": ["x\u{FFFD}", { "k": "y\u{FFFD}z" }], "n": 1, "t": "그대로" }));
        assert!(!serde_json::to_string(&got).unwrap().contains("\\u0000"));
    }

    /// 비밀번호·토큰류 칸은 견주기는 실제 값으로 하되, 돌려주고 저장하는 본문과 차이 목록에서는 값을 가린다(칸 이름·있는지·참거짓은 남김)
    #[test]
    fn secret_fields_are_compared_but_never_kept() {
        let mut body = json!({ "user": { "email": "kim@example.com", "password": "pw-1234", "accessToken": "jwt.a", "credentials": { "pin": 1234 }, "tokenExpired": false } });
        hide_secrets(&mut body, false);
        assert_eq!(body, json!({ "user": { "email": "kim@example.com", "password": SECRET_HIDDEN, "accessToken": SECRET_HIDDEN, "credentials": { "pin": SECRET_HIDDEN }, "tokenExpired": false } }));
        // 작가(author) 같은 이름은 비밀값이 아니다
        assert!(!secret_name("author") && secret_name("refresh_token") && secret_name("API_KEY") && secret_name("userPwd"));
        let a = live_json(200, json!({ "user": { "username": "kim", "token": "jwt.legacy.aaa" } }));
        let b = live_json(200, json!({ "user": { "username": "kim", "token": "jwt.new.bbb" } }));
        let mut c = compare_responses(&a, &b, &default_rules());
        assert_eq!((c.verdict, kinds(&c)), ("different", vec![("value".to_string(), "user.token".to_string())]));
        hide_secret_diffs(&mut c.diffs);
        assert_eq!((c.diffs[0]["asIs"].clone(), c.diffs[0]["toBe"].clone()), (json!(SECRET_HIDDEN), json!(SECRET_HIDDEN)));
        let side = side_json(&a, 1).to_string();
        assert!(!side.contains("jwt.legacy") && side.contains("kim"), "{side}");
        // '값 비교에서 뺄 칸'에 적으면 같다
        let rules = IgnoreRules::new(&clean_ignore_list(Some(&["token".into()])));
        assert_eq!(compare_responses(&a, &b, &rules).verdict, "same");
    }

    /// 가리는 규칙이 넓어지기 전에 저장한 결과(글 본문·보낸 요청 본문에 원문이 남은 것)도 지금 규칙으로 다시 가린다(읽을 때와 서버가 시작할 때). 여러 번 거쳐도 같다
    #[test]
    fn results_saved_before_the_wider_rule_are_hidden_again() {
        let mut detail = json!({
            "asIs": { "status": 200, "text": "{\"password\":\n  \"SEKRIT-1\"}", "headers": { "location": "/cb?token=SEKRIT-2" } },
            "toBe": { "status": 200, "text": "db.password=my SEKRIT-3 pass\n<credentials><pass>SEKRIT-4</pass></credentials>", "body": null },
            "request": { "body": "api_keys:\n  - SEKRIT-5\nname: kim" },
            "differences": [],
        });
        hide_saved_secrets(&mut detail);
        assert!(!detail.to_string().contains("SEKRIT") && detail["request"]["body"].as_str().unwrap().ends_with("name: kim"), "{detail}");
        let once = detail.clone();
        hide_saved_secrets(&mut detail);
        assert_eq!(detail, once);
    }

    /// 고치기 전에 저장된 동작 비교 결과(규칙 판 0)는 서버가 시작할 때 한 번 다시 가려 DB 에 써 둔다. 다시 돌려도 바꿀 것이 없다.
    /// 시험용 PostgreSQL 의 빈 DB 주소(`FEEDEV_TEST_DATABASE_URL`)를 줄 때만 돈다
    #[tokio::test]
    async fn results_saved_before_the_wider_rule_are_rewritten_once_in_the_db() {
        let Ok(url) = std::env::var("FEEDEV_TEST_DATABASE_URL") else {
            eprintln!("FEEDEV_TEST_DATABASE_URL 이 없어 DB 시험을 건너뜀");
            return;
        };
        let db = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let project = Uuid::new_v4();
        sqlx::query("insert into projects (id, slug, name) values ($1, $2, '다시 가리기 시험')").bind(project).bind(format!("rehide-{project}")).execute(&db).await.unwrap();
        let old = json!({ "asIs": { "text": "{\"password\":\n  \"SEKRIT-OLD-1\"}" }, "toBe": { "text": "<credentials><pass>SEKRIT-OLD-2</pass></credentials>" } });
        let (before, current) = (Uuid::new_v4(), Uuid::new_v4());
        for (id, rule) in [(before, 0i16), (current, SECRETS_RULE)] {
            sqlx::query("insert into equivalence_checks (id, project_id, version, interface_id, verdict, detail, secrets_rule) values ($1, $2, 'v0.1', $3, 'same', $4, $5)")
                .bind(id)
                .bind(project)
                .bind(id.to_string())
                .bind(&old)
                .bind(rule)
                .execute(&db)
                .await
                .unwrap();
        }
        assert!(rehide_saved_secrets(&db).await.unwrap() >= 1);
        let read = |id: Uuid| {
            let db = db.clone();
            async move { sqlx::query("select detail, secrets_rule from equivalence_checks where id = $1").bind(id).fetch_one(&db).await.map(|r| (r.get::<Value, _>("detail").to_string(), r.get::<i16, _>("secrets_rule"))).unwrap() }
        };
        let (detail, rule) = read(before).await;
        assert!(!detail.contains("SEKRIT") && rule == SECRETS_RULE, "{detail}");
        // 지금 판으로 저장한 결과는 고르지 않는다(이미 가려 저장했으므로)
        assert_eq!(read(current).await.1, SECRETS_RULE);
        assert_eq!(rehide_saved_secrets(&db).await.unwrap(), 0, "한 번만 한다");
        sqlx::query("delete from projects where id = $1").bind(project).execute(&db).await.unwrap();
    }

    fn live_raw(status: u16, headers: &[(&str, &str)], body: &str, truncated: bool) -> Result<LiveResponse, LiveFailure> {
        Ok(LiveResponse { status, headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: body.as_bytes().to_vec(), truncated })
    }

    /// JSON 으로 읽지 못한 본문(폼 꼴 토큰 응답·XML), 256KiB 에서 잘린 본문, Location(쿼리·조각)에서도 비밀값 이름의 값은 돌려주지도 저장하지도 않는다.
    /// 칸 이름·참거짓·null·빈 값, 비밀값이 아닌 칸은 그대로 둔다
    #[test]
    fn secrets_in_text_or_cut_bodies_and_locations_are_never_kept() {
        // 오래된 OAuth 토큰 엔드포인트의 폼 꼴 본문
        let form = side_json(&live_raw(200, &[("content-type", "application/x-www-form-urlencoded")], "access_token=eyJ.SEKRIT-A&refresh_token=SEKRIT-B&expires_in=3600&scope=read", false), 1);
        assert_eq!(form["text"], json!(format!("access_token={SECRET_HIDDEN}&refresh_token={SECRET_HIDDEN}&expires_in=3600&scope=read")));
        // 페이지 나누기 없는 목록 API 가 256KiB 를 넘어 잘린 JSON: 앞부분 글자에도 비밀번호·토큰 칸의 값이 남지 않는다
        let rows: Vec<String> = (0..4000)
            .map(|i| format!("{{\"id\":{i},\"email\":\"u{i}@example.com\",\"password\":\"pw-SEKRIT-{i}\",\"credentials\":{{\"apiKey\":\"SEKRIT-{i}\",\"pin\":98765}},\"token\":null,\"active\":true}}"))
            .collect();
        let big = format!("[{}]", rows.join(","));
        let side = side_json(&live_raw(200, &[("content-type", "application/json")], &big[..LIVE_BODY_LIMIT], true), 1);
        let text = side["text"].as_str().unwrap();
        assert!(side["truncated"] == json!(true) && side["bodyCut"] == json!(true) && text.chars().count() == RESPONSE_TEXT_LIMIT);
        assert!(!text.contains("SEKRIT") && !text.contains("98765"), "{}", &text[..300]);
        assert!(text.starts_with(&format!("[{{\"id\":0,\"email\":\"u0@example.com\",\"password\":\"{SECRET_HIDDEN}\",\"credentials\":{{\"apiKey\":\"{SECRET_HIDDEN}\",\"pin\":{SECRET_HIDDEN}}},\"token\":null,\"active\":true}}")), "{}", &text[..300]);
        // 3xx 의 Location(OAuth 콜백의 쿼리·조각에 실린 토큰, 경로에 붙은 세션 번호)
        let back = side_json(&live_raw(302, &[("location", "http://127.0.0.1:8080/cb?code=abc&token=SEKRIT-D#access_token=SEKRIT-E&state=xyz")], "", false), 1);
        assert_eq!(back["headers"]["location"], json!(format!("http://127.0.0.1:8080/cb?code=abc&token={SECRET_HIDDEN}#access_token={SECRET_HIDDEN}&state=xyz")));
        assert_eq!(hide_secret_text("/home;jsessionid=SEKRIT-C"), format!("/home;jsessionid={SECRET_HIDDEN}"));
        // 차이 목록의 Location 차이도 가린다(견주기는 실제 값으로 한다)
        let mut c = compare_responses(&live_raw(302, &[("location", "/cb?token=SEKRIT-F")], "", false), &live_raw(302, &[("location", "http://localhost:3000/cb2?token=SEKRIT-G")], "", false), &default_rules());
        assert_eq!(kinds(&c), vec![("header".to_string(), "location".to_string())]);
        hide_secret_diffs(&mut c.diffs);
        assert_eq!((c.diffs[0]["asIs"].clone(), c.diffs[0]["toBe"].clone()), (json!(format!("/cb?token={SECRET_HIDDEN}")), json!(format!("/cb2?token={SECRET_HIDDEN}"))));
        // XML(SOAP) 본문: 이름이 비밀값인 요소의 글과 속성 값
        let xml = side_json(&live_raw(200, &[("content-type", "text/xml")], "<auth><user>kim</user><ns:accessToken kind=\"jwt\">SEKRIT-H</ns:accessToken><session sessionId=\"SEKRIT-I\"/><password/></auth>", false), 1);
        assert_eq!(xml["text"], json!(format!("<auth><user>kim</user><ns:accessToken kind=\"jwt\">{SECRET_HIDDEN}</ns:accessToken><session sessionId=\"{SECRET_HIDDEN}\"/><password/></auth>")));
        // 글 꼴의 JSON·자바스크립트·YAML: 참거짓·null·빈 값은 남긴다
        let js = "callback({\"apiKey\": \"SEKRIT-J\", \"tokenExpired\": false, \"secret\": \"\", 'pwd': 'SEKRIT-K'}); password: SEKRIT-L";
        assert_eq!(hide_secret_text(js), format!("callback({{\"apiKey\": \"{SECRET_HIDDEN}\", \"tokenExpired\": false, \"secret\": \"\", 'pwd': '{SECRET_HIDDEN}'}}); password: {SECRET_HIDDEN}"));
        let h = SECRET_HIDDEN;
        // 값이 다음 줄에 있는 꼴: JSON 의 줄바꿈 뒤 값, YAML 목록·묶음·여러 줄 글(칸 이름 자리보다 더 들여쓴 줄들, 같은 자리의 '- ' 목록 줄)
        let next_line = hide_secret_text("{\"password\":\n  \"SEKRIT-M\"}");
        assert_eq!(next_line, format!("{{\"password\":\n  \"{h}\"}}"));
        let yaml = "api_keys:\n  - SEKRIT-N1\n  - SEKRIT-N2\ndb:\n  credentials:\n    user: admin\n    pass: SEKRIT-O\n    enabled: true\n  host: db.local\n\
                    private_key: |\n  -----BEGIN KEY-----\n  SEKRIT-P\ntokens:\n- SEKRIT-Q\nname: kim\npassword:\nuser: lee";
        let yaml_hidden = hide_secret_text(yaml);
        assert_eq!(
            yaml_hidden,
            format!("api_keys:\n  - {h}\n  - {h}\ndb:\n  credentials:\n    user: {h}\n    pass: {h}\n    enabled: true\n  host: db.local\nprivate_key: |\n  {h}\n  {h}\ntokens:\n- {h}\nname: kim\npassword:\nuser: lee")
        );
        // '&' 가 없는 줄(설정 파일 꼴)의 '=' 값과 묶음 밖의 ':' 값은 줄 끝까지(빈칸·쉼표가 든 값). 묶음 안의 ':' 값은 예전처럼 ',' 에서 끝난다
        let props = hide_secret_text("db.password=my secret pass\ndb.user=kim\npassword: abc,def\nsecret: two words, more\n{\"apiKey\": abc, \"user\": \"kim\"}");
        assert_eq!(props, format!("db.password={h}\ndb.user=kim\npassword: {h}\nsecret: {h}\n{{\"apiKey\": {h}, \"user\": \"kim\"}}"));
        // XML: 이름이 비밀값인 요소는 짝이 되는 닫는 꼬리표까지 안의 글(자식 요소의 글·속성 값, CDATA)을 모두 가린다(요소 이름은 남김)
        let soap = hide_secret_text("<auth><credentials><user>u-1</user><pass>SEKRIT-R</pass></credentials><name>kim</name><secret><key id=\"SEKRIT-S\"/><![CDATA[SEKRIT-T]]></secret></auth>");
        assert_eq!(soap, format!("<auth><credentials><user>{h}</user><pass>{h}</pass></credentials><name>kim</name><secret><key id=\"{h}\"/><![CDATA[{h}]]></secret></auth>"));
        let pretty = hide_secret_text("<credentials>\n  <user>u-2</user>\n</credentials>\n<name>kim</name>");
        assert_eq!(pretty, format!("<credentials>\n  <user>{h}</user>\n</credentials>\n<name>kim</name>"));
        // 잘린 XML 본문: 닫는 꼬리표가 없으면 글 끝까지 그 요소 안으로 본다
        let cut = hide_secret_text("<auth><credentials><user>u-3</user><pass>SEKRIT-U");
        assert_eq!(cut, format!("<auth><credentials><user>{h}</user><pass>{h}"));
        // 글 속의 비교(`a<tokenLimit && b>0`)는 꼬리표가 아니다
        let code = "if (a<tokenLimit && b>0) { run(); } // 끝";
        assert_eq!(hide_secret_text(code), code);
        // 비밀값이 없는 글은 그대로이고, 가린 글은 여러 번 거쳐도 같다
        let plain = "<html><p>비밀번호를 잊으셨나요? 12:30 주문</p><a href=\"/orders?page=2&sort=desc\">다음</a></html>";
        assert_eq!(hide_secret_text(plain), plain);
        for hidden in [form["text"].as_str().unwrap(), text, back["headers"]["location"].as_str().unwrap(), xml["text"].as_str().unwrap(), &next_line, &yaml_hidden, &props, &soap, &pretty, &cut] {
            assert_eq!(hide_secret_text(hidden), hidden);
        }
        // 자르기는 가린 뒤에 한다: 가려서 길어진 글도 한도(글자 수)를 넘지 않는다
        let many = "pwd=1&".repeat(RESPONSE_TEXT_LIMIT / 6);
        let side = side_json(&live_raw(200, &[], &many, false), 1);
        assert!(side["text"].as_str().unwrap().chars().count() == RESPONSE_TEXT_LIMIT && side["bodyCut"] == json!(true) && !side["text"].as_str().unwrap().contains("=1&"));
    }

    /// 닫는 꼬리표가 없는 비밀값 이름 꼬리표가 많은 글(짝 없는 꼬리표, 명령 줄 도움말, 문서 자리표시, 끝에 XML 예시가 붙은 문서,
    /// 속성 따옴표가 닫히지 않은 글, 주석·CDATA 안의 꼬리표)도 꼬리표마다 글 끝까지 다시 훑지 않는다. 응답 한도(256KiB)의 글이 최적화 없는 시험 빌드에서도
    /// 1초 안에 끝나고, 가린 결과는 그대로다
    #[test]
    fn unclosed_secret_tags_are_hidden_without_rescanning_the_text() {
        let h = SECRET_HIDDEN;
        // (머리, 되풀이할 조각, 꼬리) → (응답 한도를 채운 글, 되풀이 수)
        let fill = |head: &str, unit: &str, tail: &str| {
            let n = (LIVE_BODY_LIMIT - head.len() - tail.len()) / unit.len();
            (format!("{head}{}{tail}", unit.repeat(n)), n)
        };
        let (cli, n_cli) = fill("사용법: tool [선택]\n", "  --password <password>   비밀번호\n", "");
        let (doc, n_doc) = fill("요청 예시\n", "Authorization: Bearer <token>\n", "");
        let (bare, _) = fill("x", "<token>", "");
        let (example, n_example) = fill("x", "<token>", "<token>SEKRIT-X</token>");
        // 닫는 꼬리표를 찾는 훑기가 시작 자리에 따라 따옴표 안팎을 바꿔 읽어 여러 갈래로 나뉜다(따옴표가 한 가지면 두 갈래, 두 가지면 세 갈래)
        let (quotes, _) = fill("x", "<token><a x=\"", "</token>");
        let (quotes3, _) = fill("x", "<token><a x=\"'", "</token>");
        // 주석·CDATA 안의 꼬리표에서 시작한 훑기는 그 밖의 꼬리표에서 앞의 훑기가 지난 길에 닿는다
        let (comments, n_comments) = fill("x", "<token><!--<token><token>-->", "</token>");
        let (cdata, n_cdata) = fill("x", "<token><![CDATA[<token><token>]]>", "</token>");
        let cases = [
            (cli, format!("사용법: tool [선택]\n  --password <password>{}   {h}\n", format!("   {h} <password>").repeat(n_cli - 1))),
            (doc, format!("요청 예시\nAuthorization: Bearer <token>{}\n", format!("\n{h} <token>").repeat(n_doc - 1))),
            (bare.clone(), bare),
            (example, format!("x{}<token>{h}</token>", "<token>".repeat(n_example))),
            (quotes.clone(), quotes),
            (quotes3.clone(), quotes3),
            (comments, format!("x{}<token><!--{h}--></token>", format!("<token><!--<token><token>{h}").repeat(n_comments - 1))),
            (cdata, format!("x{}<token><![CDATA[{h}]]></token>", format!("<token><![CDATA[<token><token>{h}").repeat(n_cdata - 1))),
        ];
        // 글자 at 둘레(실패 글에 큰 글을 통째로 싣지 않는다)
        let around = |s: &str, at: usize| s.chars().skip(at.saturating_sub(30)).take(60).collect::<String>();
        for (text, want) in &cases {
            let head = around(text, 0);
            let started = Instant::now();
            let got = hide_secret_text(text);
            let took = started.elapsed();
            assert!(took < Duration::from_secs(1), "{}KiB 글({head:?}…)을 가리는 데 {took:?}", text.len() / 1024);
            let differ = got.chars().zip(want.chars()).position(|(a, b)| a != b).unwrap_or(got.chars().count().min(want.chars().count()));
            assert!(got == *want, "{head:?}… 의 {differ}번째 글자부터 다름: {:?} ↔ {:?}", around(&got, differ), around(want, differ));
        }
    }

    /// 그 자리부터 꼬리표를 차례로 끝까지 훑어 찾는 닫는 꼬리표 자리(앞의 훑기나 만들어 둔 표를 쓰지 않는다. 견줄 기준).
    /// 꼬리표 끝(`tag_end`)·이름 글자(`tag_name_byte`)만 함께 쓰고 나머지는 처음 넣은 찾기 그대로다
    fn xml_close(text: &str, from: usize, name: &str) -> Option<usize> {
        let b = text.as_bytes();
        let mut depth = 1usize;
        let mut i = from;
        while let Some(at) = text[i..].find('<') {
            let t = i + at;
            let rest = &text[t..];
            if rest.starts_with("<!--") {
                i = t + rest.find("-->")? + 3;
                continue;
            }
            if rest.starts_with("<![CDATA[") {
                i = t + rest.find("]]>")? + 3;
                continue;
            }
            let close = b.get(t + 1) == Some(&b'/');
            let start = if close { t + 2 } else { t + 1 };
            let mut end = start;
            while end < b.len() && tag_name_byte(b[end]) {
                end += 1;
            }
            let after = tag_end(b, end);
            if &text[start..end] == name {
                if close {
                    depth -= 1;
                    if depth == 0 {
                        return Some(t);
                    }
                } else if !(after >= 2 && b[after - 1] == b'>' && b[after - 2] == b'/') {
                    depth += 1;
                }
            }
            i = after.max(t + 1);
        }
        None
    }

    /// 닫는 꼬리표 찾기에서 앞의 훑기를 다시 써도 찾는 자리와 가린 결과는 꼬리표마다 끝까지 훑을 때와 같다
    /// (같은 이름 요소의 겹침, 짝 없는 꼬리표 뒤의 요소, 주석·CDATA 속 꼬리표, 속성 값 속 '>'·'<', 닫지 않은 주석, 잘린 본문)
    #[test]
    fn reusing_earlier_close_tag_scans_finds_the_same_closes() {
        let plain = |text: &str| hide_secret_text_with(text, |from, name| xml_close(text, from, name));
        let h = SECRET_HIDDEN;
        // 짝 없는 꼬리표는 다음 꼬리표까지, 그 뒤에 온 같은 이름 요소는 짝까지 가린다(뒤 요소의 짝은 앞 꼬리표의 훑기를 다시 써서 찾음)
        assert_eq!(hide_secret_text("x<token>A<token>B</token>C"), format!("x<token>{h}<token>{h}</token>C"));
        let small = |unit: &str| format!("x{}", unit.repeat(40));
        let crafted = [
            "x<token>A<token>B</token>C</token>D".to_string(),
            "x<token><token><token>S</token>T</token>".into(),
            "x<token>a<!-- <token> -->b</token>c<token>d".into(),
            "x<!-- <token>a<token>b --></token>c</token>".into(),
            "x<token a=\"x>y<token>\">S</token></token>u".into(),
            "x<token>a<![CDATA[</token>]]>b</token>c".into(),
            "x<token>a<!-- 닫지 않은 주석 <token> </token>".into(),
            "x<token/>a<token>b</token><token>".into(),
            "x<ns:token>a</ns:token><token>b<ns:token>c</token>".into(),
            "<doc><token>a<token>b</doc>".into(),
            small("  --password <password>   비밀번호\n"),
            small("Authorization: Bearer <token>\n"),
            format!("{}<token>SEKRIT</token>", small("<token>")),
            format!("{}<pass>SEKRIT</pass>{}", small("<pass>a<token>"), small("</token>")),
            format!("{}</token>", small("<token><a x=\"")),
            format!("{}</token>", small("<token><a x=\"'")),
            format!("{}</token>", small("<token><!--<token><token>-->")),
            format!("{}</token>", small("<token><![CDATA[<token><token>]]>")),
            "callback({\"apiKey\": \"S\", 'pwd': 'S'}); password: S".into(),
            "api_keys:\n  - S\ndb:\n  credentials:\n    pass: S\nprivate_key: |\n  S\nname: kim".into(),
            "<auth><credentials><user>u</user><pass>S</pass></credentials><secret><key id=\"S\"/><![CDATA[S]]></secret></auth>".into(),
            "<auth><credentials><user>u-3</user><pass>S".into(),
            "if (a<tokenLimit && b>0) { run(); }".into(),
        ];
        for text in &crafted {
            assert_eq!(hide_secret_text(text), plain(text), "{text:?}");
        }
        // 조각을 아무렇게나 이은 글: 가린 결과가 같고, '>' 다음 자리마다 차례로(거꾸로·뒤섞어서도) 물은 닫는 꼬리표 자리가 같다
        let parts = [
            "<token>", "</token>", "<pass>", "</pass>", "<token/>", "<ns:token>", "</ns:token>", "<token a='>'>", "<a x=\"", "\">", "'", "<!--", "-->", "<![CDATA[", "]]>", "<b>", "</b>", "abc",
            " ", "\n", "password: ", "pwd=", "&", "\"", ">", "<", "/>", "{", "}", ":",
        ];
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..3000 {
            let mut text = if round % 4 == 0 { String::new() } else { "x".to_string() };
            for _ in 0..next() % 48 {
                text.push_str(parts[(next() % parts.len() as u64) as usize]);
            }
            assert_eq!(hide_secret_text(&text), plain(&text), "{text:?}");
            let ends: Vec<usize> = text.match_indices('>').map(|(at, _)| at + 1).collect();
            let mut shuffled = ends.clone();
            for k in (1..shuffled.len()).rev() {
                shuffled.swap(k, (next() % (k as u64 + 1)) as usize);
            }
            for order in [ends.clone(), ends.into_iter().rev().collect(), shuffled] {
                let mut closes = XmlCloses::default();
                for &from in &order {
                    for name in ["token", "pass", "ns:token"] {
                        assert_eq!(closes.find(&text, from, name), xml_close(&text, from, name), "{text:?} {from} {name}");
                    }
                }
            }
        }
    }

    /// 닫는 꼬리표 찾기가 만든 표마다의 항목 수: (꼬리표마다 다음 꼬리표, 길에 남은 꼬리표, 이름별 깊이 합, 닫는 꼬리표)
    fn close_search_sizes(closes: &XmlCloses) -> [usize; 4] {
        [
            closes.links.as_ref().map_or(0, |links| links.at.len()),
            closes.path.iter().filter(|&&p| p != XML_NONE).count(),
            closes.depths.values().map(Vec::len).sum(),
            closes.closes.values().map(Vec::len).sum(),
        ]
    }

    /// 서로 다른 비밀값 이름이 많은 글(이름마다 같은 이름 요소가 겹친 꼴, 닫는 꼬리표가 주석·CDATA 안에 있는 꼴)도 이름마다 글을 다시 훑지 않는다.
    /// 16KiB 와 응답 한도(256KiB)의 글이 최적화 없는 시험 빌드에서도 1초 안에 끝나고, 닫는 꼬리표를 찾으려고 만든 표마다 항목 수가 글 속 꼬리표('<') 수를
    /// 넘지 않는다. 닫는 꼬리표가 없는 꼬리표가 많은 꼴(`unclosed_secret_tags_are_hidden_without_rescanning_the_text`)도 같다. 가린 결과는 끝까지 훑는 찾기와 같다
    #[test]
    fn many_secret_names_are_hidden_without_rescanning_the_text_for_each_name() {
        /// 이름을 바꿔 가며(`k`) 되풀이할 조각으로 `limit` 바이트까지 채운 글
        fn named(limit: usize, unit: impl Fn(usize) -> String) -> String {
            let mut text = String::from("x");
            for k in 0.. {
                let piece = unit(k);
                if text.len() + piece.len() > limit {
                    break;
                }
                text.push_str(&piece);
            }
            text
        }
        /// 머리, 되풀이할 조각, 꼬리로 `limit` 바이트를 채운 글
        fn fill(limit: usize, head: &str, unit: &str, tail: &str) -> String {
            format!("{head}{}{tail}", unit.repeat((limit - head.len() - tail.len()) / unit.len()))
        }
        /// (꼴 이름, 바이트 수를 주면 그만큼 채운 글)
        type Form = (&'static str, fn(usize) -> String);
        // 앞의 셋은 서로 다른 이름이 많은 꼴(가릴 글이 없어 가린 결과가 글 그대로다), 나머지는 3차 시험의 꼴
        let forms: [Form; 11] = [
            ("이름마다 같은 이름 요소가 겹친 글", |limit| named(limit, |k| format!("<token{k}><token{k}></token{k}>"))),
            ("이름마다 닫는 꼬리표가 주석 안에 있는 글", |limit| named(limit, |k| format!("<token{k}><!--</token{k}>-->"))),
            ("이름마다 닫는 꼬리표가 CDATA 안에 있는 글", |limit| named(limit, |k| format!("<token{k}><![CDATA[</token{k}>]]>"))),
            ("명령 줄 도움말", |limit| fill(limit, "사용법: tool [선택]\n", "  --password <password>   비밀번호\n", "")),
            ("문서 자리표시", |limit| fill(limit, "요청 예시\n", "Authorization: Bearer <token>\n", "")),
            ("짝 없는 꼬리표", |limit| fill(limit, "x", "<token>", "")),
            ("끝에 XML 예시가 붙은 글", |limit| fill(limit, "x", "<token>", "<token>SEKRIT-X</token>")),
            ("속성 따옴표 두 갈래", |limit| fill(limit, "x", "<token><a x=\"", "</token>")),
            ("속성 따옴표 세 갈래", |limit| fill(limit, "x", "<token><a x=\"'", "</token>")),
            ("주석 안의 꼬리표", |limit| fill(limit, "x", "<token><!--<token><token>-->", "</token>")),
            ("CDATA 안의 꼬리표", |limit| fill(limit, "x", "<token><![CDATA[<token><token>]]>", "</token>")),
        ];
        let plain = |text: &str| hide_secret_text_with(text, |from, name| xml_close(text, from, name));
        for (i, (label, form)) in forms.iter().enumerate() {
            let small = form(4 * 1024);
            assert!(hide_secret_text(&small) == plain(&small), "{label}: 끝까지 훑는 찾기와 가린 결과가 다름");
            for limit in [16 * 1024, LIVE_BODY_LIMIT] {
                let text = form(limit);
                let tags = text.matches('<').count();
                let mut closes = XmlCloses::default();
                let started = Instant::now();
                let got = hide_secret_text_with(&text, |from, name| closes.find(&text, from, name));
                let took = started.elapsed();
                let sizes = close_search_sizes(&closes);
                assert!(sizes.iter().all(|&n| n <= tags), "{label}({}KiB): 표의 항목 수 {sizes:?} 가 꼬리표 수 {tags} 를 넘음", limit / 1024);
                assert!(took < Duration::from_secs(1), "{label}({}KiB)를 가리는 데 {took:?}", limit / 1024);
                assert!(i >= 3 || got == text, "{label}({}KiB): 가릴 글이 없는데 바뀜", limit / 1024);
            }
        }
    }

    /// 닫는 꼬리표 자리는 어느 자리에서 어느 차례로 물어도(속성 따옴표·`\`·주석·CDATA 안, 처리 지시, 닫지 않은 꼬리표·주석, 이름 여럿)
    /// 그 자리부터 끝까지 훑어 찾은 자리와 같고, 가린 결과도 같다. 물은 뒤 표마다 항목 수는 글 속 꼬리표 수를 넘지 않는다
    #[test]
    fn close_tags_asked_from_any_place_match_a_full_scan() {
        let plain = |text: &str| hide_secret_text_with(text, |from, name| xml_close(text, from, name));
        let parts = [
            "<token>", "</token>", "<pass>", "</pass>", "<token/>", "<ns:token>", "</ns:token>", "<token a='>'>", "<a x=\"", "\">", "'", "<!--", "-->", "<![CDATA[", "]]>", "<b>",
            "</b>", "abc", " ", "\n", "password: ", "pwd=", "&", "\"", ">", "<", "/>", "{", "}", ":", "<token1>", "</token1>", "<!-->", "</token >", "<token\n>", "</tok", "en>",
            "<token x=\"</token>\">", "<?xml?>", "<!DOCTYPE x>", "=", "\\", "\\\"", "\\'", "<a x='", "<token2>", "</token2>", "<token2 a=\"x\"/>", "<![CDATA[<token>]]>",
            "<!--</token>-->", "<-", "가",
        ];
        let names = ["token", "pass", "ns:token", "token1", "token2", "t"];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..1200 {
            let mut text = ["", "x", "<"][round % 3].to_string();
            for _ in 0..next() % 40 {
                text.push_str(parts[(next() % parts.len() as u64) as usize]);
            }
            assert_eq!(hide_secret_text(&text), plain(&text), "{text:?}");
            let tags = text.matches('<').count();
            let froms: Vec<usize> = (0..=text.len()).filter(|&at| text.is_char_boundary(at)).collect();
            let mut shuffled = froms.clone();
            for k in (1..shuffled.len()).rev() {
                shuffled.swap(k, (next() % (k as u64 + 1)) as usize);
            }
            for order in [froms.clone(), froms.iter().rev().copied().collect(), shuffled] {
                let mut closes = XmlCloses::default();
                for &from in &order {
                    let name = names[(next() % names.len() as u64) as usize];
                    assert_eq!(closes.find(&text, from, name), xml_close(&text, from, name), "{text:?} {from} {name}");
                }
                let sizes = close_search_sizes(&closes);
                assert!(sizes.iter().all(|&n| n <= tags), "{text:?}: {sizes:?} > {tags}");
            }
        }
    }

    /// 가리는 규칙이 넓어지기 전에 저장된 결과도 돌려줄 때 같은 규칙으로 가린다(이미 가린 결과는 그대로)
    #[test]
    fn saved_results_are_hidden_again_when_read() {
        let mut detail = json!({
            "asIs": { "status": 302, "headers": { "location": "/cb?token=SEKRIT-1" }, "body": null, "text": "access_token=SEKRIT-2&expires_in=60" },
            "toBe": { "status": 200, "headers": {}, "body": { "user": { "password": "SEKRIT-3", "name": "kim" } }, "text": null },
            "request": { "method": "POST", "url": "/login", "body": { "password": "SEKRIT-4" } },
            "differences": [{ "kind": "header", "path": "location", "asIs": "/cb?token=SEKRIT-5", "toBe": null }, { "kind": "value", "path": "user.token", "asIs": "SEKRIT-6", "toBe": "x" }],
        });
        hide_saved_secrets(&mut detail);
        let shown = detail.to_string();
        assert!(!shown.contains("SEKRIT") && shown.contains("expires_in=60") && shown.contains("kim"), "{shown}");
        let again = {
            let mut d = detail.clone();
            hide_saved_secrets(&mut d);
            d
        };
        assert_eq!(again, detail);
    }

    /// 시간 초과는 연결 실패와 다르게 알린다(서버는 떠 있다. 다시 견주거나 조회 범위를 줄인다)
    #[test]
    fn a_timed_out_side_is_not_reported_as_a_refused_connection() {
        let slow: Result<LiveResponse, LiveFailure> = Err(LiveFailure { status: None, message: "응답 시간 초과(5초 안에 응답하지 않음)".into(), timed_out: true });
        let c = compare_responses(&live_json(200, json!({})), &slow, &default_rules());
        assert_eq!((c.verdict, c.line.as_str()), ("error", "TO-BE 응답 시간 초과"));
        assert!(c.notes.iter().any(|n| n.contains("5초까지 기다립니다")), "{:?}", c.notes);
        assert!(!c.notes.iter().any(|n| n.contains("서버가 떠 있는지")), "{:?}", c.notes);
        let down: Result<LiveResponse, LiveFailure> = Err(LiveFailure { status: None, message: "연결 실패".into(), timed_out: false });
        let c = compare_responses(&down, &slow, &default_rules());
        assert_eq!(c.line, "AS-IS 연결 실패 · TO-BE 응답 시간 초과");
        assert!(c.notes.iter().any(|n| n.contains("서버가 떠 있는지")) && c.notes.iter().any(|n| n.contains("5초까지")), "{:?}", c.notes);
    }

    /// 두 시스템이 같은 응답이지만 성공(2xx)이 아니면(로그인으로 보낸 3xx, 같은 오류) 같음으로 두되 요약 줄을 '성공 경로 미확인'으로 시작한다(F-2).
    /// 세션 로그인 레거시를 Spring Boot 3 로 다시 만들면 보호된 GET 이 양쪽 모두 302 /login 이라 업무 응답을 하나도 견주지 않고 통과율 100% 가 되던 재현.
    /// 3xx 는 어디로 보냈는지를 단일 실호출과 같은 말로 적되 Location 의 경로만 쓴다(이 컴퓨터 주소·쿼리는 뺀다). 2xx 같음의 요약 줄은 빈 글 그대로
    #[test]
    fn same_answers_that_are_not_success_are_marked_unconfirmed() {
        let redirect = |loc: &str| {
            let mut headers = BTreeMap::new();
            headers.insert("location".to_string(), loc.to_string());
            Ok(LiveResponse { status: 302, headers, body: Vec::new(), truncated: false })
        };
        let c = compare_responses(&redirect("http://127.0.0.1:18080/login?next=/api/orders&token=abc"), &redirect("http://localhost:3000/login?next=/api/orders&token=abc"), &default_rules());
        assert_eq!(c.verdict, "same");
        assert_eq!(c.line, "성공 경로 미확인(HTTP 302 · 로그인 페이지로 보냄 · 인증 필요(Location: /login))");
        assert!(!c.line.contains("127.0.0.1") && !c.line.contains("token=") && !c.line.contains("18080"), "{}", c.line);
        assert!(c.notes.iter().any(|n| n.contains("성공 경로를 확인한 것은 아닙니다") && n.contains("Authorization")), "{:?}", c.notes);
        // 로그인이 아닌 곳으로 보낸 3xx
        let c = compare_responses(&redirect("/home"), &redirect("/home"), &default_rules());
        assert_eq!(c.line, "성공 경로 미확인(HTTP 302 · 다른 주소로 보냄(Location: /home))");
        // 두 시스템의 같은 오류
        let c = compare_responses(&live_json(401, json!({ "error": "x" })), &live_json(401, json!({ "error": "x" })), &default_rules());
        assert_eq!((c.verdict, c.line.as_str()), ("same", "성공 경로 미확인(HTTP 401 · 두 시스템 모두 같은 오류)"));
        assert!(c.notes.iter().any(|n| n.contains("성공 경로를 확인한 것은 아닙니다")), "{:?}", c.notes);
        // 2xx 같음은 빈 줄, 다르면 평소 요약(상태부터)
        let c = compare_responses(&live_json(200, json!({ "a": 1 })), &live_json(200, json!({ "a": 1 })), &default_rules());
        assert_eq!((c.verdict, c.line.as_str()), ("same", ""));
        assert!(!c.notes.iter().any(|n| n.contains("성공 경로")), "{:?}", c.notes);
        let c = compare_responses(&redirect("/login"), &live_json(200, json!({})), &default_rules());
        assert!(c.verdict == "different" && c.line.starts_with("상태 302 ↔ 200"), "{}", c.line);
        // 이 규칙 전에 저장된 결과(요약 줄이 빈 글)도 읽을 때 앞머리를 채운다. 이미 있으면 그대로
        assert_eq!(stored_diff_summary("same", Some(302), String::new()), "성공 경로 미확인(HTTP 302)");
        assert_eq!(stored_diff_summary("same", Some(404), "성공 경로 미확인(HTTP 404 · 두 시스템 모두 같은 오류)".into()), "성공 경로 미확인(HTTP 404 · 두 시스템 모두 같은 오류)");
        assert_eq!(stored_diff_summary("same", Some(200), String::new()), "");
        assert_eq!(stored_diff_summary("different", Some(404), "상태 404 ↔ 200".into()), "상태 404 ↔ 200");
        assert_eq!(stored_diff_summary("error", None, "TO-BE 연결 실패".into()), "TO-BE 연결 실패");
    }

    /// 보여 주는 보낸 주소(결과·저장·감사 기록): 이름이 비밀값 꼴인 쿼리·경로값 자리에는 값 대신 가린 글을 둔다. 보내는 주소는 실제 값 그대로
    #[test]
    fn secret_query_and_path_values_are_hidden_in_the_shown_address() {
        let path = BTreeMap::from([("token".to_string(), "reset-SEKRIT".to_string()), ("id".to_string(), "7".to_string())]);
        let query = BTreeMap::from([
            ("access_token".to_string(), "SEKRIT-TOKEN-123".to_string()),
            ("page".to_string(), "2".to_string()),
            ("apiKey".to_string(), String::new()),
        ]);
        let template = "/api/users/{id}/reset/{token}";
        assert_eq!(resolve_request_path(template, &path, &query), "/api/users/7/reset/reset-SEKRIT?access_token=SEKRIT-TOKEN-123&page=2");
        assert_eq!(shown_request_path(template, &path, &query), format!("/api/users/7/reset/{SECRET_HIDDEN}?access_token={SECRET_HIDDEN}&page=2"));
        // 비운 경로값은 보낸 대로(sample-1. 비밀값이 아니다), 비밀값이 아닌 이름은 그대로
        assert_eq!(shown_request_path("/api/reset/{token}", &BTreeMap::new(), &BTreeMap::new()), "/api/reset/sample-1");
        let plain = BTreeMap::from([("author".to_string(), "kim".to_string())]);
        assert_eq!(shown_request_path("/api/articles", &BTreeMap::new(), &plain), "/api/articles?author=kim");
    }

    /// 실호출·동작 비교의 실패 글에는 보낸 주소(reqwest 의 ' for url (…)')가 없다. 쿼리에 든 토큰이 실패 글을 거쳐 결과·저장·감사 기록에 남지 않게
    #[tokio::test]
    async fn failure_messages_do_not_carry_the_request_address() {
        let port = {
            let idle = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            idle.local_addr().unwrap().port()
        };
        let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let err = client.get(format!("http://127.0.0.1:{port}/notices?access_token=SEKRIT-TOKEN-123")).send().await.unwrap_err();
        assert!(err.to_string().contains("SEKRIT-TOKEN-123"), "reqwest 글에는 보낸 주소가 든다: {err}");
        let fail = live_failure(None, "연결 실패", &err);
        assert!(!fail.message.contains("SEKRIT") && !fail.message.contains("for url"), "{}", fail.message);
        assert!(fail.message.starts_with("연결 실패(그 주소·포트에서 듣는 서버가 없음)"), "{}", fail.message);
        let side = side_json(&Err(fail), 1).to_string();
        assert!(!side.contains("SEKRIT"), "{side}");
    }

    // ---- 화면 연결의 데이터 영역(dataElements) ----

    /// 데이터 영역 시험용 원본. 화면 진입 GET(기관 목록), 신청 POST, 변경 확인 GET(목록 다시 조회), 목록 조회 GET, 검색 GET, 현황판 GET,
    /// 같은 API 를 부르는 두 동작(사용자 목록: 화면 진입과 [검색])
    fn data_area_model() -> Value {
        json!({
            "interfaces": [
                { "id": "IF-T-01", "name": "기관 목록", "method": "GET", "path": "/institutions", "function": "FN-T-01" },
                { "id": "IF-T-02", "name": "예약 신청", "method": "POST", "path": "/requests", "function": "FN-T-02" },
                { "id": "IF-T-03", "name": "변경 확인", "method": "GET", "path": "/board/changes", "function": "FN-T-03" },
                { "id": "IF-T-04", "name": "예약 목록", "method": "GET", "path": "/appointments", "function": "FN-T-04" },
                { "id": "IF-T-05", "name": "기관 검색", "method": "GET", "path": "/institutions/search", "function": "FN-T-05" },
                { "id": "IF-T-07", "name": "현황판", "method": "get", "path": "/board", "function": "FN-T-07" },
                { "id": "IF-T-08", "name": "사용자 목록", "method": "GET", "path": "/users", "function": "FN-T-08" }
            ],
            "actions": [
                { "id": "ACT-T-01", "label": "기관 목록 조회", "trigger": "화면 진입", "function": "FN-T-01", "interface": "IF-T-01", "result": "기관 목록 표시(이미지 포함)" },
                { "id": "ACT-T-02", "label": "예약 신청", "trigger": "[신청하기] 누름", "function": "FN-T-02", "interface": "IF-T-02", "result": "신청 접수 표시(상태: 확정 대기)" },
                { "id": "ACT-T-03", "label": "변경 확인", "trigger": "[지금 갱신] 누름", "function": "FN-T-03", "interface": "IF-T-03", "result": "변경이 있으면 목록 다시 조회, 새신청 표시" },
                { "id": "ACT-T-04", "label": "예약 목록 조회", "trigger": "화면 진입", "function": "FN-T-04", "interface": "IF-T-04", "result": "상태별 목록 표시" },
                { "id": "ACT-T-05", "label": "기관 검색", "trigger": "[검색] 누름", "function": "FN-T-05", "interface": "IF-T-05", "result": "검색한 기관 표시" },
                { "id": "ACT-T-07", "label": "현황판 조회", "trigger": "화면 진입", "function": "FN-T-07", "interface": "IF-T-07", "result": "확정 대기 신청, 오늘 진료 표시" },
                { "id": "ACT-T-08", "label": "사용자 목록 조회", "trigger": "화면 진입", "function": "FN-T-08", "interface": "IF-T-08", "result": "사용자 표시" },
                { "id": "ACT-T-09", "label": "사용자 검색", "trigger": "[검색] 누름", "function": "FN-T-09", "interface": "IF-T-08", "result": "찾은 사용자 표시" },
                { "id": "ACT-T-10", "label": "주기 정리", "trigger": "매일 0시", "function": "FN-T-10", "system": true, "result": "지난 기록 정리" }
            ],
            "screens": [
                { "id": "UI-T-010", "title": "기관 선택", "onLoad": "ACT-T-01", "elements": [
                    { "id": "UI-T-010-01", "label": "진행 단계 표시", "type": "표시" },
                    { "id": "UI-T-010-02", "label": "기관 목록", "type": "목록", "function": "FN-T-01" },
                    { "id": "UI-T-010-03", "label": "기관 이미지", "type": "표시", "function": "FN-T-01" },
                    { "id": "UI-T-010-04", "label": "검색 버튼", "type": "버튼", "function": "FN-T-01", "action": "ACT-T-05" }
                ] },
                { "id": "UI-T-020", "title": "신청 확인", "elements": [
                    { "id": "UI-T-020-01", "label": "증상 메모", "type": "입력", "function": "FN-T-02" },
                    { "id": "UI-T-020-02", "label": "신청하기 버튼", "type": "버튼", "function": "FN-T-02", "action": "ACT-T-02" },
                    { "id": "UI-T-020-03", "label": "신청 접수 결과", "type": "표시" },
                    { "id": "UI-T-020-04", "label": "확정 방식 안내", "type": "안내" },
                    { "id": "UI-T-020-05", "label": "상담 방식", "type": "선택", "function": "FN-T-02" }
                ] },
                { "id": "UI-T-030", "title": "내 예약", "onLoad": "ACT-T-04", "elements": [
                    { "id": "UI-T-030-01", "label": "예약 현황", "type": "목록" },
                    { "id": "UI-T-030-02", "label": "상태 탭", "type": "선택" }
                ] },
                { "id": "UI-T-031", "title": "내 예약(두 목록)", "onLoad": "ACT-T-04", "elements": [
                    { "id": "UI-T-031-01", "label": "예약 현황", "type": "목록" },
                    { "id": "UI-T-031-02", "label": "지난 예약", "type": "목록" }
                ] },
                { "id": "UI-T-040", "title": "예약 현황판", "onLoad": "ACT-T-07", "elements": [
                    { "id": "UI-T-040-01", "label": "새 신청 표시", "type": "표시" },
                    { "id": "UI-T-040-02", "label": "갱신 표시", "type": "표시", "function": "FN-T-03", "action": "ACT-T-03" },
                    { "id": "UI-T-040-03", "label": "신청 목록", "type": "목록", "function": "FN-T-07" },
                    { "id": "UI-T-040-04", "label": "오늘 진료 목록", "type": "목록", "function": "FN-T-07" }
                ] },
                { "id": "UI-T-050", "title": "사용자", "onLoad": "ACT-T-08", "elements": [
                    { "id": "UI-T-050-01", "label": "검색 버튼", "type": "버튼", "function": "FN-T-09", "action": "ACT-T-09" },
                    { "id": "UI-T-050-02", "label": "사용자 목록", "type": "목록", "function": "FN-T-09" },
                    { "id": "UI-T-050-03", "label": "찾은 사용자 요약", "type": "표시" }
                ] },
                { "id": "UI-T-070", "title": "도움말", "elements": [
                    { "id": "UI-T-070-01", "label": "기관 목록 안내", "type": "안내", "function": "FN-T-01" }
                ] }
            ]
        })
    }

    /// 화면 연결 하나(번호로)
    fn binding_of<'a>(bindings: &'a [ScreenBackendBinding], screen: &str) -> &'a ScreenBackendBinding {
        bindings.iter().find(|b| b.screen_id == screen).unwrap_or_else(|| panic!("{screen} 화면 연결이 없음"))
    }

    /// 데이터 영역을 (요소, API, 동작, 구분, 근거)로 줄여 견준다
    fn areas(b: &ScreenBackendBinding) -> Vec<(&str, &str, &str, &str, &str)> {
        b.data_elements.iter().map(|d| (d.element_id.as_str(), d.interface_id.as_str(), d.action_id.as_str(), d.role.as_str(), d.basis.as_str())).collect()
    }

    #[test]
    fn label_stems_drop_common_tails_repeatedly() {
        assert_eq!(label_stem(" 신청 접수 결과 표시 "), "신청 접수");
        assert_eq!(label_stem("기관목록"), "기관");
        assert_eq!(label_stem("새 신청 표시"), "새 신청");
        assert_eq!(label_stem("결과"), "");
        assert_eq!(label_stem("공식 사이트 링크"), "공식 사이트 링크");
        for tail in ["표시", "결과", "목록", "버튼", "안내", "영역", "칸", "정보", "내용", "요약"] {
            assert_eq!(label_stem(&format!("신청 접수 {tail}")), "신청 접수", "{tail}");
        }
        assert_eq!(without_spaces(" 신청 접수 "), "신청접수");
    }

    /// 짐작: 같은 기능(R2) → 결과 글(R3) → 화면의 하나뿐인 목록(R4). 제 동작이 있는 단추·입력은 빼고(R0), 스스로 조회하는 목록·표시·카드는 그 조회의 데이터로 넣는다(caller).
    /// GET 이 아닌 API 의 입력·선택은 보내는 값(input), 나머지는 데이터(data)
    #[test]
    fn data_areas_are_guessed_from_function_result_and_the_only_list() {
        let bindings = screen_bindings(&data_area_model(), &BTreeMap::new());
        // R2 같은 기능. 검색 버튼은 같은 기능이지만 제 동작으로 다른 API 를 부르는 단추라 빼고, 제가 부르는 검색 API 의 데이터 영역도 아니다
        let pick = binding_of(&bindings, "UI-T-010");
        assert_eq!(pick.interfaces, ["IF-T-01", "IF-T-05"]);
        assert_eq!(areas(pick), [("UI-T-010-02", "IF-T-01", "ACT-T-01", "data", "function"), ("UI-T-010-03", "IF-T-01", "ACT-T-01", "data", "function")]);
        // 쓰기 API: 같은 기능의 입력·선택은 보내는 값, 결과 글에 이름이 든 표시는 데이터. 신청하기 버튼(부르는 요소)과 안내는 넣지 않는다
        let confirm = binding_of(&bindings, "UI-T-020");
        assert_eq!(
            areas(confirm),
            [("UI-T-020-01", "IF-T-02", "ACT-T-02", "input", "function"), ("UI-T-020-03", "IF-T-02", "ACT-T-02", "data", "result"), ("UI-T-020-05", "IF-T-02", "ACT-T-02", "input", "function")]
        );
        assert_eq!(confirm.elements.iter().map(|e| e.element_id.as_str()).collect::<Vec<_>>(), ["UI-T-020-02"]);
        // R4: 결과 글에 '목록'이 들고 화면의 목록 요소가 하나면 그 요소. 목록이 둘이면 짐작하지 않는다
        assert_eq!(areas(binding_of(&bindings, "UI-T-030")), [("UI-T-030-01", "IF-T-04", "ACT-T-04", "data", "list")]);
        assert!(areas(binding_of(&bindings, "UI-T-031")).is_empty());
        // 현황판: '새 신청 표시'는 변경 확인의 결과 글('새신청 표시', 띄어쓰기만 다름)로, 갱신 표시는 변경 확인을 부르는 표시라 그 데이터로(caller).
        // 변경 확인의 결과 글에 '목록'이 들지만 목록이 둘이라 짐작하지 않고, 목록 둘은 같은 기능으로 현황판 조회(메서드가 소문자 get)에 잇는다
        let board = binding_of(&bindings, "UI-T-040");
        assert_eq!(board.interfaces, ["IF-T-07", "IF-T-03"]);
        assert_eq!(
            areas(board),
            [
                ("UI-T-040-01", "IF-T-03", "ACT-T-03", "data", "result"),
                ("UI-T-040-02", "IF-T-03", "ACT-T-03", "data", "caller"),
                ("UI-T-040-03", "IF-T-07", "ACT-T-07", "data", "function"),
                ("UI-T-040-04", "IF-T-07", "ACT-T-07", "data", "function"),
            ]
        );
        // 부르는 API 가 없는 화면에는 데이터 영역이 없다(같은 기능의 요소가 있어도)
        let help = binding_of(&bindings, "UI-T-070");
        assert!(help.interfaces.is_empty() && help.data_elements.is_empty());
        // 다른 화면의 요소는 섞이지 않는다
        for b in &bindings {
            assert!(b.data_elements.iter().all(|d| d.element_id.starts_with(&format!("{}-", b.screen_id))), "{}: {:?}", b.screen_id, areas(b));
        }
    }

    /// 같은 API 를 화면 진입과 단추가 함께 부르면 API 하나로 합치고, 요소마다 한 번만 넣는다(근거를 준 동작으로)
    #[test]
    fn one_api_called_by_entry_and_button_is_merged() {
        let bindings = screen_bindings(&data_area_model(), &BTreeMap::new());
        let users = binding_of(&bindings, "UI-T-050");
        assert_eq!(users.interfaces, ["IF-T-08"]);
        assert_eq!(users.on_load_interface, "IF-T-08");
        assert_eq!(users.elements.len(), 1);
        // 사용자 목록은 [검색] 동작과 기능이 같다. 찾은 사용자 요약은 [검색] 동작의 결과 글('찾은 사용자 표시')로
        assert_eq!(areas(users), [("UI-T-050-02", "IF-T-08", "ACT-T-09", "data", "function"), ("UI-T-050-03", "IF-T-08", "ACT-T-09", "data", "result")]);
    }

    /// 요소의 data 칸(동작 번호 목록, 글자 하나도 받음)이 있으면 그 칸만 따른다: 가리킨 동작의 API 에만 잇고 짐작하지 않는다.
    /// 빈 목록은 어느 API 의 데이터 영역도 아니다. 제 동작이 있는 단추라도, 제가 부르는 API 라도 적어 두면 잇는다
    #[test]
    fn declared_data_overrides_guesses() {
        let mut model = data_area_model();
        model["screens"].as_array_mut().unwrap().push(json!({ "id": "UI-T-060", "title": "기관 신청", "onLoad": "ACT-T-01", "elements": [
            { "id": "UI-T-060-01", "label": "기관 목록", "type": "목록", "function": "FN-T-01", "data": [] },
            { "id": "UI-T-060-02", "label": "안내 문구", "type": "안내", "data": "ACT-T-01" },
            { "id": "UI-T-060-03", "label": "기관 이미지", "type": "표시", "function": "FN-T-01", "data": ["ACT-T-99", "ACT-T-03"] },
            { "id": "UI-T-060-04", "label": "신청 버튼", "type": "버튼", "action": "ACT-T-02", "data": ["ACT-T-01", "ACT-T-02"] },
            { "id": "UI-T-060-05", "label": "메모", "type": "입력", "data": ["ACT-T-02"] },
            { "id": "UI-T-060-06", "label": "기관 수", "type": "표시", "function": "FN-T-01", "data": null }
        ] }));
        let bindings = screen_bindings(&model, &BTreeMap::new());
        assert_eq!(
            areas(binding_of(&bindings, "UI-T-060")),
            [
                // 글자 하나로 적은 data
                ("UI-T-060-02", "IF-T-01", "ACT-T-01", "data", "explicit"),
                // 가리킨 동작 가운데 이 화면이 부르는 API 의 것만. 제가 부르는 신청 API 도 적었으면 잇는다
                // (예전에는 뺐다. 원본 검사는 통과하는데 말없이 버리면 적은 사람이 알 길이 없다)
                ("UI-T-060-04", "IF-T-01", "ACT-T-01", "data", "explicit"),
                ("UI-T-060-04", "IF-T-02", "ACT-T-02", "data", "explicit"),
                ("UI-T-060-05", "IF-T-02", "ACT-T-02", "input", "explicit"),
                // data: null 은 적지 않은 것과 같아 짐작한다
                ("UI-T-060-06", "IF-T-01", "ACT-T-01", "data", "function"),
            ]
        );
        // 같은 API 를 부르는 다른 동작을 적어도 그 API 로 잇고, 적은 동작을 근거로 남긴다
        let mut model = data_area_model();
        model["screens"][5]["elements"][2]["data"] = json!(["ACT-T-08"]);
        let bindings = screen_bindings(&model, &BTreeMap::new());
        assert_eq!(areas(binding_of(&bindings, "UI-T-050"))[1], ("UI-T-050-03", "IF-T-08", "ACT-T-08", "data", "explicit"));
    }

    /// 화면 하나의 데이터 영역을 '요소 ← API 구분 근거' 글로 뽑는다. API 는 (번호, 메서드, 이름, 기능, 결과 글)이고 메서드 뒤에 주소를 적을 수 있다(없으면 API 마다 다름).
    /// 그 API 를 부르는 동작은 하나씩이다(번호 앞에 A 를 붙임. 이름은 API 이름과 같고, 기능과 부르는 때는 비워 둔다). 요소는 (이름, 종류, 기능, 제 동작)
    fn areas_on(on_load: &str, apis: &[(&str, &str, &str, &str, &str)], elements: &[(&str, &str, &str, &str)]) -> Vec<String> {
        let elements: Vec<Value> =
            elements.iter().map(|(label, kind, function, action)| json!({ "id": label, "label": label, "type": kind, "function": function, "action": action })).collect();
        areas_with(on_load, apis, json!(elements))
    }

    /// `areas_on` 과 같되 요소를 원본 꼴로 받는다(`data` 칸을 적을 때)
    fn areas_with(on_load: &str, apis: &[(&str, &str, &str, &str, &str)], elements: Value) -> Vec<String> {
        let interface = |(id, call, name, function, _): &(&str, &str, &str, &str, &str)| {
            let (method, path) = call.split_once(' ').map_or((*call, format!("/{id}")), |(method, path)| (method, path.to_string()));
            json!({ "id": id, "method": method, "name": name, "path": path, "function": function })
        };
        let model = json!({
            "interfaces": apis.iter().map(interface).collect::<Vec<_>>(),
            "actions": apis.iter().map(|(id, _, name, _, result)| json!({ "id": format!("A{id}"), "label": name, "interface": id, "result": result })).collect::<Vec<_>>(),
            "screens": [{ "id": "UI-T-100", "title": "시험 화면", "onLoad": on_load, "elements": elements }]
        });
        let bindings = screen_bindings(&model, &BTreeMap::new());
        bindings[0].data_elements.iter().map(|d| format!("{} ← {} {} {}", d.element_label, d.interface_id, d.role, d.basis)).collect()
    }

    /// 제 동작으로 조회하는 목록·표시·카드는 호출 영역이면서 그 조회의 데이터 영역이다(caller). 단추·링크·안내·입력·선택과, 쓰기를 부르는 요소는 호출 영역일 뿐이다
    #[test]
    fn elements_that_load_their_own_data_are_data_areas_too() {
        let apis = [("R", "get", "주문 조회", "F1", "주문 표시"), ("W", "POST", "주문 등록", "F2", "주문 추가")];
        let kinds = ["목록", "표시", "카드", "버튼", "링크", "안내", "입력", "선택"];
        let reading: Vec<_> = kinds.iter().map(|k| (*k, *k, "", "AR")).collect();
        assert_eq!(areas_on("", &apis, &reading), ["목록 ← R data caller", "표시 ← R data caller", "카드 ← R data caller"]);
        let writing: Vec<_> = kinds.iter().map(|k| (*k, *k, "", "AW")).collect();
        assert!(areas_on("", &apis, &writing).is_empty());
        // 적은 data 가 있으면 그 칸을 따른다: 빈 목록이면 넣지 않고, 다른 조회만 적었으면 그 조회에만, 제 조회를 적었으면 적은 것으로
        let apis = [("R", "GET", "주문 조회", "F1", "주문 표시"), ("S", "GET", "합계 조회", "F2", "합계 표시"), ("M", "post", "메시지 보내기", "F3", "메시지 추가")];
        assert_eq!(
            areas_with(
                "AS",
                &apis,
                json!([
                    { "id": "1", "label": "비움", "type": "목록", "action": "AR", "data": [] },
                    { "id": "2", "label": "다른 조회", "type": "목록", "action": "AR", "data": ["AS"] },
                    { "id": "3", "label": "제 조회", "type": "버튼", "action": "AR", "data": ["AR"] },
                    { "id": "4", "label": "메시지 입력", "type": "입력", "action": "AM", "data": "AM" }
                ])
            ),
            ["다른 조회 ← S data explicit", "제 조회 ← R data explicit", "메시지 입력 ← M input explicit"]
        );
    }

    /// 목록에서 고른 한 건을 부르는 조회(주소가 `{번호}` 꼴로 끝남)는 그 목록이 아니라 상세를 보이는 요소의 데이터이고, 목록은 화면 진입 조회의 데이터로 남는다.
    /// 여러 건을 받는 조회나 화면 진입 조회를 부르는 목록, 한 건을 부르는 카드는 받아 온 값을 제 자리에 보인다
    #[test]
    fn a_list_that_opens_one_item_does_not_show_it() {
        let screen = [("접수함", "목록", "F1", "AR"), ("받는 곳", "표시", "F1", "")];
        let on = |detail: &str| areas_on("AL", &[("L", "GET /orders", "주문 조회", "F1", "접수된 주문 표시"), ("R", detail, "주문 상세 조회", "F1", "품목과 주소 표시")], &screen);
        for one in ["GET /orders/{주문}", "GET /orders/{주문}/", "GET /orders/:id"] {
            assert_eq!(on(one), ["접수함 ← L data function", "받는 곳 ← L data function", "받는 곳 ← R data function"], "{one}");
        }
        for many in ["GET /orders/{주문}/items", "GET /orders/latest"] {
            assert_eq!(on(many), ["접수함 ← R data caller", "받는 곳 ← L data function"], "{many}");
        }
        let day = [("R", "GET /schedules/{날짜}", "일정 조회", "F1", "일정 표시")];
        assert_eq!(areas_on("AR", &day, &[("일정", "목록", "F1", "AR")]), ["일정 ← R data caller"]);
        assert_eq!(areas_on("", &day, &[("일정", "카드", "F1", "AR"), ("달력", "표시", "F1", "AR")]), ["일정 ← R data caller", "달력 ← R data caller"]);
    }

    /// 단추에는 받아 온 값이 보이지 않는다(제 동작이 없어 다른 화면으로 보내기만 하는 단추도). 링크는 주소를 받아 오기도 해 짐작한다
    #[test]
    fn buttons_are_not_data_areas() {
        let apis = [("R", "GET", "상품 조회", "F1", "상품 등록 안내 표시")];
        assert_eq!(areas_on("AR", &apis, &[("상품 등록", "버튼", "F1", ""), ("상품 등록", "버튼", "", ""), ("상품 등록", "링크", "F1", "")]), ["상품 등록 ← R data function"]);
        assert_eq!(areas_with("AR", &apis, json!([{ "id": "1", "label": "상품 등록", "type": "버튼", "data": "AR" }])), ["상품 등록 ← R data explicit"]);
    }

    /// 제 동작이 있는 단추·입력은 다른 API 의 데이터로 짐작하지 않지만, 값을 보이는 목록·표시·카드는 짐작한다.
    /// 쓰기를 부르는 목록도 화면 진입 조회의 데이터이고, 스스로 조회하는 목록도 쓰기의 데이터다
    #[test]
    fn elements_with_their_own_action_can_show_other_data() {
        let apis = [("R", "GET", "상품 조회", "F1", "상품 표시"), ("W", "POST", "담기", "F2", "")];
        let kinds: Vec<_> = ["목록", "표시", "카드", "버튼", "링크", "안내", "입력"].iter().map(|k| (*k, *k, "F1", "AW")).collect();
        assert_eq!(areas_on("AR", &apis, &kinds), ["목록 ← R data function", "표시 ← R data function", "카드 ← R data function"]);
        let apis = [("R", "GET", "메시지 조회", "F1", "주고받은 메시지 표시"), ("W", "POST", "메시지 보내기", "F1", "기록에 메시지 추가")];
        assert_eq!(
            areas_on("", &apis, &[("메시지 기록", "목록", "F1", "AR"), ("메시지 입력", "입력", "F1", "AW")]),
            ["메시지 기록 ← R data caller", "메시지 기록 ← W data function"]
        );
    }

    /// 구분은 메서드로 정한다: GET 에 이어진 입력·선택은 받아 온 값이 보이는 곳(data), 쓰기에 이어진 입력·선택은 보내는 값(input). 메서드의 대소문자는 가리지 않는다.
    /// 받아 온 것을 고치는 화면(같은 주소의 PUT·PATCH)의 칸은 이름이 겹치지 않아도 받아 온 값으로 채워져 있다
    #[test]
    fn fields_show_what_a_read_brings_and_send_what_a_write_takes() {
        let fields = [("기준 일수", "입력", "F1", ""), ("이월 여부", "선택", "F1", ""), ("저장", "버튼", "F1", "AW")];
        let on = |read: &str, write: &str| areas_on("AR", &[("R", read, "규정 조회", "F1", ""), ("W", write, "규정 저장", "F1", "")], &fields);
        for (read, write) in [("GET /rules", "PUT /rules"), ("get /rules", "patch /rules")] {
            assert_eq!(on(read, write), ["기준 일수 ← R data function", "기준 일수 ← W input function", "이월 여부 ← R data function", "이월 여부 ← W input function"]);
        }
        // 다른 것을 고치거나 새로 만드는 화면의 칸은 비어 있다
        for write in ["PUT /holidays", "POST /rules", "post /rules"] {
            assert_eq!(on("GET /rules", write), ["기준 일수 ← W input function", "이월 여부 ← W input function"], "{write}");
        }
    }

    /// 같은 기능은 동작이나 API 어느 쪽의 기능이어도 된다(`areas_on` 의 동작에는 기능이 없다). 동작에만 적은 기능은 사용자 화면(UI-T-050)이 본다
    #[test]
    fn the_function_may_be_written_on_the_action_or_the_api() {
        assert_eq!(areas_on("AR", &[("R", "GET", "공지 조회", "F1", "")], &[("공지", "목록", "F1", ""), ("배너", "표시", "F2", ""), ("머리말", "표시", "", "")]), ["공지 ← R data function"]);
    }

    /// 결과 글이 '목록'이면 그 API 를 부르지 않는 목록이 하나뿐일 때 그 목록으로 짐작한다. 스스로 부르는 목록은 세지 않는다
    #[test]
    fn the_only_list_does_not_count_the_list_that_calls_the_api() {
        let apis = [("W", "POST", "담기", "F1", "담은 목록에 추가")];
        assert_eq!(areas_on("", &apis, &[("추천 상품", "목록", "", "AW"), ("장바구니", "목록", "", "")]), ["장바구니 ← W data list"]);
        assert!(areas_on("", &apis, &[("추천 상품", "목록", "", "AW"), ("장바구니", "목록", "", ""), ("찜", "목록", "", "")]).is_empty());
        assert!(areas_on("", &apis, &[("담기", "버튼", "", "AW"), ("장바구니", "표시", "", "")]).is_empty());
    }

    /// 결과 글에서 다른 화면 이야기인 마디만 뺀다. 마디는 마침표·쉼표·쌍반점·줄로 나눈다
    #[test]
    fn clauses_about_other_screens_are_left_out() {
        let here = |result: &str| result_here(&json!({ "result": result }));
        for away in [
            "예약 현황판으로 이동",
            "문서를 새 창으로 표시",
            "명세를 새 탭에 엶",
            "환자 화면의 기관 목록에 반영",
            "환자 화면은 종료 안내로 전환",
            "환자 화면도 진료 중으로 전환",
            "종료 안내 화면으로 전환",
        ] {
            assert_eq!(here(away), "", "{away}");
            for end in [".", ",", ";", "\n"] {
                assert_eq!(here(&format!("저장 완료 표시{end} {away}{end} 이력에 추가")), format!("저장 완료 표시{end} 이력에 추가"), "{away}");
            }
        }
        for kept in [
            // 이 화면에 보인다고 했으면 앞에 무슨 이름이 있어도 남긴다(리빌드 초안의 결과 글)
            "경로 이동 이력 조회 결과를 화면에 표시하고 상태를 갱신함",
            "환자 화면의 알림 조회 결과를 화면에 표시하고 상태를 갱신함",
            "화면의 목록 갱신",
            "이 화면의 목록 갱신",
            "현재 화면의 목록 갱신",
            "사진을 전체 화면으로 표시",
            "상세 화면 표시",
        ] {
            assert_eq!(here(kept), kept);
        }
    }

    /// 다른 화면의 목록이나 옮겨 갈 화면의 이름은 이 화면 요소의 근거가 아니다(결과 글 · 하나뿐인 목록)
    #[test]
    fn results_told_about_other_screens_do_not_point_here() {
        let list = [("소속 의료진 목록", "목록", "", ""), ("저장", "버튼", "", "AW")];
        assert!(areas_on("", &[("W", "PUT", "기관 정보 수정", "F1", "저장 완료 표시. 환자 화면의 기관 목록에 반영")], &list).is_empty());
        assert_eq!(areas_on("", &[("W", "PUT", "기관 정보 수정", "F1", "환자 화면에 알림. 목록에 반영")], &list), ["소속 의료진 목록 ← W data list"]);
        let list = [("의료기관 목록", "목록", "", ""), ("등록", "버튼", "", "AW")];
        assert!(areas_on("", &[("W", "POST", "기관 등록", "F1", "등록 완료 표시. 의료기관 상세 화면으로 이동")], &list).is_empty());
        assert_eq!(areas_on("", &[("W", "POST", "기관 등록", "F1", "등록한 의료기관 표시")], &list), ["의료기관 목록 ← W data result"]);
    }

    /// 결과가 모두 다른 화면·새 창 이야기인 API 는 이 화면에 데이터 영역이 없다(부르는 요소도, 같은 기능의 요소도). 보내는 값은 그대로 짐작한다
    #[test]
    fn calls_that_only_lead_elsewhere_have_no_data_area_here() {
        let elements = [("첨부 파일", "목록", "F1", "AR"), ("파일 설명", "표시", "F1", "")];
        for away in ["파일을 새 창으로 표시. ", "파일 상세 화면으로 이동"] {
            assert!(areas_on("AR", &[("R", "GET", "파일 받기", "F1", away)], &elements).is_empty(), "{away}");
        }
        for here in ["", "파일 표시", "파일을 새 창으로 표시. 받은 때 표시"] {
            assert_eq!(areas_on("AR", &[("R", "GET", "파일 받기", "F1", here)], &elements), ["첨부 파일 ← R data caller", "파일 설명 ← R data function"], "{here}");
        }
        let elements = [("기관 이름", "입력", "F1", ""), ("기관 등록 안내", "안내", "F1", ""), ("등록", "버튼", "F1", "AW")];
        assert_eq!(areas_on("", &[("W", "POST", "기관 등록", "F1", "기관 상세 화면으로 이동")], &elements), ["기관 이름 ← W input function"]);
        // 새 창으로 여는 목록은 스스로 채우는 목록이 아니므로, 화면 진입 조회의 데이터로 짐작한다
        let apis = [("R", "GET", "진료 조회", "F1", "진료 정보 표시"), ("D", "GET", "파일 받기", "F1", "파일을 새 창으로 표시")];
        assert_eq!(areas_on("AR", &apis, &[("첨부 파일", "목록", "F1", "AD")]), ["첨부 파일 ← R data function"]);
        // 같은 API 를 부르는 동작 가운데 하나라도 이 화면에 보이면 데이터 영역이 있다
        let mut model = data_area_model();
        model["actions"][7]["result"] = json!("찾은 사용자를 새 창으로 표시");
        let bindings = screen_bindings(&model, &BTreeMap::new());
        assert_eq!(areas(binding_of(&bindings, "UI-T-050")), [("UI-T-050-02", "IF-T-08", "ACT-T-09", "data", "function")]);
    }

    /// 스스로 조회해 채우는 요소는 다른 조회의 데이터로 보지 않는다(같은 기능 · 하나뿐인 목록). 다른 조회의 결과 글이 그 이름을 부르면 잇는다
    #[test]
    fn self_loading_elements_are_not_guessed_for_other_reads() {
        let files = ("올린 파일 목록", "목록", "F1", "AR");
        let read = ("R", "GET", "파일 목록 조회", "F1", "이름과 크기 표시");
        assert_eq!(areas_on("AO", &[read, ("O", "GET", "보관함 조회", "F1", "보관함 목록 표시")], &[files]), ["올린 파일 목록 ← R data caller"]);
        assert_eq!(
            areas_on("AO", &[read, ("O", "GET", "보관함 조회", "F1", "올린 파일 표시")], &[files]),
            ["올린 파일 목록 ← O data result", "올린 파일 목록 ← R data caller"]
        );
        // 쓰기의 결과는 스스로 채우는 목록에도 보인다
        let list = ("보관함", "목록", "", "AR");
        assert_eq!(areas_on("", &[read, ("W", "POST", "보관", "F2", "목록에 추가")], &[list, ("보관", "버튼", "", "AW")]), ["보관함 ← R data caller", "보관함 ← W data list"]);
        // 제 조회가 이 화면의 데이터가 아니라고 적었으면 스스로 채우는 목록이 아니다
        let declared = json!([{ "id": "1", "label": "보관함", "type": "목록", "function": "F1", "action": "AR", "data": [] }, { "id": "2", "label": "보관 수", "type": "표시", "function": "F1" }]);
        assert_eq!(areas_with("", &[read], declared), ["보관 수 ← R data function"]);
    }

    /// 같은 기능만으로는 짝이 맞을 때만 잇는다(조회 → 보이는 요소, 값을 보내는 쓰기 → 입력·선택).
    /// 조회 → 선택과 쓰기 → 보이는 요소는 요소 이름의 뜻 있는 낱말이 동작의 이름·때·결과 글이나 API 이름에 들어야 하고,
    /// 조회 → 입력(찾는 말)은 이름이 겹쳐도 잇지 않으며, 취소·삭제 → 입력·선택은 이름에 취소·삭제가 든 칸만 잇는다
    #[test]
    fn same_function_is_not_enough_for_a_loose_pair() {
        let send = [("보내기", "버튼", "F1", "AW")];
        let one = |api: (&str, &str, &str, &str, &str), label: &str, kind: &str| {
            let api = [api];
            let on_load = if api[0].0 == "R" { "AR" } else { "" };
            areas_on(on_load, &api, &[&[(label, kind, "F1", "")][..], if api[0].0 == "W" { &send[..] } else { &[] }].concat())
        };
        let terms = ("R", "GET", "약관 조회", "F1", "동의 항목 표시");
        assert_eq!(one(terms, "약관 동의", "선택"), ["약관 동의 ← R data function"]);
        assert!(one(terms, "가입 경로", "선택").is_empty());
        assert!(one(terms, "약관 동의", "입력").is_empty());
        assert_eq!(one(terms, "가입 경로", "표시"), ["가입 경로 ← R data function"]);
        // 흔한 말(요소의 종류, 조회 API 이름에 거의 다 드는 말)과 한 글자 낱말은 겹쳐도 세지 않는다. 이름 통째는 짧은 낱말로 되어 있어도 센다
        for common in ["입력", "선택", "조회", "검색", "표시", "결과", "목록", "버튼", "안내", "영역", "정보", "내용", "요약"] {
            let name = format!("새 약관 {common}");
            assert!(one(("R", "GET", &name, "F1", ""), &format!("{common} 값"), "선택").is_empty(), "{common}");
            assert!(one(("R", "GET", &name, "F1", ""), common, "선택").is_empty(), "{common}");
        }
        assert!(one(("R", "GET", "새 약관 조회", "F1", ""), "새 값", "선택").is_empty());
        assert_eq!(one(("R", "GET", "새 값 조회", "F1", ""), "새 값", "선택"), ["새 값 ← R data function"]);
        // 쓰기 → 보이는 요소
        let print = ("W", "POST", "문서 출력 요청", "F1", "문서 준비 표시. 상세 화면의 미리 보기 갱신");
        assert_eq!(one(print, "문서 상태", "표시"), ["문서 상태 ← W data function"]);
        assert!(one(print, "미리 보기", "표시").is_empty());
        assert_eq!(one(print, "미리 보기", "입력"), ["미리 보기 ← W input function"]);
        assert_eq!(one(("W", "PUT", "내 정보 수정", "F1", "바뀐 번호 표시"), "내 정보", "표시"), ["내 정보 ← W data function"]);
        assert!(one(("W", "PUT", "내 메모 수정", "F1", "바뀐 번호 표시"), "내 정보", "표시").is_empty());
        // 취소·삭제 → 입력·선택
        for back in [("W", "POST", "요청 취소", "F1", ""), ("W", "POST", "요청 삭제 처리", "F1", ""), ("W", "DELETE", "요청 거두기", "F1", "")] {
            assert!(one(back, "요청 금액", "입력").is_empty(), "{back:?}");
            assert_eq!(one(back, "취소 사유", "선택"), ["취소 사유 ← W input function"], "{back:?}");
            assert_eq!(one(back, "삭제 사유", "입력"), ["삭제 사유 ← W input function"], "{back:?}");
        }
        assert_eq!(one(("W", "POST", "결제 요청", "F1", ""), "진료비", "입력"), ["진료비 ← W input function"]);
    }

    /// 이름은 API 이름, 동작의 이름, 부르는 때, 결과 글 어디에 들어도 된다. 취소·삭제인지도 API 와 동작 어느 쪽의 이름으로든 안다
    #[test]
    fn names_are_looked_up_on_both_the_action_and_the_api() {
        let linked = |method: &str, api: &str, action: &str, label: &str| {
            let model = json!({
                "interfaces": [{ "id": "R", "method": method, "name": api, "path": "/x", "function": "F1" }],
                "actions": [{ "id": "AR", "label": action, "trigger": "화면 진입, 의료기관 선택", "interface": "R", "result": "지난 이력 표시" }],
                "screens": [{ "id": "UI", "title": "시험", "onLoad": "AR", "elements": [{ "id": "1", "label": label, "type": "선택", "function": "F1" }] }]
            });
            !screen_bindings(&model, &BTreeMap::new())[0].data_elements.is_empty()
        };
        for (label, want) in [("조건 선택", true), ("기준 선택", true), ("의료기관 선택", true), ("이력 선택", true), ("시작일·기준 선택", true), ("시작일 선택", false)] {
            assert_eq!(linked("GET", "예약 조건", "기준 불러오기", label), want, "{label}");
        }
        for (api, action, want) in [("예약 취소", "되돌리기", false), ("되돌리기", "예약 취소", false), ("되돌리기", "예약 보내기", true)] {
            assert_eq!(linked("POST", api, action, "시작일 선택"), want, "{api} · {action}");
        }
    }

    /// 부르는 요소가 제 자리에 보이는 조회는 그 요소의 것으로 두고 같은 기능의 다른 요소로 퍼뜨리지 않는다. 화면 진입 때도 부르는 조회는 다른 요소도 채운다
    #[test]
    fn a_read_shown_by_its_caller_is_not_spread_by_function() {
        let read = [("R", "GET", "문서 상태 조회", "F1", "준비되면 [열기] 표시")];
        let state = ("문서 상태", "표시", "F1", "AR");
        let preview = ("미리 보기", "표시", "F1", "");
        assert_eq!(areas_on("", &read, &[preview, state]), ["문서 상태 ← R data caller"]);
        assert_eq!(areas_on("AR", &read, &[preview, state]), ["미리 보기 ← R data function", "문서 상태 ← R data caller"]);
        // 단추가 부르는 조회는 그 단추에 보이지 않으니 같은 기능의 요소가 데이터다
        assert_eq!(areas_on("", &read, &[preview, ("상태 확인", "버튼", "F1", "AR")]), ["미리 보기 ← R data function"]);
        // 결과 글이 부르는 이름은 그대로 잇는다
        assert_eq!(areas_on("", &[("R", "GET", "문서 상태 조회", "F1", "미리 보기 표시")], &[preview, state]), ["미리 보기 ← R data result", "문서 상태 ← R data caller"]);
    }

    /// 기존 코드로 만든 리빌드 초안은 모든 요소가 제 동작을 가진다(화면 진입 조회는 목록, 다른 조회는 카드, 쓰기는 버튼).
    /// 그래도 화면이 부르는 조회마다 그 조회를 부르는 요소 하나가 데이터 영역으로 나오고, 결과 글에 '목록'이 든 다른 조회가 화면 진입 목록을 가리키지 않는다
    #[test]
    fn every_read_on_a_rebuild_draft_has_its_data_area() {
        use feedev_core::design::analyze;
        let root = std::env::temp_dir().join(format!("feedev-data-area-draft-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let page = "export default function Page() { return <main>orders</main>; }\n";
        let routes = "import express from 'express';\nconst router = express.Router();\nrouter.get('/api/orders', listOrders);\nrouter.get('/api/orders/statuses', listStatuses);\nrouter.get('/api/orders/:id', getOrder);\nrouter.get('/api/orders/:id/items', listItems);\nrouter.post('/api/orders', createOrder);\nrouter.delete('/api/orders/:id', removeOrder);\nexport default router;\n";
        for (rel, body) in [
            ("package.json", "{\"name\":\"shop\",\"dependencies\":{\"express\":\"^4.19.0\",\"next\":\"^14.2.0\",\"react\":\"^18.3.0\"}}"),
            ("src/routes/orders.ts", routes),
            ("app/orders/page.tsx", page),
            ("app/orders/[id]/page.tsx", page),
        ] {
            let file = root.join(rel);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, body).unwrap();
        }
        let draft = analyze::synthesize_rebuild_design("주문 관리 리빌드", &analyze::analyze_codebase(&root), &analyze::DocExtractResult::default());
        fs::remove_dir_all(&root).unwrap();
        let model: Value = serde_json::from_str(&draft.files.iter().find(|f| f.path == "design/model.json").unwrap().content).unwrap();
        let reads: HashSet<&str> = list(&model, "interfaces").iter().filter(|i| s(i, "method") == "GET").map(|i| s(i, "id")).collect();
        let bindings = screen_bindings(&model, &BTreeMap::new());
        let mut seen = Vec::new();
        for b in &bindings {
            for iid in &b.interfaces {
                let areas: Vec<_> = b.data_elements.iter().filter(|d| d.interface_id == *iid).map(|d| (d.element_type.as_str(), d.role.as_str(), d.basis.as_str())).collect();
                if reads.contains(iid.as_str()) {
                    assert!(matches!(areas[..], [("목록" | "카드", "data", "caller")]), "{} {iid}: {areas:?}", b.screen_title);
                    seen.push(areas[0].0);
                } else {
                    assert!(areas.is_empty(), "{} {iid}: {areas:?}", b.screen_title);
                }
            }
        }
        seen.sort();
        assert_eq!(seen, ["목록", "카드", "카드", "카드"]);
    }

    /// 시연 설계(ISOS v0.25)의 데이터 영역 80곳. 짐작 규칙은 이 설계의 모든 화면과 API 를 하나씩 읽어 보며 정했다. 규칙을 고쳐 여기가 달라지면 그 요소의 설명을 읽고 맞는지 본다.
    /// 한 줄은 화면 · API · 요소 번호 끝자리(구분이 data 가 아니면 붙임):근거
    #[test]
    fn data_areas_of_the_isos_example_stay_as_reviewed() {
        let file = FsPath::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/isos/versions/v0.25/model.json");
        let model: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))).unwrap();
        let mut got: Vec<String> = Vec::new();
        for b in screen_bindings(&model, &BTreeMap::new()) {
            for iid in &b.interfaces {
                let areas: Vec<String> = b
                    .data_elements
                    .iter()
                    .filter(|d| d.interface_id == *iid)
                    .map(|d| format!("{}{}:{}", d.element_id.trim_start_matches(&format!("{}-", b.screen_id)), if d.role == "data" { "" } else { "(보냄)" }, d.basis))
                    .collect();
                if !areas.is_empty() {
                    got.push(format!("{} {iid} {}", b.screen_id, areas.join(" ")));
                }
            }
        }
        let want = "\
UI-PT-210 IF-BK-01 03:function 05:function 06:function
UI-PT-220 IF-BK-02 02:function 03:function
UI-PT-230 IF-BK-03 01:function
UI-PT-240 IF-BK-04 05:result
UI-PT-250 IF-BK-05 02:function
UI-PT-250 IF-BK-06 02:list
UI-MD-110 IF-BK-07 04:function 06:function
UI-MD-110 IF-BK-08 02:result 03:caller
UI-MD-120 IF-BK-09 01:function
UI-MD-120 IF-BK-10 06:result
UI-PT-310 IF-VS-01 02:function
UI-PT-310 IF-VS-03 05:list
UI-PT-310 IF-VS-02 02(보냄):function
UI-PT-330 IF-VS-05 02:function
UI-PT-340 IF-VS-06 02:function
UI-PT-340 IF-VS-11 07:caller
UI-PT-340 IF-VS-10 07:function
UI-PT-340 IF-VS-12 09:caller
UI-PT-350 IF-VS-05 01:function
UI-MD-130 IF-VS-14 01:function
UI-MD-210 IF-VS-14 01:function
UI-MD-210 IF-VS-08 14:result
UI-AD-100 IF-AD-01 01:function 02:function
UI-AD-210 IF-AD-02 03:function
UI-AD-210 IF-AD-03 03:list
UI-AD-210 IF-AD-05 03:list
UI-AD-310 IF-AD-06 02:function
UI-AD-320 IF-AD-08 01:function 07:function
UI-AD-320 IF-AD-09 02(보냄):function 04(보냄):function
UI-AD-330 IF-AD-13 01:function 02:function 05:function
UI-AD-330 IF-AD-14 01(보냄):function 02(보냄):function 05:function
UI-AD-410 IF-AD-15 01:function 02:function
UI-AD-410 IF-AD-16 02:result
UI-AD-510 IF-AD-17 04:function
UI-AD-510 IF-AD-18 06:function
UI-AD-510 IF-AD-20 06:caller
UI-AD-520 IF-AD-19 02:function
UI-PT-020 IF-MB-01 02:function
UI-PT-020 IF-MB-02 02(보냄):function 04(보냄):function
UI-PT-610 IF-MB-03 01:function
UI-PT-610 IF-MB-04 01:function
UI-MD-010 IF-MB-06 07:function
UI-MD-220 IF-CL-01 01:function 05:function 08:function
UI-MD-220 IF-CL-02 02(보냄):function
UI-MD-220 IF-CL-03 05:result
UI-MD-220 IF-CL-04 08:result
UI-MD-230 IF-CL-06 01:function 06:function
UI-MD-230 IF-CL-07 02(보냄):function
UI-MD-230 IF-CL-08 06:result
UI-MD-240 IF-CL-10 03:function 04:function
UI-MD-240 IF-CL-13 03:caller
UI-MD-250 IF-PY-03 01:function 04:function 06:function
UI-MD-250 IF-PY-01 02(보냄):function
UI-MD-310 IF-CL-11 02:caller 03:function
UI-PT-410 IF-PY-03 01:function 02:function
UI-PT-420 IF-PY-03 01:function
UI-PT-510 IF-CL-12 01:function 02:function
";
        assert_eq!(got.join("\n"), want.trim_end());
    }

    /// 회의용 보기·고객에게는 내부 메모를 뺀 원본으로 묶는다(Rv::model 의 거르기). 내부 메모에 적은 것(data 꼴이어도)은 어느 보기에서도
    /// 데이터 영역을 정하지 않고, 고객에게 가는 화면 연결에 내부 메모의 글이 실리지 않는다
    #[test]
    fn customer_view_bindings_carry_nothing_from_internal_notes() {
        let mut model = data_area_model();
        model["screens"][1]["elements"][3]["internal"] = json!({ "note": "확정 방식은 발주처 확인 전(SEKRIT-NOTE)", "data": ["ACT-T-02"] });
        model["screens"][1]["internal"] = json!({ "note": "시연에서는 접수 결과만 흉내 냄(SEKRIT-NOTE)" });
        let customer = check::strip_legacy_paths(crate::review::strip_internal(model.clone()));
        let inside = screen_bindings(&model, &BTreeMap::new());
        let outside = screen_bindings(&customer, &BTreeMap::new());
        for (a, b) in inside.iter().zip(&outside) {
            assert_eq!(a.data_elements, b.data_elements, "{}", a.screen_id);
        }
        // 내부 메모의 data 는 설계에 적은 데이터 영역이 아니다(안내는 짐작으로도 잇지 않는다)
        assert!(!binding_of(&inside, "UI-T-020").data_elements.iter().any(|d| d.element_id == "UI-T-020-04"));
        let sent = serde_json::to_string(&outside).unwrap();
        assert!(!sent.contains("SEKRIT") && !sent.contains("internal"), "{sent}");
    }

    /// 화면 연결의 데이터 영역은 dataElements(camelCase)로 나가고, 이 칸이 없는 옛 화면 연결도 읽힌다
    #[test]
    fn data_elements_go_out_in_camel_case_and_old_bindings_still_read() {
        let bindings = screen_bindings(&data_area_model(), &BTreeMap::new());
        let out = serde_json::to_value(binding_of(&bindings, "UI-T-020")).unwrap();
        assert_eq!(
            out["dataElements"][0],
            json!({ "elementId": "UI-T-020-01", "elementLabel": "증상 메모", "elementType": "입력", "interfaceId": "IF-T-02", "actionId": "ACT-T-02", "role": "input", "basis": "function" })
        );
        let old: ScreenBackendBinding = serde_json::from_value(json!({
            "screenId": "UI-T-020", "screenTitle": "신청 확인", "onLoadAction": "", "onLoadInterface": "", "interfaces": [], "entities": [], "systemActions": [], "elements": []
        }))
        .unwrap();
        assert!(old.data_elements.is_empty());
    }
}
