//! 설계 시맨틱 Diff 와 Spec-to-Task DAG(구현 작업 의존성 그래프) 생성기.
//! 두 버전의 `model.json` 사이에서 추가·수정·삭제된 항목(`RQ/FN/RL/PR/IF/ACT/UI/ENT/TS/infra`)을 비교하고,
//! 변경 영향 범위를 DB → 백엔드 → 프론트엔드 → 인프라 → 테스트 순서의 구현 태스크 DAG 로 분해한다.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

/// 시맨틱 Diff 와 대상 `model.json` 에서 계층별 구현 태스크 DAG 를 생성한다
pub fn build_task_dag(diff: &SemanticDiff, to_model: &Value) -> Vec<ImplTaskDraft> {
    let mut tasks = Vec::new();
    let mut seq = 1usize;
    let mut next_key = || {
        let k = format!("TASK-{seq:03}");
        seq += 1;
        k
    };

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

    // 1. DB / Schema 계층
    let mut db_task_keys = Vec::new();
    let target_entities: Vec<&Value> = list(to_model, "entities").iter().filter(|e| changed_entities.contains(s(e, "id"))).collect();
    if !target_entities.is_empty() {
        let key = next_key();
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
        let key = next_key();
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
        let key = next_key();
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
        let key = next_key();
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
        let key = next_key();
        let mut deps = Vec::new();
        deps.extend(backend_task_keys);
        deps.extend(frontend_task_keys);
        deps.extend(infra_keys);
        if deps.is_empty() {
            deps.extend(db_task_keys);
        }
        let mut refs: BTreeSet<String> = changed_reqs.into_iter().chain(changed_acceptance).chain(changed_rules).collect();
        let scenarios: Vec<&Value> = list(to_model, "acceptance").iter().filter(|a| refs.is_empty() || refs.contains(s(a, "id")) || refs.contains(s(a, "requirement"))).collect();
        for sc in &scenarios {
            refs.insert(s(sc, "id").to_string());
        }
        tasks.push(ImplTaskDraft {
            task_key: key,
            layer: "test".into(),
            title: format!("계약 · 권한 · 인수 테스트 검증 (시나리오 {}건)", scenarios.len()),
            description: "OpenAPI 계약, 권한 차단(401/403), Gherkin 인수 시나리오 및 설계-코드 추적성/Drift 검사를 통과한다.".into(),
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
}
