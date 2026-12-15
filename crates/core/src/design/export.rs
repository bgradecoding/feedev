//! 설계 문서를 Markdown 파일 묶음으로 내보낸다. 기존 도구의 `tools/docs.mjs --out` 과 같은 내용이다.
//!   - 설계 원본에서 뽑는 5종, 글로 쓴 문서(내부 메모 묶음을 뺀 글 그대로), 요구사항 추적표(글 문서가 있을 때)
//!   - 문서가 쓰는 그림은 `figures/` 로 함께 내보낸다
//!
//! 기본은 회의용이다: 원본의 `internal` 키와 글의 내부 메모 묶음을 빼고 만든다.
//! 내보낼 글에 내부 표기가 남아 있으면 아무것도 내보내지 않는다.

use std::{collections::HashMap, fs, path::Path};

use serde::Serialize;
use serde_json::Value;

use super::{
    check, docs,
    prose::{self, Block, Doc},
};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ExportedFile {
    pub name: String,
    pub text: String,
    /// 문서 목록에 보이는 크기(`12절`, `39항목`)
    pub size: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Exported {
    pub files: Vec<ExportedFile>,
    /// 문서가 쓰는 그림. `assets/` 아래의 경로(`figures/system.svg`)
    pub figures: Vec<String>,
}

fn file_name(doc: &Doc) -> String {
    let safe_title: String = doc
        .title
        .chars()
        .map(|c| match c {
            ' ' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            _ => c,
        })
        .collect();
    let clean = safe_title.replace("..", "-");
    format!("{}-{clean}.md", doc.no)
}

/// 설계 폴더(`design/` 또는 `versions/<버전>/`)의 문서를 Markdown 으로 만든다. `internal` 이면 내부 메모를 붙인다(밖으로 내보내지 않는다)
pub fn markdown(base: &Path, internal: bool) -> Result<Exported, String> {
    let raw: Value = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| format!("원본을 읽지 못했습니다: {e}")))?;
    // 회의용은 내부 메모와 함께, 예전 초안이 보이는 칸에 남긴 기존 코드 경로도 뺀다(회의용 보기와 같은 원본)
    let model = if internal { raw } else { check::strip_legacy_paths(check::strip_internal(&raw)) };
    let model_docs = docs::build_docs(&model);

    // 글 문서를 읽는다. 원본에서 뽑는 문서와 번호가 같은 글은 그 문서에 합쳐진다(글의 '@표' 자리에 뽑은 표가 들어간다)
    let mut names: Vec<String> = fs::read_dir(base.join("docs")).map(|entries| entries.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|f| prose::prose_no(f).is_some()).collect()).unwrap_or_default();
    names.sort();
    let mut prose_docs: Vec<Doc> = Vec::new();
    let mut prose_text: HashMap<String, String> = HashMap::new();
    for file in names {
        let no = prose::prose_no(&file).expect("번호");
        let text = fs::read_to_string(base.join("docs").join(&file)).map_err(|e| format!("docs/{file} 을 읽지 못했습니다: {e}"))?;
        let kept = if internal { text } else { prose::strip_internal_blocks(&text, false) };
        let doc = prose::parse_prose(&kept, no);
        if !doc.problems.is_empty() {
            return Err(format!("docs/{file} 의 형식이 맞지 않아 내보내지 않았습니다(검사로 확인):\n{}", doc.problems.join("\n")));
        }
        prose_text.insert(doc.no.clone(), if kept.ends_with('\n') { kept } else { format!("{kept}\n") });
        prose_docs.push(doc);
    }

    let mut out = Exported::default();
    let mut numbered: Vec<(String, ExportedFile)> = Vec::new();
    for doc in docs::compose_docs(model_docs.clone(), &prose_docs) {
        if !doc.problems.is_empty() {
            return Err(format!("{} {} 의 글과 뽑은 표가 맞지 않아 내보내지 않았습니다(검사로 확인):\n{}", doc.no, doc.title, doc.problems.join("\n")));
        }
        let text = if doc.hybrid {
            docs::hybrid_to_markdown(&prose_text[&doc.no], model_docs.iter().find(|d| d.no == doc.no).expect("뽑은 문서"), internal)
        } else if doc.prose {
            prose_text[&doc.no].clone()
        } else {
            docs::doc_to_markdown(&doc, internal)
        };
        for section in &doc.sections {
            for block in &section.blocks {
                if let Block::Figure { src, .. } = block
                    && !out.figures.contains(src) {
                        out.figures.push(src.clone());
                    }
            }
        }
        numbered.push((doc.no.clone(), ExportedFile { name: file_name(&doc), text, size: docs::size_label(&doc) }));
    }
    // 요구사항 추적표는 위에서 읽은 문서들로 만든다(내부 메모를 뺀 글에서 읽었으므로 회의용에는 내부 메모가 없다)
    if !prose_docs.is_empty() {
        let trace = docs::build_trace(&model, &prose_docs);
        numbered.push((trace.no.clone(), ExportedFile { name: file_name(&trace), text: docs::doc_to_markdown(&trace, internal), size: docs::size_label(&trace) }));
    }
    numbered.sort_by(|a, b| a.0.cmp(&b.0));
    out.files = numbered.into_iter().map(|(_, f)| f).collect();

    if !internal {
        let policy = check::CheckPolicy::load(base);
        if !policy.config_errors.is_empty() {
            return Err(policy.config_errors.join("\n"));
        }
        let hits: Vec<String> = out.files.iter().flat_map(|f| f.text.split('\n').enumerate().filter_map(|(n, line)| policy.export_leak_in(line).map(|hit| format!("{} {}행: {hit}", f.name, n + 1)))).collect();
        if !hits.is_empty() {
            return Err(format!("내부 표기가 남아 있어 내보내지 않았습니다:\n{}", hits.iter().take(20).cloned().collect::<Vec<_>>().join("\n")));
        }
    }
    Ok(out)
}

/// 만든 문서를 폴더에 쓴다. 그림은 `figures/` 로 함께 복사한다. 쓴 파일의 수를 돌려준다
pub fn write_to(base: &Path, exported: &Exported, out: &Path) -> std::io::Result<usize> {
    fs::create_dir_all(out)?;
    for f in &exported.files {
        fs::write(out.join(&f.name), &f.text)?;
    }
    for src in &exported.figures {
        let target = out.join(src);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(base.join("assets").join(src), target)?;
    }
    Ok(exported.files.len() + exported.figures.len())
}
