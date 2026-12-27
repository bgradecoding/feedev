//! OpenAPI 3 문서에서 ADE 계약으로 옮길 수 있는 구조만 읽는다.
//! 서버 주소, 인증 값, 예시·기본값, 임의의 설명과 확장 값은 분석 결과에 복사하지 않는다.

use super::{DiscoveredEndpoint, RE_YAML_METHOD, RE_YAML_PATH, sanitize_public};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenApiContract {
    pub(super) public: Option<bool>,
    pub(super) roles: Vec<String>,
    /// FEEDEV 가 내보낸 문서의 사용자 유형(`x-feedev-roles`). 허용 역할 칸에만 옮기고 접근은 이 이름으로 정하지 않는다.
    pub(super) user_types: Vec<String>,
    pub(super) params: Vec<Value>,
    pub(super) request: Option<Vec<Value>>,
    pub(super) request_required: Option<bool>,
    pub(super) response: Option<Vec<Value>>,
    pub(super) success_status: Option<u16>,
    pub(super) errors: Vec<u16>,
}

// 파일이나 네트워크를 참조하지 않는다. 순환 참조·너무 긴 참조 사슬은 미상으로 둔다.
fn resolve<'a>(doc: &'a Value, mut node: &'a Value) -> Option<&'a Value> {
    for _ in 0..16 {
        let Some(reference) = node.get("$ref") else {
            return node.is_object().then_some(node);
        };
        let pointer = reference.as_str()?.strip_prefix('#')?;
        if !pointer.starts_with('/') {
            return None;
        }
        node = doc.pointer(pointer)?;
    }
    None
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn schema_type(schema: &Value) -> Option<&str> {
    let ty = &schema["type"];
    ty.as_str().or_else(|| {
        ty.as_array()?
            .iter()
            .filter_map(Value::as_str)
            .find(|&s| s != "null")
    })
}

fn field<'a>(
    doc: &'a Value,
    name: &str,
    schema: &'a Value,
    required: bool,
) -> (Value, Option<&'a Value>) {
    let mut schema = resolve(doc, schema).unwrap_or(&Value::Null);
    let mut nullable = schema["nullable"] == true
        || schema["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|v| v == "null"));
    // 3.1 에서 nullable 은 oneOf/anyOf 에 null 을 추가하는 방식으로도 적는다.
    if let Some(variants) = schema["oneOf"]
        .as_array()
        .or_else(|| schema["anyOf"].as_array())
        && variants.len() == 2
        && let Some(index) = variants.iter().position(|v| v["type"] == "null")
    {
        nullable = true;
        schema = resolve(doc, &variants[1 - index]).unwrap_or(&Value::Null);
    }
    let ty = match schema_type(schema) {
        Some("string") => match schema["format"].as_str() {
            Some("date-time") => "datetime",
            Some(fmt @ ("date" | "uuid" | "email")) => fmt,
            _ => "string",
        },
        Some("array") if resolve(doc, &schema["items"]).and_then(schema_type) == Some("string") => {
            "string[]"
        }
        Some(ty @ ("integer" | "number" | "boolean" | "object" | "array")) => ty,
        _ if schema.get("properties").is_some() => "object",
        _ => "string",
    };
    let mut value = json!({"name": name, "type": ty, "required": required, "nullable": nullable, "desc": sanitize_public(name)});
    // item.* 을 담을 수 없는 두 번째 배열도 문자열 목록으로 내보내지 않는다.
    if ty == "array"
        && let Some(element @ ("object" | "integer" | "number" | "boolean")) =
            resolve(doc, &schema["items"]).and_then(schema_type)
    {
        value["itemType"] = json!(element);
    }
    let nested = match ty {
        "object" => Some(schema),
        "array" => resolve(doc, &schema["items"]),
        _ => None,
    };
    (value, nested)
}

// YAML 별칭의 파서 제한과 별도로 $ref 를 펼치는 양도 제한한다. 작은 문서에서도
// 하나의 스키마를 여러 자식이 참조하면 결과가 지수적으로 커질 수 있다.
const DOCUMENT_BUDGET: usize = 32_768;
const OPERATION_BUDGET: usize = 1_024;
const MAX_OBJECT_DEPTH: usize = 8;

struct Projection<'a, 'b> {
    doc: &'a Value,
    ancestors: Vec<&'a Value>,
    operation: usize,
    document: &'b mut usize,
}

impl<'a> Projection<'a, '_> {
    fn take(&mut self) -> bool {
        if self.operation == 0 || *self.document == 0 {
            return false;
        }
        self.operation -= 1;
        *self.document -= 1;
        true
    }

    fn object_fields(&mut self, schema: &'a Value, root: bool) -> Vec<Value> {
        let mut fields = Vec::new();
        let Some(properties) = schema["properties"].as_object() else {
            return fields;
        };
        if self.ancestors.len() >= MAX_OBJECT_DEPTH
            || self
                .ancestors
                .iter()
                .any(|&parent| std::ptr::eq(parent, schema))
        {
            // 부모 필드의 객체·배열 타입은 남기고, 순환하는 자식만 생략한다.
            return fields;
        }
        self.ancestors.push(schema);
        let required = schema["required"].as_array();
        for (name, prop) in properties {
            if !self.take() {
                break;
            }
            if !identifier(name) || name.contains('.') {
                continue;
            }
            let is_required = required.is_some_and(|names| names.iter().any(|n| n == name));
            let (mut value, nested) = field(self.doc, name, prop, is_required);
            if let Some(nested) = nested {
                let children = self.object_fields(nested, false);
                // 최상위 items 만 기존 item.* 표기를 유지한다. 다른 배열과 객체는
                // 각자 자식의 이름을 보존해 옆 배열의 같은 이름과 구별한다.
                if root && name == "items" && value["type"] == "array" {
                    fields.push(value);
                    for mut child in children {
                        let name = child["name"].as_str().unwrap_or_default();
                        child["name"] = json!(format!("item.{name}"));
                        fields.push(child);
                    }
                    continue;
                }
                if !children.is_empty() {
                    value["children"] = Value::Array(children);
                }
            }
            fields.push(value);
        }
        self.ancestors.pop();
        fields
    }

    fn body_fields(&mut self, body: &'a Value) -> Vec<Value> {
        let Some(schema) = resolve(self.doc, &body["content"]["application/json"]["schema"]) else {
            return Vec::new();
        };
        let mut fields = self.object_fields(schema, true);
        // 대안별 필드는 합치되 모든 대안에서 요구하는 값만 필수로 둔다.
        if let Some(variants) = schema["oneOf"]
            .as_array()
            .or_else(|| schema["anyOf"].as_array())
        {
            let mut alternatives = BTreeMap::new();
            for variant in variants {
                if !self.take() {
                    break;
                }
                let Some(variant) = resolve(self.doc, variant) else {
                    continue;
                };
                for prop in self.object_fields(variant, true) {
                    let required = prop["required"] == true;
                    let (_, count) = alternatives
                        .entry(prop["name"].as_str().unwrap_or_default().to_owned())
                        .or_insert((prop, 0));
                    *count += usize::from(required);
                }
            }
            for (name, (mut prop, count)) in alternatives {
                if !fields.iter().any(|p| p["name"] == name) {
                    prop["required"] = json!(count == variants.len());
                    fields.push(prop);
                }
            }
        }
        fields
    }

    fn parameters(&mut self, path_item: &'a Value, op: &'a Value) -> Vec<Value> {
        let mut params = Vec::<Value>::new();
        for source in [path_item, op] {
            for param in source["parameters"].as_array().into_iter().flatten() {
                if !self.take() {
                    return params;
                }
                let Some(param) = resolve(self.doc, param) else {
                    continue;
                };
                let Some(location @ ("path" | "query" | "header")) = param["in"].as_str() else {
                    continue;
                };
                let Some(name) = param["name"].as_str().filter(|n| identifier(n)) else {
                    continue;
                };
                let (mut value, _) = field(
                    self.doc,
                    name,
                    &param["schema"],
                    location == "path" || param["required"] == true,
                );
                value["in"] = json!(location);
                // 동작에 다시 선언한 파라미터가 경로 공통 선언을 덮어쓴다.
                if let Some(prior) = params
                    .iter_mut()
                    .find(|p| p["in"] == location && p["name"] == name)
                {
                    *prior = value;
                } else {
                    params.push(value);
                }
            }
        }
        params
    }
}

/// FEEDEV 가 내보낸 동작에서 사용자 유형을 적는 칸.
const USER_TYPES: &str = "x-feedev-roles";

fn names(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| identifier(s))
        .map(str::to_owned)
        .collect()
}

/// 동작을 부를 수 있는 역할(`x-…-roles`). FEEDEV 가 내보낸 문서는 그 칸에 역할이 아니라 사용자 유형('사용자')을 적으므로,
/// 함께 적은 접근 권한 글(`접근 권한: ADMIN·OPS 역할이 있는 관리자`)에서 역할을 읽는다.
fn roles(op: &Map<String, Value>) -> Vec<String> {
    let declared = op
        .iter()
        .find(|(key, _)| key.starts_with("x-") && key.ends_with("-roles") && *key != USER_TYPES);
    if declared.is_some() || !op.contains_key(USER_TYPES) {
        return names(declared.map(|(_, list)| list));
    }
    let access = op
        .get("description")
        .and_then(Value::as_str)
        .and_then(|text| Some(text.rsplit_once("접근 권한: ")?.1));
    let Some((roles, _)) = access.and_then(|text| text.split_once(" 역할이 있는 ")) else {
        return Vec::new();
    };
    let roles: Vec<_> = roles.split('·').map(str::to_owned).collect();
    if roles.iter().all(|name| identifier(name)) {
        roles
    } else {
        Vec::new()
    }
}

fn contract(
    doc: &Value,
    path_item: &Value,
    op: &Value,
    remaining: &mut usize,
) -> Option<OpenApiContract> {
    let mut projection = Projection {
        doc,
        ancestors: Vec::new(),
        operation: OPERATION_BUDGET,
        document: remaining,
    };
    if !doc["openapi"].as_str().is_some_and(|v| v.starts_with("3.")) {
        return None;
    }
    let security = op
        .get("security")
        .or_else(|| doc.get("security"))
        .and_then(Value::as_array);
    let public = security.map(|sec| {
        sec.is_empty()
            || sec
                .iter()
                .any(|v| v.as_object().is_some_and(|o| o.is_empty()))
    });
    let mut result = OpenApiContract {
        public,
        roles: roles(op.as_object()?),
        user_types: names(op.get(USER_TYPES)),
        params: projection.parameters(path_item, op),
        ..Default::default()
    };
    if let Some(body) = op.get("requestBody") {
        let body = resolve(doc, body).unwrap_or(&Value::Null);
        result.request = Some(projection.body_fields(body));
        result.request_required = Some(body["required"] == true);
    }
    if let Some(responses) = op["responses"].as_object() {
        result.request.get_or_insert_with(Vec::new);
        for (code, response) in responses {
            let Ok(status) = code.parse::<u16>() else {
                continue;
            };
            if (400..600).contains(&status) {
                result.errors.push(status);
            } else if (200..300).contains(&status) && result.success_status.is_none() {
                result.success_status = Some(status);
                result.response = Some(if matches!(status, 204 | 205) {
                    Vec::new()
                } else {
                    resolve(doc, response)
                        .map(|r| projection.body_fields(r))
                        .unwrap_or_default()
                });
            }
        }
    }
    (result != OpenApiContract::default()).then_some(result)
}

pub(super) fn extract(filename: &str, text: &str) -> Option<Vec<DiscoveredEndpoint>> {
    let mut lines = BTreeMap::new();
    let doc = if let Ok(doc) = serde_json::from_str::<Value>(text) {
        doc
    } else if text.contains("openapi:") && text.contains("paths:") {
        // 공통 보안 규칙과 파라미터를 여러 경로에서 재사용한다. 앵커당 허용 별칭 수만
        // 늘리고 깊이·노드·재생량 등 파서의 나머지 제한은 그대로 적용한다.
        let options = serde_saphyr::options! {
            budget: serde_saphyr::budget! { alias_anchor_ratio_multiplier: 64 },
        };
        let doc = serde_saphyr::from_str_with_options::<Value>(text, options).ok()?;
        let mut path = String::new();
        for (idx, line) in text.lines().enumerate() {
            if let Some(cap) = RE_YAML_PATH.captures(line) {
                path = cap[1].to_string();
            } else if let Some(cap) = RE_YAML_METHOD.captures(line) {
                lines.insert((path.clone(), cap[1].to_ascii_uppercase()), idx + 1);
            }
        }
        doc
    } else {
        return None;
    };
    let mut endpoints = Vec::new();
    let mut remaining = DOCUMENT_BUDGET;
    for (path, path_item) in doc["paths"].as_object()? {
        let Some(path_item) = resolve(&doc, path_item) else {
            continue;
        };
        for (method, op) in path_item.as_object()? {
            let method = method.to_ascii_uppercase();
            if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
                continue;
            }
            let summary = op["summary"]
                .as_str()
                .or_else(|| op["operationId"].as_str())
                .unwrap_or_default()
                .to_string();
            endpoints.push(DiscoveredEndpoint {
                line: lines
                    .remove(&(path.clone(), method.clone()))
                    .unwrap_or_default(),
                method,
                path: path.clone(),
                file: filename.into(),
                summary,
                contract: contract(&doc, path_item, op, &mut remaining),
                ..Default::default()
            });
        }
    }
    Some(endpoints)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 사용자 유형 칸(`x-feedev-roles`)은 역할로 읽지 않는다. 역할은 다른 `x-…-roles` 칸에서, 없으면 FEEDEV 가 함께 내보낸 접근 권한 글에서 읽는다.
    #[test]
    fn user_types_of_exported_documents_are_not_roles() {
        for (op, roles, user_types) in [
            (json!({"x-app-roles": ["editor"]}), vec!["editor"], vec![]),
            (
                json!({"x-feedev-roles": ["환자"], "description": "기능: FN-01 예약 · 접근 권한: 로그인한 환자"}),
                vec![],
                vec!["환자"],
            ),
            (
                json!({"x-feedev-roles": ["관리자"], "description": "기능: FN-02 회원 · 접근 권한: ADMIN·OPS 역할이 있는 관리자(접근 기준 확인 필요)"}),
                vec!["ADMIN", "OPS"],
                vec!["관리자"],
            ),
            // 기능 이름에 같은 글이 있어도 맨 뒤의 접근 권한에서 읽는다.
            (
                json!({"x-feedev-roles": ["관리자"], "description": "기능: FN-03 접근 권한: 편집 · 접근 권한: ADMIN 역할이 있는 관리자"}),
                vec!["ADMIN"],
                vec!["관리자"],
            ),
            // 이름이 아닌 글, 사용자 유형 칸이 없는 다른 문서의 설명은 역할로 읽지 않는다.
            (
                json!({"x-feedev-roles": ["직원"], "description": "접근 권한: 본인 또는 담당 역할이 있는 직원"}),
                vec![],
                vec!["직원"],
            ),
            (
                json!({"security": [], "description": "접근 권한: ADMIN 역할이 있는 관리자"}),
                vec![],
                vec![],
            ),
            (
                json!({"x-feedev-roles": ["관리자"], "x-app-roles": ["editor"], "description": "접근 권한: ADMIN 역할이 있는 관리자"}),
                vec!["editor"],
                vec!["관리자"],
            ),
        ] {
            let doc = json!({"openapi": "3.1.0"});
            let mut remaining = DOCUMENT_BUDGET;
            let contract = contract(&doc, &Value::Null, &op, &mut remaining).unwrap();
            assert_eq!(contract.roles, roles, "{op}");
            assert_eq!(contract.user_types, user_types, "{op}");
        }
    }

    #[test]
    fn recursive_and_reused_schemas_have_per_operation_and_document_limits() {
        let mut doc = json!({
            "openapi": "3.1.0",
            "nodes": {
                "recursive": {
                    "type": "object", "properties": {
                        "child": { "$ref": "#/nodes/recursive" },
                        "children": { "type": "array", "items": { "$ref": "#/nodes/recursive" } },
                        "title": { "type": "string" }
                    }
                }
            }
        });
        let op = |node: &str| {
            json!({"responses": {"200": {"content": {"application/json": {
                "schema": {"$ref": format!("#/nodes/{node}")}
            }}}}})
        };
        let mut remaining = DOCUMENT_BUDGET;
        let recursive = contract(&doc, &Value::Null, &op("recursive"), &mut remaining)
            .unwrap()
            .response
            .unwrap();
        assert_eq!(recursive.len(), 3);
        assert_eq!(recursive[0]["type"], "object");
        assert_eq!(recursive[1]["itemType"], "object");
        assert!(recursive.iter().all(|v| v.get("children").is_none()));

        // 순환하지 않아도 각 단계에서 같은 하위 스키마를 10번 쓰면 10^8 노드가 된다.
        for depth in (0..MAX_OBJECT_DEPTH).rev() {
            let mut properties = serde_json::Map::new();
            for i in 0..10 {
                properties.insert(
                    format!("f{i}"),
                    json!({"$ref":format!("#/nodes/{}", depth + 1)}),
                );
            }
            doc["nodes"][depth.to_string()] = json!({"type": "object", "properties": properties});
        }
        fn size(fields: &[Value]) -> usize {
            fields
                .iter()
                .map(|f| {
                    1 + f["children"]
                        .as_array()
                        .map_or(0, |children| size(children))
                })
                .sum()
        }
        let mut remaining = OPERATION_BUDGET + 2;
        let mut read = || {
            let fields = contract(&doc, &Value::Null, &op("0"), &mut remaining)
                .unwrap()
                .response
                .unwrap();
            size(&fields)
        };
        assert_eq!(read(), OPERATION_BUDGET);
        assert_eq!(read(), 2);
        assert_eq!(read(), 0);
    }
}
