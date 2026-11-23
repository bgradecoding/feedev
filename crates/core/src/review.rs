//! 설계 검토의 형식. 프로젝트 저장소의 `versions/<버전>/model.json`, `data/sessions/<세션>.json` 과 같은 모양이다.
//! 데스크톱 앱이 쓰는 칸만 적었다. 나머지 칸은 서버가 손대지 않고 그대로 넘긴다.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const KINDS: &[&str] = &["의견", "합의", "결정 필요", "질문"];
pub const SPEAKERS: &[&str] = &["고객", "우리"];
pub const TARGET_TYPES: &[&str] = &["element", "screen", "step", "function", "rule", "interface", "service", "resource", "flow-step", "requirement", "section", "general"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub based_on: Option<String>,
    #[serde(default)]
    pub work: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub date: String,
    pub version_id: String,
    pub status: String,
    pub owner: String,
    pub count: usize,
    #[serde(default)]
    pub shared_at: Option<String>,
    #[serde(default)]
    pub has_response: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Viewer {
    /// `owner`: 세션을 만들고 검토·확정하는 사람. `member`: 보고 코멘트를 다는 사람
    pub role: String,
    pub name: Option<String>,
    pub login: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewState {
    pub versions: Vec<Version>,
    pub sessions: Vec<SessionSummary>,
    /// 내부용 보기가 없는 접속(고객). 내부 메모와 검토·확정이 보이지 않는다
    pub meeting: bool,
    pub team: bool,
    pub viewer: Viewer,
    pub meeting_session: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Target {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub screen: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub context: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Author {
    pub login: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: String,
    pub target: Target,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default = "yes")]
    pub include: bool,
    #[serde(default)]
    pub internal: bool,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub author: Option<Author>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub title: String,
    pub date: String,
    #[serde(default)]
    pub attendees: String,
    pub owner: String,
    pub version_id: String,
    pub status: String,
    #[serde(default)]
    pub shared_at: Option<String>,
    #[serde(default)]
    pub discard_reason: String,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub hidden_internal: usize,
    /// 코멘트별 처리 결과(`data/responses/<세션>.json`). 없으면 null
    #[serde(default)]
    pub responses: Option<Value>,
    /// 저장소에 올린 기록(가장 최근 것). 올린 적이 없으면 null
    #[serde(default)]
    pub publication: Option<crate::Publication>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSession {
    pub version_id: String,
    pub title: String,
    pub date: String,
    #[serde(default)]
    pub attendees: String,
    pub owner: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CommentInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub internal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include: Option<bool>,
}

// ---- 설계 원본(model.json)에서 데스크톱 앱이 읽는 부분 --------------------------
// 빠진 칸은 빈 값으로 읽는다. null 로 적힌 칸은 읽기 전에 `drop_nulls` 로 뺀다.

/// 코멘트 대상의 종류를 사람이 읽는 말로
pub fn target_label(kind: &str) -> &'static str {
    match kind {
        "element" => "화면 항목",
        "screen" => "화면",
        "step" => "프로세스 단계",
        "function" => "기능",
        "rule" => "동작 조건",
        "interface" => "인터페이스",
        "service" => "서비스",
        "resource" => "구성 요소",
        "flow-step" => "호출 단계",
        "requirement" => "요구사항",
        "section" => "문서 항목",
        "general" => "전체",
        _ => "",
    }
}

/// null 로 적힌 칸을 없는 칸으로 바꾼다(없는 칸은 빈 값으로 읽힌다)
pub fn drop_nulls(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(drop_nulls).collect()),
        Value::Object(map) => Value::Object(map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, drop_nulls(v))).collect()),
        other => other,
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Model {
    pub meta: Value,
    pub apps: Vec<AppDef>,
    pub screens: Vec<Screen>,
    pub planned: Vec<Planned>,
    pub processes: Vec<Process>,
    pub requirements: Vec<Requirement>,
    pub functions: Vec<Function>,
    pub rules: Vec<Rule>,
    pub interfaces: Vec<Interface>,
    pub actions: Vec<Action>,
    pub services: Vec<Service>,
    pub resources: Vec<Resource>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AppDef {
    pub id: String,
    pub label: String,
    pub widths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Screen {
    pub id: String,
    pub app: String,
    pub title: String,
    pub file: String,
    pub desc: String,
    pub states: Vec<ScreenState>,
    pub elements: Vec<Element>,
    /// 화면에 들어올 때 부르는 동작
    pub on_load: String,
    /// 기존 코드 리빌드 프로젝트에서 이 화면에 대응하는 AS-IS 소스 경로(선택)
    #[serde(default)]
    pub as_is_source: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct ScreenState {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Element {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub desc: String,
    pub function: String,
    pub rules: Vec<String>,
    pub action: String,
    pub internal: Option<Value>,
}

/// 아직 만들지 않은 화면(화면 목록에만 있다)
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Planned {
    pub id: String,
    pub app: String,
    pub title: String,
    pub desc: String,
    /// `예정` · `보류`
    pub status: String,
    pub ask: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Process {
    pub id: String,
    pub name: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Step {
    pub id: String,
    pub actor: String,
    pub text: String,
    pub branch: String,
    /// 비어 있으면 화면이 없는 단계(시스템이 하는 처리)
    pub screen: String,
    pub functions: Vec<String>,
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Requirement {
    pub id: String,
    pub text: String,
    pub source: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Function {
    pub id: String,
    pub name: String,
    pub actor: String,
    pub requirements: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub text: String,
    /// `계약` · `기본안` · `설계 기준`
    pub status: String,
    pub ask: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Interface {
    pub id: String,
    pub name: String,
    pub method: String,
    pub path: String,
    pub service: String,
    pub function: String,
    /// 기존 코드 리빌드 시 원본 AS-IS 엔드포인트·파일 매핑(선택)
    #[serde(default)]
    pub as_is: Option<Value>,
}

/// 서버를 부르는 동작과 그 호출 흐름
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub trigger: String,
    pub function: String,
    pub interface: String,
    pub access: String,
    pub steps: Vec<FlowStep>,
    pub result: String,
    /// 화면이 부르지 않는 처리(주기 실행, 밖에서 오는 알림)
    pub system: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct FlowStep {
    /// 구성 요소의 번호 또는 `svc:<서비스 번호>`
    pub node: String,
    pub with: Vec<String>,
    pub text: String,
    pub rules: Vec<String>,
    /// 응답을 보낸 뒤에 하는 처리
    pub after: bool,
    pub internal: Option<StepInternal>,
}

fn string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    match Option::<OneOrMany>::deserialize(deserializer)? {
        Some(OneOrMany::One(s)) if !s.trim().is_empty() => Ok(vec![s]),
        Some(OneOrMany::Many(v)) => Ok(v),
        _ => Ok(Vec::new()),
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct StepInternal {
    #[serde(deserialize_with = "string_or_vec")]
    pub data: Vec<String>,
    pub audit: String,
    pub note: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Service {
    pub id: String,
    pub label: String,
    pub desc: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Resource {
    pub id: String,
    pub label: String,
    pub sub: String,
    pub group: String,
    pub desc: String,
}

/// 호출 흐름 그림에 놓는 구성 요소 하나
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// 구성 요소의 번호 또는 `svc:<서비스 번호>`
    pub id: String,
    pub label: String,
    pub sub: String,
    pub desc: String,
    /// `resource` · `service`
    pub kind: &'static str,
}

/// 호출 흐름 그림의 한 줄: 묶음 이름과 그 묶음의 구성 요소
pub type DiagramRow = (String, Vec<Node>);

impl Model {
    pub fn node(&self, id: &str) -> Option<Node> {
        if let Some(service) = id.strip_prefix("svc:") {
            return self.services.iter().find(|s| s.id == service).map(|s| Node { id: id.into(), label: s.id.clone(), sub: s.label.clone(), desc: s.desc.clone(), kind: "service" });
        }
        self.resources.iter().find(|r| r.id == id).map(|r| Node { id: id.into(), label: r.label.clone(), sub: r.sub.clone(), desc: r.desc.clone(), kind: "resource" })
    }

    /// 호출 흐름 그림의 줄: (묶음 이름, 구성 요소들). 구성 요소의 묶음(`group`)과 서비스를,
    /// 호출 흐름에서 처음 나오는 차례가 이른 것부터 놓는다. 어느 흐름에도 나오지 않는 묶음은 뒤에 원본의 차례대로 둔다.
    pub fn diagram(&self) -> Vec<DiagramRow> {
        let mut rows: Vec<DiagramRow> = Vec::new();
        for r in &self.resources {
            let node = Node { id: r.id.clone(), label: r.label.clone(), sub: r.sub.clone(), desc: r.desc.clone(), kind: "resource" };
            match rows.iter_mut().find(|(group, _)| *group == r.group) {
                Some((_, nodes)) => nodes.push(node),
                None => rows.push((r.group.clone(), vec![node])),
            }
        }
        if !self.services.is_empty() {
            rows.push(("서비스".into(), self.services.iter().filter_map(|s| self.node(&format!("svc:{}", s.id))).collect()));
        }
        // 묶음마다: 그 묶음의 구성 요소가 흐름에서 처음 나오는 자리의 평균
        let position = |nodes: &[Node]| -> Option<f64> {
            let firsts: Vec<f64> = self.actions.iter().filter_map(|a| a.steps.iter().position(|st| nodes.iter().any(|n| n.id == st.node || st.with.contains(&n.id))).map(|i| i as f64)).collect();
            (!firsts.is_empty()).then(|| firsts.iter().sum::<f64>() / firsts.len() as f64)
        };
        let mut keyed: Vec<(Option<f64>, DiagramRow)> = rows.into_iter().map(|row| (position(&row.1), row)).collect();
        keyed.sort_by(|a, b| match (a.0, b.0) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        keyed.into_iter().map(|(_, row)| row).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_model_with_missing_and_null_fields() {
        let raw: Value = serde_json::from_str(
            r#"{"apps":[{"id":"web","label":"사용자","widths":["pc"]}],"screens":[{"id":"UI-EX-010","app":"web","title":"목록","onLoad":"ACT-EX-01","states":[{"id":"normal","label":"기본"}],"elements":[{"id":"UI-EX-010-01","label":"목록","type":"목록","desc":"나열","rules":null,"action":null}]}],
            "processes":[{"id":"PR-EX-01","name":"보기","steps":[{"id":"PR-EX-01-01","actor":"사용자","text":"열기","screen":"UI-EX-010"},{"id":"PR-EX-01-02","actor":"시스템","text":"알림","screen":null,"actions":["ACT-EX-02"]}]}],
            "services":[{"id":"api","label":"업무 서비스"}],
            "resources":[{"id":"browser","label":"브라우저","group":"사용자"},{"id":"db","label":"DB","group":"데이터"},{"id":"mail","label":"메일","group":"연계"},{"id":"spare","label":"안 쓰는 것","group":"기타"}],
            "actions":[{"id":"ACT-EX-01","label":"조회","steps":[{"node":"browser","text":"요청"},{"node":"svc:api","text":"조회","with":["db"]},{"node":"browser","text":"표시","after":true}]},
                       {"id":"ACT-EX-02","label":"알림","system":true,"steps":[{"node":"svc:api","text":"찾기"},{"node":"mail","text":"발송","internal":{"data":["주소"],"audit":"발송 기록"}}]}]}"#,
        )
        .unwrap();
        let model: Model = serde_json::from_value(drop_nulls(raw)).unwrap();
        assert_eq!(model.screens[0].on_load, "ACT-EX-01");
        assert!(model.screens[0].elements[0].rules.is_empty() && model.screens[0].elements[0].action.is_empty());
        assert!(model.processes[0].steps[1].screen.is_empty() && model.processes[0].steps[1].actions == ["ACT-EX-02"]);
        assert!(model.actions[1].system && model.actions[0].steps[2].after);
        assert_eq!(model.actions[1].steps[1].internal.as_ref().unwrap().audit, "발송 기록");
        assert_eq!(model.node("svc:api").unwrap().sub, "업무 서비스");
        assert!(model.node("svc:none").is_none());
        // 흐름에 나오는 차례: 브라우저(0) → 서비스(평균 0.5) → 데이터(1) = 연계(1) → 쓰이지 않는 묶음
        let groups: Vec<String> = model.diagram().into_iter().map(|(g, _)| g).collect();
        assert_eq!(groups, ["사용자", "서비스", "데이터", "연계", "기타"]);
        assert_eq!(target_label("flow-step"), "호출 단계");
    }
}
