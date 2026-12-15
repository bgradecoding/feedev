//! 기계 판독형 구현 명세(Executable Spec) 생성기.
//! `model.json` 의 확장 필드(`interfaces[*].contract`, `entities`, `acceptance`, `roles`, `settings`)와
//! 기존 필드(`requirements`, `functions`, `rules`, `interfaces`, `actions`, `screens`)를 함께 읽어
//! OpenAPI 3.1, PostgreSQL DDL, Gherkin(`.feature`), 역할×권한 매트릭스를 산출한다.
//! 확장 필드가 없는 기존 `model.json` 에서도 기본 계약과 커버리지 요약을 안전하게 뽑아낸다.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::docs::{list, s, strs};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRow {
    pub interface_id: String,
    pub method: String,
    pub path: String,
    pub function_id: String,
    pub access: String,
    pub roles: Vec<String>,
    pub audit_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpecCoverage {
    pub interfaces_total: usize,
    pub interfaces_with_contract: usize,
    pub entities_total: usize,
    pub requirements_total: usize,
    pub requirements_with_scenarios: usize,
    pub scenarios_total: usize,
    pub settings_total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpecFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpecBundle {
    pub project: String,
    pub coverage: SpecCoverage,
    pub openapi_json: Value,
    pub openapi_yaml: String,
    pub ddl_sql: String,
    pub permissions: Vec<PermissionRow>,
    pub features: Vec<SpecFile>,
    pub files: Vec<SpecFile>,
}

fn json_schema_type(ty: &str) -> (&'static str, Option<&'static str>) {
    match ty.trim().to_ascii_lowercase().as_str() {
        "int" | "integer" | "i32" | "i64" | "bigint" | "smallint" | "serial" => ("integer", None),
        "number" | "float" | "double" | "decimal" | "numeric" => ("number", None),
        "bool" | "boolean" => ("boolean", None),
        "array" | "list" | "string[]" => ("array", None),
        "object" | "json" | "jsonb" | "map" => ("object", None),
        "uuid" => ("string", Some("uuid")),
        "date" => ("string", Some("date")),
        "datetime" | "timestamp" | "timestamptz" => ("string", Some("date-time")),
        "email" => ("string", Some("email")),
        _ => ("string", None),
    }
}

fn sql_type(ty: &str) -> &'static str {
    match ty.trim().to_ascii_lowercase().as_str() {
        "uuid" => "uuid",
        "int" | "integer" | "i32" => "integer",
        "bigint" | "i64" => "bigint",
        "smallint" => "smallint",
        "number" | "float" | "double" | "numeric" | "decimal" => "numeric",
        "bool" | "boolean" => "boolean",
        "date" => "date",
        "datetime" | "timestamp" | "timestamptz" => "timestamptz",
        "json" | "jsonb" | "object" => "jsonb",
        "string[]" | "text[]" | "array" => "text[]",
        _ => "text",
    }
}

pub fn safe_ident(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "unnamed".into()
    } else if trimmed.as_bytes()[0].is_ascii_digit() {
        format!("t_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn quote_ident(ident: &str) -> String {
    let s = safe_ident(ident);
    // PostgreSQL 예약어 전체 집합(DDL·시드 실행 시 구문 오류 방지)
    let reserved = matches!(
        s.as_str(),
        "all"
            | "analyse"
            | "analyze"
            | "and"
            | "any"
            | "array"
            | "as"
            | "asc"
            | "asymmetric"
            | "authorization"
            | "between"
            | "binary"
            | "both"
            | "by"
            | "case"
            | "cast"
            | "check"
            | "collate"
            | "collation"
            | "column"
            | "concurrently"
            | "constraint"
            | "create"
            | "cross"
            | "current_catalog"
            | "current_date"
            | "current_role"
            | "current_schema"
            | "current_time"
            | "current_timestamp"
            | "current_user"
            | "default"
            | "deferrable"
            | "desc"
            | "distinct"
            | "do"
            | "else"
            | "end"
            | "except"
            | "exists"
            | "false"
            | "fetch"
            | "for"
            | "foreign"
            | "freeze"
            | "from"
            | "full"
            | "grant"
            | "group"
            | "having"
            | "ilike"
            | "in"
            | "index"
            | "initially"
            | "inner"
            | "intersect"
            | "into"
            | "is"
            | "isnull"
            | "join"
            | "lateral"
            | "leading"
            | "left"
            | "like"
            | "limit"
            | "localtime"
            | "localtimestamp"
            | "natural"
            | "not"
            | "notnull"
            | "null"
            | "offset"
            | "on"
            | "only"
            | "or"
            | "order"
            | "outer"
            | "overlaps"
            | "placing"
            | "primary"
            | "references"
            | "returning"
            | "right"
            | "role"
            | "select"
            | "session"
            | "session_user"
            | "set"
            | "similar"
            | "some"
            | "symmetric"
            | "system_user"
            | "table"
            | "tablesample"
            | "then"
            | "to"
            | "trailing"
            | "true"
            | "union"
            | "unique"
            | "user"
            | "using"
            | "values"
            | "variadic"
            | "verbose"
            | "when"
            | "where"
            | "window"
            | "with"
    );
    if reserved { format!("\"{s}\"") } else { s }
}

fn sql_comment(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ").trim().to_string()
}

/// PostgreSQL DEFAULT 절에 넣어도 안전한 리터럴·표현식만 허용한다(SQL 인젝션 방지)
fn safe_sql_default(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let low = t.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "true" | "false" | "null" | "now()" | "current_timestamp" | "current_date" | "gen_random_uuid()" | "'{}'::jsonb" | "'[]'::jsonb" | "array[]::text[]"
    ) {
        return Some(t.to_string());
    }
    if t.parse::<i64>().is_ok() || t.parse::<f64>().is_ok() {
        return Some(t.to_string());
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        let inner = &t[1..t.len() - 1];
        if !inner.contains(['\r', '\n', '\0']) {
            let escaped = inner.replace("''", "\x01").replace('\'', "''").replace('\x01', "''");
            return Some(format!("'{escaped}'"));
        }
    }
    None
}

/// 배열 원소의 스키마. `array<글자>`·`string[]` 은 그 타입, 이름만 적은 `array<첨부>` 는 객체로 본다
fn element_type_schema(ty: &str) -> Value {
    let raw = ty.trim();
    let generic = raw.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("array<")) && raw.ends_with('>');
    let inner_raw = if generic {
        raw.get(6..raw.len() - 1).unwrap_or("").trim()
    } else if let Some(t) = raw.strip_suffix("[]") {
        t.trim()
    } else {
        "string"
    };
    let inner = inner_raw.to_ascii_lowercase();
    let (ety, efmt) = json_schema_type(&inner);
    let known = matches!(ety, "integer" | "number" | "boolean" | "object" | "array") || efmt.is_some() || matches!(inner.as_str(), "string" | "text" | "str" | "");
    if !known {
        return json!({ "type": "object", "title": inner_raw });
    }
    let mut schema = json!({ "type": ety });
    if let Some(f) = efmt {
        schema["format"] = json!(f);
    }
    schema
}

/// 배열 타입인지(`array`·`list`·`string[]`·`array<…>`)
fn is_array_field_type(ty: &str) -> bool {
    let low = ty.trim().to_ascii_lowercase();
    matches!(low.as_str(), "array" | "list") || low.ends_with("[]") || low.starts_with("array<")
}

/// 목록 원소(`item.*`)를 담을 수 있는 배열인지. 글자 목록(`string[]`)은 담지 않는다(백엔드 모드의 계약 견주기와 같은 기준)
fn is_record_list_type(ty: &str) -> bool {
    matches!(ty.trim().to_ascii_lowercase().as_str(), "array" | "list")
}

fn with_name(field: &Value, name: &str) -> Value {
    let mut f = field.clone();
    if let Some(obj) = f.as_object_mut() {
        obj.insert("name".into(), json!(name));
    }
    f
}

fn field_prop(f: &Value) -> Map<String, Value> {
    let raw_ty = s(f, "type");
    let mut prop = Map::new();
    let children = list(f, "children");
    if is_array_field_type(raw_ty) {
        prop.insert("type".into(), json!("array"));
        let items = match s(f, "itemType") {
            _ if !children.is_empty() => fields_to_schema(children),
            element @ ("object" | "integer" | "number" | "boolean") => json!({ "type": element }),
            _ => element_type_schema(raw_ty),
        };
        prop.insert("items".into(), items);
    } else {
        let (ty, fmt) = json_schema_type(raw_ty);
        prop.insert("type".into(), json!(ty));
        if let Some(format) = fmt {
            prop.insert("format".into(), json!(format));
        }
        if ty == "object" && !children.is_empty()
            && let Value::Object(nested) = fields_to_schema(children)
        {
            prop.extend(nested);
        }
    }
    let desc = s(f, "desc");
    if !desc.is_empty() {
        prop.insert("description".into(), json!(desc));
    }
    if let Some(ex) = f.get("example").filter(|v| !v.is_null()) {
        prop.insert("example".into(), ex.clone());
    }
    prop
}

/// 계약 필드 목록을 JSON Schema 로 옮긴다.
/// - `item.x` 는 목록 원소의 필드다. 목록 필드(배열로 적은 `items`, 없으면 처음 나온 배열 필드)의 `items.properties` 에 넣고, 필수 여부도 원소 쪽에 둔다.
///   목록 필드가 없으면 `items` 배열을 만들어 넣는다(백엔드 모드의 계약 견주기와 같은 해석)
/// - `a.b` 는 `a` 객체의 `b` 속성이다
fn fields_to_schema(fields: &[Value]) -> Value {
    let mut top: Vec<&Value> = Vec::new();
    let mut element: Vec<Value> = Vec::new();
    let mut nested: Vec<(String, Vec<Value>)> = Vec::new();
    for f in fields {
        let name = s(f, "name");
        if name.is_empty() {
            continue;
        }
        if let Some(sub) = name.strip_prefix("item.").filter(|sub| !sub.is_empty()) {
            element.push(with_name(f, sub));
        } else if let Some((head, rest)) = name.split_once('.').filter(|(h, r)| !h.is_empty() && !r.is_empty()) {
            match nested.iter_mut().find(|(h, _)| h == head) {
                Some((_, v)) => v.push(with_name(f, rest)),
                None => nested.push((head.to_string(), vec![with_name(f, rest)])),
            }
        } else {
            top.push(f);
        }
    }
    let holder: Option<String> = if element.is_empty() {
        None
    } else {
        let lists: Vec<&str> = top.iter().filter(|f| is_record_list_type(s(f, "type"))).map(|f| s(f, "name")).collect();
        Some(lists.iter().copied().find(|n| *n == "items").or_else(|| lists.first().copied()).unwrap_or("items").to_string())
    };

    let mut props = Map::new();
    let mut required = Vec::new();
    for f in &top {
        let name = s(f, "name");
        let mut prop = field_prop(f);
        if holder.as_deref() == Some(name) {
            prop.insert("type".into(), json!("array"));
            prop.insert("items".into(), fields_to_schema(&element));
        }
        if let Some((_, subs)) = nested.iter().find(|(h, _)| h == name) {
            let inner = fields_to_schema(subs);
            prop.insert("type".into(), json!("object"));
            for key in ["properties", "required"] {
                if let Some(v) = inner.get(key) {
                    prop.insert(key.into(), v.clone());
                }
            }
        }
        if f["nullable"] == true && let Some(ty) = prop.get_mut("type") {
            *ty = json!([ty, "null"]);
        }
        props.insert(name.to_string(), Value::Object(prop));
        if f.get("required").and_then(Value::as_bool).unwrap_or(false) {
            required.push(json!(name));
        }
    }
    // 목록 필드 없이 원소 필드만 적은 계약: 원소를 담을 `items` 배열을 만든다
    if let Some(h) = holder.as_deref()
        && !props.contains_key(h)
    {
        props.insert(h.to_string(), json!({ "type": "array", "items": fields_to_schema(&element), "description": "목록(원소 필드만 적힌 계약이라 목록 필드를 더함)" }));
        required.push(json!(h));
    }
    // 객체로 적지 않은 머리 이름(`author.name` 만 있음)은 객체 속성을 새로 만든다
    for (head, subs) in &nested {
        if props.contains_key(head) {
            continue;
        }
        props.insert(head.clone(), fields_to_schema(subs));
    }
    let mut obj = Map::new();
    obj.insert("type".into(), json!("object"));
    obj.insert("properties".into(), Value::Object(props));
    if !required.is_empty() {
        obj.insert("required".into(), Value::Array(required));
    }
    Value::Object(obj)
}

/// 경로의 `:id` 또는 `{id}` 형태 매개변수를 `{id}` OpenAPI 형식으로 통일하고 이름 목록을 돌려준다
fn normalize_openapi_path(raw: &str) -> (String, Vec<String>) {
    let mut params = Vec::new();
    let mut out_parts = Vec::new();
    let clean = raw.split('?').next().unwrap_or(raw).trim();
    for seg in clean.split('/') {
        if let Some(name) = seg.strip_prefix(':') {
            let clean_name: String = name.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if !clean_name.is_empty() {
                params.push(clean_name.clone());
                out_parts.push(format!("{{{clean_name}}}"));
            }
        } else if seg.starts_with('{') && seg.ends_with('}') && seg.len() > 2 {
            let clean_name = &seg[1..seg.len() - 1];
            params.push(clean_name.to_string());
            out_parts.push(seg.to_string());
        } else {
            out_parts.push(seg.to_string());
        }
    }
    let mut path = out_parts.join("/");
    if !path.starts_with('/') {
        path = format!("/{path}");
    }
    (path, params)
}

/// `model.json` 에서 OpenAPI 3.1.0 문서(JSON)를 생성한다
pub fn generate_openapi_json(model: &Value) -> Value {
    let project = model.pointer("/meta/project").and_then(Value::as_str).filter(|p| !p.is_empty()).unwrap_or("FEEDEV 프로젝트");
    let fn_by_id: HashMap<&str, &Value> = list(model, "functions").iter().map(|f| (s(f, "id"), f)).collect();
    let mut action_by_if: HashMap<&str, &Value> = HashMap::new();
    for act in list(model, "actions") {
        let iface = s(act, "interface");
        if !iface.is_empty() {
            action_by_if.entry(iface).or_insert(act);
        }
    }

    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for iface in list(model, "interfaces") {
        let id = s(iface, "id");
        let raw_method = s(iface, "method").to_ascii_lowercase();
        let method = match raw_method.as_str() {
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => raw_method,
            _ => continue,
        };
        let raw_path = s(iface, "path");
        if raw_path.is_empty() {
            continue;
        }
        let (path, path_params) = normalize_openapi_path(raw_path);
        let name = s(iface, "name");
        let service = s(iface, "service");
        let fn_id = s(iface, "function");
        let act = action_by_if.get(id).copied();
        let access = act.map(|a| s(a, "access")).unwrap_or("");
        let contract = iface.get("contract");

        let mut op = Map::new();
        op.insert("operationId".into(), json!(id));
        op.insert("summary".into(), json!(if name.is_empty() { id } else { name }));
        let mut desc_parts = Vec::new();
        if !fn_id.is_empty() {
            let fn_name = fn_by_id.get(fn_id).map(|f| s(f, "name")).unwrap_or("");
            desc_parts.push(format!("기능: {fn_id} {fn_name}").trim().to_string());
        }
        if !access.is_empty() {
            desc_parts.push(format!("접근 권한: {access}"));
        }
        if !desc_parts.is_empty() {
            op.insert("description".into(), json!(desc_parts.join(" · ")));
        }
        if !service.is_empty() {
            op.insert("tags".into(), json!([service]));
        }
        op.insert("x-feedev-interface".into(), json!(id));
        if !fn_id.is_empty() {
            op.insert("x-feedev-function".into(), json!(fn_id));
        }

        // 경로·쿼리 매개변수
        let mut params = Vec::new();
        let mut seen_params: HashSet<(String, String)> = HashSet::new();
        if let Some(c) = contract {
            for p in list(c, "params") {
                let pname = s(p, "name");
                let loc = match s(p, "in") {
                    "path" | "query" | "header" => s(p, "in"),
                    _ if path_params.iter().any(|x| x == pname) => "path",
                    _ => "query",
                };
                if pname.is_empty() || !seen_params.insert((pname.to_string(), loc.to_string())) {
                    continue;
                }
                let (ty, fmt) = json_schema_type(s(p, "type"));
                let mut schema = json!({ "type": ty });
                if p["nullable"] == true {
                    schema["type"] = json!([ty, "null"]);
                }
                if let Some(f) = fmt {
                    schema["format"] = json!(f);
                }
                let mut param = json!({
                    "name": pname,
                    "in": loc,
                    "required": loc == "path" || p.get("required").and_then(Value::as_bool).unwrap_or(false),
                    "description": s(p, "desc"),
                    "schema": schema,
                });
                // 계약에 적은 예시 값(숫자 번호면 숫자). 실호출·시연이 계약 형식에 맞는 값을 쓰게 한다
                if let Some(ex) = p.get("example").filter(|v| !v.is_null()) {
                    param["example"] = ex.clone();
                }
                params.push(param);
            }
        }
        for pname in &path_params {
            if seen_params.insert((pname.clone(), "path".to_string())) {
                params.push(json!({ "name": pname, "in": "path", "required": true, "schema": { "type": "string" } }));
            }
        }
        if !params.is_empty() {
            op.insert("parameters".into(), Value::Array(params));
        }

        // 인증
        let auth = contract.map(|c| s(c, "auth")).unwrap_or("");
        if auth != "public" && (!auth.is_empty() || !access.is_empty()) {
            op.insert("security".into(), json!([{ "bearerAuth": [] }]));
        }
        if let Some(c) = contract {
            let roles = strs(c, "roles");
            if !roles.is_empty() {
                op.insert("x-feedev-roles".into(), json!(roles));
            }
        }

        // 요청 본문 (계약에 request 가 명시되었는데 비어 있으면 본문 없는 액션 POST/PUT 으로 간주)
        if matches!(method.as_str(), "post" | "put" | "patch") {
            let req_fields = contract.map(|c| list(c, "request")).unwrap_or(&[]);
            if !req_fields.is_empty() {
                let required = contract.and_then(|c| c["requestRequired"].as_bool()).unwrap_or(true);
                op.insert("requestBody".into(), json!({ "required": required, "content": { "application/json": { "schema": fields_to_schema(req_fields) } } }));
            } else if contract.is_none() {
                op.insert("requestBody".into(), json!({ "required": false, "content": { "application/json": { "schema": { "type": "object" } } } }));
            }
        }

        // 응답
        let mut responses = Map::new();
        let explicit_ok = contract
            .and_then(|c| c.get("successStatus"))
            .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
            .filter(|s| !s.is_empty());
        let action_like_post = method == "post"
            && (path.ends_with("/login") || path.ends_with("/logout") || path.ends_with("/favorite") || path.ends_with("/follow") || path.ends_with("/verify"));
        let ok_code = explicit_ok.unwrap_or_else(|| if method == "post" && !action_like_post { "201".into() } else { "200".into() });
        let res_fields = contract.map(|c| list(c, "response")).unwrap_or(&[]);
        let mut success = json!({ "description": "성공" });
        if !matches!(ok_code.as_str(), "204" | "205") {
            let res_schema = if res_fields.is_empty() { json!({ "type": "object" }) } else { fields_to_schema(res_fields) };
            success["content"] = json!({ "application/json": { "schema": res_schema } });
        }
        responses.insert(ok_code, success);
        if let Some(c) = contract {
            for err in list(c, "errors") {
                let code = err.get("status").and_then(Value::as_u64).map(|n| n.to_string()).unwrap_or_else(|| s(err, "status").to_string());
                if !code.is_empty() {
                    let when = s(err, "when");
                    let err_code = s(err, "code");
                    let d = if err_code.is_empty() { when.to_string() } else { format!("{err_code}: {when}") };
                    responses.insert(code, json!({ "description": if d.is_empty() { "오류" } else { d.as_str() } }));
                }
            }
        }
        if auth != "public" && !responses.contains_key("401") {
            responses.insert("401".into(), json!({ "description": "인증 필요" }));
        }
        if auth != "public" && !responses.contains_key("403") && !access.is_empty() {
            responses.insert("403".into(), json!({ "description": "권한 없음" }));
        }
        op.insert("responses".into(), Value::Object(responses));

        paths.entry(path).or_default().insert(method, Value::Object(op));
    }

    // 엔티티를 components.schemas 에도 반영 (비밀번호 해시·시크릿 등 내부 전용 컬럼은 API 스키마에서 제외)
    let mut schemas = Map::new();
    for ent in list(model, "entities") {
        let name = s(ent, "name");
        let id = s(ent, "id");
        let key = if !id.is_empty() { id } else { name };
        if key.is_empty() {
            continue;
        }
        let cols: Vec<Value> = list(ent, "columns")
            .iter()
            .filter(|c| {
                if c.get("hidden").and_then(Value::as_bool).unwrap_or(false) {
                    return false;
                }
                let low = s(c, "name").to_ascii_lowercase();
                !low.contains("password") && !low.contains("secret") && !low.ends_with("_hash") && low != "salt"
            })
            .map(|c| {
                json!({
                    "name": s(c, "name"),
                    "type": s(c, "type"),
                    "required": !c.get("nullable").and_then(Value::as_bool).unwrap_or(false),
                    "desc": s(c, "desc"),
                })
            })
            .collect();
        schemas.insert(key.to_string(), fields_to_schema(&cols));
    }

    let mut path_obj = Map::new();
    for (p, methods) in paths {
        path_obj.insert(p, Value::Object(methods));
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": format!("{project} API 계약"),
            "version": "1.0.0",
            "x-generated-by": "FEEDEV"
        },
        "paths": Value::Object(path_obj),
        "components": {
            "securitySchemes": {
                "bearerAuth": { "type": "http", "scheme": "bearer", "bearerFormat": "JWT" }
            },
            "schemas": Value::Object(schemas)
        }
    })
}

/// JSON 값을 의존성 없이 읽기 쉬운 YAML 문자열로 직렬화한다(OpenAPI / K8s / Compose 출력용)
pub fn to_yaml(value: &Value) -> String {
    let mut out = String::new();
    write_yaml(value, 0, &mut out);
    out
}

fn yaml_scalar(text: &str) -> String {
    let low = text.to_ascii_lowercase();
    let needs_quote = text.is_empty()
        || text.contains([':', '#', '\n', '\r', '\t', '"', '\'', '{', '}', '[', ']', ',', '&', '*', '!', '|', '>', '%', '@', '`'])
        || text.starts_with([' ', '-', '?'])
        || text.ends_with(' ')
        || matches!(low.as_str(), "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~" | "..." | "---" | ".inf" | "+.inf" | "-.inf" | ".nan")
        || text.parse::<f64>().is_ok();
    if !needs_quote {
        return text.to_string();
    }
    serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
}

fn write_yaml(v: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match v {
        Value::Null => out.push_str("null\n"),
        Value::Bool(b) => out.push_str(&format!("{b}\n")),
        Value::Number(n) => out.push_str(&format!("{n}\n")),
        Value::String(s) => out.push_str(&format!("{}\n", yaml_scalar(s))),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]\n");
                return;
            }
            for item in items {
                match item {
                    Value::Object(map) if !map.is_empty() => {
                        let mut iter = map.iter();
                        if let Some((first_k, first_v)) = iter.next() {
                            out.push_str(&format!("{pad}- {}:", yaml_scalar(first_k)));
                            write_yaml_val(first_v, indent + 4, out);
                        }
                        let sub_pad = " ".repeat(indent + 2);
                        for (k, val) in iter {
                            out.push_str(&format!("{sub_pad}{}:", yaml_scalar(k)));
                            write_yaml_val(val, indent + 4, out);
                        }
                    }
                    other => {
                        out.push_str(&format!("{pad}- "));
                        if matches!(other, Value::Array(a) if !a.is_empty()) {
                            out.push('\n');
                            write_yaml(other, indent + 2, out);
                        } else {
                            write_yaml(other, 0, out);
                        }
                    }
                }
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}\n");
                return;
            }
            for (k, val) in map {
                out.push_str(&format!("{pad}{}:", yaml_scalar(k)));
                write_yaml_val(val, indent + 2, out);
            }
        }
    }
}

fn write_yaml_val(val: &Value, next_indent: usize, out: &mut String) {
    match val {
        Value::Object(m) if !m.is_empty() => {
            out.push('\n');
            write_yaml(val, next_indent, out);
        }
        Value::Array(a) if !a.is_empty() => {
            out.push('\n');
            write_yaml(val, next_indent, out);
        }
        _ => {
            out.push(' ');
            write_yaml(val, 0, out);
        }
    }
}

/// 외래키(`col.ref = "parent.id"`) 의존성에 따라 부모 테이블이 먼저 오도록 엔티티를 위상 정렬한다
pub(crate) fn topo_sort_entities(entities: &[Value]) -> Vec<&Value> {
    let table_of = |ent: &Value| safe_ident(if !s(ent, "table").is_empty() { s(ent, "table") } else { s(ent, "name") });
    let mut by_table: HashMap<String, usize> = HashMap::new();
    for (i, e) in entities.iter().enumerate() {
        by_table.insert(table_of(e), i);
    }
    let mut visited = vec![0u8; entities.len()]; // 0=unvisited, 1=visiting, 2=done
    let mut order = Vec::with_capacity(entities.len());
    fn visit<'a>(i: usize, entities: &'a [Value], by_table: &HashMap<String, usize>, visited: &mut [u8], order: &mut Vec<&'a Value>) {
        if visited[i] != 0 {
            return;
        }
        visited[i] = 1;
        for col in list(&entities[i], "columns") {
            if let Some(ref_to) = col.get("ref").and_then(Value::as_str)
                && let Some(parent_tbl) = ref_to.split('.').next()
                && let Some(&pi) = by_table.get(&safe_ident(parent_tbl))
                && pi != i
            {
                visit(pi, entities, by_table, visited, order);
            }
        }
        visited[i] = 2;
        order.push(&entities[i]);
    }
    for i in 0..entities.len() {
        visit(i, entities, &by_table, &mut visited, &mut order);
    }
    order
}

/// `model.json` 의 `entities` 와 `settings` 에서 PostgreSQL DDL 을 생성한다
pub fn generate_ddl(model: &Value) -> String {
    let project = sql_comment(model.pointer("/meta/project").and_then(Value::as_str).unwrap_or("FEEDEV 프로젝트"));
    let mut lines = vec![format!("-- {project} 데이터베이스 스키마 (FEEDEV model.json 기반 자동 생성)"), String::new()];
    let entities = topo_sort_entities(list(model, "entities"));
    if entities.is_empty() {
        lines.push("-- model.json 에 entities 정의가 아직 없습니다. 분석·설계 단계에서 데이터 계약을 추가하십시오.".into());
    }
    let known_tables: HashSet<String> = entities
        .iter()
        .map(|ent| safe_ident(if !s(ent, "table").is_empty() { s(ent, "table") } else { s(ent, "name") }))
        .collect();
    let mut seen_tables: HashSet<String> = HashSet::new();
    for ent in entities {
        let raw_table = if !s(ent, "table").is_empty() { s(ent, "table") } else { s(ent, "name") };
        let safe_t = safe_ident(raw_table);
        if !seen_tables.insert(safe_t) {
            continue;
        }
        let id = sql_comment(s(ent, "id"));
        let name = sql_comment(s(ent, "name"));
        let table = quote_ident(raw_table);
        let desc = sql_comment(s(ent, "desc"));
        lines.push(format!("-- {id} · {name}{}", if desc.is_empty() { String::new() } else { format!(" - {desc}") }));
        lines.push(format!("CREATE TABLE IF NOT EXISTS {table} ("));
        let cols = list(ent, "columns");
        let mut col_defs = Vec::new();
        let mut seen_cols: HashSet<String> = HashSet::new();
        let mut inline_unique_cols: HashSet<String> = HashSet::new();
        let mut has_pk = false;
        for col in cols {
            let raw_cname = s(col, "name");
            if raw_cname.is_empty() {
                continue;
            }
            let safe_c = safe_ident(raw_cname);
            if !seen_cols.insert(safe_c) {
                continue;
            }
            let cname = quote_ident(raw_cname);
            let ctype = sql_type(s(col, "type"));
            let mut def = format!("  {cname} {ctype}");
            if col.get("pk").and_then(Value::as_bool).unwrap_or(false) && !has_pk {
                def.push_str(" PRIMARY KEY");
                inline_unique_cols.insert(cname.clone());
                has_pk = true;
            } else {
                if !col.get("nullable").and_then(Value::as_bool).unwrap_or(false) {
                    def.push_str(" NOT NULL");
                }
                if col.get("unique").and_then(Value::as_bool).unwrap_or(false) {
                    def.push_str(" UNIQUE");
                    inline_unique_cols.insert(cname.clone());
                }
            }
            if let Some(dval) = col.get("default").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
                if let Some(safe_def) = safe_sql_default(dval) {
                    def.push_str(&format!(" DEFAULT {safe_def}"));
                } else {
                    def.push_str(&format!(" /* TODO: 검토 필요한 기본값({}) */", sql_comment(dval).replace("*/", "")));
                }
            }
            if let Some(ref_to) = col.get("ref").and_then(Value::as_str).filter(|r| !r.trim().is_empty()) {
                let parts: Vec<&str> = ref_to.split('.').collect();
                if parts.len() == 2 {
                    if known_tables.contains(&safe_ident(parts[0])) {
                        def.push_str(&format!(" REFERENCES {}({})", quote_ident(parts[0]), quote_ident(parts[1])));
                    } else {
                        def.push_str(&format!(" /* TODO: 외부 참조 {}.{} */", sql_comment(parts[0]), sql_comment(parts[1])));
                    }
                }
            }
            col_defs.push(def);
        }
        if col_defs.is_empty() {
            col_defs.push("  id uuid PRIMARY KEY".into());
        }
        lines.push(col_defs.join(",\n"));
        lines.push(");".into());
        for idx in list(ent, "indexes") {
            let iname = quote_ident(s(idx, "name"));
            let icols: Vec<String> = strs(idx, "columns").into_iter().map(quote_ident).collect();
            let is_unique = idx.get("unique").and_then(Value::as_bool).unwrap_or(false);
            // 이미 단일 컬럼 UNIQUE/PK 제약이 있으면 중복 UNIQUE 인덱스를 생략한다
            if is_unique && icols.len() == 1 && inline_unique_cols.contains(&icols[0]) {
                continue;
            }
            if !iname.is_empty() && !icols.is_empty() {
                let uniq = if is_unique { "UNIQUE " } else { "" };
                lines.push(format!("CREATE {uniq}INDEX IF NOT EXISTS {iname} ON {table} ({});", icols.join(", ")));
            }
        }
        let states = list(ent, "states");
        if !states.is_empty() {
            lines.push("-- 상태 전이:".into());
            for st in states {
                lines.push(
                    format!(
                        "--   {} -> {} [{}] {}",
                        sql_comment(s(st, "from")),
                        sql_comment(s(st, "to")),
                        sql_comment(s(st, "event")),
                        sql_comment(s(st, "guard"))
                    )
                    .trim_end()
                    .to_string(),
                );
            }
        }
        lines.push(String::new());
    }

    // 설정값 테이블(AGENTS.md 3절: 고정값 대신 설정값으로 관리)
    let settings = list(model, "settings");
    if !settings.is_empty() {
        lines.push("-- 프로젝트 설정값 테이블".into());
        lines.push("CREATE TABLE IF NOT EXISTS app_settings (".into());
        lines.push("  key text PRIMARY KEY,".into());
        lines.push("  value text NOT NULL,".into());
        lines.push("  value_type text NOT NULL DEFAULT 'string',".into());
        lines.push("  description text NOT NULL DEFAULT '',".into());
        lines.push("  updated_at timestamptz NOT NULL DEFAULT now()".into());
        lines.push(");".into());
        for st in settings {
            let k = s(st, "key").replace(['\r', '\n'], " ").replace('\'', "''");
            let v = match st.get("value") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            }
            .replace(['\r', '\n'], " ")
            .replace('\'', "''");
            let raw_ty = s(st, "type");
            let ty = (if raw_ty.is_empty() { "string" } else { raw_ty }).replace(['\r', '\n'], " ").replace('\'', "''");
            let d = s(st, "desc").replace(['\r', '\n'], " ").replace('\'', "''");
            lines.push(format!(
                "INSERT INTO app_settings (key, value, value_type, description) VALUES ('{k}', '{v}', '{ty}', '{d}') ON CONFLICT (key) DO NOTHING;"
            ));
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

/// `model.json` 의 `acceptance` (`TS-*`) 또는 `requirements` + `rules` 에서 Gherkin(`.feature`) 시나리오를 생성한다
pub fn generate_gherkin(model: &Value) -> Vec<SpecFile> {
    let mut grouped: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for sc in list(model, "acceptance") {
        let req = s(sc, "requirement");
        let key = if req.is_empty() { "GENERAL".to_string() } else { req.to_string() };
        grouped.entry(key).or_default().push(sc);
    }
    let req_text: HashMap<&str, &str> = list(model, "requirements").iter().map(|r| (s(r, "id"), s(r, "text"))).collect();
    let mut out = Vec::new();
    if grouped.is_empty() {
        // acceptance 가 아직 없으면 요구사항·규칙에서 기본 인수 시나리오 초안을 뽑아 낸다
        let mut lines = vec!["# language: ko".to_string(), "기능: 기본 요구사항 인수 검증 초안".to_string(), String::new()];
        for r in list(model, "requirements").iter().take(30) {
            let id = s(r, "id");
            let text = s(r, "text");
            lines.push(format!("  @{id}"));
            lines.push(format!("  시나리오: {id} {text}"));
            lines.push("    먼저 인가된 사용자가 화면 또는 API 에 접근한다".into());
            lines.push(format!("    만일 '{text}' 기능을 수행하면"));
            lines.push("    그러면 명세된 규칙과 권한 정책에 따라 정상 처리된다".into());
            lines.push(String::new());
        }
        out.push(SpecFile { path: "specs/features/default.feature".into(), content: lines.join("\n") });
        return out;
    }
    for (req_id, scenarios) in grouped {
        let title = req_text.get(req_id.as_str()).copied().unwrap_or(&req_id);
        let mut lines = vec!["# language: ko".to_string(), format!("@{req_id}"), format!("기능: {req_id} {title}"), String::new()];
        for sc in scenarios {
            let sid = s(sc, "id");
            let kind = s(sc, "kind");
            let fn_id = s(sc, "function");
            let if_id = s(sc, "interface");
            let mut tags = vec![format!("@{sid}")];
            if !kind.is_empty() {
                tags.push(format!("@{kind}"));
            }
            if !fn_id.is_empty() {
                tags.push(format!("@{fn_id}"));
            }
            if !if_id.is_empty() {
                tags.push(format!("@{if_id}"));
            }
            for rl in strs(sc, "rules") {
                tags.push(format!("@{rl}"));
            }
            lines.push(format!("  {}", tags.join(" ")));
            lines.push(format!("  시나리오: {}", s(sc, "title")));
            lines.push(format!("    먼저 {}", s(sc, "given")));
            lines.push(format!("    만일 {}", s(sc, "when")));
            lines.push(format!("    그러면 {}", s(sc, "then")));
            lines.push(String::new());
        }
        let fname = safe_ident(&req_id);
        out.push(SpecFile { path: format!("specs/features/{fname}.feature"), content: lines.join("\n") });
    }
    out
}

/// 인터페이스별 권한·감사 매트릭스를 뽑는다
pub fn generate_permission_matrix(model: &Value) -> Vec<PermissionRow> {
    let mut act_by_if: HashMap<&str, &Value> = HashMap::new();
    for act in list(model, "actions") {
        let iface = s(act, "interface");
        if !iface.is_empty() {
            act_by_if.entry(iface).or_insert(act);
        }
    }
    list(model, "interfaces")
        .iter()
        .map(|iface| {
            let id = s(iface, "id");
            let act = act_by_if.get(id).copied();
            let access = act.map(|a| s(a, "access")).unwrap_or("").to_string();
            let audit_required = act.is_some_and(|a| {
                list(a, "steps")
                    .iter()
                    .any(|st| st.pointer("/internal/audit").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()))
            });
            let roles: Vec<String> = iface
                .get("contract")
                .map(|c| strs(c, "roles").into_iter().map(str::to_string).collect())
                .unwrap_or_default();
            PermissionRow {
                interface_id: id.into(),
                method: s(iface, "method").into(),
                path: s(iface, "path").into(),
                function_id: s(iface, "function").into(),
                access,
                roles,
                audit_required,
            }
        })
        .collect()
}

pub fn render_permission_markdown(rows: &[PermissionRow]) -> String {
    let mut lines = vec![
        "# 권한 · 감사 매트릭스 (자동 생성)".to_string(),
        String::new(),
        "| 인터페이스 | 메서드 | 경로 | 기능 | 허용 역할 | 접근 조건 | 감사 기록 |".to_string(),
        "|---|---|---|---|---|---|---|".to_string(),
    ];
    for r in rows {
        let roles = if r.roles.is_empty() { "-".to_string() } else { r.roles.join(", ") };
        let audit = if r.audit_required { "필수" } else { "-" };
        lines.push(format!("| `{}` | `{}` | `{}` | `{}` | {} | {} | {} |", r.interface_id, r.method, r.path, r.function_id, roles, r.access, audit));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// 설계 폴더(`design/` 또는 `versions/<v>/`)에서 Executable Spec 묶음 전체를 생성한다
pub fn generate_bundle_from_model(model: &Value) -> SpecBundle {
    let project = model.pointer("/meta/project").and_then(Value::as_str).unwrap_or("").to_string();
    let openapi_json = generate_openapi_json(model);
    let openapi_yaml = to_yaml(&openapi_json);
    let ddl_sql = generate_ddl(model);
    let permissions = generate_permission_matrix(model);
    let features = generate_gherkin(model);

    let ifaces = list(model, "interfaces");
    let interfaces_with_contract = ifaces.iter().filter(|i| i.get("contract").is_some_and(Value::is_object)).count();
    let reqs = list(model, "requirements");
    let covered_reqs: HashSet<&str> = list(model, "acceptance").iter().map(|a| s(a, "requirement")).filter(|r| !r.is_empty()).collect();
    let coverage = SpecCoverage {
        interfaces_total: ifaces.len(),
        interfaces_with_contract,
        entities_total: list(model, "entities").len(),
        requirements_total: reqs.len(),
        requirements_with_scenarios: reqs.iter().filter(|r| covered_reqs.contains(s(r, "id"))).count(),
        scenarios_total: list(model, "acceptance").len(),
        settings_total: list(model, "settings").len(),
    };

    let mut files = vec![
        SpecFile { path: "specs/openapi.json".into(), content: format!("{}\n", serde_json::to_string_pretty(&openapi_json).unwrap_or_default()) },
        SpecFile { path: "specs/openapi.yaml".into(), content: openapi_yaml.clone() },
        SpecFile { path: "specs/schema.sql".into(), content: ddl_sql.clone() },
        SpecFile { path: "specs/permissions.md".into(), content: render_permission_markdown(&permissions) },
    ];
    files.extend(features.clone());
    SpecBundle { project, coverage, openapi_json, openapi_yaml, ddl_sql, permissions, features, files }
}

pub fn generate_bundle(base: &Path) -> Result<SpecBundle, String> {
    let text = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string())?;
    let model: Value = serde_json::from_str(&text).map_err(|e| format!("원본을 읽지 못했습니다: {e}"))?;
    Ok(generate_bundle_from_model(&model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_fk_tables_topologically_hides_password_hash_and_skips_bodyless_post_body() {
        let model = json!({
            "meta": { "project": "FKOrder" },
            "interfaces": [{
                "id": "IF-01",
                "name": "좋아요",
                "method": "POST",
                "path": "/api/articles/{slug}/favorite",
                "contract": { "auth": "public", "request": [], "response": [{ "name": "ok", "type": "boolean" }] }
            }],
            "actions": [{ "id": "ACT-01", "interface": "IF-01", "access": "전체" }],
            "entities": [
                { "id": "ENT-C", "name": "Comment", "table": "comments", "columns": [{ "name": "id", "type": "uuid", "pk": true }, { "name": "author_id", "type": "uuid", "ref": "users.id" }] },
                { "id": "ENT-U", "name": "User", "table": "users", "columns": [{ "name": "id", "type": "uuid", "pk": true }, { "name": "password_hash", "type": "string" }, { "name": "email", "type": "email", "unique": true }] }
            ]
        });
        let b = generate_bundle_from_model(&model);
        let u_pos = b.ddl_sql.find("CREATE TABLE IF NOT EXISTS users").unwrap();
        let c_pos = b.ddl_sql.find("CREATE TABLE IF NOT EXISTS comments").unwrap();
        assert!(u_pos < c_pos, "users가 comments보다 먼저 생성되어야 함:\n{}", b.ddl_sql);
        let op = &b.openapi_json["paths"]["/api/articles/{slug}/favorite"]["post"];
        assert!(op.get("requestBody").is_none(), "빈 request 계약이면 requestBody 생략: {op}");
        assert!(op["responses"].get("200").is_some(), "favorite POST는 200 응답: {op}");
        assert!(op["responses"].get("403").is_none(), "public API는 403 미생성: {op}");
        let user_props = b.openapi_json["components"]["schemas"]["ENT-U"]["properties"].as_object().unwrap();
        assert!(!user_props.contains_key("password_hash"), "password_hash는 OpenAPI 스키마 제외: {user_props:?}");
    }

    #[test]
    fn sanitizes_sql_injection_quotes_reserved_words_and_parses_express_regex_params() {
        let model = json!({
            "meta": { "project": "Test\nDROP TABLE x;" },
            "interfaces": [{
                "id": "IF-01",
                "name": "True",
                "method": "GET",
                "path": "/users/:id(\\d+)",
                "contract": {
                    "params": [
                        { "name": "id", "in": "path", "type": "string" },
                        { "name": "id", "in": "query", "type": "string" }
                    ]
                }
            }],
            "entities": [{
                "id": "ENT-01",
                "name": "User",
                "table": "user",
                "columns": [
                    { "name": "order", "type": "int", "default": "0); DROP TABLE users; --" },
                    { "name": "status", "type": "string", "default": "'open'" }
                ]
            }],
            "settings": [{ "key": "k", "value": "v", "type": "text'); DROP TABLE app_settings; --", "desc": "d" }]
        });
        let b = generate_bundle_from_model(&model);
        assert!(b.openapi_json["paths"].get("/users/{id}").is_some(), "{}", b.openapi_json);
        let params = b.openapi_json["paths"]["/users/{id}"]["get"]["parameters"].as_array().unwrap();
        assert_eq!(params.len(), 2);
        assert!(b.openapi_yaml.contains("summary: \"True\""), "{}", b.openapi_yaml);
        assert!(b.ddl_sql.contains("CREATE TABLE IF NOT EXISTS \"user\""), "{}", b.ddl_sql);
        assert!(b.ddl_sql.contains("\"order\" integer NOT NULL /* TODO:"), "{}", b.ddl_sql);
        assert!(!b.ddl_sql.contains("DEFAULT 0); DROP TABLE"), "{}", b.ddl_sql);
        assert!(b.ddl_sql.contains("DEFAULT 'open'"), "{}", b.ddl_sql);
        assert!(b.ddl_sql.contains("text''); DROP TABLE"), "{}", b.ddl_sql);
        assert_eq!(quote_ident("else"), "\"else\"");
        assert_eq!(quote_ident("case"), "\"case\"");
        assert_eq!(quote_ident("constraint"), "\"constraint\"");
        assert_eq!(quote_ident("window"), "\"window\"");
    }

    #[test]
    fn list_element_fields_go_under_the_list_items_not_the_top_level() {
        let iface = |response: Value| {
            json!({
                "meta": { "project": "목록" },
                "interfaces": [{ "id": "IF-01", "name": "주문 목록", "method": "GET", "path": "/api/orders/{id}/lines", "contract": {
                    "params": [{ "name": "id", "in": "path", "type": "integer", "required": true, "example": 1 }],
                    "response": response
                } }]
            })
        };
        let model = iface(json!([
            { "name": "items", "type": "array", "required": true },
            { "name": "totalCount", "type": "integer", "required": true },
            { "name": "item.id", "type": "integer", "required": true },
            { "name": "item.customer_id", "type": "string", "required": false },
            { "name": "item.total_amount", "type": "integer", "required": false },
            { "name": "item.tags", "type": "string[]" },
            { "name": "item.files", "type": "array<AttachmentLink>" }
        ]));
        let b = generate_bundle_from_model(&model);
        let op = &b.openapi_json["paths"]["/api/orders/{id}/lines"]["get"];
        let schema = &op["responses"]["200"]["content"]["application/json"]["schema"];
        let props = schema["properties"].as_object().unwrap();
        assert_eq!(props.keys().collect::<Vec<_>>(), ["items", "totalCount"], "item.* 는 최상위 속성이 아니다: {schema}");
        assert_eq!(schema["required"], json!(["items", "totalCount"]));
        let element = &schema["properties"]["items"]["items"];
        assert_eq!(element["type"], "object");
        assert_eq!(element["properties"]["id"]["type"], "integer");
        assert_eq!(element["properties"]["total_amount"]["type"], "integer");
        assert_eq!(element["required"], json!(["id"]));
        assert_eq!(element["properties"]["tags"]["items"]["type"], "string");
        assert_eq!(element["properties"]["files"]["items"]["title"], "AttachmentLink");
        // 경로 값의 예시는 계약 형식(숫자 번호)을 따른다
        assert_eq!(op["parameters"][0]["schema"]["type"], "integer");
        assert_eq!(op["parameters"][0]["example"], 1);

        // 목록 필드가 없고 원소 필드만 있으면 items 배열을 만든다
        let b = generate_bundle_from_model(&iface(json!([{ "name": "item.id", "type": "uuid", "required": true }, { "name": "nextCursor", "type": "string" }])));
        let schema = &b.openapi_json["paths"]["/api/orders/{id}/lines"]["get"]["responses"]["200"]["content"]["application/json"]["schema"];
        assert_eq!(schema["properties"]["items"]["type"], "array");
        assert_eq!(schema["properties"]["items"]["items"]["properties"]["id"]["format"], "uuid");
        assert!(schema["properties"].get("item.id").is_none() && schema["properties"].get("id").is_none(), "{schema}");
        // 점으로 이은 이름(author.name)은 객체 속성이다
        let b = generate_bundle_from_model(&iface(json!([{ "name": "author", "type": "object" }, { "name": "author.name", "type": "string", "required": true }])));
        let schema = &b.openapi_json["paths"]["/api/orders/{id}/lines"]["get"]["responses"]["200"]["content"]["application/json"]["schema"];
        assert_eq!(schema["properties"]["author"]["properties"]["name"]["type"], "string");
        assert_eq!(schema["properties"]["author"]["required"], json!(["name"]));
    }

    #[test]
    fn generates_openapi_ddl_gherkin_and_permissions_from_extended_model() {
        let model = json!({
            "meta": { "project": "콘듀잇 예시" },
            "requirements": [{ "id": "RQ-AR-01", "text": "글 작성", "source": "명세 1절" }],
            "functions": [{ "id": "FN-AR-01", "name": "글 등록", "actor": "사용자", "requirements": ["RQ-AR-01"] }],
            "interfaces": [{
                "id": "IF-AR-01", "name": "글 등록", "method": "POST", "path": "/api/articles/:slug/comments", "service": "article", "function": "FN-AR-01",
                "contract": {
                    "auth": "bearer",
                    "roles": ["member", "admin"],
                    "params": [{ "name": "slug", "in": "path", "type": "string", "required": true, "desc": "글 슬러그" }],
                    "request": [{ "name": "body", "type": "string", "required": true, "desc": "댓글 본문" }],
                    "response": [{ "name": "id", "type": "uuid", "required": true, "desc": "댓글 ID" }],
                    "errors": [{ "status": 422, "code": "EMPTY_BODY", "when": "본문이 비어 있을 때" }]
                }
            }],
            "actions": [{ "id": "ACT-AR-01", "interface": "IF-AR-01", "access": "로그인 사용자", "steps": [{ "node": "svc:article", "text": "저장", "internal": { "audit": "댓글 생성 기록" } }] }],
            "entities": [{
                "id": "ENT-AR-01", "name": "Article", "table": "articles", "desc": "게시글",
                "columns": [
                    { "name": "id", "type": "uuid", "pk": true },
                    { "name": "slug", "type": "string", "unique": true },
                    { "name": "status", "type": "string", "default": "'draft'" }
                ],
                "indexes": [{ "name": "idx_articles_slug", "columns": ["slug"], "unique": true }],
                "states": [{ "from": "draft", "to": "published", "event": "publish", "guard": "작성자 본인" }]
            }],
            "acceptance": [{
                "id": "TS-AR-01", "title": "빈 댓글 등록 차단", "requirement": "RQ-AR-01", "function": "FN-AR-01", "interface": "IF-AR-01", "kind": "error",
                "given": "로그인한 사용자가 게시글을 보고 있다",
                "when": "본문 없이 댓글 등록을 요청한다",
                "then": "422 오류와 안내 문구가 반환된다"
            }],
            "settings": [{ "key": "comment.max_length", "value": "1000", "type": "integer", "desc": "댓글 최대 길이" }]
        });
        let bundle = generate_bundle_from_model(&model);
        assert_eq!(bundle.coverage.interfaces_with_contract, 1);
        assert_eq!(bundle.coverage.entities_total, 1);
        assert_eq!(bundle.coverage.requirements_with_scenarios, 1);
        assert!(bundle.openapi_json.pointer("/paths/~1api~1articles~1{slug}~1comments/post/operationId") == Some(&json!("IF-AR-01")));
        assert!(bundle.openapi_yaml.contains("openapi: 3.1.0") && bundle.openapi_yaml.contains("EMPTY_BODY"));
        assert!(bundle.ddl_sql.contains("CREATE TABLE IF NOT EXISTS articles") && bundle.ddl_sql.contains("draft -> published") && bundle.ddl_sql.contains("app_settings"));
        assert_eq!(bundle.permissions.len(), 1);
        assert!(bundle.permissions[0].audit_required && bundle.permissions[0].roles == ["member", "admin"]);
        assert!(bundle.features[0].content.contains("@TS-AR-01") && bundle.features[0].content.contains("빈 댓글 등록 차단"));
    }
}
