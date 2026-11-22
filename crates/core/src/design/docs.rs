//! 설계 원본(model.json)에서 설계 문서의 내용을 뽑는다. 기존 도구의 `app/docs-model.js`와 같은 규칙이다.
//!   02 요구사항 · 03 기능 · 04 프로세스 · 05 화면 · 08 인터페이스 정의서는 원본에서 뽑는 표이고,
//!   같은 번호의 글(docs/NN-이름.md)이 있으면 글의 `@표` 자리에 뽑은 표를 넣어 한 문서로 합친다.
//!   11 요구사항 추적표는 위 문서들의 연결을 다시 모은 표다. 따로 써서 맞추지 않는다.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::prose::{Block, Doc, Row, Section};
use crate::review::Target;

pub(crate) fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}
pub(crate) fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
pub(crate) fn strs<'a>(v: &'a Value, key: &str) -> Vec<&'a str> {
    list(v, key).iter().filter_map(Value::as_str).collect()
}

/// 겹치는 값과 빈 값을 빼고 ' · '로 잇는다
fn join<I: IntoIterator<Item = String>>(values: I) -> String {
    let mut seen = HashSet::new();
    values.into_iter().filter(|v| !v.is_empty() && seen.insert(v.clone())).collect::<Vec<_>>().join(" · ")
}
fn join_strs(values: &[&str]) -> String {
    join(values.iter().map(|v| v.to_string()))
}

fn target(kind: &str, id: &str, label: &str, context: &str, screen: &str) -> Target {
    Target { kind: kind.into(), id: id.into(), label: label.into(), context: context.into(), screen: screen.into(), state: String::new() }
}
fn note(item: &Value) -> String {
    item.get("internal").and_then(|i| i.get("note")).and_then(Value::as_str).unwrap_or("").to_string()
}
fn columns(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}
fn push(map: &mut HashMap<String, Vec<String>>, key: &str, value: &str) {
    map.entry(key.to_string()).or_default().push(value.to_string());
}
fn of<'a>(map: &'a HashMap<String, Vec<String>>, key: &str) -> &'a [String] {
    map.get(key).map(Vec::as_slice).unwrap_or(&[])
}

struct Uses {
    screens_by_function: HashMap<String, Vec<String>>,
    uses_by_rule: HashMap<String, Vec<String>>,
}

/// 기능이 쓰이는 화면과, 동작 조건이 쓰이는 곳(화면 항목, 호출 흐름)을 번호 기준으로 모은다
fn collect_uses(model: &Value) -> Uses {
    let mut uses = Uses { screens_by_function: HashMap::new(), uses_by_rule: HashMap::new() };
    for screen in list(model, "screens") {
        for element in list(screen, "elements") {
            if !s(element, "function").is_empty() {
                push(&mut uses.screens_by_function, s(element, "function"), s(screen, "id"));
            }
            for rule in strs(element, "rules") {
                push(&mut uses.uses_by_rule, rule, s(element, "id"));
            }
        }
    }
    // 화면 없이 도는 동작(주기 실행 등)에만 걸린 조건도 쓰이는 곳이 보이게 호출 흐름 번호를 함께 적는다
    for action in list(model, "actions") {
        for step in list(action, "steps") {
            for rule in strs(step, "rules") {
                push(&mut uses.uses_by_rule, rule, s(action, "id"));
            }
        }
    }
    uses
}

fn model_section(id: &str, title: &str, note: &str, cols: &[&str], rows: Vec<Row>) -> Section {
    Section { id: id.into(), number: id.into(), title: title.into(), note: note.into(), columns: columns(cols), rows, ..Default::default() }
}
fn model_doc(id: &str, no: &str, title: &str, intro: &str, sections: Vec<Section>) -> Doc {
    Doc { id: id.into(), no: no.into(), title: title.into(), intro: intro.into(), sections, ..Default::default() }
}

/// 원본에서 뽑는 문서 5종. 회의용이면 `internal` 키를 미리 뺀 원본을 준다
pub fn build_docs(model: &Value) -> Vec<Doc> {
    let functions = list(model, "functions");
    let uses = collect_uses(model);
    let name_of: HashMap<&str, &str> = functions.iter().map(|f| (s(f, "id"), s(f, "name"))).collect();
    let app_label: HashMap<&str, &str> = list(model, "apps").iter().map(|a| (s(a, "id"), s(a, "label"))).collect();

    let mut functions_by_requirement = HashMap::new();
    for f in functions {
        for r in strs(f, "requirements") {
            push(&mut functions_by_requirement, r, s(f, "id"));
        }
    }
    let mut interfaces_by_function = HashMap::new();
    for i in list(model, "interfaces") {
        if !s(i, "function").is_empty() {
            push(&mut interfaces_by_function, s(i, "function"), s(i, "id"));
        }
    }
    let mut access_by_interface = HashMap::new();
    for a in list(model, "actions") {
        if !s(a, "interface").is_empty() && !s(a, "access").is_empty() {
            push(&mut access_by_interface, s(a, "interface"), s(a, "access"));
        }
    }
    let row = |t: Target, cells: Vec<String>, item: &Value| Row { target: t, cells, internal: note(item) };
    let text = |v: &Value, key: &str| s(v, key).to_string();

    let mut docs = Vec::new();

    docs.push(model_doc(
        "requirements",
        "02",
        "요구사항 정의서",
        "계약과 협의에서 나온 요구사항과, 각 요구사항을 구현하는 기능의 연결.",
        vec![model_section(
            "requirements",
            "요구사항",
            "",
            &["번호", "요구사항", "근거", "구현하는 기능"],
            list(model, "requirements")
                .iter()
                .map(|r| {
                    let fns = join(of(&functions_by_requirement, s(r, "id")).iter().map(|id| format!("{id} {}", name_of.get(id.as_str()).copied().unwrap_or(""))));
                    row(target("requirement", s(r, "id"), s(r, "text"), "요구사항 정의서", ""), vec![text(r, "id"), text(r, "text"), text(r, "source"), fns], r)
                })
                .collect(),
        )],
    ));

    docs.push(model_doc(
        "functions",
        "03",
        "기능 정의서",
        "기능과 그 기능이 쓰이는 화면·인터페이스, 그리고 기능이 따르는 동작 조건. 동작 조건의 구분이 기본안인 것은 확인이 필요한 값.",
        vec![
            model_section(
                "functions",
                "기능",
                "",
                &["번호", "기능", "사용자", "요구사항", "화면", "인터페이스"],
                functions
                    .iter()
                    .map(|f| {
                        let id = s(f, "id");
                        row(
                            target("function", id, s(f, "name"), "기능 정의서", ""),
                            vec![text(f, "id"), text(f, "name"), text(f, "actor"), join_strs(&strs(f, "requirements")), join(of(&uses.screens_by_function, id).iter().cloned()), join(of(&interfaces_by_function, id).iter().cloned())],
                            f,
                        )
                    })
                    .collect(),
            ),
            model_section(
                "rules",
                "동작 조건",
                "구분: 계약(계약서에 있는 것) · 기본안(먼저 제안한 값, 확인 필요) · 설계 기준(구현 방식으로 정한 것)",
                &["번호", "조건", "내용", "구분", "확인할 것", "쓰이는 곳"],
                list(model, "rules")
                    .iter()
                    .map(|r| {
                        row(
                            target("rule", s(r, "id"), s(r, "name"), "기능 정의서 · 동작 조건", ""),
                            vec![text(r, "id"), text(r, "name"), text(r, "text"), text(r, "status"), text(r, "ask"), join(of(&uses.uses_by_rule, s(r, "id")).iter().cloned())],
                            r,
                        )
                    })
                    .collect(),
            ),
        ],
    ));

    docs.push(model_doc(
        "processes",
        "04",
        "프로세스 정의서",
        "업무 흐름을 단계로 나누고, 단계마다 누가 어느 화면에서 어떤 기능을 쓰는지 적음.",
        list(model, "processes")
            .iter()
            .map(|p| {
                let title = format!("{} {}", s(p, "id"), s(p, "name"));
                let rows = list(p, "steps")
                    .iter()
                    .map(|st| {
                        let what = if s(st, "branch").is_empty() { text(st, "text") } else { format!("{} ({})", s(st, "text"), s(st, "branch")) };
                        row(target("step", s(st, "id"), s(st, "text"), &title, s(st, "screen")), vec![text(st, "id"), text(st, "actor"), what, text(st, "screen"), join_strs(&strs(st, "functions"))], st)
                    })
                    .collect();
                model_section(s(p, "id"), &title, "", &["번호", "수행 주체", "내용", "화면", "기능"], rows)
            })
            .collect(),
    ));

    let planned = list(model, "planned");
    let mut screen_sections: Vec<Section> = list(model, "screens")
        .iter()
        .map(|sc| {
            let title = format!("{} {}", s(sc, "id"), s(sc, "title"));
            let states = list(sc, "states").iter().map(|st| s(st, "label")).collect::<Vec<_>>().join(", ");
            let note = join([app_label.get(s(sc, "app")).copied().unwrap_or("").to_string(), text(sc, "desc"), format!("상태: {states}")]);
            let rows = list(sc, "elements")
                .iter()
                .map(|el| {
                    row(
                        target("element", s(el, "id"), s(el, "label"), &title, s(sc, "id")),
                        vec![text(el, "id"), text(el, "label"), text(el, "type"), text(el, "desc"), text(el, "function"), join_strs(&strs(el, "rules")), text(el, "action")],
                        el,
                    )
                })
                .collect();
            let mut section = model_section(s(sc, "id"), &title, &note, &["번호", "항목", "종류", "설명", "기능", "동작 조건", "호출"], rows);
            section.screen = text(sc, "id");
            section
        })
        .collect();
    if !planned.is_empty() {
        screen_sections.push(model_section(
            "planned",
            "아직 그리지 않은 화면",
            "예정: 만들 화면 · 보류: 필요한지 협의할 화면",
            &["번호", "화면", "설명", "상태", "협의할 것"],
            planned.iter().map(|sc| row(target("screen", s(sc, "id"), s(sc, "title"), &format!("화면 목록 · {}", s(sc, "status")), ""), vec![text(sc, "id"), text(sc, "title"), text(sc, "desc"), text(sc, "status"), text(sc, "ask")], sc)).collect(),
        ));
    }
    docs.push(model_doc("screens", "05", "화면 정의서", "화면마다 목적과 상태, 화면 항목의 동작을 적음. 화면 항목 번호는 화면 시연본의 표식과 같음.", screen_sections));

    docs.push(model_doc(
        "interfaces",
        "08",
        "인터페이스 정의서",
        "화면이 서버를 부르는 인터페이스와, 누가 무엇에 대해 부를 수 있는지.",
        vec![model_section(
            "interfaces",
            "인터페이스",
            "",
            &["번호", "이름", "방식", "경로", "서비스", "기능", "호출 권한"],
            list(model, "interfaces")
                .iter()
                .map(|i| {
                    row(
                        target("interface", s(i, "id"), s(i, "name"), "인터페이스 정의서", ""),
                        vec![text(i, "id"), text(i, "name"), text(i, "method"), text(i, "path"), text(i, "service"), text(i, "function"), join(of(&access_by_interface, s(i, "id")).iter().cloned())],
                        i,
                    )
                })
                .collect(),
        )],
    ));

    docs
}

/// 원본에서 뽑은 문서에 같은 번호의 글이 있으면 한 문서로 합친다. 번호 순으로 돌려준다.
/// 글의 `@표 <이름>` 자리에 그 이름의 뽑은 표가 들어가고, `@표 *` 자리에는 아직 놓이지 않은 표가 절 제목과 함께 차례로 들어간다.
pub fn compose_docs(model_docs: Vec<Doc>, prose_docs: &[Doc]) -> Vec<Doc> {
    let model_nos: HashSet<String> = model_docs.iter().map(|d| d.no.clone()).collect();
    let mut out: Vec<Doc> = model_docs
        .into_iter()
        .map(|doc| match prose_docs.iter().find(|p| p.no == doc.no) {
            Some(prose) => fill_slots(&doc, prose),
            None => doc,
        })
        .collect();
    out.extend(prose_docs.iter().filter(|d| !model_nos.contains(&d.no)).cloned());
    out.sort_by(|a, b| a.no.cmp(&b.no));
    out
}

fn section_target(id: String, label: String, doc_label: &str) -> Target {
    Target { kind: "section".into(), id, label, context: doc_label.into(), screen: String::new(), state: String::new() }
}

fn fill_slots(model_doc: &Doc, prose_doc: &Doc) -> Doc {
    // 아직 놓이지 않은 뽑은 절. 차례를 지킨다
    let mut left: Vec<&Section> = model_doc.sections.iter().collect();
    let mut problems = prose_doc.problems.clone();
    let doc_label = format!("{} {}", prose_doc.no, prose_doc.title);
    let only_target = |t: Target| Row { target: t, cells: vec![], internal: String::new() };
    // 뽑은 절 하나가 차지하는 블록: 절의 설명(있으면)과 표
    let blocks_of = |gs: &Section| -> Vec<Block> {
        let mut blocks = Vec::new();
        if !gs.note.is_empty() {
            let label: String = String::from_utf16_lossy(&gs.note.encode_utf16().take(60).collect::<Vec<_>>());
            blocks.push(Block::P { target: section_target(format!("{}-{}-note", prose_doc.id, gs.id), label, &doc_label), text: gs.note.clone() });
        }
        blocks.push(Block::Table { columns: gs.columns.clone(), rows: gs.rows.clone(), generated: Some(gs.id.clone()), plain: gs.plain });
        blocks
    };
    let rows_of = |gs: &Section, blocks: &[Block]| -> Vec<Row> {
        let mut rows: Vec<Row> = blocks
            .iter()
            .filter_map(|b| match b {
                Block::P { target, .. } => Some(only_target(target.clone())),
                _ => None,
            })
            .collect();
        rows.extend(gs.rows.iter().map(|r| only_target(r.target.clone())));
        rows
    };

    let mut sections: Vec<Section> = Vec::new();
    for section in &prose_doc.sections {
        let mut blocks: Vec<Block> = Vec::new();
        let mut rows = section.rows.clone();
        let mut tail: Vec<Section> = Vec::new();
        for block in &section.blocks {
            let Block::Slot { name } = block else {
                blocks.push(block.clone());
                continue;
            };
            if name == "*" {
                for gs in std::mem::take(&mut left) {
                    let t = section_target(format!("{}-{}", prose_doc.id, gs.id), gs.title.clone(), &doc_label);
                    let own = blocks_of(gs);
                    let mut own_rows = vec![only_target(t.clone())];
                    own_rows.extend(rows_of(gs, &own));
                    tail.push(Section { id: t.id.clone(), number: gs.id.clone(), level: 3, title: gs.title.clone(), target: Some(t), screen: gs.screen.clone(), blocks: own, rows: own_rows, ..Default::default() });
                }
                continue;
            }
            let Some(at) = left.iter().position(|gs| &gs.id == name) else {
                problems.push(format!("@표 {name}: 뽑은 표에 없는 이름이거나 두 번 놓았음"));
                continue;
            };
            let gs = left.remove(at);
            let own = blocks_of(gs);
            rows.extend(rows_of(gs, &own));
            blocks.extend(own);
        }
        sections.push(Section { blocks, rows, ..section.clone() });
        sections.extend(tail);
    }
    if !left.is_empty() {
        problems.push(format!("놓이지 않은 표: {} ('@표 이름' 또는 '@표 *'를 적어야 함)", left.iter().map(|gs| gs.id.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if prose_doc.title != model_doc.title {
        problems.push(format!("문서 제목이 원본에서 뽑는 문서의 이름({})과 다름", model_doc.title));
    }
    Doc { id: model_doc.id.clone(), prose_id: Some(prose_doc.id.clone()), hybrid: true, sections, problems, ..prose_doc.clone() }
}

/// 글 문서 끝에 두는 계약 대응 표의 절 제목. 요구사항 추적표가 이 절의 표를 모은다
pub const CONTRACT_MAP: &str = "계약 요건과의 대응";

/// 글 문서 하나의 계약 대응 표의 행
pub fn contract_rows(doc: &Doc) -> Vec<&Row> {
    doc.sections
        .iter()
        .filter(|s| s.title.contains(CONTRACT_MAP))
        .flat_map(|s| s.blocks.iter())
        .filter_map(|b| match b {
            Block::Table { rows, .. } => Some(rows),
            _ => None,
        })
        .flatten()
        .collect()
}

/// 요구사항 추적표: 계약의 요구사항이 설계의 어디에 반영되었는지를 한 문서로 모은다.
///   1) 기능 요구사항: 요구사항 → 기능 → 그 기능이 놓인 프로세스·화면·인터페이스 → 확인하는 시험
///   2) 기술·품질 요건: 글 문서 끝의 '계약 요건과의 대응' 표를 문서 순으로 모은 것
pub fn build_trace(model: &Value, prose_docs: &[Doc]) -> Doc {
    let functions = list(model, "functions");
    let name_of: HashMap<&str, &str> = functions.iter().map(|f| (s(f, "id"), s(f, "name"))).collect();
    let uses = collect_uses(model);
    let mut functions_by_requirement = HashMap::new();
    for f in functions {
        for r in strs(f, "requirements") {
            push(&mut functions_by_requirement, r, s(f, "id"));
        }
    }
    let mut interfaces_by_function = HashMap::new();
    for i in list(model, "interfaces") {
        if !s(i, "function").is_empty() {
            push(&mut interfaces_by_function, s(i, "function"), s(i, "id"));
        }
    }
    let mut processes_by_function = HashMap::new();
    for p in list(model, "processes") {
        for st in list(p, "steps") {
            for f in strs(st, "functions") {
                push(&mut processes_by_function, f, s(p, "id"));
            }
        }
    }
    let across = |ids: &[String], map: &HashMap<String, Vec<String>>| join(ids.iter().flat_map(|id| of(map, id).iter().cloned()));

    let functional = Section {
        note: "요구사항마다 구현하는 기능과 그 기능이 놓인 프로세스, 화면, 인터페이스. 시험 칸은 시험 계획서의 통합 시험(프로세스 단위), 호환성 시험(화면 흐름), 권한 시험(인터페이스 단위) 가운데 해당하는 것".into(),
        ..model_section(
            "trace-functions",
            "기능 요구사항",
            "",
            &["번호", "요구사항", "근거", "기능", "프로세스", "화면", "인터페이스", "시험"],
            list(model, "requirements")
                .iter()
                .map(|r| {
                    let ids = of(&functions_by_requirement, s(r, "id"));
                    let processes = across(ids, &processes_by_function);
                    let screens = across(ids, &uses.screens_by_function);
                    let interfaces = across(ids, &interfaces_by_function);
                    let tests = join([(!processes.is_empty()).then_some("통합"), (!screens.is_empty()).then_some("호환성"), (!interfaces.is_empty()).then_some("권한")].into_iter().flatten().map(str::to_string));
                    Row {
                        target: target("requirement", s(r, "id"), s(r, "text"), "요구사항 추적표", ""),
                        cells: vec![
                            s(r, "id").into(),
                            s(r, "text").into(),
                            s(r, "source").into(),
                            join(ids.iter().map(|id| format!("{id} {}", name_of.get(id.as_str()).copied().unwrap_or("")))),
                            processes,
                            screens,
                            interfaces,
                            tests,
                        ],
                        internal: note(r),
                    }
                })
                .collect(),
        )
    };
    let mut sorted: Vec<&Doc> = prose_docs.iter().collect();
    sorted.sort_by(|a, b| a.no.cmp(&b.no));
    let technical = Section {
        plain: true,
        ..model_section(
            "trace-contract",
            "기술·품질 요건",
            "계약서의 기술 구성, 구현·검증 조건, 설계 원칙이 어느 설계 문서의 어디에 적혀 있는지. 각 문서 끝의 계약 요건과의 대응 표를 문서 순으로 모은 것",
            &["계약 요건", "설계 문서", "위치"],
            sorted
                .iter()
                .flat_map(|doc| {
                    contract_rows(doc).into_iter().map(|row| Row {
                        target: row.target.clone(),
                        cells: vec![row.cells.first().cloned().unwrap_or_default(), format!("{} {}", doc.no, doc.title), row.cells.get(1).cloned().unwrap_or_default()],
                        internal: String::new(),
                    })
                })
                .collect(),
        )
    };
    Doc {
        derived: true,
        ..model_doc(
            "trace",
            "11",
            "요구사항 추적표",
            "계약의 요구사항이 설계 문서의 어디에 반영되었는지를 모은 표. 요구사항 정의서부터 인터페이스 정의서까지의 연결과 각 설계 문서의 계약 대응 표에서 뽑으며, 확정 기준은 각 설계 문서임.",
            vec![functional, technical],
        )
    }
}

// ---- Markdown 으로 내보내기 ---------------------------------------------------

fn cell(text: &str) -> String {
    let escaped = text.replace('|', "\\|");
    // 칸 안의 줄 바꿈은 빈칸 하나로(앞뒤 빈칸과 함께)
    escaped.split('\n').map(str::trim).collect::<Vec<_>>().join(" ")
}

/// 뽑은 절 하나의 설명과 표를 Markdown 줄로 바꾼다
fn section_markdown(section: &Section, internal: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if !section.note.is_empty() {
        lines.push(section.note.clone());
        lines.push(String::new());
    }
    let with_note = internal && section.rows.iter().any(|r| !r.internal.is_empty());
    let mut cols = section.columns.clone();
    if with_note {
        cols.push("내부 메모".into());
    }
    lines.push(format!("| {} |", cols.join(" | ")));
    lines.push(format!("|{}|", cols.iter().map(|_| "---").collect::<Vec<_>>().join("|")));
    for row in &section.rows {
        let mut cells: Vec<String> = row.cells.iter().map(|c| cell(c)).collect();
        if with_note {
            cells.push(cell(&row.internal));
        }
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    lines
}

/// 원본에서 뽑은 문서 하나를 Markdown 으로 바꾼다. `internal` 이면 내부 메모 열을 붙인다
pub fn doc_to_markdown(doc: &Doc, internal: bool) -> String {
    let mut lines = vec![format!("# {}", doc.title), String::new(), doc.intro.clone(), String::new()];
    for section in &doc.sections {
        lines.push(format!("## {}", section.title));
        lines.push(String::new());
        lines.extend(section_markdown(section, internal));
        lines.push(String::new());
    }
    format!("{}\n", lines.join("\n").trim_end())
}

/// 글에 `@표` 자리가 있는 문서를 Markdown 으로 바꾼다. 자리마다 뽑은 표를 넣는다
pub fn hybrid_to_markdown(text: &str, model_doc: &Doc, internal: bool) -> String {
    let mut left: Vec<&Section> = model_doc.sections.iter().collect();
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        let name = trimmed.strip_prefix("@표").filter(|rest| rest.starts_with(char::is_whitespace)).map(str::trim).filter(|n| !n.is_empty() && !n.contains(char::is_whitespace));
        let Some(name) = name else {
            out.push(line.to_string());
            continue;
        };
        let picked: Vec<&Section> = if name == "*" {
            std::mem::take(&mut left)
        } else {
            match left.iter().position(|sec| sec.id == name) {
                Some(at) => vec![left.remove(at)],
                None => vec![],
            }
        };
        for section in picked {
            if name == "*" {
                out.push(format!("### {}", section.title));
                out.push(String::new());
            }
            out.extend(section_markdown(section, internal));
            out.push(String::new());
        }
    }
    let mut joined = out.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    format!("{}\n", joined.trim_end())
}

/// 문서 목록에 보이는 크기: 글 문서는 절의 수, 뽑은 문서는 항목의 수
pub fn size_label(doc: &Doc) -> String {
    if doc.prose { format!("{}절", doc.sections.iter().filter(|s| s.number != "0").count()) } else { format!("{}항목", doc.sections.iter().map(|s| s.rows.len()).sum::<usize>()) }
}

/// 원본에서 뽑은 문서의 행 수(절 이름을 주면 그 절만)
pub fn row_count(doc: &Doc, section: Option<&str>) -> usize {
    doc.sections.iter().filter(|s| section.is_none_or(|id| s.id == id)).map(|s| s.rows.len()).sum()
}

/// 번호 순으로 정렬한 문서 번호 → 문서. 내보내기와 목록이 쓴다
pub fn by_no(docs: Vec<Doc>) -> BTreeMap<String, Doc> {
    docs.into_iter().map(|d| (d.no.clone(), d)).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::design::prose::parse_prose;

    fn model() -> Value {
        json!({
            "apps": [{ "id": "web", "label": "사용자", "widths": ["pc"] }],
            "requirements": [{ "id": "RQ-EX-01", "text": "목록 보기", "source": "계약 1조", "internal": { "note": "내부" } }],
            "functions": [{ "id": "FN-EX-01", "name": "목록 조회", "actor": "사용자", "requirements": ["RQ-EX-01"] }],
            "rules": [{ "id": "RL-EX-01", "name": "쪽 크기", "text": "한 쪽에 20건", "status": "기본안", "ask": "건수" }],
            "processes": [{ "id": "PR-EX-01", "name": "보기", "steps": [{ "id": "PR-EX-01-01", "actor": "사용자", "text": "목록 열기", "screen": "UI-EX-010", "functions": ["FN-EX-01"] }] }],
            "interfaces": [{ "id": "IF-EX-01", "name": "목록", "method": "GET", "path": "/items", "service": "api", "function": "FN-EX-01" }],
            "actions": [{ "id": "ACT-EX-01", "interface": "IF-EX-01", "access": "로그인한 사용자", "steps": [{ "node": "svc:api", "text": "조회", "rules": ["RL-EX-01"] }] }],
            "screens": [{ "id": "UI-EX-010", "app": "web", "title": "목록", "desc": "목록을 보는 화면", "states": [{ "id": "normal", "label": "기본" }],
                "elements": [{ "id": "UI-EX-010-01", "label": "목록", "type": "목록", "desc": "항목을 나열", "function": "FN-EX-01", "rules": ["RL-EX-01"], "action": "ACT-EX-01" }] }],
            "planned": [{ "id": "UI-EX-020", "app": "web", "title": "상세", "desc": "상세 화면", "status": "예정" }],
        })
    }

    #[test]
    fn builds_the_five_documents_from_the_model() {
        let docs = build_docs(&model());
        assert_eq!(docs.iter().map(|d| d.no.as_str()).collect::<Vec<_>>(), ["02", "03", "04", "05", "08"]);
        assert_eq!(docs[0].sections[0].rows[0].cells, ["RQ-EX-01", "목록 보기", "계약 1조", "FN-EX-01 목록 조회"]);
        assert_eq!(docs[0].sections[0].rows[0].internal, "내부");
        assert_eq!(docs[1].sections[0].rows[0].cells, ["FN-EX-01", "목록 조회", "사용자", "RQ-EX-01", "UI-EX-010", "IF-EX-01"]);
        assert_eq!(docs[1].sections[1].rows[0].cells[5], "UI-EX-010-01 · ACT-EX-01");
        assert_eq!(docs[3].sections[0].note, "사용자 · 목록을 보는 화면 · 상태: 기본");
        assert_eq!(docs[3].sections[1].id, "planned");
        assert_eq!(docs[4].sections[0].rows[0].cells[6], "로그인한 사용자");
        assert_eq!(docs[2].sections[0].rows[0].target.screen, "UI-EX-010");
    }

    #[test]
    fn places_generated_tables_into_prose_slots() {
        let prose = parse_prose("# 화면 정의서\n\n## 1. 개요\n\n글.\n\n@표 UI-EX-010\n\n## 2. 나머지\n\n@표 *\n", "05");
        let docs = compose_docs(build_docs(&model()), std::slice::from_ref(&prose));
        let doc = docs.iter().find(|d| d.no == "05").unwrap();
        assert!(doc.hybrid && doc.prose && doc.problems.is_empty(), "{:?}", doc.problems);
        assert_eq!((doc.id.as_str(), doc.prose_id.as_deref()), ("screens", Some("D05")));
        let titles: Vec<&str> = doc.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["1. 개요", "2. 나머지", "아직 그리지 않은 화면"]);
        // 표의 행은 원래의 코멘트 대상(화면 항목)을 그대로 가진다
        assert!(doc.sections[0].rows.iter().any(|r| r.target.id == "UI-EX-010-01"));

        let wrong = parse_prose("# 화면\n\n## 1. 개요\n\n@표 없는것\n", "05");
        let docs = compose_docs(build_docs(&model()), &[wrong]);
        let problems = &docs.iter().find(|d| d.no == "05").unwrap().problems;
        assert!(problems.iter().any(|p| p.starts_with("@표 없는것")));
        assert!(problems.iter().any(|p| p.starts_with("놓이지 않은 표: UI-EX-010, planned")));
        assert!(problems.iter().any(|p| p.contains("문서 제목이")));
    }

    #[test]
    fn traces_requirements_to_functions_and_processes() {
        let prose = parse_prose("# 아키텍처\n\n## 9. 계약 요건과의 대응\n\n| 계약 요건 | 이 문서의 위치 |\n|---|---|\n| 가용성 | 3.1 |\n", "06");
        let trace = build_trace(&model(), &[prose]);
        assert_eq!(trace.sections[0].rows[0].cells, ["RQ-EX-01", "목록 보기", "계약 1조", "FN-EX-01 목록 조회", "PR-EX-01", "UI-EX-010", "IF-EX-01", "통합 · 호환성 · 권한"]);
        assert_eq!(trace.sections[1].rows[0].cells, ["가용성", "06 아키텍처", "3.1"]);
    }

    #[test]
    fn exports_markdown_tables() {
        let docs = build_docs(&model());
        let md = doc_to_markdown(&docs[0], true);
        assert!(md.starts_with("# 요구사항 정의서\n\n계약과"));
        assert!(md.contains("| 번호 | 요구사항 | 근거 | 구현하는 기능 | 내부 메모 |\n|---|---|---|---|---|\n| RQ-EX-01 | 목록 보기 | 계약 1조 | FN-EX-01 목록 조회 | 내부 |"));
        assert!(!doc_to_markdown(&docs[0], false).contains("내부 메모"));
        let hybrid = hybrid_to_markdown("# 화면 정의서\n\n## 1. 개요\n\n@표 *\n", &docs[3], false);
        assert!(hybrid.contains("### UI-EX-010 목록\n\n사용자 · 목록을 보는 화면"));
        assert!(hybrid.contains("### 아직 그리지 않은 화면"));
    }
}
