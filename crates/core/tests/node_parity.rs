//! 옮긴 도구가 기존 도구(Node)와 같은 결과를 내는지 맞춰 본다.
//! 기존 도구가 든 예전 설계 저장소(`tools/check.mjs`, `tools/docs.mjs`, `design/`, `versions/`)가 있을 때만 돈다.
//! 그 저장소는 여기에 들어 있지 않다. `FEEDEV_LEGACY_REPO` 로 그 폴더를 알려 준다(주지 않으면 이 저장소의 윗폴더를 본다).
//! 찾지 못하면 무시 표시가 없는 시험은 아무것도 하지 않고 지나간다.
//!
//!   cargo test -p feedev-core --test node_parity                      # 버전의 내용 값(Node 없이)
//!   cargo test -p feedev-core --test node_parity -- --ignored         # 검사 결과를 기존 도구와 비교(Node 필요)

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use feedev_core::design::{check, export, figures, version};
use serde_json::{Value, json};

fn repo() -> Option<PathBuf> {
    let given = std::env::var_os("FEEDEV_LEGACY_REPO").map(PathBuf::from);
    let root = given.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")).canonicalize().ok()?;
    (root.join("tools/check.mjs").is_file() && root.join("versions").is_dir()).then_some(root)
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// 기존 도구를 돌려 오류 목록을 받는다. 그림을 다시 그려 비교한 결과(`assets/figures:`)는 옮기지 않은 검사라 뺀다
fn node_errors(root: &Path, dir: &str) -> Vec<String> {
    let out = Command::new("node").arg(root.join("tools/check.mjs")).arg(dir).output().expect("node 를 실행하지 못했습니다");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        return vec![];
    }
    assert!(text.contains("검사 실패"), "기존 도구가 검사 결과 없이 끝났습니다({dir}):\n{text}");
    let mut errors: Vec<String> = text.lines().filter_map(|l| l.strip_prefix(" - ")).filter(|l| !l.starts_with("assets/figures:")).map(str::to_string).collect();
    errors.sort();
    errors
}

fn rust_errors(root: &Path, dir: &str) -> Vec<String> {
    let mut errors = check::check(&root.join(dir), check::Options { work: dir == "design" }).errors;
    errors.sort();
    errors
}

#[test]
fn tree_hashes_match_the_manifests_written_by_the_old_tool() {
    let Some(root) = repo() else { return };
    let manifests = version::manifests(&root);
    assert!(manifests.len() >= 25, "버전 {}개", manifests.len());
    for m in &manifests {
        assert_eq!(version::tree_hash(&root.join("versions").join(&m.id)).unwrap(), m.tree_hash, "{}", m.id);
    }
    assert!(version::verify(&root).unwrap().is_empty());
}

#[test]
fn every_version_and_the_work_copy_pass() {
    let Some(root) = repo() else { return };
    let report = check::check(&root.join("design"), check::Options { work: true });
    assert!(report.passed(), "{:#?}", report.errors);
    assert!(report.summary().starts_with("검사 통과: 화면 "), "{}", report.summary());
    // 기존 도구가 찍는 한 줄과 같아야 한다(숫자까지)
    if let Ok(out) = Command::new("node").arg(root.join("tools/check.mjs")).output() {
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), report.summary());
    }
}

#[test]
fn model_figures_match_existing_isos_svgs() {
    let Some(root) = repo() else { return };
    let report = figures::sync(&root.join("design"), true).unwrap();
    assert!(report.stale.is_empty(), "ISOS 그림과 다름: {:?}", report.stale);
}

#[test]
#[ignore = "Node 와 이 저장소의 기존 도구가 필요하다"]
fn versions_give_the_same_errors_as_the_old_tool() {
    let root = repo().expect("저장소");
    let mut dirs = vec!["design".to_string()];
    dirs.extend(version::manifests(&root).into_iter().map(|m| format!("versions/{}", m.id)));
    let mut with_errors = 0;
    for dir in &dirs {
        let (node, rust) = (node_errors(&root, dir), rust_errors(&root, dir));
        assert_eq!(rust, node, "{dir}");
        with_errors += usize::from(!node.is_empty());
    }
    eprintln!("폴더 {}개 비교(오류가 있는 폴더 {with_errors}개)", dirs.len());
}

type Mutation = (&'static str, Box<dyn Fn(&Path)>);

fn edit_model(design: &Path, change: impl Fn(&mut Value)) {
    let file = design.join("model.json");
    let mut model: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    change(&mut model);
    fs::write(file, serde_json::to_string(&model).unwrap()).unwrap();
}

fn edit_file(design: &Path, rel: &str, change: impl Fn(String) -> String) {
    let file = design.join(rel);
    fs::write(&file, change(fs::read_to_string(&file).unwrap())).unwrap();
}

fn doc_file(design: &Path, no: &str) -> String {
    let name = fs::read_dir(design.join("docs")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).find(|n| n.starts_with(no)).unwrap();
    format!("docs/{name}")
}

fn append_to_doc(no: &'static str, text: &'static str) -> Box<dyn Fn(&Path)> {
    Box::new(move |design| edit_file(design, &doc_file(design, no), |t| format!("{t}\n{text}\n")))
}

fn model_change(change: impl Fn(&mut Value) + 'static) -> Box<dyn Fn(&Path)> {
    Box::new(move |design| edit_model(design, &change))
}

fn find_mut(list: &mut Value, test: impl Fn(&Value) -> bool) -> &mut Value {
    list.as_array_mut().unwrap().iter_mut().find(|x| test(x)).expect("바꿀 항목")
}

fn mutations() -> Vec<Mutation> {
    vec![
        ("화면 항목의 설명을 뺌", model_change(|m| {
            m["screens"][0]["elements"][0].as_object_mut().unwrap().remove("desc");
        })),
        ("설명이 이름과 같음", model_change(|m| {
            let label = m["screens"][0]["elements"][1]["label"].clone();
            m["screens"][0]["elements"][1]["desc"] = label;
        })),
        ("설명이 너무 짧음", model_change(|m| m["screens"][1]["desc"] = json!("짧은 설명"))),
        ("요구사항이 없는 기능", model_change(|m| m["functions"][0]["requirements"] = json!([]))),
        ("없는 요구사항을 가리킴", model_change(|m| m["functions"][1]["requirements"].as_array_mut().unwrap().push(json!("RQ-ZZ-99")))),
        ("동작 조건의 구분이 틀림", model_change(|m| m["rules"][0]["status"] = json!("임의"))),
        ("기본안인데 확인할 것이 없음", model_change(|m| {
            find_mut(&mut m["rules"], |r| r["status"] == "기본안").as_object_mut().unwrap().remove("ask");
        })),
        ("동작의 인터페이스를 뺌", model_change(|m| {
            find_mut(&mut m["actions"], |a| a["interface"].is_string() && a.get("system").is_none()).as_object_mut().unwrap().remove("interface");
        })),
        ("호출 단계가 없는 동작", model_change(|m| m["actions"][0]["steps"] = json!([]))),
        ("호출 단계의 글과 구성 요소가 틀림", model_change(|m| {
            m["actions"][1]["steps"][0]["node"] = json!("없는-구성요소");
            m["actions"][1]["steps"][1]["text"] = json!("  ");
            m["actions"][1]["steps"][1]["rules"] = json!(["RL-ZZ-01"]);
        })),
        ("단계가 없는 화면을 가리킴", model_change(|m| m["processes"][0]["steps"][0]["screen"] = json!("UI-ZZ-999"))),
        ("화면 없는 단계에 처리 흐름이 없음", model_change(|m| {
            let step = m["processes"].as_array_mut().unwrap().iter_mut().flat_map(|p| p["steps"].as_array_mut().unwrap().iter_mut()).find(|st| st.get("screen").is_none() && st.get("actions").is_some()).unwrap();
            step.as_object_mut().unwrap().remove("actions");
            step["functions"] = json!([]);
        })),
        ("화면 있는 단계에 actions", model_change(|m| m["processes"][0]["steps"][0]["actions"] = json!([]))),
        ("화면 파일이 없음", Box::new(|design| fs::remove_file(design.join("screens/pt-010.html")).unwrap())),
        ("원본에서 화면 항목을 뺌", model_change(|m| {
            m["screens"][0]["elements"].as_array_mut().unwrap().remove(0);
        })),
        ("원본에만 있는 상태", model_change(|m| m["screens"][0]["states"].as_array_mut().unwrap().push(json!({ "id": "ghost", "label": "없는 상태" })))),
        ("화면이 알리지 않는 동작", model_change(|m| {
            let other = m["actions"].as_array().unwrap().last().unwrap()["id"].clone();
            m["screens"][0]["elements"][0]["action"] = other;
            m["screens"][2]["onLoad"] = json!("ACT-ZZ-99");
        })),
        ("원본의 글에 내부 표기", model_change(|m| {
            m["screens"][0]["elements"][0]["desc"] = json!("목록을 보임. Claude 가 쓴 초안이며 P1 과제임");
            m["rules"][3]["text"] = json!("대표님 지시에 따라 AI가 정한 값. D-12 참고");
        })),
        ("내부 메모 안의 표기는 괜찮음", model_change(|m| m["screens"][0]["elements"][0]["internal"] = json!({ "note": "Claude 가 쓴 메모. WABS 내부" }))),
        ("화면 파일에 내부 표기", Box::new(|design| edit_file(design, "screens/pt-010.html", |t| format!("{t}\n<!-- WABS 스파이크 -->\n")))),
        ("예시 데이터에 내부 표기", Box::new(|design| edit_file(design, "assets/mock.js", |t| format!("{t}\n// GPT 로 만든 예시\n")))),
        ("그림에 내부 표기", Box::new(|design| {
            let dir = design.join("assets/figures");
            let name = fs::read_dir(&dir).unwrap().flatten().next().unwrap().file_name();
            edit_file(design, &format!("assets/figures/{}", name.to_string_lossy()), |t| t.replace("</svg>", "<text>LLM</text></svg>"));
        })),
        ("오류 상태에서 고정된 상태로 돌아감", Box::new(|design| {
            let name = fs::read_dir(design.join("screens")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| {
                let html = fs::read_to_string(design.join("screens").join(n)).unwrap();
                html.contains("Demo.autoState(") && html.contains("data-state-link=\"auto\"")
            }).min().expect("상태를 고르는 화면");
            edit_file(design, &format!("screens/{name}"), |t| t.replace("data-state-link=\"auto\"", "data-state-link=\"normal\""));
        })),
        ("번호 중복", model_change(|m| {
            let copy = m["functions"][0].clone();
            m["functions"].as_array_mut().unwrap().push(copy);
            let screen = m["planned"][0].clone();
            m["planned"].as_array_mut().unwrap().push(screen);
        })),
        ("예정 화면의 구분과 협의할 것", model_change(|m| {
            m["planned"][0]["status"] = json!("미정");
            m["planned"][1]["status"] = json!("보류");
            m["planned"][1].as_object_mut().unwrap().remove("ask");
            m["planned"][1]["app"] = json!("없는-앱");
        })),
        ("인터페이스의 서비스와 기능이 틀림", model_change(|m| {
            m["interfaces"][0]["service"] = json!("없는-서비스");
            m["interfaces"][1]["function"] = json!("FN-ZZ-99");
            m["interfaces"][2].as_object_mut().unwrap().remove("path");
        })),
        ("요구사항의 글과 근거가 비어 있음", model_change(|m| {
            m["requirements"][0]["text"] = json!("");
            m["requirements"][1].as_object_mut().unwrap().remove("source");
        })),
        ("쓰이지 않는 항목", model_change(|m| {
            m["requirements"].as_array_mut().unwrap().push(json!({ "id": "RQ-ZZ-01", "text": "쓰이지 않는 요구사항", "source": "시험" }));
            m["functions"].as_array_mut().unwrap().push(json!({ "id": "FN-ZZ-01", "name": "쓰이지 않는 기능", "actor": "시험", "requirements": ["RQ-ZZ-01"] }));
            m["rules"].as_array_mut().unwrap().push(json!({ "id": "RL-ZZ-01", "name": "쓰이지 않는 조건", "text": "어디에도 걸리지 않음", "status": "설계 기준" }));
            m["interfaces"].as_array_mut().unwrap().push(json!({ "id": "IF-ZZ-01", "name": "쓰이지 않는 인터페이스", "method": "GET", "path": "/zz", "service": "visit", "function": "FN-ZZ-01" }));
            m["actions"].as_array_mut().unwrap().push(json!({ "id": "ACT-ZZ-01", "label": "부르는 화면이 없는 동작", "trigger": "누름", "function": "FN-ZZ-01", "access": "시험", "steps": [{ "node": "browser", "text": "요청" }], "result": "없음" }));
        })),
        ("번호 없는 절", append_to_doc("06", "## 번호 없는 절\n\n글.")),
        ("닫지 않은 내부 메모", append_to_doc("07", ":::internal\n메모")),
        ("여는 줄 없는 닫는 줄과 섞인 표시", append_to_doc("09", ":::\n\n글 가운데 :::internal 표시")),
        ("화살표와 줄표와 꼬리표", append_to_doc("06", "가 -> 나\n\n다 → 라 — 마\n\n<b>굵게</b>")),
        ("없는 번호를 가리킴", append_to_doc("09", "조건 RL-ZZ-99 와 화면 UI-ZZ-999-01 참고. RL-AD-03 은 있음")),
        ("없는 결정 사항", append_to_doc("10", "결정 사항 999, 3 과 결정 사항 1 참고")),
        ("칸 수가 다른 표와 구분선 없는 표", append_to_doc("06", "| 가 | 나 |\n|---|---|\n| 1 |\n\n글\n\n| 다 | 라 |\n| 1 | 2 |")),
        ("없는 그림과 형식이 틀린 그림", append_to_doc("06", "![없는 그림](figures/none.svg)\n\n![형식이 틀림](none.svg)")),
        ("뽑는 문서가 아닌 글의 @표", append_to_doc("06", "@표 *")),
        ("글에 내부 표기", append_to_doc("01", "WABS 가 선투입한 내용\n\n:::internal\nClaude 메모는 괜찮음\n:::")),
        ("절 번호 중복", append_to_doc("07", "## 1. 다시 나온 번호\n\n글.")),
        ("놓이지 않은 표", Box::new(|design| {
            let file = doc_file(design, "04");
            edit_file(design, &file, |t| t.lines().filter(|l| !l.trim().starts_with("@표")).collect::<Vec<_>>().join("\n"));
        })),
        ("없는 표 이름과 두 번 놓은 표", Box::new(|design| {
            let file = doc_file(design, "05");
            edit_file(design, &file, |t| format!("{t}\n@표 없는-이름\n\n@표 planned\n\n@표 planned\n"));
        })),
        ("뽑는 문서와 제목이 다른 글", Box::new(|design| {
            let file = doc_file(design, "08");
            edit_file(design, &file, |t| t.replacen("# ", "# 다른 이름 ", 1));
        })),
        ("계약 대응 표가 없는 글", Box::new(|design| {
            let file = doc_file(design, "06");
            edit_file(design, &file, |t| t.replace("계약 요건과의 대응", "다른 제목"));
        })),
        ("계약 대응 표의 빈칸", append_to_doc("10", "## 99. 계약 요건과의 대응\n\n| 계약 요건 | 이 문서의 위치 |\n|---|---|\n| 요건만 있음 | |")),
        ("프로세스에 놓이지 않은 기능", model_change(|m| {
            // 첫 요구사항을 구현하는 기능을 모든 단계에서 뺀다
            let requirement = m["requirements"][0]["id"].clone();
            let functions: Vec<Value> = m["functions"].as_array().unwrap().iter().filter(|f| f["requirements"].as_array().unwrap().contains(&requirement)).map(|f| f["id"].clone()).collect();
            for p in m["processes"].as_array_mut().unwrap() {
                for st in p["steps"].as_array_mut().unwrap() {
                    if let Some(list) = st.get_mut("functions").and_then(Value::as_array_mut) {
                        list.retain(|f| !functions.contains(f));
                    }
                }
            }
        })),
        ("문서 파일 이름과 번호 중복", Box::new(|design| {
            fs::write(design.join("docs/메모.md"), "# 메모\n\n## 1. 가\n\n글\n").unwrap();
            let file = doc_file(design, "06");
            fs::copy(design.join(&file), design.join("docs/06-사본.md")).unwrap();
        })),
        ("제목 없는 글과 절이 없는 글", Box::new(|design| {
            fs::write(design.join("docs/12-빈-문서.md"), "제목이 아님\n\n글만 있음\n").unwrap();
        })),
    ]
}

#[test]
#[ignore = "Node 와 이 저장소의 기존 도구가 필요하다"]
fn broken_copies_give_the_same_errors_as_the_old_tool() {
    let root = repo().expect("저장소");
    let scratch = std::env::temp_dir().join(format!("feedev-parity-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    copy_dir(&root.join("tools"), &scratch.join("tools"));
    copy_dir(&root.join("app"), &scratch.join("app"));
    let mut silent = Vec::new();
    for (name, mutate) in mutations() {
        let design = scratch.join("design");
        let _ = fs::remove_dir_all(&design);
        copy_dir(&root.join("design"), &design);
        mutate(&design);
        let (node, rust) = (node_errors(&scratch, "design"), rust_errors(&scratch, "design"));
        assert_eq!(rust, node, "\n== {name}\n기존 도구에만: {:#?}\n옮긴 도구에만: {:#?}", node.iter().filter(|e| !rust.contains(e)).collect::<Vec<_>>(), rust.iter().filter(|e| !node.contains(e)).collect::<Vec<_>>());
        if node.is_empty() {
            silent.push(name);
        }
        eprintln!("{name}: 오류 {}건 같음", node.len());
    }
    fs::remove_dir_all(&scratch).unwrap();
    // 오류가 나지 않아야 하는 것은 하나뿐이다. 나머지가 조용하면 바꾼 것이 먹히지 않은 것이다
    assert_eq!(silent, ["내부 메모 안의 표기는 괜찮음"]);
}

/// 기존 도구로 내보낸 폴더와 옮긴 도구가 만든 것을 파일 하나하나 맞춰 본다
fn compare_export(root: &Path, version: Option<&str>, internal: bool) -> usize {
    let scratch = std::env::temp_dir().join(format!("feedev-export-{}-{}-{internal}", std::process::id(), version.unwrap_or("work")));
    let _ = fs::remove_dir_all(&scratch);
    let mut cmd = Command::new("node");
    cmd.arg(root.join("tools/docs.mjs")).arg("--out").arg(&scratch);
    if let Some(v) = version {
        cmd.args(["--version", v]);
    }
    if internal {
        cmd.arg("--internal");
    }
    let out = cmd.output().expect("node 를 실행하지 못했습니다");
    let base = match version {
        Some(v) => root.join("versions").join(v),
        None => root.join("design"),
    };
    let ours = export::markdown(&base, internal);
    if !out.status.success() {
        // 기존 도구가 내보내지 않은 것은 옮긴 도구도 내보내지 않아야 한다
        assert!(ours.is_err(), "{version:?}: 기존 도구는 거절했는데 옮긴 도구는 내보냄\n{}", String::from_utf8_lossy(&out.stderr));
        return 0;
    }
    let ours = ours.unwrap_or_else(|e| panic!("{version:?}: 기존 도구는 내보냈는데 옮긴 도구는 거절함: {e}"));
    let mut theirs: Vec<String> = fs::read_dir(&scratch).unwrap().flatten().filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    theirs.sort();
    let mut names: Vec<&str> = ours.files.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    assert_eq!(names, theirs, "{version:?} 파일 목록");
    for f in &ours.files {
        let expected = fs::read_to_string(scratch.join(&f.name)).unwrap();
        assert!(f.text == expected, "{version:?} {} 의 내용이 다름\n{}", f.name, first_difference(&f.text, &expected));
    }
    let mut figures: Vec<String> = fs::read_dir(scratch.join("figures")).map(|d| d.flatten().map(|e| format!("figures/{}", e.file_name().to_string_lossy())).collect()).unwrap_or_default();
    figures.sort();
    let mut our_figures = ours.figures.clone();
    our_figures.sort();
    assert_eq!(our_figures, figures, "{version:?} 그림 목록");
    fs::remove_dir_all(&scratch).unwrap();
    ours.files.len()
}

fn first_difference(a: &str, b: &str) -> String {
    for (n, (x, y)) in a.lines().zip(b.lines()).enumerate() {
        if x != y {
            return format!("{}행\n  옮긴 도구: {x}\n  기존 도구: {y}", n + 1);
        }
    }
    format!("줄 수가 다름: {} / {}", a.lines().count(), b.lines().count())
}

#[test]
#[ignore = "Node 와 이 저장소의 기존 도구가 필요하다"]
fn exported_documents_match_the_old_tool() {
    let root = repo().expect("저장소");
    let mut files = compare_export(&root, None, false) + compare_export(&root, None, true);
    let versions = version::manifests(&root);
    for m in &versions {
        files += compare_export(&root, Some(&m.id), false);
    }
    files += compare_export(&root, Some(&versions.last().unwrap().id), true);
    eprintln!("내보낸 문서 {files}개가 기존 도구와 같음(작업본과 버전 {}개)", versions.len());
    assert!(files > 100);
}
