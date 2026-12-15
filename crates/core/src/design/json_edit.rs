//! 사람이 서식을 맞춘 JSON 글(설계 원본 `model.json`)을 고칠 때, 값이 바뀐 자리의 글자만 바꾸고 나머지는 그대로 두는 도구.
//!
//! - 원본을 바이트 자리가 붙은 나무로 읽고, 옛 값과 새 값을 나란히 내려가며 값이 바뀐 자리만 다시 쓴다.
//! - 바뀌지 않은 값은 원래 글자를 그대로 옮긴다(공백, 이스케이프, 수 표기 포함).
//! - 새로 쓰는 값은 둘레 서식(한 줄/펼침, 콜론·쉼표 뒤 공백, 괄호 안쪽 여백, 들여쓰기, 줄바꿈 글자)을 따른다.
//! - 마지막에 결과를 다시 읽어 바라는 값과 같은지 본다. 다르면 오류를 돌려준다(틀린 글을 돌려주지 않음).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::{Map, Value};

/// 나무를 내려가는 깊이 한도. serde_json 이 읽는 한도(128)보다 넉넉하고 스택은 넘치지 않는 값.
const MAX_DEPTH: usize = 512;
/// 펼쳐 쓰는 값 안에서 컨테이너를 한 줄로 둘 최대 글자 수.
const ONE_LINE_WIDTH: usize = 120;
/// 배열 원소 맞추기(LCS) 표의 최대 칸 수. 넘으면 앞뒤 같은 부분만 떼고 자리 순으로 짝짓는다.
const LCS_CELLS: usize = 1_000_000;

/// `original`(JSON 글)이 `updated` 값을 나타내도록, 값이 바뀐 자리의 글자만 바꾼 새 글을 돌려준다.
///
/// - 바뀌지 않은 값의 글자와 파일 앞뒤 공백·마지막 줄바꿈은 그대로 둔다.
/// - 새로 쓰는 값은 둘레 서식을 따른다. 한 줄로 쓴 항목은 고친 뒤에도 한 줄이다.
/// - 원본이 잘못된 JSON 이면 `Err`.
/// - 한 객체에 같은 키가 두 번 있는 원본(serde_json 은 뒤의 값을 씀): 그 객체를 고치거나 그 객체가 든 값을
///   통째로 다시 써야 하면 `Err`. 다른 자리를 고칠 때는 그 객체의 글자를 그대로 둔다. 같은 배열 안에서 자리만 옮기면
///   원래 글자를 그대로 옮기고, 다른 자리(다른 배열)로 옮겨 새로 써야 하면 `Err`(앞의 같은 키 글자가 지워지므로).
///   지우기만 하면 받는다(그 객체와 값이 같은 객체가 다른 곳에 원래부터 있어도).
/// - 결과를 다시 읽은 값이 `updated` 와 다르면 `Err`(틀린 글로 `Ok` 를 돌려주지 않음).
/// - 값의 같음은 serde_json 비교를 따른다. 키 순서만 다른 객체는 같은 값으로 보고 원래 글자를 둔다.
/// - 남은 키의 순서가 뒤바뀐 객체는 그 객체를 통째로 다시 쓴다. 키를 지울 때는 순서를 지키는
///   `Map::shift_remove` 를 쓴다(`Map::remove` 는 `swap_remove` 라 마지막 키가 지운 자리로 옮겨 감).
pub fn patch_preserving_format(original: &str, updated: &Value) -> Result<String, String> {
    let old: Value = serde_json::from_str(original).map_err(|e| format!("원본 JSON 을 읽지 못했습니다: {e}"))?;
    let (root, dups) = Parser::parse(original)?;
    let ctx = Ctx::new(original, &root, dups, &old);
    let mut out = String::with_capacity(original.len() + 1024);
    out.push_str(&original[..root.start]);
    ctx.render(&root, &old, updated, None, &mut out, 0)?;
    out.push_str(&original[root.end..]);
    let back: Value = serde_json::from_str(&out).map_err(|e| format!("고친 글을 다시 읽지 못했습니다(내부 오류): {e}"))?;
    if back != *updated {
        return Err("고친 글을 다시 읽은 값이 바라는 값과 다릅니다(내부 오류)".into());
    }
    ctx.duplicate_keys_survive()?;
    Ok(out)
}

// ---------------------------------------------------------------- 원본 읽기

/// 원본에서 읽은 값 하나. `[start, end)` 는 바이트 자리.
struct Node {
    start: usize,
    end: usize,
    kind: Kind,
}

enum Kind {
    /// 문자열·수·참거짓·null.
    Scalar,
    Object(Vec<Member>),
    Array(Vec<Node>),
}

/// 객체 멤버. 키 자리는 여는 따옴표부터 닫는 따옴표 뒤까지.
struct Member {
    key: String,
    key_start: usize,
    key_end: usize,
    value: Node,
}

/// 값의 종류. 같은 종류 형제를 찾을 때 쓴다.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tag {
    Scalar,
    Object,
    Array,
}

impl Tag {
    fn of(v: &Value) -> Tag {
        match v {
            Value::Object(_) => Tag::Object,
            Value::Array(_) => Tag::Array,
            _ => Tag::Scalar,
        }
    }
}

impl Node {
    fn tag(&self) -> Tag {
        match self.kind {
            Kind::Scalar => Tag::Scalar,
            Kind::Object(_) => Tag::Object,
            Kind::Array(_) => Tag::Array,
        }
    }

    /// 자식 수(스칼라는 0).
    fn len(&self) -> usize {
        match &self.kind {
            Kind::Scalar => 0,
            Kind::Object(ms) => ms.len(),
            Kind::Array(es) => es.len(),
        }
    }

    /// i 번째 자식 값. 스칼라에는 부르지 않는다.
    fn child(&self, i: usize) -> &Node {
        match &self.kind {
            Kind::Object(ms) => &ms[i].value,
            Kind::Array(es) => &es[i],
            Kind::Scalar => self,
        }
    }

    /// i 번째 자식이 차지하는 자리. 객체 멤버는 키부터 값 끝까지.
    fn child_span(&self, i: usize) -> (usize, usize) {
        match &self.kind {
            Kind::Object(ms) => (ms[i].key_start, ms[i].value.end),
            Kind::Array(es) => (es[i].start, es[i].end),
            Kind::Scalar => (self.start, self.end),
        }
    }

    fn children(&self) -> impl Iterator<Item = &Node> + '_ {
        (0..self.len()).map(move |i| self.child(i))
    }
}

/// 같은 키가 든 객체 하나와 그 옛 값(serde_json 이 읽은 값). 고치는 동안 원래 글자를 옮겼는지, 그 값을 새로 썼는지 따라간다
struct DupObject {
    start: usize,
    value: Value,
    /// 원래 글자를 그대로 옮겼다(제자리, 또는 같은 배열 안에서 옮긴 자리)
    kept: Cell<bool>,
    /// 이번에 새로 쓴 값 가운데 이 객체의 옛 값과 같은 값이 있다(다른 자리로 옮겨 새로 썼을 수 있다)
    rewritten: Cell<bool>,
}

/// 한 객체 안에서 앞서 나온 키와 같은 키(serde_json 은 뒤의 값을 씀).
struct Dup {
    /// 그 객체의 시작 자리.
    object: usize,
    /// 뒤에 나온 키 글자 자리(따옴표 포함).
    key_start: usize,
    key_end: usize,
}

/// 바이트 자리가 붙은 나무로 읽는 JSON 읽개.
struct Parser<'a> {
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    dups: Vec<Dup>,
}

impl<'a> Parser<'a> {
    /// 나무와 같은 키 목록(객체 시작 자리 순)을 돌려준다.
    fn parse(src: &'a str) -> Result<(Node, Vec<Dup>), String> {
        let mut p = Parser { src, b: src.as_bytes(), pos: 0, dups: Vec::new() };
        p.ws();
        let root = p.value(0)?;
        p.ws();
        if p.pos != p.b.len() {
            return Err(p.err("값 뒤에 남은 글자가 있습니다"));
        }
        p.dups.sort_by_key(|d| (d.object, d.key_start));
        Ok((root, p.dups))
    }

    fn err(&self, msg: &str) -> String {
        format!("{msg}({})", line_col(self.b, self.pos))
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, String> {
        if depth > MAX_DEPTH {
            return Err(self.err("중첩이 너무 깊습니다"));
        }
        let start = self.pos;
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => {
                self.string(None)?;
                Ok(Node { start, end: self.pos, kind: Kind::Scalar })
            }
            Some(b'-' | b'0'..=b'9') => {
                self.number()?;
                Ok(Node { start, end: self.pos, kind: Kind::Scalar })
            }
            Some(b't') => self.literal("true"),
            Some(b'f') => self.literal("false"),
            Some(b'n') => self.literal("null"),
            _ => Err(self.err("값이 와야 할 자리입니다")),
        }
    }

    fn literal(&mut self, word: &str) -> Result<Node, String> {
        let start = self.pos;
        if !self.b[self.pos..].starts_with(word.as_bytes()) {
            return Err(self.err("true, false, null 가운데 하나가 와야 합니다"));
        }
        self.pos += word.len();
        Ok(Node { start, end: self.pos, kind: Kind::Scalar })
    }

    fn digits(&mut self) -> Result<(), String> {
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.err("숫자가 와야 합니다"));
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<(), String> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => self.digits()?,
            _ => return Err(self.err("수를 읽지 못했습니다")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        Ok(())
    }

    /// 따옴표 글자를 읽는다. `out` 이 있으면 이스케이프를 푼 글자를 담는다.
    fn string(&mut self, mut out: Option<&mut String>) -> Result<(), String> {
        self.pos += 1;
        let mut run = self.pos;
        loop {
            match self.peek() {
                None => return Err(self.err("문자열이 닫히지 않았습니다")),
                Some(b'"') => {
                    if let Some(o) = out.as_mut() {
                        o.push_str(&self.src[run..self.pos]);
                    }
                    self.pos += 1;
                    return Ok(());
                }
                Some(b'\\') => {
                    if let Some(o) = out.as_mut() {
                        o.push_str(&self.src[run..self.pos]);
                    }
                    self.pos += 1;
                    let ch = self.escape()?;
                    if let Some(o) = out.as_mut() {
                        o.push(ch);
                    }
                    run = self.pos;
                }
                Some(0x00..=0x1f) => return Err(self.err("문자열 안에 제어 문자가 있습니다")),
                Some(_) => self.pos += 1,
            }
        }
    }

    /// 역빗금 뒤 글자를 풀어 한 글자로 돌려준다.
    fn escape(&mut self) -> Result<char, String> {
        let c = self.peek().ok_or_else(|| self.err("이스케이프가 끝나지 않았습니다"))?;
        self.pos += 1;
        Ok(match c {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let hi = self.hex4()?;
                let code = if (0xD800..0xDC00).contains(&hi) {
                    if self.b.get(self.pos..self.pos + 2) != Some(b"\\u".as_slice()) {
                        return Err(self.err("짝이 없는 서로게이트입니다"));
                    }
                    self.pos += 2;
                    let lo = self.hex4()?;
                    if !(0xDC00..0xE000).contains(&lo) {
                        return Err(self.err("서로게이트 쌍이 맞지 않습니다"));
                    }
                    0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                } else if (0xDC00..0xE000).contains(&hi) {
                    return Err(self.err("짝이 없는 서로게이트입니다"));
                } else {
                    hi
                };
                char::from_u32(code).ok_or_else(|| self.err("잘못된 \\u 이스케이프입니다"))?
            }
            _ => return Err(self.err("잘못된 이스케이프입니다")),
        })
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self.b.get(self.pos..self.pos + 4).ok_or_else(|| self.err("\\u 뒤에 16진수 네 자리가 와야 합니다"))?;
        let mut code = 0;
        for &d in digits {
            let v = char::from(d).to_digit(16).ok_or_else(|| self.err("\\u 뒤에 16진수 네 자리가 와야 합니다"))?;
            code = code * 16 + v;
        }
        self.pos += 4;
        Ok(code)
    }

    fn object(&mut self, depth: usize) -> Result<Node, String> {
        let start = self.pos;
        self.pos += 1;
        let mut members = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Node { start, end: self.pos, kind: Kind::Object(members) });
        }
        loop {
            if self.peek() != Some(b'"') {
                return Err(self.err("객체 키(따옴표 글자)가 와야 합니다"));
            }
            let key_start = self.pos;
            let mut key = String::new();
            self.string(Some(&mut key))?;
            let key_end = self.pos;
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.err("':' 가 와야 합니다"));
            }
            self.pos += 1;
            self.ws();
            let value = self.value(depth + 1)?;
            members.push(Member { key, key_start, key_end, value });
            self.ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.ws();
                }
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("',' 또는 '}' 가 와야 합니다")),
            }
        }
        let mut seen = HashSet::with_capacity(members.len());
        for m in &members {
            if !seen.insert(m.key.as_str()) {
                self.dups.push(Dup { object: start, key_start: m.key_start, key_end: m.key_end });
            }
        }
        Ok(Node { start, end: self.pos, kind: Kind::Object(members) })
    }

    fn array(&mut self, depth: usize) -> Result<Node, String> {
        let start = self.pos;
        self.pos += 1;
        let mut elems = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Node { start, end: self.pos, kind: Kind::Array(elems) });
        }
        loop {
            elems.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.ws();
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("',' 또는 ']' 가 와야 합니다")),
            }
        }
        Ok(Node { start, end: self.pos, kind: Kind::Array(elems) })
    }
}

/// 바이트 자리를 "N번째 줄 M번째 칸"으로 바꾼다(칸은 글자 단위).
fn line_col(b: &[u8], pos: usize) -> String {
    let before = &b[..pos.min(b.len())];
    let line = before.iter().filter(|&&c| c == b'\n').count() + 1;
    let line_start = before.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
    let col = before[line_start..].iter().filter(|&&c| c & 0xC0 != 0x80).count() + 1;
    format!("{line}번째 줄 {col}번째 칸")
}

// ---------------------------------------------------------------- 서식 살피기

/// 둘레 글에서 찾은 서식. 아직 찾지 못한 칸은 `None`.
#[derive(Clone, Copy, Default)]
struct Probe {
    /// 한 줄 객체의 콜론 뒤 공백 유무.
    colon: Option<bool>,
    /// 한 줄 컨테이너의 쉼표 뒤 공백 유무.
    comma: Option<bool>,
    /// 한 줄 객체의 안쪽 여백("{ " " }") 유무.
    obj_pad: Option<bool>,
    /// 한 줄 배열의 안쪽 여백("[ " " ]") 유무.
    arr_pad: Option<bool>,
    /// 여러 줄 객체의 콜론 뒤 공백 유무(펼쳐 쓸 때 씀).
    wide_colon: Option<bool>,
}

impl Probe {
    fn complete(&self) -> bool {
        self.colon.is_some() && self.comma.is_some() && self.obj_pad.is_some() && self.arr_pad.is_some() && self.wide_colon.is_some()
    }

    /// 아직 모르는 칸만 `o` 에서 채운다.
    fn fill(&mut self, o: &Probe) {
        self.colon = self.colon.or(o.colon);
        self.comma = self.comma.or(o.comma);
        self.obj_pad = self.obj_pad.or(o.obj_pad);
        self.arr_pad = self.arr_pad.or(o.arr_pad);
        self.wide_colon = self.wide_colon.or(o.wide_colon);
    }
}

/// 새로 쓰는 값의 서식. 찾지 못한 칸은 기본(": ", ", ", 여백 없음).
#[derive(Clone, Copy)]
struct Style {
    colon: &'static str,
    comma: &'static str,
    obj_pad: bool,
    arr_pad: bool,
    wide_colon: &'static str,
}

impl Style {
    fn from_probe(p: &Probe) -> Style {
        let colon = |spaced: Option<bool>| if spaced.unwrap_or(true) { ": " } else { ":" };
        Style {
            colon: colon(p.colon),
            comma: if p.comma.unwrap_or(true) { ", " } else { "," },
            obj_pad: p.obj_pad.unwrap_or(false),
            arr_pad: p.arr_pad.unwrap_or(false),
            wide_colon: colon(p.wide_colon),
        }
    }
}

impl Default for Style {
    fn default() -> Self {
        Style::from_probe(&Probe::default())
    }
}

/// 틈 글자에서 표시(':' 나 ',') 뒤에 공백이 있는지.
fn after_mark(gap: &str, mark: u8) -> bool {
    gap.bytes().position(|c| c == mark).is_some_and(|i| i + 1 < gap.len())
}

// ---------------------------------------------------------------- 다시 쓰기

/// 출력할 자식 하나: 이어 받을 원래 자식 번호(없으면 새로 씀), 객체 키, 새 값.
struct Slot<'v> {
    orig: Option<usize>,
    key: Option<&'v str>,
    value: &'v Value,
}

struct Ctx<'a> {
    src: &'a str,
    root: &'a Node,
    /// 줄바꿈('\n')의 바이트 자리(오름차순).
    newlines: Vec<usize>,
    /// 문서가 쓰는 줄바꿈 글자.
    nl: &'static str,
    /// 들여쓰기 한 단계.
    unit: String,
    doc_probe: OnceCell<Probe>,
    /// (컨테이너 시작 자리, 새 값 종류) → 같은 종류 형제·컨테이너·문서에서 찾은 서식.
    probes: RefCell<HashMap<(usize, Tag), Probe>>,
    /// serde pretty 처럼 채워진 컨테이너를 모두 펼쳐 쓴 문서인지.
    pretty: OnceCell<bool>,
    /// 같은 키가 두 번 있는 객체(시작 자리 순).
    dups: Vec<Dup>,
    /// 같은 키가 든 객체마다 옛 값과, 원래 글자를 옮겼는지·그 값을 새로 썼는지(시작 자리 순)
    dup_objects: Vec<DupObject>,
}

impl<'a> Ctx<'a> {
    fn new(src: &'a str, root: &'a Node, dups: Vec<Dup>, old: &Value) -> Self {
        let newlines: Vec<usize> = src.bytes().enumerate().filter(|&(_, c)| c == b'\n').map(|(i, _)| i).collect();
        let nl = match newlines.first() {
            Some(&i) if i > 0 && src.as_bytes()[i - 1] == b'\r' => "\r\n",
            _ => "\n",
        };
        let mut ctx = Ctx {
            src,
            root,
            newlines,
            nl,
            unit: String::new(),
            doc_probe: OnceCell::new(),
            probes: RefCell::new(HashMap::new()),
            pretty: OnceCell::new(),
            dups,
            dup_objects: Vec::new(),
        };
        ctx.unit = ctx.find_unit(root).unwrap_or_else(|| "  ".to_string());
        if !ctx.dups.is_empty() {
            let mut found = Vec::new();
            ctx.duplicate_objects(root, old, &mut found);
            let mut objects: Vec<DupObject> =
                found.into_iter().map(|(n, v)| DupObject { start: n.start, value: v.clone(), kept: Cell::new(false), rewritten: Cell::new(false) }).collect();
            objects.sort_by_key(|d| d.start);
            ctx.dup_objects = objects;
        }
        ctx
    }

    /// 같은 키가 든 객체는 원래 글자를 옮겼거나(제자리, 같은 배열 안에서 옮긴 자리) 그 값을 이번에 새로 쓰지 않았어야 한다.
    /// 원래 글자를 옮기지 않은 채 그 값을 새로 썼으면(다른 배열로 옮김) 앞의 같은 키 글자가 말없이 지워지므로 `Err`.
    /// 글자나 값을 문서 전체에서 찾지 않고 노드로 따라간다(지우기만 한 것, 글자가 같은 다른 객체가 남은 것을 헷갈리지 않게)
    fn duplicate_keys_survive(&self) -> Result<(), String> {
        let Some(d) = self.dup_objects.iter().find(|d| !d.kept.get() && d.rewritten.get()) else { return Ok(()) };
        let k = &self.dups[self.dups.partition_point(|x| x.object < d.start)];
        Err(format!(
            "한 객체에 같은 키 {} 가 두 번 있는 객체({})를 다른 자리에 새로 써야 해 고치지 못했습니다. 같은 키를 하나로 정리한 뒤 다시 하십시오",
            &self.src[k.key_start..k.key_end],
            line_col(self.src.as_bytes(), k.key_start)
        ))
    }

    /// `node` 의 원래 글자를 그대로 옮겼다: 그 안의 같은 키 객체는 글자가 남는다
    fn mark_kept(&self, node: &Node) {
        let i = self.dup_objects.partition_point(|d| d.start < node.start);
        for d in self.dup_objects[i..].iter().take_while(|d| d.start < node.end) {
            d.kept.set(true);
        }
    }

    /// 값 `v` 를 통째로 새로 쓴다: 같은 키 객체의 옛 값이 그 안에 있으면 그 객체를 다른 자리에 새로 쓴 것일 수 있다
    fn mark_written(&self, v: &Value) {
        for d in self.dup_objects.iter().filter(|d| !d.rewritten.get()) {
            if contains_value(v, &d.value) {
                d.rewritten.set(true);
            }
        }
    }

    /// 다른 노드를 제자리에서 고쳐 값 `v` 를 만든다(자식 일부는 원래 글자일 수 있다). 그 값이 같은 키 객체의 옛 값과 같으면
    /// 그 객체를 다른 자리에 새로 쓴 것일 수 있다. 더 깊은 자리는 그 자리를 쓰는 `render`·`emit_added`·`replace` 가 본다
    fn mark_formed(&self, v: &Value) {
        for d in self.dup_objects.iter().filter(|d| !d.rewritten.get()) {
            if d.value == *v {
                d.rewritten.set(true);
            }
        }
    }

    /// `node` 아래에서 같은 키가 든 객체와 그 옛 값(serde_json 이 읽은 값)을 모은다. 같은 키가 없는 가지로는 내려가지 않는다
    fn duplicate_objects<'n, 'v>(&self, node: &'n Node, old: &'v Value, out: &mut Vec<(&'n Node, &'v Value)>) {
        let i = self.dups.partition_point(|d| d.object < node.start);
        if !self.dups.get(i).is_some_and(|d| d.object < node.end) {
            return;
        }
        if node.tag() == Tag::Object && self.dups[i].object == node.start {
            out.push((node, old));
        }
        match (&node.kind, old) {
            (Kind::Object(ms), Value::Object(om)) => {
                for (k, m) in ms.iter().enumerate() {
                    // 뒤에 같은 키가 또 있으면 이 멤버의 값은 serde_json 이 버린 글자다
                    if ms[k + 1..].iter().any(|later| later.key == m.key) {
                        continue;
                    }
                    if let Some(v) = om.get(&m.key) {
                        self.duplicate_objects(&m.value, v, out);
                    }
                }
            }
            (Kind::Array(es), Value::Array(oa)) => {
                for (e, v) in es.iter().zip(oa) {
                    self.duplicate_objects(e, v, out);
                }
            }
            _ => {}
        }
    }

    /// serde pretty 처럼 채워진 컨테이너를 모두 펼쳐 쓴 문서인지: 한 줄로 쓴 채워진 컨테이너가 하나도 없고 펼친 것은 있다.
    /// 그런 문서에 새로 쓰는 컨테이너는 늘 펼친다(한 줄 목록이 편집마다 길어지지 않게)
    fn pretty(&self) -> bool {
        *self.pretty.get_or_init(|| {
            let (mut one, mut wide) = (false, false);
            self.survey(self.root, &mut one, &mut wide);
            wide && !one
        })
    }

    fn survey(&self, n: &Node, one: &mut bool, wide: &mut bool) {
        if *one {
            return;
        }
        if n.len() > 0 {
            if self.is_one_line(n) {
                *one = true;
                return;
            }
            *wide = true;
        }
        for c in n.children() {
            self.survey(c, one, wide);
        }
    }

    /// `[start, end)` 안에서 시작하는 객체 가운데 같은 키가 두 번 있는 것이 있으면 오류.
    fn refuse_dups(&self, start: usize, end: usize) -> Result<(), String> {
        let i = self.dups.partition_point(|d| d.object < start);
        match self.dups.get(i).filter(|d| d.object < end) {
            Some(d) => Err(format!(
                "한 객체에 같은 키 {} 가 두 번 있어 그 객체를 고치지 못했습니다({}). 같은 키를 하나로 정리한 뒤 다시 하십시오",
                &self.src[d.key_start..d.key_end],
                line_col(self.src.as_bytes(), d.key_start)
            )),
            None => Ok(()),
        }
    }

    // ---- 줄 셈

    /// `[a, b)` 안에 줄바꿈이 없으면 참.
    fn one_line_span(&self, a: usize, b: usize) -> bool {
        self.newlines.partition_point(|&p| p < a) == self.newlines.partition_point(|&p| p < b)
    }

    fn is_one_line(&self, n: &Node) -> bool {
        self.one_line_span(n.start, n.end)
    }

    /// 여러 줄 컨테이너가 한 줄에 자식을 여럿 두는 모양인지: 첫 자식이 여는 괄호와 같은 줄이거나, 이웃한 두 자식이 같은 줄.
    /// 템플릿·ISOS 원본처럼 줄을 아껴 쓴 모양이면 참, 자식마다 한 줄인 모양(serde pretty)이면 거짓.
    fn packs_children(&self, n: &Node) -> bool {
        n.len() > 0 && (self.same_line(n.start, n.child_span(0).0) || (1..n.len()).any(|i| !self.sep_text(n, i - 1).contains('\n')))
    }

    fn same_line(&self, a: usize, b: usize) -> bool {
        self.one_line_span(a.min(b), a.max(b))
    }

    /// `pos` 가 있는 줄이 시작하는 자리.
    fn line_start(&self, pos: usize) -> usize {
        let i = self.newlines.partition_point(|&p| p < pos);
        if i == 0 { 0 } else { self.newlines[i - 1] + 1 }
    }

    /// `pos` 가 있는 줄의 앞 공백.
    fn line_indent(&self, pos: usize) -> &'a str {
        let start = self.line_start(pos);
        let len = self.src.as_bytes()[start..].iter().take_while(|&&c| c == b' ' || c == b'\t').count();
        &self.src[start..start + len]
    }

    /// 문서 순서로 처음 펼친 컨테이너에서 들여쓰기 한 단계를 찾는다.
    fn find_unit(&self, node: &Node) -> Option<String> {
        if node.len() == 0 {
            return None;
        }
        let first = node.child_span(0).0;
        if !self.same_line(node.start, first) {
            let outer = self.line_indent(node.start);
            let inner = self.line_indent(first);
            if inner.len() > outer.len() && inner.starts_with(outer) {
                return Some(inner[outer.len()..].to_string());
            }
        }
        node.children().find_map(|c| self.find_unit(c))
    }

    // ---- 원래 글자 조각

    /// i 번째 자식과 다음 자식 사이 글자(쉼표와 공백).
    fn sep_text(&self, n: &Node, i: usize) -> &'a str {
        &self.src[n.child_span(i).1..n.child_span(i + 1).0]
    }

    /// 여는 괄호 뒤 공백(자식이 있을 때).
    fn open_gap(&self, n: &Node) -> &'a str {
        &self.src[n.start + 1..n.child_span(0).0]
    }

    /// 닫는 괄호 앞 공백(자식이 있을 때).
    fn close_gap(&self, n: &Node) -> &'a str {
        &self.src[n.child_span(n.len() - 1).1..n.end - 1]
    }

    /// 객체가 쓰는 콜론 모양(키와 값 사이 글자). 줄바꿈이 없는 것을 처음 찾은 것.
    fn object_colon(&self, n: &Node) -> &'a str {
        if let Kind::Object(ms) = &n.kind
            && let Some(gap) = ms.iter().map(|m| &self.src[m.key_end..m.value.start]).find(|g| !g.contains('\n'))
        {
            return gap;
        }
        ": "
    }

    // ---- 서식 찾기

    /// `node` 아래를 문서 순서로 살펴 아직 모르는 서식 칸을 채운다. 문자열 안의 글자는 보지 않는다.
    fn probe(&self, node: &Node, p: &mut Probe) {
        if p.complete() || node.len() == 0 {
            return;
        }
        let one = self.is_one_line(node);
        match &node.kind {
            Kind::Object(ms) => {
                if one {
                    let first = &ms[0];
                    p.obj_pad.get_or_insert(first.key_start > node.start + 1);
                    p.colon.get_or_insert_with(|| after_mark(&self.src[first.key_end..first.value.start], b':'));
                    if ms.len() > 1 {
                        p.comma.get_or_insert_with(|| after_mark(self.sep_text(node, 0), b','));
                    }
                } else if p.wide_colon.is_none() {
                    p.wide_colon = ms.iter().map(|m| &self.src[m.key_end..m.value.start]).find(|g| !g.contains('\n')).map(|g| after_mark(g, b':'));
                }
            }
            Kind::Array(es) => {
                if one {
                    p.arr_pad.get_or_insert(es[0].start > node.start + 1);
                    if es.len() > 1 {
                        p.comma.get_or_insert_with(|| after_mark(self.sep_text(node, 0), b','));
                    }
                }
            }
            Kind::Scalar => {}
        }
        for c in node.children() {
            self.probe(c, p);
            if p.complete() {
                return;
            }
        }
    }

    fn doc_probe(&self) -> Probe {
        *self.doc_probe.get_or_init(|| {
            let mut p = Probe::default();
            self.probe(self.root, &mut p);
            p
        })
    }

    /// 컨테이너 `parent` 안에 `tag` 종류 값을 쓸 때의 둘레 서식: 같은 종류 형제 → 컨테이너 → 문서 차례.
    fn context_probe(&self, parent: Option<&Node>, tag: Tag) -> Probe {
        let key = (parent.map_or(usize::MAX, |n| n.start), tag);
        if let Some(p) = self.probes.borrow().get(&key) {
            return *p;
        }
        let mut p = Probe::default();
        if let Some(c) = parent {
            for sib in c.children().filter(|s| s.tag() == tag) {
                self.probe(sib, &mut p);
                if p.complete() {
                    break;
                }
            }
            self.probe(c, &mut p);
        }
        p.fill(&self.doc_probe());
        self.probes.borrow_mut().insert(key, p);
        p
    }

    /// 새로 쓰는 값의 서식: 바꾸는 노드 → 같은 종류 형제 → 컨테이너 → 문서 → 기본 차례로 찾는다.
    fn style(&self, node: Option<&Node>, parent: Option<&Node>, tag: Tag) -> Style {
        let mut p = Probe::default();
        if let Some(n) = node {
            self.probe(n, &mut p);
        }
        if !p.complete() {
            p.fill(&self.context_probe(parent, tag));
        }
        Style::from_probe(&p)
    }

    /// 새 자식을 펼쳐 쓸 때의 기준 들여쓰기: 형제 줄의 들여쓰기. 형제가 컨테이너와 같은 줄이면 컨테이너 줄 들여쓰기 + 한 단계.
    fn child_indent(&self, c: &Node, reference: usize) -> String {
        let start = c.child_span(reference).0;
        if self.same_line(c.start, start) {
            format!("{}{}", self.line_indent(c.start), self.unit)
        } else {
            self.line_indent(start).to_string()
        }
    }

    // ---- 나란히 내려가며 쓰기

    /// 옛 값 `old` 를 나타내는 `node` 의 자리에 `new` 를 쓴다. `parent` 는 (컨테이너, 이 노드의 번호).
    fn render(&self, node: &Node, old: &Value, new: &Value, parent: Option<(&Node, usize)>, out: &mut String, depth: usize) -> Result<(), String> {
        if old == new {
            out.push_str(&self.src[node.start..node.end]);
            self.mark_kept(node);
            return Ok(());
        }
        self.mark_formed(new);
        if depth > MAX_DEPTH {
            return Err(too_deep());
        }
        if node.tag() == Tag::Object {
            // 같은 키가 두 번 있는 객체는 어느 쪽을 남길지 정할 수 없어 고치지 않는다
            self.refuse_dups(node.start, node.start + 1)?;
        }
        check_shape(node, old)?;
        match (&node.kind, old, new) {
            (Kind::Object(ms), Value::Object(om), Value::Object(nm)) if !ms.is_empty() => {
                if let Some(slots) = object_slots(ms, nm) {
                    let olds: Vec<&Value> = om.values().collect();
                    return self.render_children(node, &olds, &slots, parent.map(|p| p.0), out, depth);
                }
            }
            (Kind::Array(es), Value::Array(oa), Value::Array(na)) if !es.is_empty() => {
                let slots: Vec<Slot> = align(oa, na).into_iter().zip(na).map(|(orig, value)| Slot { orig, key: None, value }).collect();
                let olds: Vec<&Value> = oa.iter().collect();
                return self.render_children(node, &olds, &slots, parent.map(|p| p.0), out, depth);
            }
            _ => {}
        }
        self.replace(node, new, parent, out, depth)
    }

    /// 객체·배열의 자식을 `slots` 차례로 쓴다. 괄호 안쪽 공백과 자식 사이 글자는 원래 것을 이어 쓴다.
    /// 펼친 컨테이너 안의 한 줄 객체 목록에 원소를 더해 그 목록이 120자를 넘으면 원소마다 한 줄로 펼친다
    /// (원소를 하나씩 더할 때마다 한 줄이 끝없이 길어지지 않게. 한 줄 컨테이너 안의 목록은 지금처럼 한 줄).
    /// 더했는지는 원소 수가 늘었는지로 본다. 원소 수가 그대로인 편집(자리를 바꾸면서 고침, 다른 원소의 값으로 고침)은
    /// 옛 원소와 짝짓지 못한 칸이 생겨도 한 줄 그대로다
    fn render_children(&self, node: &Node, olds: &[&Value], slots: &[Slot], parent: Option<&Node>, out: &mut String, depth: usize) -> Result<(), String> {
        let grows_records = node.tag() == Tag::Array
            && self.is_one_line(node)
            && parent.is_some_and(|p| !self.is_one_line(p))
            && slots.len() > node.len()
            && slots.iter().all(|s| s.value.is_object());
        if !grows_records {
            return self.render_children_in_place(node, olds, slots, parent, out, depth);
        }
        let mut line = String::new();
        self.render_children_in_place(node, olds, slots, parent, &mut line, depth)?;
        // 목록이 놓인 줄의 앞부분(들여쓰기와 키)까지 세어 120자를 넘는지 본다
        let lead = self.src[self.line_start(node.start)..node.start].chars().count();
        if line.contains('\n') || lead + line.chars().count() <= ONE_LINE_WIDTH {
            out.push_str(&line);
            return Ok(());
        }
        self.render_unfolded(node, olds, slots, out, depth)
    }

    /// 한 줄 객체 목록을 원소마다 한 줄로 펼쳐 쓴다. 옛 원소는 원래 글자(바뀌었으면 그 원소만 고친 글)를 옮기고,
    /// 새 원소는 같은 서식의 한 줄(120자를 넘으면 펼침)로 쓴다. 원소는 목록이 놓인 줄의 들여쓰기보다 한 단계 들인다
    fn render_unfolded(&self, node: &Node, olds: &[&Value], slots: &[Slot], out: &mut String, depth: usize) -> Result<(), String> {
        let base = self.line_indent(node.start);
        let inner = format!("{base}{}", self.unit);
        let st = self.style(None, Some(node), Tag::Object);
        out.push('[');
        for (k, s) in slots.iter().enumerate() {
            if k > 0 {
                out.push(',');
            }
            out.push_str(self.nl);
            out.push_str(&inner);
            match s.orig {
                Some(i) => self.render(node.child(i), olds[i], s.value, Some((node, i)), out, depth + 1)?,
                None => {
                    self.mark_written(s.value);
                    self.expanded_child(s.value, &inner, &st, out, depth + 1)?;
                }
            }
        }
        out.push_str(self.nl);
        out.push_str(base);
        out.push(']');
        Ok(())
    }

    /// `render_children` 의 본체: 원래 자리의 모양(한 줄/펼침, 구분자)을 이어 쓴다
    fn render_children_in_place(&self, node: &Node, olds: &[&Value], slots: &[Slot], parent: Option<&Node>, out: &mut String, depth: usize) -> Result<(), String> {
        let (open, close) = if node.tag() == Tag::Object { ('{', '}') } else { ('[', ']') };
        out.push(open);
        if slots.is_empty() {
            out.push(close);
            return Ok(());
        }
        // 새 자식이 모양을 따를 원래 자식: 앞쪽에서 가장 가까운 유지 자식, 없으면 뒤쪽, 그것도 없으면 마지막 자식
        let mut next_kept = vec![None; slots.len()];
        let mut seen = None;
        for (k, s) in slots.iter().enumerate().rev() {
            next_kept[k] = seen;
            if s.orig.is_some() {
                seen = s.orig;
            }
        }
        out.push_str(self.open_gap(node));
        let mut prev_kept = None;
        for (k, s) in slots.iter().enumerate() {
            if k > 0 {
                out.push_str(&self.separator(node, slots[k - 1].orig, s.orig, parent));
            }
            match (s.orig, &node.kind) {
                (Some(i), Kind::Object(ms)) => {
                    out.push_str(&self.src[ms[i].key_start..ms[i].value.start]);
                    self.render(&ms[i].value, olds[i], s.value, Some((node, i)), out, depth + 1)?;
                }
                (Some(i), _) => self.render(node.child(i), olds[i], s.value, Some((node, i)), out, depth + 1)?,
                (None, _) => {
                    if let Some(key) = s.key {
                        out.push_str(&json_text(key)?);
                        out.push_str(self.object_colon(node));
                    }
                    let reference = prev_kept.or(next_kept[k]).unwrap_or(node.len() - 1);
                    self.emit_added(node, reference, s.value, out, depth + 1)?;
                }
            }
            if s.orig.is_some() {
                prev_kept = s.orig;
            }
        }
        out.push_str(self.close_gap(node));
        out.push(close);
        Ok(())
    }

    /// 출력에서 이웃한 두 자식(`a` 다음 `b`: 원래 번호, 새 자식은 `None`) 사이 글자.
    ///
    /// - `b` 가 원래 자식이면 원래 `b` 바로 앞의 구분자(원래 이웃이었으면 그 사이 글자 그대로).
    /// - 아니고 `a` 가 원래 자식이면 원래 `a` 바로 뒤의 구분자.
    /// - 그 밖에는 컨테이너의 기본 구분자.
    fn separator(&self, node: &Node, a: Option<usize>, b: Option<usize>, parent: Option<&Node>) -> String {
        if let Some(j) = b.filter(|&j| j > 0) {
            return self.sep_text(node, j - 1).to_string();
        }
        if let Some(i) = a.filter(|&i| i + 1 < node.len()) {
            return self.sep_text(node, i).to_string();
        }
        self.default_sep(node, parent)
    }

    /// 컨테이너의 기본 구분자: 원래 자식이 둘 이상이면 원래 마지막 구분자, 하나면 여는 괄호 뒤 공백을 본뜬다.
    fn default_sep(&self, node: &Node, parent: Option<&Node>) -> String {
        let n = node.len();
        if n >= 2 {
            return self.sep_text(node, n - 2).to_string();
        }
        let open = self.open_gap(node);
        if open.contains('\n') {
            return format!(",{open}");
        }
        self.style(Some(node), parent, node.tag()).comma.to_string()
    }

    /// 컨테이너 `c` 에 새로 넣는 자식 값을 쓴다. `reference` 는 모양을 따를 원래 자식 번호.
    /// - 모양은 같은 모양(종류, 배열이면 원소의 종류)의 가장 가까운 형제를, 없으면 같은 종류의 형제를, 그것도 없으면 컨테이너를 따른다
    /// - 그 모양이 여러 줄이어도 한 줄에 자식을 여럿 두는 모양(템플릿처럼 첫 줄에 키가 여럿)이면 짧은 값(120자 이하)은 한 줄
    /// - 그 모양이 한 줄이어도, 펼친 컨테이너에 넣는 객체 목록이 120자를 넘으면 원소마다 한 줄로 펼친다(템플릿 response 모양)
    fn emit_added(&self, c: &Node, reference: usize, v: &Value, out: &mut String, depth: usize) -> Result<(), String> {
        if !is_filled(v) {
            return one_line(v, &Style::default(), out, depth);
        }
        self.mark_written(v);
        let tag = Tag::of(v);
        let model = nearest_filled_sibling(c, reference, v).map_or(c, |i| c.child(i));
        let st = self.style(None, Some(c), tag);
        if self.is_one_line(model) {
            if !self.is_one_line(c) && wide_records(v, &st, depth)? {
                return self.expanded(v, &self.child_indent(c, reference), &st, out, depth);
            }
            return one_line(v, &st, out, depth);
        }
        if self.packs_children(model) {
            let mut line = String::new();
            one_line(v, &st, &mut line, depth)?;
            if line.len() <= ONE_LINE_WIDTH || line.chars().count() <= ONE_LINE_WIDTH {
                out.push_str(&line);
                return Ok(());
            }
        }
        self.expanded(v, &self.child_indent(c, reference), &st, out, depth)
    }

    /// 값을 통째로 새로 쓴다. 이 노드의 모양(한 줄/펼침, 들여쓰기)과 둘레 서식을 따른다.
    fn replace(&self, node: &Node, v: &Value, parent: Option<(&Node, usize)>, out: &mut String, depth: usize) -> Result<(), String> {
        if !is_filled(v) {
            return one_line(v, &Style::default(), out, depth);
        }
        // 통째로 다시 쓰면 같은 키 가운데 앞의 것(읽을 때 버려지는 글자)이 사라지므로 고치지 않는다
        self.refuse_dups(node.start, node.end)?;
        self.mark_written(v);
        let tag = Tag::of(v);
        let mut one = if node.tag() != Tag::Scalar && node.len() == 0 {
            // 원래 비어 있던 컨테이너가 자람: 같은 모양(원소의 종류까지)의 비어 있지 않은 형제 모양을 따르고, 없으면 한 줄
            parent.and_then(|(p, i)| nearest_filled_sibling(p, i, v).map(|j| self.is_one_line(p.child(j)))).unwrap_or(true)
        } else {
            self.is_one_line(node)
        };
        let st = self.style(Some(node), parent.map(|p| p.0), tag);
        // serde pretty 문서에는 한 줄 컨테이너를 새로 두지 않는다. 펼친 컨테이너 안의 긴 객체 목록도 원소마다 한 줄로 펼친다
        if one && (self.pretty() || (parent.is_some_and(|(p, _)| !self.is_one_line(p)) && wide_records(v, &st, depth)?)) {
            one = false;
        }
        if one {
            one_line(v, &st, out, depth)
        } else {
            self.expanded(v, self.line_indent(node.start), &st, out, depth)
        }
    }

    /// 값을 펼쳐 쓴다: 자식마다 한 줄씩 `base` 보다 한 단계 들여 쓰고, 닫는 괄호는 `base` 에 둔다.
    fn expanded(&self, v: &Value, base: &str, st: &Style, out: &mut String, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(too_deep());
        }
        let inner = format!("{base}{}", self.unit);
        let close = match v {
            Value::Object(m) if !m.is_empty() => {
                out.push('{');
                for (i, (k, x)) in m.iter().enumerate() {
                    out.push_str(if i == 0 { "" } else { "," });
                    out.push_str(self.nl);
                    out.push_str(&inner);
                    out.push_str(&json_text(k)?);
                    out.push_str(st.wide_colon);
                    self.expanded_child(x, &inner, st, out, depth + 1)?;
                }
                '}'
            }
            Value::Array(a) if !a.is_empty() => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    out.push_str(if i == 0 { "" } else { "," });
                    out.push_str(self.nl);
                    out.push_str(&inner);
                    self.expanded_child(x, &inner, st, out, depth + 1)?;
                }
                ']'
            }
            _ => return one_line(v, st, out, depth),
        };
        out.push_str(self.nl);
        out.push_str(base);
        out.push(close);
        Ok(())
    }

    /// 펼친 값 안의 자식: 한 줄로 써서 120자 이하면 한 줄, 넘으면 다시 펼친다. serde pretty 문서에서는 채워진 컨테이너를 늘 펼친다.
    fn expanded_child(&self, v: &Value, indent: &str, st: &Style, out: &mut String, depth: usize) -> Result<(), String> {
        if is_filled(v) && self.pretty() {
            return self.expanded(v, indent, st, out, depth);
        }
        let mut line = String::new();
        one_line(v, st, &mut line, depth)?;
        if !is_filled(v) || line.len() <= ONE_LINE_WIDTH || line.chars().count() <= ONE_LINE_WIDTH {
            out.push_str(&line);
            Ok(())
        } else {
            self.expanded(v, indent, st, out, depth)
        }
    }
}

/// 나무와 serde_json 이 읽은 옛 값의 모양이 맞는지 본다(어긋나면 내부 오류).
fn check_shape(node: &Node, old: &Value) -> Result<(), String> {
    let ok = match (&node.kind, old) {
        (Kind::Object(ms), Value::Object(om)) => ms.len() == om.len() && ms.iter().zip(om.keys()).all(|(m, k)| m.key == *k),
        (Kind::Array(es), Value::Array(oa)) => es.len() == oa.len(),
        (Kind::Scalar, v) => !v.is_object() && !v.is_array(),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err("원본을 읽은 나무가 serde_json 이 읽은 값과 다릅니다(내부 오류)".into())
    }
}

/// 새 객체의 키 차례로 자식을 정한다. 원래 있던 키는 유지, 없던 키는 추가. 유지 키의 순서가 뒤바뀌면 `None`.
fn object_slots<'v>(ms: &[Member], nm: &'v Map<String, Value>) -> Option<Vec<Slot<'v>>> {
    let index: HashMap<&str, usize> = ms.iter().enumerate().map(|(i, m)| (m.key.as_str(), i)).collect();
    let mut slots = Vec::with_capacity(nm.len());
    let mut last = None;
    for (k, v) in nm {
        let orig = index.get(k.as_str()).copied();
        if let Some(i) = orig {
            if last.is_some_and(|l| i < l) {
                return None;
            }
            last = Some(i);
        }
        slots.push(Slot { orig, key: Some(k.as_str()), value: v });
    }
    Some(slots)
}

/// 새 배열의 원소마다 이어 받을 옛 원소 번호(`None` 은 새로 씀)를 정한다.
///
/// 앞뒤 같은 부분을 먼저 떼고, 가운데는 값 같음으로 LCS 를 구한다. LCS 에 들지 않은 옛·새 원소 가운데 값이 같은 것은
/// 자리를 옮긴 것으로 보고 옛 글자를 그대로 옮긴다(같은 키·이스케이프·수 표기·여러 줄 모양이 남는다). 그러고도 남은 원소는
/// 이웃한 LCS 짝 사이에서 자리 순으로 짝지어 고치고, 남는 옛 원소는 지우고 남는 새 원소는 새로 쓴다.
fn align(old: &[Value], new: &[Value]) -> Vec<Option<usize>> {
    let (m, n) = (old.len(), new.len());
    let mut pre = 0;
    while pre < m && pre < n && old[pre] == new[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < m - pre && suf < n - pre && old[m - 1 - suf] == new[n - 1 - suf] {
        suf += 1;
    }
    let mut map: Vec<Option<usize>> = (0..n).map(|j| (j < pre).then_some(j)).collect();
    for (k, slot) in map.iter_mut().rev().take(suf).enumerate() {
        *slot = Some(m - 1 - k);
    }
    let (om, nm) = (&old[pre..m - suf], &new[pre..n - suf]);
    let pairs = lcs(om, nm);
    // 가운데의 짝(새 번호 → 옛 번호, 둘 다 가운데 기준)
    let mut mid: Vec<Option<usize>> = vec![None; nm.len()];
    let mut used = vec![false; om.len()];
    for &(a, b) in &pairs {
        mid[b] = Some(a);
        used[a] = true;
    }
    // LCS 밖에서 값이 같은 옛·새 원소는 자리 순으로 고쳐 쓰기 전에 옮김으로 짝짓는다.
    // 지문 칸의 후보는 앞에서 꺼낸다: 값이 같은 후보는 맨 앞이 바로 맞으므로, 같은 값이 아주 많아도 원소 수에 비례하는 시간이다
    let mut by_print: HashMap<u64, VecDeque<usize>> = HashMap::new();
    for (i, v) in om.iter().enumerate().filter(|&(i, _)| !used[i]) {
        by_print.entry(fingerprint(v)).or_default().push_back(i);
    }
    if !by_print.is_empty() {
        for (j, v) in nm.iter().enumerate() {
            if mid[j].is_some() {
                continue;
            }
            if let Some(cands) = by_print.get_mut(&fingerprint(v))
                && let Some(k) = cands.iter().position(|&i| om[i] == *v)
                && let Some(i) = cands.remove(k)
            {
                mid[j] = Some(i);
                used[i] = true;
            }
        }
    }
    // 이웃한 LCS 짝 사이에 남은 옛·새 원소는 자리 순으로 짝지어 고친다
    let (mut oi, mut ni) = (0, 0);
    for (a, b) in pairs.into_iter().chain([(om.len(), nm.len())]) {
        let olds: Vec<usize> = (oi..a).filter(|&i| !used[i]).collect();
        let news: Vec<usize> = (ni..b).filter(|&j| mid[j].is_none()).collect();
        for (&i, &j) in olds.iter().zip(&news) {
            mid[j] = Some(i);
        }
        oi = a + 1;
        ni = b + 1;
    }
    for (j, slot) in mid.into_iter().enumerate() {
        map[pre + j] = slot.map(|i| pre + i);
    }
    map
}

/// 값 같음으로 구한 최장 공통 부분열의 짝 (옛 번호, 새 번호). 표가 너무 크면 빈 목록.
fn lcs(a: &[Value], b: &[Value]) -> Vec<(usize, usize)> {
    let (m, n) = (a.len(), b.len());
    if m == 0 || n == 0 || m.saturating_mul(n) > LCS_CELLS {
        return Vec::new();
    }
    let ha: Vec<u64> = a.iter().map(fingerprint).collect();
    let hb: Vec<u64> = b.iter().map(fingerprint).collect();
    let same = |i: usize, j: usize| ha[i] == hb[j] && a[i] == b[j];
    let w = n + 1;
    let mut dp = vec![0u32; (m + 1) * w];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * w + j] = if same(i, j) { dp[(i + 1) * w + j + 1] + 1 } else { dp[(i + 1) * w + j].max(dp[i * w + j + 1]) };
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if same(i, j) {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * w + j] >= dp[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// 값의 지문. 같은 값이면 같은 지문(객체는 키 순서와 무관, 0.0 과 -0.0 은 같음).
fn fingerprint(v: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    match v {
        Value::Null => 0u8.hash(&mut h),
        Value::Bool(b) => (1u8, *b).hash(&mut h),
        Value::Number(x) => {
            if let Some(u) = x.as_u64() {
                (2u8, 0u8, u).hash(&mut h);
            } else if let Some(i) = x.as_i64() {
                (2u8, 1u8, i).hash(&mut h);
            } else {
                let f = x.as_f64().unwrap_or(0.0);
                (2u8, 2u8, if f == 0.0 { 0 } else { f.to_bits() }).hash(&mut h);
            }
        }
        Value::String(s) => (3u8, s).hash(&mut h),
        Value::Array(a) => {
            (4u8, a.len()).hash(&mut h);
            for x in a {
                fingerprint(x).hash(&mut h);
            }
        }
        Value::Object(m) => {
            let mut sum = 0u64;
            for (k, x) in m {
                let mut e = DefaultHasher::new();
                (k, fingerprint(x)).hash(&mut e);
                sum = sum.wrapping_add(e.finish());
            }
            (5u8, m.len(), sum).hash(&mut h);
        }
    }
    h.finish()
}

/// `c` 의 자식 가운데 `v` 와 같은 종류이고 비어 있지 않은 것 중 `reference` 에 가장 가까운 것(앞쪽 우선).
/// `v` 가 배열이면 원소의 종류까지 같은 형제(객체 목록끼리, 글자 목록끼리)를 먼저 찾고, 없으면 종류만 같은 형제를 찾는다.
fn nearest_filled_sibling(c: &Node, reference: usize, v: &Value) -> Option<usize> {
    let n = c.len();
    if n == 0 {
        return None;
    }
    let tag = Tag::of(v);
    let nearest = |fits: &dyn Fn(&Node) -> bool| (0..=reference.min(n - 1)).rev().find(|&i| fits(c.child(i))).or_else(|| (reference + 1..n).find(|&i| fits(c.child(i))));
    let filled = |s: &Node| s.tag() == tag && s.len() > 0;
    let elem = v.as_array().and_then(|a| a.first()).map(Tag::of);
    elem.and_then(|e| nearest(&|s: &Node| filled(s) && matches!(&s.kind, Kind::Array(es) if es[0].tag() == e))).or_else(|| nearest(&filled))
}

/// 원소가 모두 객체인 배열을 한 줄로 쓰면 `ONE_LINE_WIDTH` 를 넘는지.
fn wide_records(v: &Value, st: &Style, depth: usize) -> Result<bool, String> {
    let Value::Array(a) = v else { return Ok(false) };
    if a.is_empty() || !a.iter().all(Value::is_object) {
        return Ok(false);
    }
    let mut line = String::new();
    one_line(v, st, &mut line, depth)?;
    Ok(line.chars().count() > ONE_LINE_WIDTH)
}

/// `hay` 어딘가에 `needle` 과 같은 값이 있는지.
fn contains_value(hay: &Value, needle: &Value) -> bool {
    hay == needle
        || match hay {
            Value::Array(a) => a.iter().any(|x| contains_value(x, needle)),
            Value::Object(m) => m.values().any(|x| contains_value(x, needle)),
            _ => false,
        }
}

/// 비어 있지 않은 객체·배열인지.
fn is_filled(v: &Value) -> bool {
    match v {
        Value::Object(m) => !m.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => false,
    }
}

/// 값을 한 줄로 쓴다.
fn one_line(v: &Value, st: &Style, out: &mut String, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    match v {
        Value::Object(m) if !m.is_empty() => {
            out.push_str(if st.obj_pad { "{ " } else { "{" });
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(st.comma);
                }
                out.push_str(&json_text(k)?);
                out.push_str(st.colon);
                one_line(x, st, out, depth + 1)?;
            }
            out.push_str(if st.obj_pad { " }" } else { "}" });
        }
        Value::Array(a) if !a.is_empty() => {
            out.push_str(if st.arr_pad { "[ " } else { "[" });
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(st.comma);
                }
                one_line(x, st, out, depth + 1)?;
            }
            out.push_str(if st.arr_pad { " ]" } else { "]" });
        }
        Value::Object(_) => out.push_str("{}"),
        Value::Array(_) => out.push_str("[]"),
        _ => out.push_str(&json_text(v)?),
    }
    Ok(())
}

/// 문자열·수·참거짓·null(과 키)을 JSON 글자로. 한글은 그대로 둔다.
fn json_text<T: serde::Serialize + ?Sized>(v: &T) -> Result<String, String> {
    serde_json::to_string(v).map_err(|e| format!("값을 JSON 글자로 바꾸지 못했습니다: {e}"))
}

fn too_deep() -> String {
    format!("값의 중첩이 너무 깊습니다({MAX_DEPTH}단계 넘음)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// ISOS 원본 모양: 항목마다 한 줄, `{ "id": "x", "a": 1 }` 서식, 첫 줄에 키가 여럿인 객체와 이어지는 줄.
    const ISOS_LIKE: &str = r#"{
  "meta": {
    "project": "예시",
    "internal": { "note": "따옴표 \"안\"과 \u0041 그대로" }
  },
  "apps": [
    { "id": "patient", "label": "환자", "widths": ["phone", "pc"] },
    { "id": "staff", "label": "의료진", "widths": ["pc"] }
  ],
  "interfaces": [
    { "id": "IF-BK-01", "name": "기관 목록", "method": "GET", "path": "/institutions", "service": "directory", "function": "FN-BK-01" },
    { "id": "IF-BK-02", "name": "의료진 목록", "method": "GET", "path": "/institutions/{기관}/practitioners", "service": "directory", "function": "FN-BK-02" }
  ],
  "screens": [
    {
      "id": "UI-PT-210", "app": "patient", "title": "기관 선택", "file": "screens/pt-210.html",
      "desc": "예약 신청 1단계",
      "states": [
        { "id": "normal", "label": "기본" }, { "id": "empty", "label": "없음" }
      ],
      "elements": [
        { "id": "UI-PT-210-01", "label": "진행 단계", "type": "표시" },
        { "id": "UI-PT-210-02", "label": "기관 검색", "type": "입력", "rules": ["RL-01"],
          "internal": { "note": "메모" } }
      ]
    }
  ]
}
"#;

    /// 템플릿 모양: `{"id":"x","a":1}` 서식, 한 줄에서 시작해 여러 줄로 이어지는 계약.
    const COMPACT: &str = r#"{
  "meta": {"project":"__PROJECT__","scope":"예시"},
  "interfaces": [
    {"id":"IF-EX-01","name":"공지 목록","method":"GET","contract":{"auth":"bearer","roles":["사용자"],
      "params":[
        {"name":"cursor","in":"query","type":"string","required":false}
      ],
      "request":[],
      "response":[
        {"name":"items","type":"array","required":true,"desc":"목록"},
        {"name":"totalCount","type":"integer","required":true,"desc":"건수"}
      ]}}
  ]
}
"#;

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).expect("JSON 읽기")
    }

    /// 고친 글을 돌려주고, 다시 읽은 값이 바라는 값인지 본다.
    fn patch(s: &str, v: &Value) -> String {
        let out = patch_preserving_format(s, v).unwrap_or_else(|e| panic!("고치기 실패: {e}"));
        assert_eq!(parse(&out), *v, "다시 읽은 값이 다름");
        out
    }

    fn template() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/template/design/model.json")).expect("템플릿 model.json")
    }

    /// ISOS 원본(작업 폴더의 윗폴더). 없으면 그 시험은 건너뛴다.
    fn isos() -> Option<String> {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../design/model.json")).ok()
    }

    /// 줄 수가 같은 두 글에서 다른 줄 번호.
    fn changed_lines(a: &str, b: &str) -> Vec<usize> {
        let (la, lb): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
        assert_eq!(la.len(), lb.len(), "줄 수가 다름");
        (0..la.len()).filter(|&i| la[i] != lb[i]).collect()
    }

    /// 형제 줄 `sib`(한 줄 객체)과 같은 들여쓰기·콜론·쉼표·안쪽 여백으로 쓴 한 줄 객체.
    fn one_line_like(sib: &str, fields: &[(&str, &str)]) -> String {
        let indent = &sib[..sib.len() - sib.trim_start().len()];
        let colon = if sib.contains("\": ") { ": " } else { ":" };
        let comma = if sib.contains(", \"") { ", " } else { "," };
        let pad = if sib.trim_start().starts_with("{ ") { " " } else { "" };
        let body = fields.iter().map(|(k, v)| format!("\"{k}\"{colon}{v}")).collect::<Vec<_>>().join(comma);
        format!("{indent}{{{pad}{body}{pad}}}")
    }

    /// 최상위 멤버마다 (키, 원래 글자).
    fn top_members(src: &str) -> HashMap<String, String> {
        match Parser::parse(src).expect("나무 읽기").0.kind {
            Kind::Object(ms) => ms.into_iter().map(|m| (m.key, src[m.key_start..m.value.end].to_string())).collect(),
            _ => HashMap::new(),
        }
    }

    /// 같은 키 가운데 뒤의 것을 겹치지 않는 이름으로 바꾼 글. 값은 앞의 것이 살아나는 만큼만 달라진다.
    fn without_duplicate_keys(src: &str) -> String {
        let (_, mut dups) = Parser::parse(src).expect("나무 읽기");
        dups.sort_by_key(|d| std::cmp::Reverse(d.key_start));
        let mut s = src.to_string();
        for (n, d) in dups.iter().enumerate() {
            let raw = &src[d.key_start..d.key_end - 1];
            s.replace_range(d.key_start..d.key_end, &format!("{raw}-중복{n}\""));
        }
        s
    }

    /// 시작 자리가 `start` 인 노드와 그 JSON 포인터.
    fn find_node(node: &Node, start: usize) -> Option<(&Node, String)> {
        if node.start == start {
            return Some((node, String::new()));
        }
        let inside = |n: &Node| n.start <= start && start < n.end;
        match &node.kind {
            Kind::Object(ms) => ms.iter().filter(|m| inside(&m.value)).find_map(|m| {
                find_node(&m.value, start).map(|(n, p)| (n, format!("/{}{p}", m.key.replace('~', "~0").replace('/', "~1"))))
            }),
            Kind::Array(es) => es.iter().enumerate().filter(|(_, e)| inside(e)).find_map(|(i, e)| find_node(e, start).map(|(n, p)| (n, format!("/{i}{p}")))),
            Kind::Scalar => None,
        }
    }

    #[test]
    fn identity_round_trip_keeps_every_byte() {
        let mut docs = vec![template(), ISOS_LIKE.to_string(), COMPACT.to_string()];
        docs.push(format!("{}\n", serde_json::to_string_pretty(&parse(&template())).unwrap()));
        docs.push(serde_json::to_string_pretty(&parse(ISOS_LIKE)).unwrap());
        docs.push(ISOS_LIKE.replace('\n', "\r\n"));
        docs.push("  [1, 2.50, -0, 1E3, \"\\u0041\\/\", true, null]  ".to_string());
        docs.push("\"글 하나\"".to_string());
        docs.extend(isos());
        for d in &docs {
            assert_eq!(&patch(d, &parse(d)), d);
        }
    }

    /// 한 줄로 쓴 인터페이스 가운데 계약(contract)이 아직 없는 첫 번째의 번호. ISOS 원본은 이 기능으로 고쳐질 수 있으므로
    /// 시험이 바라는 전제(계약 없음, 한 줄)를 원본에서 찾는다
    fn one_line_interface_without_contract(doc: &str) -> Option<usize> {
        let (root, _) = Parser::parse(doc).ok()?;
        let Kind::Object(ms) = &root.kind else { return None };
        let list = &ms.iter().find(|m| m.key == "interfaces")?.value;
        let Kind::Array(items) = &list.kind else { return None };
        let line_of = |n: &Node| doc[..n.start].matches('\n').count() == doc[..n.end].matches('\n').count();
        items.iter().position(|it| line_of(it) && matches!(&it.kind, Kind::Object(fields) if !fields.iter().any(|f| f.key == "contract")))
    }

    #[test]
    fn isos_contract_key_stays_on_its_one_line() {
        let contract = json!({
            "auth": "bearer", "roles": ["환자"],
            "params": [{"name": "cursor", "in": "query", "type": "string", "required": false}],
            "request": [],
            "response": [{"name": "items", "type": "array", "required": true}],
            "errors": [{"status": 401, "code": "AUTH_REQUIRED"}]
        });
        let expected = r#""contract": { "auth": "bearer", "roles": ["환자"], "params": [{ "name": "cursor", "in": "query", "type": "string", "required": false }], "request": [], "response": [{ "name": "items", "type": "array", "required": true }], "errors": [{ "status": 401, "code": "AUTH_REQUIRED" }] }"#;
        let mut docs = vec![ISOS_LIKE.to_string()];
        docs.extend(isos());
        for (n, doc) in docs.into_iter().enumerate() {
            let Some(at) = one_line_interface_without_contract(&doc) else {
                assert!(n > 0, "ISOS_LIKE 에는 계약 없는 한 줄 인터페이스가 있어야 함");
                eprintln!("ISOS 원본에 계약 없는 한 줄 인터페이스가 없어 이 원본은 건너뜀");
                continue;
            };
            let mut v = parse(&doc);
            v["interfaces"][at].as_object_mut().unwrap().insert("contract".into(), contract.clone());
            let out = patch(&doc, &v);
            let changed = changed_lines(&doc, &out);
            assert_eq!(changed.len(), 1, "한 줄만 바뀌어야 함");
            let before = doc.split('\n').nth(changed[0]).unwrap();
            let after = out.split('\n').nth(changed[0]).unwrap();
            assert!(before.trim_start().starts_with("{ \"id\": \"IF-"), "{before}");
            let (stem, tail) = match before.strip_suffix(" },") {
                Some(stem) => (stem, ","),
                None => (before.strip_suffix(" }").expect("원래 줄 끝"), ""),
            };
            assert_eq!(after, format!("{stem}, {expected} }}{tail}"));
        }
    }

    #[test]
    fn template_response_field_appends_one_line() {
        let field = json!({"name": "readingTime", "type": "integer", "required": false, "desc": "읽는 데 걸리는 분"});
        for (doc, strict) in [(template(), false), (COMPACT.to_string(), true)] {
            let mut v = parse(&doc);
            v["interfaces"][0]["contract"]["response"].as_array_mut().expect("contract.response 배열").push(field.clone());
            let out = patch(&doc, &v);
            let (a, b): (Vec<&str>, Vec<&str>) = (doc.split('\n').collect(), out.split('\n').collect());
            assert_eq!(b.len(), a.len() + 1, "줄 수 +1");
            let k = (0..a.len()).find(|&i| a[i] != b[i]).unwrap();
            assert_eq!(&b[..k], &a[..k]);
            assert_eq!(b[k], format!("{},", a[k]), "원래 마지막 원소 줄에만 쉼표");
            assert_eq!(&b[k + 2..], &a[k + 1..]);
            // 새 줄은 형제 줄과 같은 들여쓰기·같은 서식
            let fields = [("name", "\"readingTime\""), ("type", "\"integer\""), ("required", "false"), ("desc", "\"읽는 데 걸리는 분\"")];
            assert_eq!(b[k + 1], one_line_like(a[k], &fields));
            if strict {
                assert_eq!(b[k + 1], r#"        {"name":"readingTime","type":"integer","required":false,"desc":"읽는 데 걸리는 분"}"#);
            }
        }
    }

    const LISTS: &str = r#"{
  "list": [
    { "id": 1 },
    { "id": 2 },
    { "id": 3 }
  ],
  "only": [
    { "id": 9 }
  ],
  "inline": [1, 2, 3],
  "tail": true
}
"#;

    #[test]
    fn removing_array_elements_touches_only_their_lines() {
        let cases = [
            ("list", 0, "    { \"id\": 1 },\n", ""),
            ("list", 1, "    { \"id\": 2 },\n", ""),
            ("list", 2, "    { \"id\": 2 },\n    { \"id\": 3 }\n", "    { \"id\": 2 }\n"),
            ("only", 0, "[\n    { \"id\": 9 }\n  ]", "[]"),
            ("inline", 0, "[1, 2, 3]", "[2, 3]"),
            ("inline", 1, "[1, 2, 3]", "[1, 3]"),
            ("inline", 2, "[1, 2, 3]", "[1, 2]"),
        ];
        for (key, idx, from, to) in cases {
            let mut v = parse(LISTS);
            v[key].as_array_mut().unwrap().remove(idx);
            assert_eq!(patch(LISTS, &v), LISTS.replacen(from, to, 1), "{key}[{idx}] 지우기");
        }
    }

    const OBJECTS: &str = r#"{
  "obj": {
    "a": 1,
    "b": 2,
    "c": 3
  },
  "one": {
    "x": 1
  },
  "inline": { "a": 1, "b": 2, "c": 3 },
  "tail": true
}
"#;

    #[test]
    fn removing_object_keys_touches_only_their_lines() {
        let cases = [
            ("obj", "a", "    \"a\": 1,\n", ""),
            ("obj", "b", "    \"b\": 2,\n", ""),
            ("obj", "c", "    \"b\": 2,\n    \"c\": 3\n", "    \"b\": 2\n"),
            ("one", "x", "{\n    \"x\": 1\n  }", "{}"),
            ("inline", "a", "{ \"a\": 1, \"b\": 2, \"c\": 3 }", "{ \"b\": 2, \"c\": 3 }"),
            ("inline", "b", "{ \"a\": 1, \"b\": 2, \"c\": 3 }", "{ \"a\": 1, \"c\": 3 }"),
            ("inline", "c", "{ \"a\": 1, \"b\": 2, \"c\": 3 }", "{ \"a\": 1, \"b\": 2 }"),
            ("", "obj", "  \"obj\": {\n    \"a\": 1,\n    \"b\": 2,\n    \"c\": 3\n  },\n", ""),
            ("", "tail", ",\n  \"tail\": true", ""),
        ];
        for (parent, key, from, to) in cases {
            let mut v = parse(OBJECTS);
            let target = if parent.is_empty() { &mut v } else { &mut v[parent] };
            target.as_object_mut().unwrap().shift_remove(key);
            assert_eq!(patch(OBJECTS, &v), OBJECTS.replacen(from, to, 1), "{parent}.{key} 지우기");
        }
    }

    #[test]
    fn adding_top_level_entities_appends_lines() {
        let entities = json!([
            {"id": "ENT-01", "name": "Notice", "table": "notices", "columns": [
                {"name": "id", "type": "uuid", "pk": true, "desc": "공지 고유 식별자"},
                {"name": "title", "type": "string", "desc": "공지 제목"},
                {"name": "published_at", "type": "date", "desc": "게시 일자"}
            ]},
            {"id": "ENT-02", "name": "Tag", "columns": []}
        ]);
        let added = r#"  "entities": [
    {
      "id": "ENT-01",
      "name": "Notice",
      "table": "notices",
      "columns": [
        { "name": "id", "type": "uuid", "pk": true, "desc": "공지 고유 식별자" },
        { "name": "title", "type": "string", "desc": "공지 제목" },
        { "name": "published_at", "type": "date", "desc": "게시 일자" }
      ]
    },
    { "id": "ENT-02", "name": "Tag", "columns": [] }
  ]"#;
        let mut docs = vec![ISOS_LIKE.to_string()];
        docs.extend(isos());
        for (n, doc) in docs.into_iter().enumerate() {
            // ISOS 원본이 이 기능으로 고쳐져 이미 entities 가 있으면 그것을 뺀 글을 바탕으로 삼는다
            let mut base_value = parse(&doc);
            let had = base_value.as_object_mut().unwrap().shift_remove("entities").is_some();
            let doc = if had { patch(&doc, &base_value) } else { doc };
            let Some(body) = doc.strip_suffix("  ]\n}\n") else {
                assert!(n > 0, "ISOS_LIKE 는 배열로 끝나야 함");
                eprintln!("ISOS 원본의 끝이 '  ]\\n}}\\n' 모양이 아니어서 이 원본은 건너뜀");
                continue;
            };
            let mut v = parse(&doc);
            v.as_object_mut().unwrap().insert("entities".into(), entities.clone());
            let out = patch(&doc, &v);
            // 원래 마지막 최상위 멤버를 닫는 줄에만 쉼표가 붙고 새 줄은 그 뒤에 붙는다
            assert_eq!(out, format!("{body}  ],\n{added}\n}}\n"));
        }
    }

    #[test]
    fn scalars_and_containers_swap_in_place() {
        let mut v = parse(ISOS_LIKE);
        v["meta"]["project"] = json!({"name": "예시", "code": 7});
        v["apps"][1] = json!("staff");
        v["interfaces"][1]["service"] = json!(["directory", "visit"]);
        v["screens"] = json!(3);
        let out = patch(ISOS_LIKE, &v);
        let swapped = ISOS_LIKE
            .replacen("\"project\": \"예시\"", "\"project\": { \"name\": \"예시\", \"code\": 7 }", 1)
            .replacen("{ \"id\": \"staff\", \"label\": \"의료진\", \"widths\": [\"pc\"] }", "\"staff\"", 1)
            .replacen("\"service\": \"directory\", \"function\": \"FN-BK-02\"", "\"service\": [\"directory\", \"visit\"], \"function\": \"FN-BK-02\"", 1);
        let screens_as_3 = |s: &str| {
            let start = s.find("\"screens\": [").unwrap() + "\"screens\": ".len();
            let end = s.rfind("\n  ]").unwrap() + "\n  ]".len();
            format!("{}3{}", &s[..start], &s[end..])
        };
        assert_eq!(out, screens_as_3(&swapped));
        // 거꾸로(객체 → 스칼라, 스칼라 → 객체·배열) 되돌리면 한 줄 서식 그대로 원래 줄이 된다
        let mut back = parse(ISOS_LIKE);
        back["screens"] = json!(3);
        assert_eq!(patch(&out, &back), screens_as_3(ISOS_LIKE));
    }

    #[test]
    fn unchanged_escapes_stay_verbatim() {
        let doc = "{\"k\\u0065y\": \"\\u0041\\n\\\"q\\\" 한글 \\ud83d\\ude00 \\/\", \"n\": 1.50, \"list\": [\"\\t\", 2]}\n";
        let mut v = parse(doc);
        assert_eq!(v["key"], json!("A\n\"q\" 한글 😀 /"));
        v["n"] = json!(2);
        v["list"].as_array_mut().unwrap().push(json!("새 \"값\" 한글"));
        assert_eq!(patch(doc, &v), "{\"k\\u0065y\": \"\\u0041\\n\\\"q\\\" 한글 \\ud83d\\ude00 \\/\", \"n\": 2, \"list\": [\"\\t\", 2, \"새 \\\"값\\\" 한글\"]}\n");
        // 키를 이스케이프로 적은 멤버의 값만 바꿔도 키 글자는 그대로
        let mut w = parse(doc);
        w["key"] = json!("B");
        assert_eq!(patch(doc, &w), "{\"k\\u0065y\": \"B\", \"n\": 1.50, \"list\": [\"\\t\", 2]}\n");
    }

    #[test]
    fn duplicate_keys_and_invalid_json_are_rejected() {
        // 같은 키가 있는 객체를 고치거나, 그 객체가 든 값을 통째로 다시 써야 하면 거부
        let refused = [
            ("{\"a\": 1, \"a\": 2}", json!({"a": 3})),
            ("{\"\\u0061\": 1, \"a\": 2}", json!({"a": 2, "b": 1})),
            ("{\"x\": [{\"b\": 1, \"c\": 2, \"b\": 3}]}", json!({"x": [{"b": 3, "c": 4}]})),
            ("{\"p\": {\"x\": {\"a\": 1, \"a\": 2}, \"y\": 1}}", json!({"p": {"y": 2, "x": {"a": 2}}})),
        ];
        for (doc, v) in refused {
            let e = patch_preserving_format(doc, &v).unwrap_err();
            assert!(e.contains("같은 키") && e.contains("1번째 줄"), "{doc}: {e}");
        }
        // 다른 자리를 고칠 때는 그 객체의 글자를 그대로 둔다
        let doc = "{\"x\": {\"a\": 1, \"a\": 2}, \"y\": [1]}";
        assert_eq!(patch(doc, &json!({"x": {"a": 2}, "y": [1, 2]})), "{\"x\": {\"a\": 1, \"a\": 2}, \"y\": [1, 2]}");
        assert_eq!(patch(doc, &json!({"y": [1]})), "{\"y\": [1]}");
        assert_eq!(patch(doc, &parse(doc)), doc);

        let v = json!({"a": 1});
        for bad in ["", " ", "{\"a\": }", "[1, 2", "{\"a\": 1} x", "\"\\ud800\"", "{'a': 1}", "[1,]", "01", "{\"a\" 1}", "\"\t\"", "\u{feff}{}"] {
            assert!(patch_preserving_format(bad, &v).is_err(), "{bad:?} 은 거부해야 함");
        }
    }

    #[test]
    fn real_isos_duplicate_key_is_kept_or_refused() {
        let Some(doc) = isos() else { return };
        let (root, dups) = Parser::parse(&doc).unwrap();
        let Some(dup) = dups.first() else { return };
        let (node, ptr) = find_node(&root, dup.object).expect("같은 키가 있는 객체");
        let text = &doc[node.start..node.end];
        // 그 객체를 고치면 거부
        let mut v = parse(&doc);
        v.pointer_mut(&ptr).unwrap().as_object_mut().unwrap().insert("label".into(), json!("바뀜"));
        assert!(patch_preserving_format(&doc, &v).unwrap_err().contains("같은 키"));
        // 이웃을 고치면 그 객체 글자(같은 키 둘 다)는 그대로
        let mut w = parse(&doc);
        let (parent_ptr, _) = ptr.rsplit_once('/').unwrap();
        match w.pointer_mut(parent_ptr).unwrap() {
            Value::Array(a) => a.push(json!({"id": "UI-NEW-01", "label": "새 항목"})),
            Value::Object(m) => {
                m.insert("새키".into(), json!("새 값"));
            }
            _ => unreachable!(),
        }
        let out = patch(&doc, &w);
        assert!(out.contains(text));
        // 그 객체를 이웃 원소와 자리 바꿈: 원래 글자(같은 키 둘 다)를 그대로 옮기거나 거부한다. 앞의 키 글자를 말없이 지우지 않는다
        let mut x = parse(&doc);
        let (parent_ptr, last) = ptr.rsplit_once('/').unwrap();
        if let (Value::Array(a), Ok(i)) = (x.pointer_mut(parent_ptr).unwrap(), last.parse::<usize>()) {
            let j = if i + 1 < a.len() { i + 1 } else { i.saturating_sub(1) };
            if j != i {
                a.swap(i, j);
                match patch_preserving_format(&doc, &x) {
                    Ok(out) => {
                        assert_eq!(parse(&out), x);
                        assert!(out.contains(text), "옮긴 객체의 글자가 그대로 남아야 함");
                        let key = &doc[dup.key_start..dup.key_end];
                        assert_eq!(out.matches(key).count(), doc.matches(key).count(), "{key} 의 수가 줄면 안 됨");
                    }
                    Err(e) => assert!(e.contains("같은 키"), "{e}"),
                }
            }
        }
        // 그 객체를 넣어 이웃 두 쌍을 함께 자리 바꿈(ISOS UI-MD-210 elements 의 (7,8)·(9,10) 꼴): 받고, 원래 글자를 그대로 옮긴다
        let mut y = parse(&doc);
        if let (Value::Array(a), Ok(i)) = (y.pointer_mut(parent_ptr).unwrap(), last.parse::<usize>())
            && a.len() >= 4
        {
            let (p, q) = if i + 1 < a.len() { (i, if i >= 2 { i - 2 } else { i + 2 }) } else { (i - 1, i - 3) };
            if q + 1 < a.len() && p.abs_diff(q) >= 2 {
                a.swap(p, p + 1);
                a.swap(q, q + 1);
                let out = patch_preserving_format(&doc, &y).unwrap_or_else(|e| panic!("두 쌍 자리 바꿈이 거부됨: {e}"));
                assert_eq!(parse(&out), y);
                assert!(out.contains(text), "옮긴 객체의 글자가 그대로 남아야 함");
                assert_eq!(out.lines().count(), doc.lines().count(), "자리만 옮기면 줄 수가 같아야 함");
            }
        }
    }

    #[test]
    fn moving_an_object_with_duplicate_keys_keeps_its_text_or_is_refused() {
        // 같은 배열 안에서 자리만 옮기면 원래 글자(앞의 같은 키 포함)를 그대로 옮긴다
        let doc = "[{\"a\": 1, \"a\": 2}, 3]";
        assert_eq!(patch(doc, &json!([3, {"a": 2}])), "[3, {\"a\": 1, \"a\": 2}]");
        let lines = "{\n  \"list\": [\n    {\"id\": 1, \"id\": 2},\n    {\"id\": 3}\n  ]\n}\n";
        assert_eq!(patch(lines, &json!({"list": [{"id": 3}, {"id": 2}]})), "{\n  \"list\": [\n    {\"id\": 3},\n    {\"id\": 1, \"id\": 2}\n  ]\n}\n");
        // 같은 키가 없는 원소도 옮긴 자리에서 원래 글자를 쓴다
        assert_eq!(patch("[1, 2.50, 3]", &json!([3, 1, 2.5])), "[3, 1, 2.50]");
        // 제자리에서 값을 바꾸면 그 객체를 고치는 것이라 거부(지금과 같음)
        assert!(patch_preserving_format(doc, &json!([{"a": 5}, 3])).unwrap_err().contains("같은 키"));
        // 다른 배열로 옮겨 새로 써야 하면 앞의 같은 키 글자가 지워지므로 거부한다
        let across = "{\"p\": [{\"a\": 1, \"a\": 2}], \"q\": []}";
        let e = patch_preserving_format(across, &json!({"p": [], "q": [{"a": 2}]})).unwrap_err();
        assert!(e.contains("같은 키") && e.contains("다른 자리"), "{e}");
        // 지우기만 하면 받는다(지운 값은 새 값에 없다)
        assert_eq!(patch(across, &json!({"p": [], "q": []})), "{\"p\": [], \"q\": []}");
    }

    /// 0..n 의 모든 순열(사전 순)
    fn permutations(n: usize) -> Vec<Vec<usize>> {
        fn go(cur: &mut Vec<usize>, used: &mut [bool], out: &mut Vec<Vec<usize>>) {
            if cur.len() == used.len() {
                out.push(cur.clone());
                return;
            }
            for i in 0..used.len() {
                if !used[i] {
                    used[i] = true;
                    cur.push(i);
                    go(cur, used, out);
                    cur.pop();
                    used[i] = false;
                }
            }
        }
        let mut out = Vec::new();
        go(&mut Vec::new(), &mut vec![false; n], &mut out);
        out
    }

    #[test]
    fn reordering_an_array_moves_every_element_text_verbatim() {
        // 원소마다 글자가 독특한 표기(이스케이프·수 표기)라, 값만 같고 글자가 바뀌면 바로 보인다.
        // 이웃 두 쌍 자리 바꿈처럼 LCS 짝 사이에 옛·새 원소가 함께 남아도 자리 순으로 고쳐 쓰지 않고 옮긴다
        let texts = ["\"\\u0041\"", "2.50", "\"\\u0042\"", "4.00", "\"\\u0043\"", "6.0e0"];
        for n in 4..=6 {
            let elems = &texts[..n];
            let doc = format!("[{}]", elems.join(", "));
            let vals: Vec<Value> = elems.iter().map(|t| parse(t)).collect();
            for p in permutations(n) {
                let new = Value::Array(p.iter().map(|&i| vals[i].clone()).collect());
                let want = format!("[{}]", p.iter().map(|&i| elems[i]).collect::<Vec<_>>().join(", "));
                assert_eq!(patch(&doc, &new), want, "{p:?}");
            }
        }
        // 같은 키가 든 객체가 있어도 같은 배열 안의 모든 순열은 받고, 그 글자(앞의 같은 키)를 그대로 옮긴다
        for n in 4..=6 {
            let mut elems: Vec<String> = (1..n).map(|i| format!("{{\"k{i}\": {i}}}")).collect();
            elems.insert(0, "{\"a\": 1, \"a\": 2}".to_string());
            let doc = format!("[{}]", elems.join(", "));
            let vals: Vec<Value> = elems.iter().map(|t| parse(t)).collect();
            for p in permutations(n) {
                let new = Value::Array(p.iter().map(|&i| vals[i].clone()).collect());
                let want = format!("[{}]", p.iter().map(|&i| elems[i].as_str()).collect::<Vec<_>>().join(", "));
                assert_eq!(patch_preserving_format(&doc, &new).unwrap_or_else(|e| panic!("{p:?}: {e}")), want, "{p:?}");
            }
        }
        // 펼친 배열(원소마다 한 줄)에서 이웃 둘씩 자리 바꿈: 줄마다 원래 글자가 옮겨 간다
        let lines = "{\n  \"list\": [\n    {\"id\": 1, \"id\": 9},\n    { \"id\": 2 },\n    {\"id\":3},\n    {  \"id\" :  4  }\n  ]\n}\n";
        let out = patch(lines, &json!({"list": [{"id": 2}, {"id": 9}, {"id": 4}, {"id": 3}]}));
        assert_eq!(out, "{\n  \"list\": [\n    { \"id\": 2 },\n    {\"id\": 1, \"id\": 9},\n    {  \"id\" :  4  },\n    {\"id\":3}\n  ]\n}\n");
    }

    #[test]
    fn deleting_or_moving_objects_with_duplicate_keys_follows_the_nodes() {
        // 지우기만 하면 받는다: 지운 객체와 값이 같은 객체가 다른 곳에 원래부터 있어도(그 객체는 제 글자를 옮긴다)
        let doc = "{\"p\": [{\"a\": 1, \"a\": 2}], \"q\": [{\"a\": 2}]}";
        assert_eq!(patch(doc, &json!({"p": [], "q": [{"a": 2}]})), "{\"p\": [], \"q\": [{\"a\": 2}]}");
        let doc = "[{\"b\": 0}, {\"a\": 1, \"a\": 2}, {\"a\": 2}]";
        let out = patch(doc, &json!([{"b": 0}, {"a": 2}]));
        assert!(out == "[{\"b\": 0}, {\"a\": 1, \"a\": 2}]" || out == "[{\"b\": 0}, {\"a\": 2}]", "{out}");
        // 글자가 똑같은 같은 키 객체가 다른 곳에 남아 있어도, 다른 배열로 옮겨 새로 써야 하는 쪽은 거부한다(앞 키 글자가 말없이 지워지지 않게)
        let doc = "{\"p\": [{\"a\": 1, \"a\": 2}], \"q\": [], \"r\": [{\"a\": 1, \"a\": 2}]}";
        let new = json!({"p": [], "q": [{"a": 2}], "r": [{"a": 2}]});
        match patch_preserving_format(doc, &new) {
            Ok(out) => assert_eq!(out.matches("\"a\": 1").count(), 2, "{out}"),
            Err(e) => assert!(e.contains("같은 키") && e.contains("다른 자리"), "{e}"),
        }
        let doc = "{\"p\": [{\"a\": 1, \"a\": 2}, {\"a\": 1, \"a\": 2}], \"q\": []}";
        let new = json!({"p": [{"a": 2}], "q": [{"a": 2}]});
        match patch_preserving_format(doc, &new) {
            Ok(out) => assert_eq!(out.matches("\"a\": 1").count(), 2, "{out}"),
            Err(e) => assert!(e.contains("같은 키") && e.contains("다른 자리"), "{e}"),
        }
        // 다른 원소를 제자리에서 고쳐 같은 키 객체의 값을 만들어도(다른 배열로 옮긴 것과 같음) 거부한다
        let doc = "{\n  \"l0\": [\n    { \"id\": 4 },\n    { \"id\": 12 }\n  ],\n  \"l1\": [\n    { \"id\": 121 },\n    { \"id\": 133, \"m\": \"앞\", \"m\": \"뒤\" }\n  ]\n}\n";
        let new = json!({"l0": [{"id": 133, "m": "뒤"}, {"id": 12}], "l1": [{"id": 4}, {"id": 121}]});
        let e = patch_preserving_format(doc, &new).unwrap_err();
        assert!(e.contains("같은 키") && e.contains("다른 자리"), "{e}");
    }

    #[test]
    fn one_line_record_list_in_an_expanded_object_unfolds_when_it_grows() {
        // 펼친 엔티티 안의 한 줄 컬럼 목록에 컬럼을 하나씩 넣는다(웹 '컬럼 반영'을 네 번). 줄이 120자를 넘으면 원소마다 한 줄로 펼친다
        let doc = "{\n  \"entities\": [\n    {\n      \"id\": \"ENT-BK-01\",\n      \"name\": \"Institution\",\n      \"desc\": \"참여 의료기관\",\n      \"columns\": [{ \"name\": \"id\", \"type\": \"uuid\", \"pk\": true, \"desc\": \"기관 식별자\" }]\n    }\n  ]\n}\n";
        let first = "{ \"name\": \"id\", \"type\": \"uuid\", \"pk\": true, \"desc\": \"기관 식별자\" }";
        let mut cur = doc.to_string();
        let cols = [("name", "string", "기관 이름"), ("phone", "string", "대표 전화"), ("address", "string", "도로명 주소"), ("opened_at", "date", "개설일")];
        for (n, t, d) in cols {
            let mut v = parse(&cur);
            v["entities"][0]["columns"].as_array_mut().unwrap().push(json!({"name": n, "type": t, "desc": d}));
            cur = patch(&cur, &v);
        }
        let expected = format!(
            "{{\n  \"entities\": [\n    {{\n      \"id\": \"ENT-BK-01\",\n      \"name\": \"Institution\",\n      \"desc\": \"참여 의료기관\",\n      \"columns\": [\n        {first},\n{}\n      ]\n    }}\n  ]\n}}\n",
            cols.iter().map(|(n, t, d)| format!("        {{ \"name\": \"{n}\", \"type\": \"{t}\", \"desc\": \"{d}\" }}")).collect::<Vec<_>>().join(",\n")
        );
        assert_eq!(cur, expected);
        assert!(cur.lines().all(|l| l.chars().count() <= ONE_LINE_WIDTH), "{cur}");
        // 120자를 넘지 않으면 한 줄 그대로 붙인다
        let short = "{\n  \"e\": {\n    \"columns\": [{ \"name\": \"id\" }]\n  }\n}\n";
        assert_eq!(patch(short, &json!({"e": {"columns": [{"name": "id"}, {"name": "tag"}]}})), "{\n  \"e\": {\n    \"columns\": [{ \"name\": \"id\" }, { \"name\": \"tag\" }]\n  }\n}\n");
        // 한 줄 컨테이너(ISOS 의 항목 줄) 안의 목록은 길어져도 한 줄
        let item = "{\n  \"list\": [\n    { \"id\": \"E-1\", \"cols\": [{ \"name\": \"id\", \"desc\": \"첫 컬럼\" }] }\n  ]\n}\n";
        let mut v = parse(item);
        for i in 0..5 {
            v["list"][0]["cols"].as_array_mut().unwrap().push(json!({"name": format!("c{i}"), "desc": "한 줄 항목 안에 더한 컬럼"}));
        }
        assert_eq!(patch(item, &v).lines().count(), item.lines().count());
    }

    #[test]
    fn one_line_record_list_unfolds_only_when_elements_are_added() {
        // 120자를 넘는 한 줄 컬럼 목록(펼친 엔티티 안). 원소 수가 그대로인 편집은 자리를 바꾸면서 고치거나 한 원소를
        // 다른 원소의 값으로 고쳐도(옛 원소와 짝짓지 못한 칸이 생겨도) 한 줄 그대로이고, 원소를 덧붙인 편집만 원소마다 한 줄로 펼친다
        let cols = r#"{ "name": "id", "type": "uuid", "pk": true, "desc": "식별자" }, { "name": "title", "type": "string", "desc": "제목" }, { "name": "body", "type": "string", "desc": "본문" }"#;
        let doc = format!("{{\n  \"entities\": [\n    {{\n      \"id\": \"ENT-BK-01\",\n      \"name\": \"Institution\",\n      \"columns\": [{cols}]\n    }}\n  ]\n}}\n");
        let base = parse(&doc);
        let with = |f: &dyn Fn(&mut Vec<Value>)| {
            let mut v = base.clone();
            f(v["entities"][0]["columns"].as_array_mut().unwrap());
            v
        };
        let same_count = [
            ("한 컬럼 설명만 고침", with(&|a| a[1]["desc"] = json!("제목(고침)"))),
            ("자리만 바꿈", with(&|a| a.swap(1, 2))),
            (
                "자리를 바꾸면서 하나 고침",
                with(&|a| {
                    a.swap(1, 2);
                    a[2]["desc"] = json!("제목(고침)");
                }),
            ),
            (
                "한 원소를 다른 원소의 값으로 고침",
                with(&|a| {
                    a[1] = a[2].clone();
                    a[2]["desc"] = json!("본문(고침)");
                }),
            ),
            (
                "하나를 지우고 새 원소 하나를 넣음",
                with(&|a| {
                    a.remove(1);
                    a.push(json!({"name": "views", "type": "integer", "desc": "조회 수"}));
                }),
            ),
        ];
        for (label, v) in &same_count {
            let out = patch(&doc, v);
            assert_eq!(changed_lines(&doc, &out).len(), 1, "{label}: {out}");
        }
        // 덧붙이면 원소마다 한 줄(옛 원소는 원래 글자 그대로)
        let grown = with(&|a| a.push(json!({"name": "views", "type": "integer", "desc": "조회 수"})));
        let out = patch(&doc, &grown);
        assert_eq!(out.lines().count(), doc.lines().count() + 5, "{out}");
        assert!(out.contains("      \"columns\": [\n        { \"name\": \"id\", \"type\": \"uuid\", \"pk\": true, \"desc\": \"식별자\" },\n"), "{out}");
    }

    #[test]
    fn many_equal_elements_are_matched_in_linear_time() {
        // 가운데가 LCS_CELLS 를 넘어 LCS 를 건너뛰는 큰 배열에 값이 같은 원소가 아주 많아도, 옮김 짝짓기가
        // 원소 수에 비례하는 시간에 끝난다(같은 값의 후보를 앞에서부터 꺼냄)
        let n = 250_000;
        let old: Vec<Value> = vec![json!(0); n];
        let mut new = old.clone();
        new[0] = json!(1);
        new.push(json!(2));
        let t = std::time::Instant::now();
        let map = align(&old, &new);
        let ms = t.elapsed().as_millis();
        // 같은 값은 앞에서부터 차례로 옮기고, 고친 맨 앞은 남은 옛 원소(맨 끝)를 고쳐 쓰고, 덧붙인 것은 새로 쓴다
        assert_eq!(map.len(), n + 1);
        assert_eq!(map[0], Some(n - 1));
        assert!((1..n).all(|j| map[j] == Some(j - 1)));
        assert_eq!(map[n], None);
        eprintln!("같은 값 {n}개 배열 짝짓기: {ms}ms");
        assert!(ms < 2000, "{ms}ms");
        // 글로 고쳐도 같은 짝짓기(바뀐 줄은 고친 원소와 덧붙인 원소뿐)
        let doc = format!("[\n{}\n]\n", vec!["  { \"id\": \"normal\", \"label\": \"기본\" }"; 3000].join(",\n"));
        let mut v = parse(&doc);
        v[0]["label"] = json!("고침");
        v.as_array_mut().unwrap().push(json!({"id": "new"}));
        let out = patch(&doc, &v);
        assert_eq!(out.lines().count(), doc.lines().count() + 1);
    }

    #[test]
    fn key_order_only_change_keeps_text_and_reorder_rewrites_that_object() {
        let doc = "{\n  \"a\": { \"x\": 1, \"y\": 2 },\n  \"b\": [1, 2]\n}\n";
        assert_eq!(patch(doc, &json!({"b": [1, 2], "a": {"y": 2, "x": 1}})), doc);
        assert_eq!(patch(doc, &json!({"a": {"y": 3, "x": 1}, "b": [1, 2]})), "{\n  \"a\": { \"y\": 3, \"x\": 1 },\n  \"b\": [1, 2]\n}\n");
        // 최상위 키 순서가 바뀌면(값도 바뀜) 문서 전체를 같은 서식으로 다시 쓴다
        assert_eq!(patch(doc, &json!({"b": [1, 2, 3], "a": {"x": 1, "y": 2}})), "{\n  \"b\": [1, 2, 3],\n  \"a\": { \"x\": 1, \"y\": 2 }\n}\n");
    }

    #[test]
    fn rebuilt_field_with_other_key_order_changes_one_line() {
        // 서버의 upsert_field 처럼 키 차례가 다른 새 객체로 바꿔 끼워도 그 원소 줄만 바뀌고 서식은 그 줄을 따른다
        for doc in [template(), COMPACT.to_string()] {
            let mut v = parse(&doc);
            let first = v["interfaces"][0]["contract"]["response"][0].clone();
            let rebuilt = json!({"name": first["name"], "required": first["required"], "type": first["type"], "desc": "고친 설명"});
            v["interfaces"][0]["contract"]["response"][0] = rebuilt;
            let out = patch(&doc, &v);
            let changed = changed_lines(&doc, &out);
            assert_eq!(changed.len(), 1);
            let line = out.split('\n').nth(changed[0]).unwrap();
            let before = doc.split('\n').nth(changed[0]).unwrap();
            let fields = [("name", "\"items\""), ("required", "true"), ("type", "\"array\""), ("desc", "\"고친 설명\"")];
            let tail = if before.ends_with(',') { "," } else { "" };
            assert_eq!(line, format!("{}{tail}", one_line_like(before, &fields)));
        }
    }

    #[test]
    fn pretty_document_stays_pretty() {
        let v = json!({"a": [{"x": 1, "y": "가"}], "b": {"k": "v"}, "c": [1], "e": [], "f": {"id": "IF-01"}});
        let doc = format!("{}\n", serde_json::to_string_pretty(&v).unwrap());
        let pretty = |w: &Value| format!("{}\n", serde_json::to_string_pretty(w).unwrap());
        let mut w = v.clone();
        w["a"].as_array_mut().unwrap().push(json!({"x": 2, "y": "나"}));
        w["b"].as_object_mut().unwrap().insert("k2".into(), json!("v2"));
        w["c"].as_array_mut().unwrap().insert(0, json!(0));
        w.as_object_mut().unwrap().insert("d".into(), json!([true, null]));
        assert_eq!(patch(&doc, &w), pretty(&w));
        // 안쪽에 배열·객체가 든 원소, 빈 목록이 자람, 기존 객체에 목록을 새로 넣음: 모두 serde pretty 와 같게 펼친다
        let mut x = v.clone();
        x["a"].as_array_mut().unwrap().push(json!({"x": 3, "tags": ["t1", "t2"], "at": {"d": "2026-11-29"}}));
        x["a"][0].as_object_mut().unwrap().insert("tags".into(), json!(["z"]));
        x["e"] = json!([{"name": "q", "in": "query"}]);
        assert_eq!(patch(&doc, &x), pretty(&x));
        // 계약이 없던 인터페이스에 응답 필드를 하나씩 넣어도 한 줄 목록이 길어지지 않는다(원소마다 펼침)
        let mut cur = doc.clone();
        let mut y = v.clone();
        for name in ["items", "totalCount", "nextCursor"] {
            let contract = y["f"].as_object_mut().unwrap().entry("contract").or_insert_with(|| json!({"response": []}));
            contract["response"].as_array_mut().unwrap().push(json!({"name": name, "type": "string", "required": false, "desc": ""}));
            cur = patch(&cur, &y);
            assert_eq!(cur, pretty(&y), "{name}");
        }
    }

    #[test]
    fn empty_list_of_a_post_contract_grows_one_field_per_line() {
        // 템플릿 계약에서 params 를 비우고 request 에 세 필드, params 에 한 필드를 하나씩 넣는다(웹의 '작업본 반영'과 같은 차례).
        // 빈 params 다음의 roles(한 줄 글자 목록)가 아니라 같은 객체 목록인 response 모양을 따라 원소마다 한 줄이어야 한다
        let mut doc = template();
        let mut v = parse(&doc);
        v["interfaces"][0]["contract"]["params"] = json!([]);
        doc = patch(&doc, &v);
        for name in ["title", "body", "category"] {
            v["interfaces"][0]["contract"]["request"].as_array_mut().unwrap().push(json!({"name": name, "type": "string", "required": true, "desc": "새 공지의 값"}));
            doc = patch(&doc, &v);
        }
        v["interfaces"][0]["contract"]["params"].as_array_mut().unwrap().push(json!({"name": "q", "in": "query", "type": "string", "required": false, "desc": "찾을 말"}));
        doc = patch(&doc, &v);
        for name in ["title", "body", "category", "q"] {
            let line = doc.lines().find(|l| l.contains(&format!("\"name\":\"{name}\""))).unwrap_or_else(|| panic!("{name} 줄 없음\n{doc}"));
            assert_eq!(line.matches("{\"name\":").count(), 1, "한 줄에 원소 하나: {line}");
            assert!(line.starts_with("        {\"name\":"), "형제 원소와 같은 들여쓰기: {line}");
        }
        assert!(doc.contains("      \"request\":[\n        {\"name\":\"title\""), "{doc}");
        assert!(doc.contains("      \"params\":[\n        {\"name\":\"q\""), "{doc}");
        // 한 줄 컨테이너 안에서는 길어도 한 줄(ISOS 처럼 항목마다 한 줄인 원본을 깨지 않게)
        let one = "{\n  \"list\": [\n    { \"id\": \"IF-01\", \"contract\": { \"request\": [] } }\n  ]\n}\n";
        let mut w = parse(one);
        let fields: Vec<Value> = (0..4).map(|i| json!({"name": format!("field{i}"), "type": "string", "required": true, "desc": "한 줄 원본에 넣는 긴 설명"})).collect();
        w["list"][0]["contract"]["request"] = Value::Array(fields);
        let out = patch(one, &w);
        assert_eq!(out.lines().count(), one.lines().count(), "{out}");
    }

    #[test]
    fn floats_round_trip_exactly() {
        // serde_json 의 float_roundtrip 이 없으면 1.1e30·4.0e-23 같은 값은 다시 읽을 때 어긋나 늘 Err 였다
        for x in [1.1e30, 4.0e-23, 1.355870e-17, f64::MIN_POSITIVE, 1.5, 98.5, 0.001, 123456.789, -2.5e-300] {
            assert_eq!(patch("[]", &json!([x])), format!("[{}]", serde_json::to_string(&json!(x)).unwrap()), "{x}");
            let doc = "{\n  \"a\": {\"example\": 1}\n}\n";
            let out = patch(doc, &json!({"a": {"example": x}}));
            assert_eq!(out.lines().count(), doc.lines().count(), "{x}: {out}");
        }
    }

    #[test]
    fn crlf_and_tab_indentation_are_followed() {
        let doc = "{\r\n\t\"list\": [\r\n\t\t{\"id\":1,\"k\":\"v\"}\r\n\t],\r\n\t\"n\": 1\r\n}\r\n";
        let mut v = parse(doc);
        v["list"].as_array_mut().unwrap().push(json!({"id": 2}));
        let long = "x".repeat(130);
        v.as_object_mut().unwrap().insert("more".into(), json!([{"id": 3, "tags": ["a"]}, {"id": 4, "note": long}]));
        let expected = format!(
            "{{\r\n\t\"list\": [\r\n\t\t{{\"id\":1,\"k\":\"v\"}},\r\n\t\t{{\"id\":2}}\r\n\t],\r\n\t\"n\": 1,\r\n\t\"more\": [\r\n\t\t{{\"id\":3,\"tags\":[\"a\"]}},\r\n\t\t{{\r\n\t\t\t\"id\": 4,\r\n\t\t\t\"note\": \"{long}\"\r\n\t\t}}\r\n\t]\r\n}}\r\n"
        );
        assert_eq!(patch(doc, &v), expected);
    }

    #[test]
    fn empty_container_growing_follows_siblings() {
        let mut v = parse(COMPACT);
        v["interfaces"][0]["contract"]["request"] = json!([{"name": "title", "type": "string", "required": true}]);
        let expected = COMPACT.replacen(
            "      \"request\":[],",
            "      \"request\":[\n        {\"name\":\"title\",\"type\":\"string\",\"required\":true}\n      ],",
            1,
        );
        assert_eq!(patch(COMPACT, &v), expected);
        // 한 줄 컨테이너 안에서는 한 줄
        assert_eq!(patch("{ \"a\": [], \"b\": {} }", &json!({"a": [1, 2], "b": {"x": [true]}})), "{ \"a\": [1, 2], \"b\": { \"x\": [true] } }");
    }

    #[test]
    fn inserting_into_arrays_and_hybrid_objects() {
        let mut v = parse(ISOS_LIKE);
        // 한 줄에 원소가 여럿인 배열 끝에 넣기 → 같은 줄에 붙음
        v["screens"][0]["states"].as_array_mut().unwrap().push(json!({"id": "error", "label": "오류"}));
        // 첫 줄에 키가 여럿인 객체에서 가운데 키 지우기 → 그 줄 안에서만 바뀜
        v["screens"][0].as_object_mut().unwrap().shift_remove("app");
        // 이어지는 줄이 있는 원소에 새 키 → 마지막 구분자 모양을 따름
        v["screens"][0]["elements"][1].as_object_mut().unwrap().insert("function".into(), json!("FN-01"));
        // 배열 가운데에 넣기 → 이웃 원소와 같은 모양의 줄 하나
        v["apps"].as_array_mut().unwrap().insert(1, json!({"id": "nurse", "label": "간호사", "widths": ["pc"]}));
        let expected = ISOS_LIKE
            .replacen("{ \"id\": \"empty\", \"label\": \"없음\" }\n", "{ \"id\": \"empty\", \"label\": \"없음\" }, { \"id\": \"error\", \"label\": \"오류\" }\n", 1)
            .replacen("\"id\": \"UI-PT-210\", \"app\": \"patient\", \"title\"", "\"id\": \"UI-PT-210\", \"title\"", 1)
            .replacen("\"internal\": { \"note\": \"메모\" } }", "\"internal\": { \"note\": \"메모\" },\n          \"function\": \"FN-01\" }", 1)
            .replacen("    { \"id\": \"staff\"", "    { \"id\": \"nurse\", \"label\": \"간호사\", \"widths\": [\"pc\"] },\n    { \"id\": \"staff\"", 1);
        assert_eq!(patch(ISOS_LIKE, &v), expected);
    }

    #[test]
    fn short_value_added_to_a_packed_object_stays_on_one_line() {
        // 템플릿처럼 첫 줄에 키가 여럿인 객체(계약)를 따르는 새 객체(코멘트 근거)는 짧으면 한 줄로 붙는다
        let mut v = parse(COMPACT);
        v["interfaces"][0].as_object_mut().unwrap().insert("basis".into(), json!({"session": "S-01", "comment": "C-001", "label": "건수 표시"}));
        let expected = COMPACT.replacen("      ]}}\n", "      ]},\"basis\":{\"session\":\"S-01\",\"comment\":\"C-001\",\"label\":\"건수 표시\"}}\n", 1);
        assert_eq!(patch(COMPACT, &v), expected);
        // 120자를 넘으면 지금처럼 펼친다
        let long = "가".repeat(130);
        let mut w = parse(COMPACT);
        w["interfaces"][0].as_object_mut().unwrap().insert("basis".into(), json!({"label": long}));
        let out = patch(COMPACT, &w);
        assert!(out.contains(&format!("]}},\"basis\":{{\n        \"label\":\"{long}\"\n      }}}}")), "{out}");
        // 같은 종류 형제가 없으면 컨테이너 모양: 첫 줄에 키가 여럿이면 한 줄, 자식마다 한 줄(serde pretty)이면 펼침
        let packed = "{\n  \"e\": {\"id\":\"E-1\",\"columns\":[\n    {\"name\":\"id\"}\n  ]}\n}\n";
        let mut x = parse(packed);
        x["e"].as_object_mut().unwrap().insert("basis".into(), json!({"session": "S-01"}));
        assert_eq!(patch(packed, &x), "{\n  \"e\": {\"id\":\"E-1\",\"columns\":[\n    {\"name\":\"id\"}\n  ],\"basis\":{\"session\":\"S-01\"}}\n}\n");
        let pretty = format!("{}\n", serde_json::to_string_pretty(&parse(packed)).unwrap());
        let mut y = parse(&pretty);
        y["e"].as_object_mut().unwrap().insert("basis".into(), json!({"session": "S-01"}));
        assert_eq!(patch(&pretty, &y), format!("{}\n", serde_json::to_string_pretty(&y).unwrap()));
    }

    #[test]
    fn deep_field_edit_changes_one_line() {
        let mut docs = vec![ISOS_LIKE.to_string(), template()];
        docs.extend(isos());
        for doc in docs {
            let mut v = parse(&doc);
            let target = if v["screens"][0]["elements"][0].is_object() { &mut v["screens"][0]["elements"][0]["label"] } else { &mut v["meta"]["scope"] };
            *target = json!("바뀐 이름");
            let out = patch(&doc, &v);
            assert_eq!(changed_lines(&doc, &out).len(), 1);
        }
    }

    /// 결정적 의사난수(선형 합동).
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
        fn below(&mut self, n: usize) -> usize {
            if n == 0 { 0 } else { (self.next() % n as u64) as usize }
        }
        fn chance(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
    }

    fn random_scalar(rng: &mut Lcg) -> Value {
        const WORDS: [&str; 7] = ["값", "따옴표 \"안\"", "줄\n바꿈", "역빗금 \\", "😀 이모지", "/경로/", "탭\t제어\u{1}"];
        // 다시 읽을 때 마지막 자리가 어긋나기 쉬운 실수(아주 크거나 작은 값)
        const FLOATS: [f64; 5] = [1.1e30, 4.0e-23, 1.355870e-17, f64::MIN_POSITIVE, 6.02214076e23];
        match rng.below(8) {
            0 => json!(rng.below(1000)),
            1 => json!(-(rng.below(1000) as i64) - 1),
            2 => json!(rng.below(1000) as f64 / 8.0 + 0.5),
            3 => json!(rng.chance(50)),
            4 => Value::Null,
            5 => json!(WORDS[rng.below(WORDS.len())]),
            6 => json!(FLOATS[rng.below(FLOATS.len())]),
            _ => json!(format!("값-{}", rng.below(100_000))),
        }
    }

    fn random_value(rng: &mut Lcg, depth: usize) -> Value {
        if depth >= 2 || rng.chance(50) {
            return random_scalar(rng);
        }
        if rng.chance(50) {
            let mut m = Map::new();
            for i in 0..rng.below(4) {
                m.insert(format!("k{}", i * 100 + rng.below(100)), random_value(rng, depth + 1));
            }
            Value::Object(m)
        } else {
            Value::Array((0..rng.below(4)).map(|_| random_value(rng, depth + 1)).collect())
        }
    }

    fn fresh_key(m: &Map<String, Value>, rng: &mut Lcg) -> String {
        loop {
            let k = format!("새키{}", rng.below(1_000_000));
            if !m.contains_key(&k) {
                return k;
            }
        }
    }

    /// 무작위 자리를 골라 바꾼다: 스칼라 바꾸기, 배열 원소 넣기·빼기, 키 더하기·빼기.
    fn mutate(v: &mut Value, rng: &mut Lcg, depth: usize) {
        let descend = depth < 6 && rng.chance(70);
        match v {
            Value::Object(m) if descend && !m.is_empty() => {
                let i = rng.below(m.len());
                let key = m.keys().nth(i).unwrap().clone();
                mutate(m.get_mut(&key).unwrap(), rng, depth + 1);
            }
            Value::Array(a) if descend && !a.is_empty() => {
                let i = rng.below(a.len());
                mutate(&mut a[i], rng, depth + 1);
            }
            Value::Object(m) => {
                let op = rng.below(5);
                if op < 2 && !m.is_empty() {
                    let key = m.keys().nth(rng.below(m.len())).unwrap().clone();
                    // 최상위는 순서를 지켜 지운다(순서가 바뀌면 문서 전체를 다시 쓰게 됨)
                    if op == 0 || depth == 0 {
                        m.shift_remove(&key);
                    } else {
                        m.swap_remove(&key);
                    }
                } else {
                    let key = fresh_key(m, rng);
                    let value = random_value(rng, 0);
                    let at = rng.below(m.len() + 1);
                    if op == 2 {
                        m.shift_insert(at, key, value);
                    } else {
                        m.insert(key, value);
                    }
                }
            }
            Value::Array(a) => match rng.below(3) {
                0 if !a.is_empty() => {
                    a.remove(rng.below(a.len()));
                }
                1 if !a.is_empty() => {
                    // 이웃 원소를 본떠 조금 바꾼 것을 넣기
                    let mut copy = a[rng.below(a.len())].clone();
                    match &mut copy {
                        Value::Object(m) if !m.is_empty() => {
                            let key = m.keys().nth(rng.below(m.len())).unwrap().clone();
                            m.insert(key, random_scalar(rng));
                        }
                        other => *other = random_scalar(rng),
                    }
                    a.insert(rng.below(a.len() + 1), copy);
                }
                _ => a.insert(rng.below(a.len() + 1), random_value(rng, 1)),
            },
            other => *other = if rng.chance(80) { random_scalar(rng) } else { random_value(rng, 0) },
        }
    }

    #[test]
    fn random_mutations_round_trip() {
        // 같은 키가 있는 객체는 고치지 않으므로(위 시험), 무작위 변경은 그 키 이름만 바꾼 원본에 한다
        let main = without_duplicate_keys(&isos().unwrap_or_else(template));
        assert!(Parser::parse(&main).unwrap().1.is_empty());
        fuzz(&main, 0x1505_2027_0000_0001, 240);
        for (i, small) in [template(), ISOS_LIKE.to_string(), COMPACT.to_string(), LISTS.to_string(), OBJECTS.to_string()].iter().enumerate() {
            fuzz(small, 0x5eed_0000 + i as u64, 200);
        }
    }

    /// `base` 에 무작위 변경을 `rounds` 번 하며 고친 글을 이어 쓴다(30번마다 처음 글로 돌아감).
    fn fuzz(base: &str, seed: u64, rounds: usize) {
        let mut rng = Lcg(seed);
        let mut doc = base.to_string();
        for round in 0..rounds {
            if round % 30 == 0 {
                doc = base.to_string();
            }
            let old = parse(&doc);
            let mut new = old.clone();
            for _ in 0..=rng.below(3) {
                mutate(&mut new, &mut rng, 0);
            }
            let out = patch_preserving_format(&doc, &new).unwrap_or_else(|e| panic!("{round}번째 변경 실패: {e}"));
            assert_eq!(parse(&out), new, "{round}번째: 다시 읽은 값이 다름");
            let before = top_members(&doc);
            for (k, text) in top_members(&out) {
                if old.get(&k).is_some() && old.get(&k) == new.get(&k) {
                    assert_eq!(Some(&text), before.get(&k), "{round}번째: 바뀌지 않은 최상위 멤버 {k} 의 글자가 달라짐");
                }
            }
            if round % 10 == 0 {
                assert_eq!(patch(&out, &new), out, "{round}번째: 같은 값으로 다시 고치면 글자가 같아야 함");
            }
            doc = out;
        }
    }

    #[test]
    fn isos_patch_is_fast() {
        let Some(doc) = isos() else { return };
        let mut v = parse(&doc);
        v["interfaces"][0].as_object_mut().unwrap().insert("contract".into(), json!({"auth": "bearer", "response": [{"name": "items", "type": "array"}]}));
        let t = std::time::Instant::now();
        let out = patch_preserving_format(&doc, &v).unwrap();
        let ms = t.elapsed().as_millis();
        assert_eq!(parse(&out), v);
        eprintln!("ISOS 원본({}줄) 한 번 고치기: {ms}ms", doc.lines().count());
        if !cfg!(debug_assertions) {
            assert!(ms < 100, "{ms}ms");
        }
    }
}
