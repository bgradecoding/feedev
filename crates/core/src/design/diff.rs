//! 설계 시맨틱 Diff 와 Spec-to-Task DAG(구현 작업 의존성 그래프) 생성기.
//! 두 버전의 `model.json` 사이에서 추가·수정·삭제된 항목(`RQ/FN/RL/PR/IF/ACT/UI/ENT/TS/infra`)을 비교하고,
//! 변경 영향 범위를 DB → 백엔드 → 프론트엔드 → 인프라 → 테스트 순서의 구현 태스크 DAG 로 분해한다.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::docs::{list, s, strs};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiffEntry {
    /// `requirement` · `function` · `rule` · `process` · `interface` · `action` · `screen` · `entity` · `acceptance`
    pub kind: String,
    pub id: String,
    pub label: String,
    /// `added` · `modified` · `removed`
    pub change: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SemanticDiff {
    pub from_label: String,
    pub to_label: String,
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
    pub entries: Vec<DiffEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ImplTaskDraft {
    pub task_key: String,
    /// `db` · `backend` · `frontend` · `infra` · `test`
    pub layer: String,
    pub title: String,
    pub description: String,
    pub depends_on: Vec<String>,
    pub refs: Vec<String>,
    /// 이 태스크에 필요한 최소 model.json 슬라이스
    pub context_slice: Value,
}

const COLLECTIONS: &[(&str, &str, &str)] = &[
    ("requirements", "requirement", "text"),
    ("functions", "function", "name"),
    ("rules", "rule", "name"),
    ("processes", "process", "name"),
    ("interfaces", "interface", "name"),
    ("actions", "action", "label"),
    ("screens", "screen", "title"),
    ("entities", "entity", "name"),
    ("acceptance", "acceptance", "title"),
];

fn item_map(model: &Value, key: &str) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for item in list(model, key) {
        let id = s(item, "id");
        if !id.is_empty() {
            out.insert(id.to_string(), item.clone());
        }
    }
    out
}

fn label_of(item: &Value, field: &str) -> String {
    let v = s(item, field);
    if !v.is_empty() {
        v.chars().take(80).collect()
    } else {
        s(item, "id").to_string()
    }
}

fn changed_keys(old: &Value, new: &Value) -> String {
    let (Some(a), Some(b)) = (old.as_object(), new.as_object()) else {
        return "내용 변경".into();
    };
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let changed: Vec<&str> = keys
        .into_iter()
        .filter(|k| k.as_str() != "internal" && a.get(*k) != b.get(*k))
        .map(String::as_str)
        .collect();
    if changed.is_empty() {
        "내부 메모 변경".into()
    } else {
        format!("변경 필드: {}", changed.join(", "))
    }
}

/// 두 `model.json` 사이의 시맨틱 Diff 를 계산한다. `from_model` 이 `None` 이면 전체가 `added` 가 된다.
pub fn semantic_diff(from_label: &str, from_model: Option<&Value>, to_label: &str, to_model: &Value) -> SemanticDiff {
    let mut entries = Vec::new();
    let (mut added, mut modified, mut removed) = (0usize, 0usize, 0usize);

    for (col_key, kind, label_field) in COLLECTIONS {
        let old_map = from_model.map(|m| item_map(m, col_key)).unwrap_or_default();
        let new_map = item_map(to_model, col_key);
        let all_ids: BTreeSet<&String> = old_map.keys().chain(new_map.keys()).collect();
        for id in all_ids {
            match (old_map.get(id), new_map.get(id)) {
                (None, Some(new_v)) => {
                    added += 1;
                    entries.push(DiffEntry { kind: (*kind).into(), id: id.clone(), label: label_of(new_v, label_field), change: "added".into(), summary: "신규 추가".into() });
                }
                (Some(old_v), None) => {
                    removed += 1;
                    entries.push(DiffEntry { kind: (*kind).into(), id: id.clone(), label: label_of(old_v, label_field), change: "removed".into(), summary: "삭제됨".into() });
                }
                (Some(old_v), Some(new_v)) if old_v != new_v => {
                    modified += 1;
                    entries.push(DiffEntry { kind: (*kind).into(), id: id.clone(), label: label_of(new_v, label_field), change: "modified".into(), summary: changed_keys(old_v, new_v) });
                }
                _ => {}
            }
        }
    }
    if from_model.and_then(|m| m.get("infra")) != to_model.get("infra") && to_model.get("infra").is_some() {
        let ch = if from_model.and_then(|m| m.get("infra")).is_some() {
            modified += 1;
            "modified"
        } else {
            added += 1;
            "added"
        };
        entries.push(DiffEntry { kind: "infra".into(), id: "INFRA".into(), label: "인프라 구성 명세".into(), change: ch.into(), summary: "인프라 정의 변경".into() });
    }
    SemanticDiff { from_label: from_label.into(), to_label: to_label.into(), added, modified, removed, entries }
}

fn short_hash(text: &str, len: usize) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..len].to_string()
}

/// 태스크 열쇠에 쓰는 서비스·앱 이름(영문 소문자·숫자·붙임표). 다른 글자가 섞이면 이름의 해시를 쓴다
fn key_part(raw: &str) -> String {
    let clean: String = raw.trim().chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let clean = clean.trim_matches('-').to_string();
    if clean.is_empty() || !raw.trim().is_ascii() || clean.len() > 32 { format!("g{}", short_hash(raw.trim(), 6)) } else { clean }
}

/// 구현 태스크의 열쇠. (버전 쌍, 계층, 서비스·앱)으로 정해서 다시 만들어도 같은 일에는 같은 열쇠가 붙는다.
/// 버전 쌍은 짧은 해시로 넣어 다른 버전 쌍의 태스크와 섞이지 않게 한다(선행 태스크 계산이 쌍을 넘지 않는다)
pub fn task_key(from_label: &str, to_label: &str, layer: &str, group: &str) -> String {
    let pair = short_hash(&format!("{}\u{1f}{}", from_label.trim(), to_label.trim()), 4);
    let code = match layer {
        "db" => "DB",
        "backend" => "BE",
        "frontend" => "FE",
        "infra" => "INFRA",
        "test" => "TEST",
        other => other,
    };
    if group.trim().is_empty() { format!("T-{code}-{pair}") } else { format!("T-{code}-{}-{pair}", key_part(group)) }
}

/// 태스크 내용의 지문(제목·설명·대상 번호·맥락). 다시 만들 때 진행 중인 같은 열쇠의 태스크와 내용이 달라졌는지 본다
pub fn task_fingerprint(title: &str, description: &str, refs: &[String], context_slice: &Value) -> String {
    let mut sorted: Vec<&str> = refs.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    short_hash(&format!("{title}\u{1f}{description}\u{1f}{}\u{1f}{context_slice}", sorted.join(",")), 16)
}

/// 기존 시스템(AS-IS)에서 옮겨 온 인터페이스인지(초안이 `asIs` 에 기존 메서드·경로를 적는다)
fn from_as_is(iface: &Value) -> bool {
    iface.get("asIs").is_some_and(|a| a.is_object() && !s(a, "path").is_empty())
}

/// 기존 코드에서 찾은 업무 규칙 후보·예약 작업으로 만든 동작 조건인지(초안이 내부 열쇠를 붙인다:
/// 규칙 후보는 출처 열쇠 `rulesrc:`(예전 초안은 `rule:`), 예약 작업은 `job:`)
fn from_legacy_rule(rule: &Value) -> bool {
    rule.pointer("/internal/key").and_then(Value::as_str).is_some_and(|k| k.starts_with("rulesrc:") || k.starts_with("rule:") || k.starts_with("job:"))
}

/// 'AS-IS 동작 고정' 태스크: 기존 시스템이 있으면 구현 태스크 맨 앞에 둔다.
/// 할 일은 나란히 비교로 기존 시스템의 기준 응답을 저장하고, 기존 시험·업무 규칙 후보를 동작 고정 시험으로 옮기는 것이다.
/// 처음 만드는 태스크(이전 버전 없음)이거나 이번 변경이 기존 API·규칙을 건드릴 때만 만든다
fn as_is_freeze_task(diff: &SemanticDiff, to_model: &Value, touched_ifaces: &BTreeSet<String>, changed_rules: &BTreeSet<String>) -> Option<ImplTaskDraft> {
    let first_build = diff.from_label.is_empty();
    let ifaces: Vec<&Value> = list(to_model, "interfaces").iter().filter(|i| from_as_is(i) && touched_ifaces.contains(s(i, "id"))).collect();
    let rules: Vec<&Value> = list(to_model, "rules").iter().filter(|r| from_legacy_rule(r) && (first_build || changed_rules.contains(s(r, "id")))).collect();
    let internal = to_model.get("internal");
    let legacy_tests = internal.and_then(|i| i.get("legacyTests")).cloned().unwrap_or(Value::Null);
    let candidates: Vec<Value> = internal.and_then(|i| i.get("ruleCandidates")).and_then(Value::as_array).map(|a| a.iter().take(40).cloned().collect()).unwrap_or_default();
    let test_files = legacy_tests.get("files").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    let test_cases = legacy_tests.get("cases").and_then(Value::as_u64).unwrap_or(0);
    let empty_files = legacy_tests.get("emptyFiles").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    if ifaces.is_empty() && !(first_build && (!rules.is_empty() || test_files > 0)) {
        return None;
    }
    let iface_ids: BTreeSet<&str> = ifaces.iter().map(|i| s(i, "id")).collect();
    let scenarios: Vec<&Value> = list(to_model, "acceptance").iter().filter(|a| iface_ids.contains(s(a, "interface"))).collect();
    let mut refs: BTreeSet<String> = iface_ids.iter().map(|id| id.to_string()).collect();
    refs.extend(rules.iter().map(|r| s(r, "id").to_string()));
    refs.extend(scenarios.iter().map(|a| s(a, "id").to_string()));
    refs.remove("");
    // 기존 시험 정보는 이 기능 전에 만든 초안에는 없다(없음과 0개를 가른다)
    let tests = if !legacy_tests.is_object() {
        "기존 시험이 있으면 새 코드에서도 돌 수 있게 옮겨 고정하고, 없으면 기존 시스템의 응답과 업무 규칙을 먼저 시험으로 고정한다".to_string()
    } else if test_files == 0 {
        "기존 시험이 없으므로, 기존 시스템의 응답과 업무 규칙을 먼저 시험으로 고정한다".to_string()
    } else if test_cases == 0 {
        format!("기존 시험 파일 {test_files}개에 시험이 없으므로(빈 시험 파일 {empty_files}개), 기존 시스템의 응답과 업무 규칙을 먼저 시험으로 고정한다")
    } else {
        format!("기존 시험 {test_cases}개(시험 파일 {test_files}개)를 새 코드에서도 돌 수 있게 옮겨 고정한다")
    };
    let rule_part = if rules.is_empty() && candidates.is_empty() { String::new() } else { format!(" 업무 규칙 후보 {}건은 기대값이 있는 시험으로 적는다.", rules.len().max(candidates.len())) };
    // 옮겨 온 기존 API 가 없으면(기존 시험·규칙만 있음) 나란히 비교할 것이 없다
    let (title, compare, check) = if ifaces.is_empty() {
        ("AS-IS 동작 고정 · 기존 시험과 업무 규칙 고정".to_string(), String::new(), "새 코드의 검증 태스크는 이 시험을 통과하는지 확인한다")
    } else {
        (
            format!("AS-IS 동작 고정 · 기준 응답 저장과 기존 시험 고정 (API {}건)", ifaces.len()),
            format!("기존 시스템(AS-IS)을 이 컴퓨터에서 띄우고 [설계 검토] 실호출의 나란히 비교로 API {}건의 기준 응답을 저장한다. ", ifaces.len()),
            "새 코드의 검증 태스크는 이 기준과 응답이 같은지 확인한다",
        )
    };
    Some(ImplTaskDraft {
        task_key: task_key(&diff.from_label, &diff.to_label, "test", "as-is"),
        layer: "test".into(),
        title,
        description: format!("{compare}{tests}.{rule_part} {check}."),
        depends_on: Vec::new(),
        refs: refs.into_iter().collect(),
        context_slice: json!({
            "purpose": "기존 시스템 동작 고정",
            "compare": "같은 요청을 AS-IS·TO-BE 두 서버에 보내 응답(상태·필드·값)을 견준다. 기준 응답은 [설계 검토] 실호출의 나란히 비교로 저장한다",
            "interfaces": ifaces,
            "acceptance": scenarios,
            "rules": rules,
            "legacyTests": legacy_tests,
            "ruleCandidates": candidates,
        }),
    })
}

/// 시맨틱 Diff 와 대상 `model.json` 에서 계층별 구현 태스크 DAG 를 생성한다
pub fn build_task_dag(diff: &SemanticDiff, to_model: &Value) -> Vec<ImplTaskDraft> {
    let mut tasks = Vec::new();
    let next_key = |layer: &str, group: &str| task_key(&diff.from_label, &diff.to_label, layer, group);

    let active_ids = |kind: &str| -> BTreeSet<String> {
        diff.entries.iter().filter(|e| e.kind == kind && e.change != "removed").map(|e| e.id.clone()).collect()
    };

    let changed_entities = active_ids("entity");
    let changed_ifaces = active_ids("interface");
    let changed_screens = active_ids("screen");
    let changed_rules = active_ids("rule");
    let changed_reqs = active_ids("requirement");
    let changed_acceptance = active_ids("acceptance");
    let infra_changed = diff.entries.iter().any(|e| e.kind == "infra");

    let fn_by_id: HashMap<&str, &Value> = list(to_model, "functions").iter().map(|f| (s(f, "id"), f)).collect();
    let rule_by_id: HashMap<&str, &Value> = list(to_model, "rules").iter().map(|r| (s(r, "id"), r)).collect();
    let act_by_if: HashMap<&str, &Value> = list(to_model, "actions").iter().filter(|a| !s(a, "interface").is_empty()).map(|a| (s(a, "interface"), a)).collect();

    // 0. AS-IS 동작 고정(기존 시스템이 있으면 맨 앞): 이번 변경이 닿은 기존 API 의 기준 응답과 기존 시험을 먼저 고정한다
    let (changed_fns, changed_acts) = (active_ids("function"), active_ids("action"));
    let touched_ifaces: BTreeSet<String> = list(to_model, "interfaces")
        .iter()
        .filter(|iface| {
            let fn_id = s(iface, "function");
            changed_ifaces.contains(s(iface, "id")) || (!fn_id.is_empty() && changed_fns.contains(fn_id)) || act_by_if.get(s(iface, "id")).is_some_and(|a| changed_acts.contains(s(a, "id")))
        })
        .map(|iface| s(iface, "id").to_string())
        .collect();
    let as_is_key = as_is_freeze_task(diff, to_model, &touched_ifaces, &changed_rules).map(|t| {
        let key = t.task_key.clone();
        tasks.push(t);
        key
    });

    // 1. DB / Schema 계층
    let mut db_task_keys = Vec::new();
    let target_entities: Vec<&Value> = list(to_model, "entities").iter().filter(|e| changed_entities.contains(s(e, "id"))).collect();
    if !target_entities.is_empty() {
        let key = next_key("db", "");
        let refs: Vec<String> = target_entities.iter().map(|e| s(e, "id").to_string()).collect();
        let names: Vec<&str> = target_entities.iter().map(|e| s(e, "name")).collect();
        tasks.push(ImplTaskDraft {
            task_key: key.clone(),
            layer: "db".into(),
            title: format!("DB 스키마 · 마이그레이션 반영 ({})", names.join(", ")),
            description: format!("엔티티 {}건의 테이블·컬럼·제약·인덱스를 마이그레이션 SQL 로 반영한다.", target_entities.len()),
            depends_on: Vec::new(),
            refs,
            context_slice: json!({ "entities": target_entities, "settings": list(to_model, "settings") }),
        });
        db_task_keys.push(key);
    }

    // 2. Backend API 계층 (서비스별 그룹핑)
    let mut backend_task_keys = Vec::new();
    let mut by_service: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for iface in list(to_model, "interfaces") {
        let id = s(iface, "id");
        let fn_id = s(iface, "function");
        let touched = changed_ifaces.contains(id)
            || (!fn_id.is_empty() && active_ids("function").contains(fn_id))
            || act_by_if.get(id).is_some_and(|a| active_ids("action").contains(s(a, "id")));
        if touched {
            let svc = if s(iface, "service").is_empty() { "api".to_string() } else { s(iface, "service").to_string() };
            by_service.entry(svc).or_default().push(iface);
        }
    }
    for (svc, ifaces) in by_service {
        let key = next_key("backend", &svc);
        let mut refs = BTreeSet::new();
        let mut related_fns = Vec::new();
        let mut related_acts = Vec::new();
        let mut related_rules = Vec::new();
        for iface in &ifaces {
            let id = s(iface, "id");
            refs.insert(id.to_string());
            let fn_id = s(iface, "function");
            if let Some(f) = fn_by_id.get(fn_id) {
                refs.insert(fn_id.to_string());
                for r in strs(f, "requirements") {
                    refs.insert(r.to_string());
                }
                related_fns.push((*f).clone());
            }
            if let Some(a) = act_by_if.get(id) {
                refs.insert(s(a, "id").to_string());
                for st in list(a, "steps") {
                    for rl in strs(st, "rules") {
                        refs.insert(rl.to_string());
                        if let Some(rv) = rule_by_id.get(rl) {
                            related_rules.push((*rv).clone());
                        }
                    }
                }
                related_acts.push((*a).clone());
            }
        }
        tasks.push(ImplTaskDraft {
            task_key: key.clone(),
            layer: "backend".into(),
            title: format!("백엔드 [{svc}] 서비스 API · 권한 구현 ({}건)", ifaces.len()),
            description: format!(
                "{svc} 서비스의 인터페이스 {}건을 OpenAPI 계약·접근 권한·감사 기록 규칙에 맞춰 구현하고 코드에 `@feedev <ID>` 주석을 남긴다.",
                ifaces.len()
            ),
            depends_on: db_task_keys.clone(),
            refs: refs.into_iter().collect(),
            context_slice: json!({
                "service": svc,
                "interfaces": ifaces,
                "functions": related_fns,
                "actions": related_acts,
                "rules": related_rules,
            }),
        });
        backend_task_keys.push(key);
    }

    // 3. Frontend UI 계층 (앱별 그룹핑)
    let mut frontend_task_keys = Vec::new();
    let mut by_app: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for sc in list(to_model, "screens") {
        if changed_screens.contains(s(sc, "id")) {
            let app = if s(sc, "app").is_empty() { "web".to_string() } else { s(sc, "app").to_string() };
            by_app.entry(app).or_default().push(sc);
        }
    }
    for (app, screens) in by_app {
        let key = next_key("frontend", &app);
        let mut refs = BTreeSet::new();
        for sc in &screens {
            refs.insert(s(sc, "id").to_string());
            for el in list(sc, "elements") {
                if !s(el, "function").is_empty() {
                    refs.insert(s(el, "function").to_string());
                }
                for rl in strs(el, "rules") {
                    refs.insert(rl.to_string());
                }
            }
        }
        tasks.push(ImplTaskDraft {
            task_key: key.clone(),
            layer: "frontend".into(),
            title: format!("프론트엔드 [{app}] 화면 · 상태 연동 ({}개 화면)", screens.len()),
            description: format!("{} 화면들의 기본·빈·로딩·오류·권한없음 상태와 API 호출·비활성 조건을 구현한다.", screens.iter().map(|sc| s(sc, "id")).collect::<Vec<_>>().join(", ")),
            depends_on: backend_task_keys.clone(),
            refs: refs.into_iter().collect(),
            context_slice: json!({ "app": app, "screens": screens }),
        });
        frontend_task_keys.push(key);
    }

    // 4. Infra 계층
    let mut infra_keys = Vec::new();
    if infra_changed || (diff.from_label.is_empty() && !list(to_model, "services").is_empty()) {
        let key = next_key("infra", "");
        tasks.push(ImplTaskDraft {
            task_key: key.clone(),
            layer: "infra".into(),
            title: "인프라(IaC) · 개발환경 구성 동기화".into(),
            description: "설계 모델의 서비스·데이터저장소·네트워크 경계에 맞춰 Terraform/K8s/Docker Compose 구성을 갱신하고 보안 감사를 통과한다.".into(),
            depends_on: db_task_keys.clone(),
            refs: vec!["INFRA".into()],
            context_slice: json!({ "infra": to_model.get("infra"), "services": list(to_model, "services"), "resources": list(to_model, "resources") }),
        });
        infra_keys.push(key);
    }

    // 5. Verification / Test 계층
    let has_any_change = !tasks.is_empty() || !changed_reqs.is_empty() || !changed_rules.is_empty() || !changed_acceptance.is_empty();
    if has_any_change {
        let key = next_key("test", "");
        let mut deps = Vec::new();
        deps.extend(backend_task_keys);
        deps.extend(frontend_task_keys);
        deps.extend(infra_keys);
        if deps.is_empty() {
            deps.extend(db_task_keys);
        }
        // 동작이 같은지는 AS-IS 동작 고정에서 저장한 기준으로 확인한다
        let same_as_legacy = if as_is_key.is_some() { " 기존 시스템과 같은 동작인지는 'AS-IS 동작 고정'에서 저장한 기준 응답·시험으로 확인한다([설계 검토] 실호출의 나란히 비교)." } else { "" };
        deps.extend(as_is_key);
        let mut refs: BTreeSet<String> = changed_reqs.into_iter().chain(changed_acceptance).chain(changed_rules).collect();
        let scenarios: Vec<&Value> = list(to_model, "acceptance").iter().filter(|a| refs.is_empty() || refs.contains(s(a, "id")) || refs.contains(s(a, "requirement"))).collect();
        for sc in &scenarios {
            refs.insert(s(sc, "id").to_string());
        }
        tasks.push(ImplTaskDraft {
            task_key: key,
            layer: "test".into(),
            title: format!("계약 · 권한 · 인수 테스트 검증 (시나리오 {}건)", scenarios.len()),
            description: format!("OpenAPI 계약, 권한 차단(401/403), Gherkin 인수 시나리오 및 설계-코드 추적성/Drift 검사를 통과한다.{same_as_legacy}"),
            depends_on: deps,
            refs: refs.into_iter().collect(),
            context_slice: json!({ "acceptance": scenarios }),
        });
    }

    tasks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_semantic_diff_and_layered_task_dag() {
        let v1 = json!({
            "requirements": [{ "id": "RQ-01", "text": "로그인" }],
            "functions": [{ "id": "FN-01", "name": "로그인", "requirements": ["RQ-01"] }],
            "interfaces": [{ "id": "IF-01", "name": "로그인", "method": "POST", "path": "/login", "service": "auth", "function": "FN-01" }],
            "screens": [{ "id": "UI-010", "app": "web", "title": "로그인" }],
            "entities": [{ "id": "ENT-01", "name": "User", "table": "users", "columns": [{ "name": "id", "type": "uuid", "pk": true }] }]
        });
        let v2 = json!({
            "requirements": [{ "id": "RQ-01", "text": "로그인" }, { "id": "RQ-02", "text": "글 작성" }],
            "functions": [{ "id": "FN-01", "name": "로그인", "requirements": ["RQ-01"] }, { "id": "FN-02", "name": "글 작성", "requirements": ["RQ-02"] }],
            "interfaces": [
                { "id": "IF-01", "name": "로그인", "method": "POST", "path": "/login", "service": "auth", "function": "FN-01" },
                { "id": "IF-02", "name": "글 작성", "method": "POST", "path": "/articles", "service": "article", "function": "FN-02" }
            ],
            "screens": [{ "id": "UI-010", "app": "web", "title": "로그인" }, { "id": "UI-020", "app": "web", "title": "글 작성" }],
            "entities": [
                { "id": "ENT-01", "name": "User", "table": "users", "columns": [{ "name": "id", "type": "uuid", "pk": true }] },
                { "id": "ENT-02", "name": "Article", "table": "articles", "columns": [{ "name": "id", "type": "uuid", "pk": true }] }
            ],
            "acceptance": [{ "id": "TS-01", "title": "글 등록 성공", "requirement": "RQ-02", "given": "로그인", "when": "등록", "then": "201" }]
        });
        let d = semantic_diff("v0.1", Some(&v1), "v0.2", &v2);
        assert_eq!((d.added, d.modified, d.removed), (6, 0, 0));
        let dag = build_task_dag(&d, &v2);
        let layers: Vec<&str> = dag.iter().map(|t| t.layer.as_str()).collect();
        assert_eq!(layers, ["db", "backend", "frontend", "test"]);
        assert_eq!(dag[1].depends_on, vec![dag[0].task_key.clone()]);
        assert_eq!(dag[2].depends_on, vec![dag[1].task_key.clone()]);
        assert!(dag[3].depends_on.contains(&dag[2].task_key));
    }

    #[test]
    fn task_keys_follow_layer_and_service_not_position() {
        let base = json!({
            "requirements": [{ "id": "RQ-01", "text": "목록" }, { "id": "RQ-02", "text": "관리" }],
            "functions": [{ "id": "FN-01", "name": "목록", "requirements": ["RQ-01"] }, { "id": "FN-02", "name": "관리", "requirements": ["RQ-02"] }],
            "interfaces": [
                { "id": "IF-01", "name": "목록", "method": "GET", "path": "/api/orders", "service": "core-api", "function": "FN-01" },
                { "id": "IF-02", "name": "관리", "method": "GET", "path": "/api/admin/orders", "service": "admin-api", "function": "FN-02" }
            ]
        });
        let mut changed = base.clone();
        changed["interfaces"][1]["path"] = json!("/api/admin/orders/all");
        // admin-api 만 바뀌어도 core-api 의 열쇠를 가져가지 않는다(자리 번호였을 때는 TASK-001 이 겹쳐 새 태스크가 빠졌다)
        let first = build_task_dag(&semantic_diff("v0.1", None, "v0.2", &base), &base);
        let again = build_task_dag(&semantic_diff("v0.1", Some(&base), "v0.2", &changed), &changed);
        let core_key = first.iter().find(|t| t.title.contains("[core-api]")).unwrap().task_key.clone();
        let admin_first = first.iter().find(|t| t.title.contains("[admin-api]")).unwrap().task_key.clone();
        let admin_again = again.iter().find(|t| t.title.contains("[admin-api]")).unwrap().task_key.clone();
        assert_ne!(core_key, admin_first);
        assert!(!again.iter().any(|t| t.task_key == core_key), "바뀌지 않은 core-api 는 다시 만들지 않는다: {again:?}");
        assert_eq!(admin_first, admin_again, "같은 버전 쌍·계층·서비스면 같은 열쇠");
        assert!(core_key.starts_with("T-BE-core-api-") && admin_first.starts_with("T-BE-admin-api-"), "{core_key} {admin_first}");
        // 다른 버전 쌍의 태스크와 열쇠가 섞이지 않는다
        let other_pair = build_task_dag(&semantic_diff("v0.2", Some(&base), "v0.3", &changed), &changed);
        assert!(other_pair.iter().all(|t| !first.iter().any(|f| f.task_key == t.task_key)));
        // 열쇠는 git 가지 이름에 그대로 쓸 수 있는 글자다
        assert!(first.iter().all(|t| t.task_key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')));
        assert!(task_key("", "work", "frontend", "관리자 앱").starts_with("T-FE-g"));
        // 내용이 바뀌면 지문이 바뀐다(진행 중 태스크의 '갱신 필요' 판정)
        let t = &first[0];
        let fp = task_fingerprint(&t.title, &t.description, &t.refs, &t.context_slice);
        assert_eq!(fp, task_fingerprint(&t.title, &t.description, &t.refs.iter().rev().cloned().collect::<Vec<_>>(), &t.context_slice));
        assert_ne!(fp, task_fingerprint(&t.title, "다른 설명", &t.refs, &t.context_slice));
    }

    /// 기존 시스템을 분석해 만든 리빌드 초안(기존 API 의 asIs, 규칙 후보로 만든 동작 조건, 기존 시험)
    fn rebuild_model() -> Value {
        json!({
            "meta": { "mode": "rebuild" },
            "requirements": [{ "id": "RQ-AN-01", "text": "주문 목록" }, { "id": "RQ-AN-02", "text": "주문 취소" }],
            "functions": [{ "id": "FN-AN-01", "name": "주문 목록", "requirements": ["RQ-AN-01"] }, { "id": "FN-AN-02", "name": "주문 취소", "requirements": ["RQ-AN-02"] }],
            "interfaces": [
                { "id": "IF-AN-01", "name": "주문 목록", "method": "GET", "path": "/api/orders", "service": "core-api", "function": "FN-AN-01", "asIs": { "method": "GET", "path": "/api/orders", "disposition": "현행 유지" } },
                { "id": "IF-AN-02", "name": "주문 취소", "method": "DELETE", "path": "/api/orders/{id}", "service": "core-api", "function": "FN-AN-02", "asIs": { "method": "DELETE", "path": "/api/orders/{id}" } },
                { "id": "IF-NEW-01", "name": "새 통계", "method": "GET", "path": "/api/stats", "service": "core-api", "function": "FN-AN-01" }
            ],
            "rules": [
                { "id": "RL-AN-01", "name": "주문 취소 시 데이터 처리 기준", "status": "기본안", "internal": { "key": "rule:주문 취소 시 데이터 처리 기준|x", "note": "근거: OrderService.java:12" } },
                { "id": "RL-SY-03", "name": "기존 예약 작업 기준", "status": "기본안", "internal": { "key": "job:exportDailyOrders" } },
                { "id": "RL-SY-01", "name": "감사 기록 무결성", "status": "설계 기준" }
            ],
            "acceptance": [{ "id": "TS-AN-01", "title": "주문 목록 정상", "requirement": "RQ-AN-01", "interface": "IF-AN-01" }, { "id": "TS-AN-02", "title": "주문 취소 정상", "requirement": "RQ-AN-02", "interface": "IF-AN-02" }],
            "entities": [{ "id": "ENT-AN-01", "name": "Order", "table": "orders", "columns": [{ "name": "id", "type": "bigint", "pk": true }] }],
            "internal": {
                "legacyTests": { "files": ["src/test/java/OrderServiceTest.java"], "cases": 0, "emptyFiles": ["src/test/java/OrderServiceTest.java"] },
                "ruleCandidates": [{ "kind": "물리 삭제", "file": "src/main/java/OrderService.java", "line": 12, "text": "orders.deleteById(id)", "symbol": "cancel", "count": 1 }]
            }
        })
    }

    #[test]
    fn as_is_freeze_task_comes_first_with_legacy_tests_and_rule_candidates() {
        let model = rebuild_model();
        let dag = build_task_dag(&semantic_diff("", None, "v0.1", &model), &model);
        let first = &dag[0];
        assert_eq!(first.layer, "test");
        assert!(first.title.starts_with("AS-IS 동작 고정") && first.title.contains("API 2건"), "{}", first.title);
        assert!(first.task_key.starts_with("T-TEST-as-is-") && first.depends_on.is_empty(), "{first:?}");
        assert!(first.description.contains("나란히 비교") && first.description.contains("기준 응답") && first.description.contains("빈 시험 파일 1개"), "{}", first.description);
        // 맥락: 기존 API(asIs 있는 것만)·인수 시나리오·기존 규칙·기존 시험·규칙 후보
        let ctx = &first.context_slice;
        let ids: Vec<&str> = ctx["interfaces"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["IF-AN-01", "IF-AN-02"], "새로 생긴 API 는 기존 동작이 없다");
        assert_eq!(ctx["legacyTests"]["emptyFiles"][0], "src/test/java/OrderServiceTest.java");
        assert_eq!(ctx["ruleCandidates"][0]["kind"], "물리 삭제");
        let rule_ids: Vec<&str> = ctx["rules"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(rule_ids, ["RL-AN-01", "RL-SY-03"]);
        for r in ["IF-AN-01", "IF-AN-02", "RL-AN-01", "RL-SY-03", "TS-AN-01", "TS-AN-02"] {
            assert!(first.refs.contains(&r.to_string()), "{r} 가 refs 에 없음: {:?}", first.refs);
        }
        // 마지막 검증 태스크는 이 기준(AS-IS 동작 고정)을 선행으로 둔다. 구현 태스크는 막지 않는다
        let verify = dag.iter().find(|t| t.layer == "test" && t.task_key != first.task_key).unwrap();
        assert!(verify.depends_on.contains(&first.task_key), "{:?}", verify.depends_on);
        assert!(verify.description.contains("'AS-IS 동작 고정'에서 저장한 기준"), "검증 태스크도 기존 동작과 견줄 것을 안다: {}", verify.description);
        assert!(dag.iter().filter(|t| t.layer == "db" || t.layer == "backend").all(|t| !t.depends_on.contains(&first.task_key)));
        assert_eq!(dag.iter().filter(|t| t.task_key == first.task_key).count(), 1);

        // 다음 버전: 기존 API 가 바뀌면 그 API 만, 기존 API 를 건드리지 않으면 만들지 않는다
        let mut changed = model.clone();
        changed["interfaces"][1]["path"] = json!("/api/orders/{id}/cancel");
        let next = build_task_dag(&semantic_diff("v0.1", Some(&model), "v0.2", &changed), &changed);
        let again = next.iter().find(|t| t.title.starts_with("AS-IS 동작 고정")).expect("바뀐 기존 API 의 동작 고정");
        let again_ids: Vec<&str> = again.context_slice["interfaces"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(again_ids, ["IF-AN-02"]);
        let mut only_new = model.clone();
        only_new["interfaces"][2]["path"] = json!("/api/stats/daily");
        let next = build_task_dag(&semantic_diff("v0.1", Some(&model), "v0.2", &only_new), &only_new);
        assert!(!next.iter().any(|t| t.title.starts_with("AS-IS 동작 고정")), "{next:?}");

        // 기존 시스템이 없는 설계(asIs·기존 규칙·기존 시험 없음)에는 만들지 않는다
        let mut greenfield = model.clone();
        for i in greenfield["interfaces"].as_array_mut().unwrap() {
            i.as_object_mut().unwrap().remove("asIs");
        }
        greenfield["rules"] = json!([]);
        greenfield.as_object_mut().unwrap().remove("internal");
        let green_dag = build_task_dag(&semantic_diff("", None, "v0.1", &greenfield), &greenfield);
        assert!(!green_dag.iter().any(|t| t.title.starts_with("AS-IS 동작 고정")));
        assert!(green_dag.iter().filter(|t| t.layer == "test").all(|t| !t.description.contains("AS-IS")), "기존 시스템이 없으면 검증 태스크에 AS-IS 말이 없다");

        // 옮겨 온 기존 API 는 없고 기존 시험·업무 규칙만 있으면: 'API 0건'·나란히 비교 없이 시험·규칙 고정
        let mut rules_only = model.clone();
        for i in rules_only["interfaces"].as_array_mut().unwrap() {
            i.as_object_mut().unwrap().remove("asIs");
        }
        let t = build_task_dag(&semantic_diff("", None, "v0.1", &rules_only), &rules_only).into_iter().find(|t| t.title.starts_with("AS-IS 동작 고정")).expect("기존 규칙·시험 고정");
        assert!(t.title == "AS-IS 동작 고정 · 기존 시험과 업무 규칙 고정" && !t.description.contains("API 0건") && !t.description.contains("나란히 비교") && t.description.contains("이 시험을 통과하는지"), "{t:?}");

        // 기존 시험 정보가 없는 예전 초안: '기존 시험이 없으므로'라고 단정하지 않는다
        let mut old_draft = model.clone();
        old_draft["internal"].as_object_mut().unwrap().remove("legacyTests");
        let t = build_task_dag(&semantic_diff("", None, "v0.1", &old_draft), &old_draft).into_iter().find(|t| t.title.starts_with("AS-IS 동작 고정")).unwrap();
        assert!(!t.description.contains("기존 시험이 없으므로") && t.description.contains("기존 시험이 있으면"), "{}", t.description);
    }
}
