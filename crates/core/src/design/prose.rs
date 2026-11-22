//! 글로 쓰는 설계 문서(`design/docs/*.md`)를 읽는다. 기존 도구의 `app/prose-model.js`와 같은 규칙이다.
//! 검토 화면(브라우저)은 그 JS를 그대로 쓰고, 이 모듈은 검사와 내보내기가 같은 결과를 내는 데 쓴다.
//! 두 쪽이 어긋나지 않는지는 `tests/node_parity.rs`가 기존 도구와 맞춰 본다.
//!
//! 받는 글의 형식
//!   `# 문서 제목`                       첫 줄
//!   `## 1. 절 제목` · `### 1.1 소절 제목`   번호가 있어야 한다. 번호가 코멘트 대상의 번호가 된다
//!   문단 · 목록(`- ` 또는 `1. `) · 표(`|`로 시작) · 그림(`![설명](figures/파일.svg)`)
//!   `:::internal` … `:::`               내부 메모. 회의용 보기와 내보내기에서 빠진다
//!   `@표 이름`                          원본에서 뽑는 문서에 글을 붙일 때, 뽑은 표가 들어갈 자리

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

use crate::review::Target;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("정규식")
}

// JS의 \d 는 ASCII 숫자, \b 는 ASCII 낱말 경계다. 여기서도 같게 적는다([0-9], (?-u:\b)).
static INTERNAL_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*:::internal\s*$"));
static INTERNAL_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*:::\s*$"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^(#{2,3})\s+([0-9]+(?:\.[0-9]+)*)\.?\s+(.+?)\s*$"));
static FIGURE: LazyLock<Regex> = LazyLock::new(|| re(r"^!\[([^\]]*)\]\((figures/[A-Za-z0-9._-]+\.(?:svg|png))\)\s*$"));
static BULLET: LazyLock<Regex> = LazyLock::new(|| re(r"^(\s*)-\s+(.+)$"));
static ORDERED: LazyLock<Regex> = LazyLock::new(|| re(r"^(\s*)[0-9]+\.\s+(.+)$"));
static TABLE_RULE: LazyLock<Regex> = LazyLock::new(|| re(r"^\|(\s*:?-{3,}:?\s*\|)+\s*$"));
static SLOT: LazyLock<Regex> = LazyLock::new(|| re(r"^@표\s+(\S+)\s*$"));
static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"^#\s+(.+?)\s*$"));
static BLOCK_START: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(#|\||!\[)"));
static BOLD: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*([^*]+)\*\*"));
static CODE: LazyLock<Regex> = LazyLock::new(|| re(r"`([^`]+)`"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));
static PROSE_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{2})-[^/\\]+\.md$"));
/// 설계 원본의 번호(요구사항·기능·동작 조건·프로세스·인터페이스·화면)
pub static REF: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(?:RQ|FN|RL|PR|IF)-[A-Z]{2}-[0-9]{2}(?:-[0-9]{2})?(?-u:\b)|(?-u:\b)UI-[A-Z]{2}-[0-9]{3}(?:-[0-9]{2})?(?-u:\b)"));
/// '결정 사항 3' 또는 '결정 사항 3, 26'. 번호는 01 설계 개요 4.2 표의 첫 칸이다
pub static DECISION: LazyLock<Regex> = LazyLock::new(|| re(r"결정 사항 ([0-9]+(?:, ?[0-9]+)*)"));

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub target: Target,
    /// 표의 행이면 칸의 글. 문단·목록 항목처럼 코멘트 대상만 있는 것은 비어 있다
    pub cells: Vec<String>,
    /// 내부 메모(원본에서 뽑은 표의 행에만)
    pub internal: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub target: Target,
    pub text: String,
    pub depth: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Internal { text: String },
    P { target: Target, text: String },
    Figure { target: Target, alt: String, src: String },
    List { ordered: bool, items: Vec<Item> },
    /// `generated`: 원본에서 뽑은 표이면 그 절의 이름
    Table { columns: Vec<String>, rows: Vec<Row>, generated: Option<String>, plain: bool },
    Slot { name: String },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    pub id: String,
    /// 글 문서의 절 번호(`1`, `1.2`). 머리말은 `0`. 원본에서 뽑은 절에는 그 절의 이름이 들어간다
    pub number: String,
    pub level: u8,
    pub title: String,
    pub target: Option<Target>,
    pub blocks: Vec<Block>,
    /// 이 절에서 코멘트를 달 수 있는 대상(절 제목, 문단, 목록 항목, 그림, 표의 행)
    pub rows: Vec<Row>,
    // 원본에서 뽑은 문서의 절이 쓰는 칸
    pub note: String,
    pub columns: Vec<String>,
    pub screen: String,
    pub plain: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Doc {
    pub id: String,
    pub no: String,
    pub title: String,
    pub intro: String,
    /// 글 문서(또는 글과 합친 문서)
    pub prose: bool,
    /// 원본에서 뽑은 문서에 같은 번호의 글을 합친 문서
    pub hybrid: bool,
    /// 합친 문서에서 글 쪽 번호 앞머리(`D04`)
    pub prose_id: Option<String>,
    /// 다른 문서의 항목을 다시 보이는 문서(요구사항 추적표)
    pub derived: bool,
    pub sections: Vec<Section>,
    pub problems: Vec<String>,
}

/// 문서 파일 이름에서 번호를 읽는다. `01-설계-개요.md` → `01`
pub fn prose_no(file: &str) -> Option<&str> {
    PROSE_FILE.captures(file).map(|c| c.get(1).unwrap().as_str())
}

/// 내부 메모 묶음을 뺀 글. 닫는 줄이 없는 묶음은 문서 끝까지 뺀다(덜 빼는 쪽으로 틀리지 않게).
/// `keep_lines` 이면 뺀 줄을 빈 줄로 남겨 행 번호를 지킨다(검사용).
pub fn strip_internal_blocks(text: &str, keep_lines: bool) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut inside = false;
    for line in text.split('\n') {
        if inside || INTERNAL_OPEN.is_match(line) {
            inside = if inside { !INTERNAL_CLOSE.is_match(line) } else { true };
            if keep_lines {
                out.push("");
            }
            continue;
        }
        out.push(line);
    }
    let mut joined = out.join("\n");
    if !keep_lines {
        while joined.contains("\n\n\n") {
            joined = joined.replace("\n\n\n", "\n\n");
        }
    }
    joined
}

fn plain(text: &str) -> String {
    CODE.replace_all(&BOLD.replace_all(text, "$1"), "$1").into_owned()
}

/// 글의 앞부분만 딴다. 기존 도구와 길이를 같게 세려고 UTF-16 단위로 센다
fn excerpt(text: &str, max: usize) -> String {
    let flat = plain(text);
    let flat = SPACES.replace_all(&flat, " ");
    let t = flat.trim();
    let units: Vec<u16> = t.encode_utf16().collect();
    if units.len() > max { format!("{}…", String::from_utf16_lossy(&units[..max - 1])) } else { t.to_string() }
}

/// 표의 한 줄을 칸으로 나눈다. `\|` 는 칸을 나누지 않는 글자다
fn cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut out = Vec::new();
    let mut current = String::new();
    let mut prev = '\0';
    for ch in t.chars() {
        if ch == '|' && prev != '\\' {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
        prev = ch;
    }
    out.push(current);
    out.into_iter().map(|c| c.trim().replace("\\|", "|")).collect()
}

fn target(id: String, label: String, context: String) -> Target {
    Target { kind: "section".into(), id, label, screen: String::new(), state: String::new(), context }
}

fn starts_block(line: &str) -> bool {
    BLOCK_START.is_match(line) || SLOT.is_match(line.trim()) || INTERNAL_OPEN.is_match(line) || INTERNAL_CLOSE.is_match(line) || BULLET.is_match(line) || ORDERED.is_match(line)
}

/// 글 문서 하나를 읽는다. 형식 오류는 `problems` 에 담긴다
pub fn parse_prose(text: &str, no: &str) -> Doc {
    let doc_id = format!("D{no}");
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut problems: Vec<String> = Vec::new();
    let title = lines.first().and_then(|l| TITLE.captures(l)).map(|c| c[1].to_string()).unwrap_or_default();
    if title.is_empty() {
        problems.push("첫 줄이 문서 제목(# 제목)이 아님".into());
    }
    // 내부 메모 표시는 한 줄에 그것만 적는다. 글 중간에 섞인 표시는 묶음으로 읽히지 않아 내부 메모가 그대로 나간다.
    for (n, line) in lines.iter().enumerate() {
        if line.contains(":::") && !INTERNAL_OPEN.is_match(line) && !INTERNAL_CLOSE.is_match(line) {
            problems.push(format!("{}행: 내부 메모 표시(:::internal, :::)는 한 줄에 그것만 적어야 함", n + 1));
        }
    }
    let doc_label = format!("{no} {title}");

    let mut sections: Vec<Section> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut block_no = 0usize;
    let mut open = |sections: &mut Vec<Section>, problems: &mut Vec<String>, number: &str, level: u8, heading: String| {
        let id = format!("{doc_id}-{number}");
        if !seen.insert(id.clone()) {
            problems.push(format!("절 번호 중복: {number}"));
        }
        let t = target(id.clone(), if heading.is_empty() { doc_label.clone() } else { heading.clone() }, doc_label.clone());
        let rows = if number != "0" { vec![Row { target: t.clone(), cells: vec![], internal: String::new() }] } else { vec![] };
        sections.push(Section { id, number: number.into(), level, title: heading, target: Some(t), rows, ..Default::default() });
    };
    open(&mut sections, &mut problems, "0", 1, String::new());

    fn context(section: &Section, doc_label: &str) -> String {
        if section.title.is_empty() { doc_label.to_string() } else { format!("{doc_label} · {}", section.title) }
    }
    fn add(section: &mut Section, block: Block, targets: Vec<Target>) {
        section.blocks.push(block);
        section.rows.extend(targets.into_iter().map(|t| Row { target: t, cells: vec![], internal: String::new() }));
    }

    let mut i = 1usize;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if INTERNAL_OPEN.is_match(line) {
            let mut body: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() && !INTERNAL_CLOSE.is_match(lines[i]) {
                body.push(lines[i]);
                i += 1;
            }
            if i >= lines.len() {
                problems.push("닫지 않은 내부 메모 묶음(:::internal)".into());
            }
            i += 1;
            add(sections.last_mut().unwrap(), Block::Internal { text: body.join("\n").trim().to_string() }, vec![]);
            continue;
        }
        if let Some(h) = HEADING.captures(line) {
            block_no = 0;
            let level = h[1].len() as u8;
            let heading = format!("{}{} {}", &h[2], if level == 2 { "." } else { "" }, &h[3]);
            open(&mut sections, &mut problems, &h[2], level, heading);
            i += 1;
            continue;
        }
        if line.starts_with('#') {
            problems.push(format!("{}행: 절 제목에는 번호가 필요함(## 1. 제목, ### 1.1 제목)", i + 1));
            i += 1;
            continue;
        }
        let section = sections.last_mut().unwrap();
        let mut next_id = |section: &Section| {
            block_no += 1;
            format!("{}-b{block_no}", section.id)
        };
        if let Some(f) = FIGURE.captures(line) {
            let t = target(next_id(section), format!("그림: {}", &f[1]), context(section, &doc_label));
            add(section, Block::Figure { target: t.clone(), alt: f[1].to_string(), src: f[2].to_string() }, vec![t]);
            i += 1;
            continue;
        }
        if line.starts_with("![") {
            problems.push(format!("{}행: 그림은 ![설명](figures/파일.svg) 형식이어야 함", i + 1));
            i += 1;
            continue;
        }
        if line.trim().starts_with('|') {
            let mut rows: Vec<&str> = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(lines[i]);
                i += 1;
            }
            if rows.len() < 2 || !TABLE_RULE.is_match(rows[1].trim()) {
                problems.push(format!("{i}행: 표의 둘째 줄은 구분선(|---|---|)이어야 함"));
                continue;
            }
            let id = next_id(section);
            let columns = cells(rows[0]);
            let ctx = context(section, &doc_label);
            let mut body: Vec<Row> = Vec::new();
            for (n, row) in rows[2..].iter().enumerate() {
                let c = cells(row);
                if c.len() != columns.len() {
                    problems.push(format!("{}의 표 {}행: 칸 수가 제목 줄과 다름", if section.title.is_empty() { "머리말" } else { &section.title }, n + 1));
                }
                let label = excerpt(&c.iter().take(2).cloned().collect::<Vec<_>>().join(" · "), 80);
                body.push(Row { target: target(format!("{id}-r{}", n + 1), label, ctx.clone()), cells: c, internal: String::new() });
            }
            let targets = body.iter().map(|r| r.target.clone()).collect();
            add(section, Block::Table { columns, rows: body, generated: None, plain: false }, targets);
            continue;
        }
        if let Some(slot) = SLOT.captures(line.trim()) {
            add(section, Block::Slot { name: slot[1].to_string() }, vec![]);
            i += 1;
            continue;
        }
        if BULLET.is_match(line) || ORDERED.is_match(line) {
            let ordered = ORDERED.is_match(line);
            let id = next_id(section);
            let ctx = context(section, &doc_label);
            let mut items: Vec<Item> = Vec::new();
            while i < lines.len() && (BULLET.is_match(lines[i]) || ORDERED.is_match(lines[i])) {
                let m = BULLET.captures(lines[i]).or_else(|| ORDERED.captures(lines[i])).unwrap();
                // 들여쓰기는 UTF-16 단위로 두 칸 이상이면 한 단계 안쪽이다(빈칸은 한 단위씩이다)
                let depth = if m[1].encode_utf16().count() >= 2 { 1 } else { 0 };
                items.push(Item { target: target(format!("{id}-i{}", items.len() + 1), excerpt(&m[2], 60), ctx.clone()), text: m[2].to_string(), depth });
                i += 1;
            }
            let targets = items.iter().map(|it| it.target.clone()).collect();
            add(section, Block::List { ordered, items }, targets);
            continue;
        }
        if INTERNAL_CLOSE.is_match(line) {
            problems.push(format!("{}행: 여는 줄(:::internal)이 없는 내부 메모 닫는 줄", i + 1));
            i += 1;
            continue;
        }
        // 여기까지 온 줄은 문단의 첫 줄이다. 첫 줄은 반드시 읽고 넘어간다(같은 줄에서 멈춰 있지 않게).
        let mut para: Vec<&str> = vec![lines[i].trim()];
        i += 1;
        while i < lines.len() && !lines[i].trim().is_empty() && !starts_block(lines[i]) {
            para.push(lines[i].trim());
            i += 1;
        }
        let body = para.join(" ");
        let t = target(next_id(section), excerpt(&body, 60), context(section, &doc_label));
        add(section, Block::P { target: t.clone(), text: body }, vec![t]);
    }

    sections.retain(|s| s.number != "0" || !s.blocks.is_empty());
    Doc { id: doc_id, no: no.into(), title, prose: true, sections, problems, ..Default::default() }
}

/// 01 설계 개요의 결정 사항 표(4.2)에서 번호가 있는 행의 첫 칸
pub fn decision_numbers(doc: &Doc) -> HashSet<String> {
    let rows = doc.sections.iter().find(|s| s.number == "4.2").and_then(|s| {
        s.blocks.iter().find_map(|b| match b {
            Block::Table { rows, .. } => Some(rows),
            _ => None,
        })
    });
    rows.map(|rows| rows.iter().filter_map(|r| r.cells.first()).filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit())).cloned().collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# 설계 개요\n\n머리말 문단.\n\n## 1. 범위\n\n첫 줄\n둘째 줄\n\n- 하나\n  - 안쪽\n- 둘\n\n### 1.1 표\n\n| 번호 | 내용 |\n|---|---|\n| 1 | 값 \\| 막대 |\n| 2 | 둘 |\n\n:::internal\n내부\n:::\n\n![구성도](figures/system.svg)\n";

    #[test]
    fn reads_sections_blocks_and_targets() {
        let doc = parse_prose(SAMPLE, "01");
        assert!(doc.problems.is_empty(), "{:?}", doc.problems);
        assert_eq!((doc.id.as_str(), doc.title.as_str()), ("D01", "설계 개요"));
        let numbers: Vec<&str> = doc.sections.iter().map(|s| s.number.as_str()).collect();
        assert_eq!(numbers, ["0", "1", "1.1"]);
        assert_eq!(doc.sections[1].title, "1. 범위");
        assert_eq!(doc.sections[2].title, "1.1 표");
        // 절 제목, 문단, 목록 항목 셋
        let ids: Vec<&str> = doc.sections[1].rows.iter().map(|r| r.target.id.as_str()).collect();
        assert_eq!(ids, ["D01-1", "D01-1-b1", "D01-1-b2-i1", "D01-1-b2-i2", "D01-1-b2-i3"]);
        let Block::P { text, .. } = &doc.sections[1].blocks[0] else { panic!() };
        assert_eq!(text, "첫 줄 둘째 줄");
        let Block::List { items, ordered } = &doc.sections[1].blocks[1] else { panic!() };
        assert_eq!((items.len(), *ordered, items[1].depth), (3, false, 1));
        let Block::Table { columns, rows, .. } = &doc.sections[2].blocks[0] else { panic!() };
        assert_eq!(columns, &["번호", "내용"]);
        assert_eq!(rows[0].cells, ["1", "값 | 막대"]);
        assert_eq!(rows[1].target.id, "D01-1.1-b1-r2");
        assert!(matches!(doc.sections[2].blocks[1], Block::Internal { .. }));
        let Block::Figure { src, target, .. } = &doc.sections[2].blocks[2] else { panic!() };
        assert_eq!((src.as_str(), target.id.as_str()), ("figures/system.svg", "D01-1.1-b2"));
    }

    #[test]
    fn reports_format_problems() {
        let doc = parse_prose("제목 없음\n## 절\n:::internal\n닫지 않음", "06");
        assert!(doc.problems.iter().any(|p| p.contains("문서 제목")));
        assert!(doc.problems.iter().any(|p| p.contains("절 제목에는 번호")));
        assert!(doc.problems.iter().any(|p| p.contains("닫지 않은 내부 메모")));
        let doc = parse_prose("# 제목\n## 1. 가\n글 :::internal 섞임\n## 1. 나\n| a | b |\n값\n", "06");
        assert!(doc.problems.iter().any(|p| p.starts_with("3행: 내부 메모 표시")));
        assert!(doc.problems.iter().any(|p| p == "절 번호 중복: 1"));
        assert!(doc.problems.iter().any(|p| p.contains("표의 둘째 줄")));
    }

    #[test]
    fn strips_internal_blocks_like_the_old_tool() {
        assert_eq!(strip_internal_blocks("a\n:::internal\n비밀\n:::\nb", false), "a\nb");
        assert_eq!(strip_internal_blocks("a\n  :::internal\n비밀\n:::\nb", true), "a\n\n\n\nb");
        assert_eq!(strip_internal_blocks("a\n:::internal\n비밀\nb", false), "a");
    }

    #[test]
    fn reference_patterns_use_ascii_word_boundaries() {
        let found: Vec<&str> = REF.find_iter("조건 RL-AD-03을 따르고 UI-AD-410-02와 XRL-AD-03, RL-AD-031 은 아님").map(|m| m.as_str()).collect();
        assert_eq!(found, ["RL-AD-03", "UI-AD-410-02"]);
        let d: Vec<String> = DECISION.captures_iter("결정 사항 3, 26 과 결정 사항 7").map(|c| c[1].to_string()).collect();
        assert_eq!(d, ["3, 26", "7"]);
        assert_eq!(prose_no("01-설계-개요.md"), Some("01"));
        assert_eq!(prose_no("개요.md"), None);
    }
}
