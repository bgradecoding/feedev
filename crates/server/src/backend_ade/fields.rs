//! 객체·배열 안의 계약 필드를 요청/응답 예시와 실호출 진단에 같은 방식으로 반영한다.

use super::{
    is_array_type, is_text_list_type, list, s, sample_value_for_field, value_matches_contract_type,
};
use serde_json::{Map, Value, json};

pub(super) fn sample(field: &Value, name: &str, index: usize) -> Value {
    if let Some(example) = field.get("example").filter(|v| !v.is_null()) {
        return example.clone();
    }
    let ty = s(field, "type");
    let children = list(field, "children");
    if !children.is_empty() {
        let row = object_sample(children);
        return if is_array_type(ty) {
            Value::Array(vec![row])
        } else {
            row
        };
    }
    if is_array_type(ty) && !s(field, "itemType").is_empty() {
        return Value::Array(vec![sample_value_for_field(
            name,
            s(field, "itemType"),
            index,
        )]);
    }
    sample_value_for_field(name, ty, index)
}

pub(super) fn object_sample(fields: &[Value]) -> Value {
    let mut obj = Map::new();
    let mut item = Map::new();
    for (i, field) in fields.iter().enumerate() {
        let name = s(field, "name");
        if let Some(sub) = name.strip_prefix("item.") {
            item.insert(sub.into(), sample(field, sub, i));
        } else if !name.is_empty() {
            obj.insert(name.into(), sample(field, name, i));
        }
    }
    if !item.is_empty() {
        if obj.get("items").is_some_and(Value::is_array) {
            obj.insert("items".into(), json!([item]));
        } else {
            obj.extend(item);
        }
    }
    Value::Object(obj)
}

#[derive(Debug, PartialEq)]
pub(super) enum Issue {
    Missing(String),
    Type(String),
}

fn check_children(children: &[Value], obj: &Value, path: &str) -> Result<(), Issue> {
    for child in children {
        let name = s(child, "name");
        match obj.get(name) {
            Some(v) => check(child, v, &format!("{path}.{name}"))?,
            None if child["required"] == true => {
                return Err(Issue::Missing(format!("{path}.{name}")));
            }
            None => {}
        }
    }
    Ok(())
}

/// 첫 원소에 선택 필드가 없더라도 다른 원소에 있으면 값을 확인한다.
/// 첫 필수 필드가 없으면 기존 이름 표기 차이 진단을 거치도록 None을 반환한다.
pub(super) fn check_items(
    field: &Value,
    rows: &[Value],
    key: &str,
    required: bool,
) -> Option<Result<(), Issue>> {
    let mut seen = false;
    for (index, row) in rows.iter().enumerate() {
        let Some(value) = row.get(key) else {
            if !required {
                continue;
            }
            if index == 0 {
                return None;
            }
            return Some(Err(Issue::Missing(format!("item[{index}].{key}"))));
        };
        seen = true;
        if let Err(issue) = check(field, value, &format!("item[{index}].{key}")) {
            return Some(Err(issue));
        }
    }
    seen.then_some(Ok(()))
}

/// 한 필드에서 처음 어긋난 위치를 알려 준다. 배열 길이에 따라 진단 결과가 무한정 커지지 않는다.
pub(super) fn check(field: &Value, value: &Value, path: &str) -> Result<(), Issue> {
    let ty = s(field, "type");
    // null 허용 여부를 쓰지 않은 기존 계약은 예전과 같이 null을 받아들인다.
    if value.is_null() && field["nullable"] != false {
        return Ok(());
    }
    if value.is_null() || !value_matches_contract_type(value, ty) {
        return Err(Issue::Type(format!("{path} (기대: {ty})")));
    }
    let children = list(field, "children");
    if let Some(rows) = value.as_array() {
        let element = match s(field, "itemType") {
            "" if !children.is_empty() => "object",
            "" if is_text_list_type(ty) && field["nullable"].is_boolean() => "string",
            "" => return Ok(()),
            t => t,
        };
        for (index, row) in rows.iter().enumerate() {
            if row.is_null() || !value_matches_contract_type(row, element) {
                return Err(Issue::Type(format!("{path}[{index}] (기대: {element})")));
            }
            if !children.is_empty() {
                check_children(children, row, &format!("{path}[{index}]"))?;
            }
        }
        Ok(())
    } else {
        check_children(children, value, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend_ade::{analyze_contract_drift, build_interface_samples};

    #[test]
    fn nested_contract_distinguishes_null_absent_and_optional() {
        let field = json!({"name":"patient","type":"object","required":true,"nullable":true,
            "children":[{"name":"sex","type":"string","required":true,"nullable":false},
                        {"name":"note","type":"string","required":false,"nullable":true}]});
        let iface = json!({"method":"GET","path":"/detail","contract":{"response":[field]}});
        let drift =
            |patient: Value| analyze_contract_drift(&iface, 200, &json!({"patient":patient}));
        assert!(drift(Value::Null).passed);
        assert!(drift(json!({"sex":"female","note":null})).passed);
        assert_eq!(drift(json!({})).missing_fields, ["patient.sex"]);
        assert_eq!(
            drift(json!({"sex":null})).type_mismatches,
            ["patient.sex (기대: string)"]
        );
        let sample = build_interface_samples(&iface, &[], &[]);
        let body = &sample["responses"]["ok"]["body"];
        assert!(body["patient"]["sex"].is_string());
        assert!(analyze_contract_drift(&iface, 200, body).passed);
    }

    #[test]
    fn missing_optional_value_on_first_row_does_not_hide_a_later_bad_value() {
        let rows = [json!({}), json!({"count":null})];
        let field = json!({"name":"item.count","type":"integer","nullable":false});
        assert_eq!(
            check_items(&field, &rows, "count", false),
            Some(Err(Issue::Type("item[1].count (기대: integer)".into())))
        );
        assert_eq!(check_items(&field, &rows[..1], "count", false), None);
    }

    #[test]
    fn validates_later_rows_and_builds_nested_request_examples() {
        let fields = json!([
            {"name":"items","type":"array","itemType":"object","required":true,"nullable":false},
            {"name":"item.id","type":"integer","required":true,"nullable":false},
            {"name":"files","type":"array","itemType":"object","children":[{"name":"size","type":"integer","required":true}]}
        ]);
        let iface = json!({"method":"POST","path":"/write","contract":{"request":fields,"response":fields}});
        let sample = build_interface_samples(&iface, &[], &[]);
        let req = &sample["request"]["body"];
        assert!(req["items"][0]["id"].is_number() && req["files"][0]["size"].is_number());
        assert!(req.get("item.id").is_none());
        let mut body = sample["responses"]["ok"]["body"].clone();
        assert!(analyze_contract_drift(&iface, 201, &body).passed);
        body["items"][1]["id"] = Value::Null;
        body["files"] = json!([{"size":100},{}]);
        let drift = analyze_contract_drift(&iface, 201, &body);
        assert_eq!(drift.missing_fields, ["files[1].size"]);
        assert_eq!(drift.type_mismatches, ["item[1].id (기대: integer)"]);
    }
}
