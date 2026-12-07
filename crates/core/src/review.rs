//! 설계 검토의 형식. 프로젝트 저장소의 `versions/<버전>/model.json`, `data/sessions/<세션>.json` 과 같은 모양이다.
//! 데스크톱 앱이 쓰는 칸만 적었다. 나머지 칸은 서버가 손대지 않고 그대로 넘긴다.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const KINDS: &[&str] = &["의견", "합의", "결정 필요", "질문"];
pub const SPEAKERS: &[&str] = &["고객", "우리"];

/// 새 코멘트의 발언자 기본값. 내부용 보기 권한이 있는 사람(개발자·관리자)은 '우리', 없는 사람(고객)은 '고객'.
/// 내부용 보기 권한이 없는 사람의 코멘트는 서버가 보낸 값과 상관없이 늘 '고객'으로 적는다.
/// 웹 검토 화면(`shell/shell.js`의 `defaultSpeaker`)과 데스크톱 앱이 같은 기준을 쓴다
pub fn default_speaker(internal: bool) -> &'static str {
    if internal { SPEAKERS[1] } else { SPEAKERS[0] }
}
pub const TARGET_TYPES: &[&str] = &[
    "element",
    "screen",
    "step",
    "function",
    "rule",
    "interface",
    "api-field",
    "entity",
    "service",
    "resource",
    "flow-step",
    "requirement",
    "section",
    "general",
];

/// API·필드·데이터 모델에 코멘트를 달 때 누르는 빠른 문구. 종류(`kind`)는 `KINDS` 중 하나이고,
/// 회의에서 합의한 것처럼 보이지 않게 '합의'는 쓰지 않는다.
/// 웹 검토 화면(`shell/backend-mode.js`의 `API_COMMENT_PRESETS`)과 같아야 한다(시험이 맞춰 본다).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiCommentPreset {
    pub label: &'static str,
    pub kind: &'static str,
    pub text: &'static str,
}

pub const API_COMMENT_PRESETS: &[ApiCommentPreset] = &[
    ApiCommentPreset { label: "+ 응답 필드 추가", kind: "의견", text: "응답 데이터에 [필드명]([타입]) 항목을 추가하고 화면 표시에 반영 필요" },
    ApiCommentPreset { label: "요청 검증 강화", kind: "의견", text: "필수 입력 범위 및 형식 오류 시 400 응답 사유 코드를 명확히 분리 필요" },
    ApiCommentPreset { label: "권한·인증 조건", kind: "결정 필요", text: "호출 가능한 역할 범위와 본인 소유 리소스 검증 기준 확정 필요" },
    ApiCommentPreset { label: "페이지네이션·성능", kind: "의견", text: "대량 조회 대비 기본 조회 건수 제한 및 인덱스 기준 점검 필요" },
    ApiCommentPreset { label: "기존 API 호환", kind: "의견", text: "기존 클라이언트 호환을 위해 경로 및 응답 필드 이름을 현행과 동일하게 유지" },
];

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
        "api-field" => "API 항목",
        "entity" => "데이터 모델",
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
    #[serde(default)]
    pub entities: Vec<EntityDef>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AppDef {
    pub id: String,
    pub label: String,
    pub widths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(from = "ScreenRaw")]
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
    /// 기존 코드 리빌드 프로젝트에서 이 화면에 대응하는 AS-IS 소스 경로(선택). 내부용 보기에서만 보인다.
    /// 지금 초안은 `internal.asIsSource` 에 적고(회의용 보기에는 나가지 않는다), 예전 초안은 맨 위 `asIsSource` 에 적었다.
    /// 맨 위 칸이 비어 있으면 `internal.asIsSource` 로 채운다
    pub as_is_source: String,
}

/// 화면을 원본에서 읽는 모양. 화면 원본 경로를 예전 자리(맨 위 `asIsSource`)와 지금 자리(`internal.asIsSource`)에서 모두 읽는다
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ScreenRaw {
    id: String,
    app: String,
    title: String,
    file: String,
    desc: String,
    states: Vec<ScreenState>,
    elements: Vec<Element>,
    on_load: String,
    as_is_source: String,
    internal: Option<Value>,
}

impl From<ScreenRaw> for Screen {
    fn from(raw: ScreenRaw) -> Self {
        let as_is_source = if raw.as_is_source.trim().is_empty() {
            raw.internal.as_ref().and_then(|i| i.get("asIsSource")).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string()
        } else {
            raw.as_is_source
        };
        Screen { id: raw.id, app: raw.app, title: raw.title, file: raw.file, desc: raw.desc, states: raw.states, elements: raw.elements, on_load: raw.on_load, as_is_source }
    }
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
    /// 기존 코드 리빌드 시 원본 AS-IS 엔드포인트·파일 매핑(선택): `{ method, path, disposition }`.
    /// 코드 위치는 지금 초안에서 `internal.file`·`internal.line`·`internal.handler` 에 있고(회의용 보기에는 나가지 않는다),
    /// 예전 초안은 맨 위 `file`(또는 `source`)에 적었다. 내부용 보기에서만 그린다.
    /// 원본의 칸 이름은 `asIs` 다(이 구조체는 칸 이름을 바꾸지 않으므로 따로 적는다. 없으면 늘 빈 값으로 읽혔다)
    #[serde(default, rename = "asIs")]
    pub as_is: Option<Value>,
    /// API 입출력·권한·오류 계약(선택)
    #[serde(default)]
    pub contract: Option<Value>,
    /// 연결된 데이터 모델 ID 목록(선택)
    #[serde(default)]
    pub entities: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct EntityDef {
    pub id: String,
    pub name: String,
    pub table: String,
    pub desc: String,
    pub columns: Vec<EntityColumn>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct EntityColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub col_type: String,
    pub pk: bool,
    pub nullable: bool,
    pub unique: bool,
    #[serde(rename = "ref")]
    pub reference: String,
    pub desc: String,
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

    /// 화면 원본 경로는 지금 초안의 자리(`internal.asIsSource`)와 예전 초안의 자리(맨 위 `asIsSource`)에서 모두 읽는다.
    /// 둘 다 있으면 맨 위 값을 쓴다. 회의용 보기의 원본에는 둘 다 없으므로 빈 값이다
    #[test]
    fn screen_source_is_read_from_the_internal_note_or_the_old_key() {
        let raw: Value = serde_json::from_str(
            r#"{"screens":[
                {"id":"UI-AN-010","title":"주문 목록","internal":{"asIsSource":"src/main/resources/templates/order-list.html","note":"기존 화면","key":"asis:x"}},
                {"id":"UI-AN-020","title":"주문 상세","asIsSource":"templates/order-detail.html"},
                {"id":"UI-AN-030","title":"둘 다","asIsSource":"templates/top.html","internal":{"asIsSource":"templates/inner.html"}},
                {"id":"UI-AN-040","title":"빈 값","asIsSource":"","internal":{"asIsSource":null}},
                {"id":"UI-AN-050","title":"글로 적은 내부 메모","internal":"메모"},
                {"id":"UI-AN-060","title":"회의용 보기","onLoad":"ACT-AN-01"}
            ]}"#,
        )
        .unwrap();
        let model: Model = serde_json::from_value(drop_nulls(raw)).unwrap();
        let sources: Vec<&str> = model.screens.iter().map(|s| s.as_is_source.as_str()).collect();
        assert_eq!(sources, ["src/main/resources/templates/order-list.html", "templates/order-detail.html", "templates/top.html", "", "", ""]);
        // 다른 칸은 예전처럼 읽는다
        assert_eq!((model.screens[0].title.as_str(), model.screens[5].on_load.as_str()), ("주문 목록", "ACT-AN-01"));
        assert!(model.screens.iter().all(|s| s.states.is_empty() && s.elements.is_empty()));
    }

    /// 인터페이스의 기존 API 매핑은 원본의 `asIs` 칸에서 읽는다(데스크톱 호출 흐름 카드의 AS-IS 줄이 이 값을 쓴다).
    /// 코드 위치는 지금 초안에서 `asIs.internal`(file·line·handler)에, 예전 초안에서 `asIs.file`·`source` 에 있고, 글 한 줄로 적은 것도 있다
    #[test]
    fn interface_as_is_is_read_from_the_as_is_key() {
        let raw: Value = serde_json::from_str(
            r#"{"interfaces":[
                {"id":"IF-AN-01","method":"GET","path":"/api/orders","asIs":{"method":"GET","path":"/api/orders","disposition":"현행 유지","internal":{"file":"src/main/java/OrderController.java","line":12,"handler":"list"}}},
                {"id":"IF-AN-02","method":"GET","path":"/api/x","asIs":{"method":"GET","path":"/api/x","file":"src/main/java/XController.java"}},
                {"id":"IF-AN-03","method":"GET","path":"/api/y","asIs":"GET /api/y (src/YController.java)"},
                {"id":"IF-AN-04","method":"POST","path":"/api/new","asIs":null}
            ]}"#,
        )
        .unwrap();
        let model: Model = serde_json::from_value(drop_nulls(raw)).unwrap();
        let as_is: Vec<Option<&Value>> = model.interfaces.iter().map(|i| i.as_is.as_ref()).collect();
        let first = as_is[0].expect("지금 초안의 asIs 를 읽지 못함");
        assert_eq!((first["method"].as_str(), first["path"].as_str(), first["disposition"].as_str()), (Some("GET"), Some("/api/orders"), Some("현행 유지")));
        assert_eq!((first["internal"]["file"].as_str(), first["internal"]["line"].as_u64(), first["internal"]["handler"].as_str()), (Some("src/main/java/OrderController.java"), Some(12), Some("list")));
        assert_eq!(as_is[1].and_then(|a| a["file"].as_str()), Some("src/main/java/XController.java"));
        assert_eq!(as_is[2].and_then(Value::as_str), Some("GET /api/y (src/YController.java)"));
        assert!(as_is[3].is_none());
    }

    /// 발언자 기본값은 내부용 보기 권한으로 정한다(우리 쪽 사람이 쓴 지적이 '발주처 의견'으로 남지 않게).
    /// 웹 검토 화면도 같은 발언자 목록과 같은 기준을 쓴다
    #[test]
    fn default_speaker_follows_the_internal_view_permission() {
        assert_eq!((default_speaker(true), default_speaker(false)), ("우리", "고객"));
        let js_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../shell/shell.js");
        let Ok(js) = std::fs::read_to_string(js_path) else {
            eprintln!("웹 검토 화면 파일이 없어 맞춰 보기를 건너뜀: {js_path}");
            return;
        };
        assert!(js.contains("const SPEAKERS = ['고객', '우리'];"), "shell.js 의 발언자 목록이 core::review::SPEAKERS 와 다름");
        assert!(js.contains("const defaultSpeaker = () => (canInternal() ? '우리' : '고객');"), "shell.js 의 발언자 기본값이 default_speaker 와 다름");
    }

    /// 데스크톱 앱과 웹 검토 화면이 같은 빠른 문구를 쓴다. 한쪽만 고치면 이 시험이 떨어진다
    #[test]
    fn api_comment_presets_match_the_web_review_page() {
        for p in API_COMMENT_PRESETS {
            assert!(KINDS.contains(&p.kind), "{}: 없는 종류 {}", p.label, p.kind);
            assert_ne!(p.kind, "합의", "{}: 빠른 문구가 합의로 기록되면 안 됨", p.label);
        }
        let js_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../shell/backend-mode.js");
        let Ok(js) = std::fs::read_to_string(js_path) else {
            eprintln!("웹 검토 화면 파일이 없어 맞춰 보기를 건너뜀: {js_path}");
            return;
        };
        let start = js.find("export const API_COMMENT_PRESETS").expect("backend-mode.js 에 API_COMMENT_PRESETS 가 있어야 함");
        let block = &js[start..start + js[start..].find("];").expect("배열 끝")];
        // 작은·큰따옴표 글자, 여러 줄에 걸쳐 쓴 원소, 글 안의 역빗금 이스케이프까지 읽는다
        let quoted = r#"(?:'((?:[^'\\]|\\.)*)'|"((?:[^"\\]|\\.)*)")"#;
        let row = regex::Regex::new(&format!(r"\{{\s*label:\s*{quoted},\s*kind:\s*{quoted},\s*text:\s*{quoted},?\s*\}}")).unwrap();
        let unescape = |s: &str| {
            let mut out = String::new();
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                out.push(if c == '\\' { chars.next().unwrap_or('\\') } else { c });
            }
            out
        };
        let field = |c: &regex::Captures, i: usize| unescape(c.get(i).or_else(|| c.get(i + 1)).map_or("", |m| m.as_str()));
        let web: Vec<(String, String, String)> = row.captures_iter(block).map(|c| (field(&c, 1), field(&c, 3), field(&c, 5))).collect();
        // 정해진 꼴로 읽지 못한 원소가 있으면 맞춰 보지 못한 것이다: 배열 안에서 읽은 원소를 지운 나머지는 쉼표와 빈칸뿐이어야 한다
        // (따옴표로 감싼 키 { 'label': … }, 다른 배열 펼치기 ...EXTRA, 주석 등은 남아서 떨어진다)
        let leftover = |inner: &str| row.replace_all(inner, "").chars().filter(|c| !c.is_whitespace() && *c != ',').collect::<String>();
        let inner = &block[block.find('[').expect("배열 시작") + 1..];
        assert_eq!(leftover(inner), "", "backend-mode.js 의 API_COMMENT_PRESETS 원소 가운데 읽지 못한 것이 있음:\n{block}");
        assert_eq!(web.len(), block.matches("label:").count(), "backend-mode.js 의 API_COMMENT_PRESETS 원소 가운데 읽지 못한 것이 있음:\n{block}");
        let ours: Vec<(String, String, String)> = API_COMMENT_PRESETS.iter().map(|p| (p.label.to_string(), p.kind.to_string(), p.text.to_string())).collect();
        assert_eq!(web, ours, "shell/backend-mode.js 의 API_COMMENT_PRESETS 와 core::review::API_COMMENT_PRESETS 가 다름");
        // 이 읽기 방식이 여러 줄 원소와 다른 따옴표도 읽는지(웹에만 '합의' 원소를 여러 줄로 더한 꼴)
        let sample = "[\n  { label: 'a', kind: '의견', text: 'x' },\n  {\n    label: \"b\",\n    kind: '합의',\n    text: 'it\\'s',\n  },\n";
        let got: Vec<(String, String, String)> = row.captures_iter(sample).map(|c| (field(&c, 1), field(&c, 3), field(&c, 5))).collect();
        assert_eq!(got.len(), sample.matches("label:").count());
        assert_eq!(got[1], ("b".to_string(), "합의".to_string(), "it's".to_string()));
        assert_eq!(leftover(&sample[1..]), "");
        // 읽지 못하는 꼴(웹에만 '합의' 원소를 더함)은 나머지가 남아 이 시험이 떨어진다
        for odd in ["\n  { 'label': '합의 확인', 'kind': '합의', 'text': '회의에서 합의한 내용으로 확정' },\n", "\n  ...EXTRA_PRESETS,\n", "\n  // { label: 'x' }\n"] {
            assert_ne!(leftover(&format!("{}{odd}", &sample[1..])), "", "{odd}");
        }
    }
}
