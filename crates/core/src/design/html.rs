//! 설계 문서를 휴대폰과 PC 브라우저에서 읽기 좋은 한 파일 HTML 로 만든다.
//! 기존 도구의 `tools/docs-html.mjs` 와 같은 기능이다:
//!   - 외부 주소를 부르지 않는다(그림 SVG와 화면 그림 PNG를 base64로 안에 넣는다)
//!   - 좁은 화면에서는 열이 많은 표를 행 묶음 카드로 보여 준다
//!   - 번호(`RL-AD-03`, `결정 사항 3`)를 누르면 아래 시트에 그 항목의 내용이 뜬다

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
    sync::LazyLock,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::Value;

use super::{
    check::{self, CheckPolicy},
    docs,
    prose::{self, Block, Doc, Row, Section},
};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("정규식")
}

static ONLY_REF: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:(?:RQ|FN|RL|PR|IF)-[A-Z]{2}-[0-9]{2}(?:-[0-9]{2})?|UI-[A-Z]{2}-[0-9]{3}(?:-[0-9]{2})?)$"));
static LINK_TOKEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(?:RQ|FN|RL|PR|IF)-[A-Z]{2}-[0-9]{2}(?:-[0-9]{2})?(?-u:\b)|(?-u:\b)UI-[A-Z]{2}-[0-9]{3}(?:-[0-9]{2})?(?-u:\b)|결정 사항 ([0-9]+(?:, ?[0-9]+)*)|(?-u:\b)ACT-[A-Z]{2}-[0-9]{2}(?-u:\b)"));
static INLINE_TOKEN: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*([^*]+)\*\*|`([^`]+)`"));
static TWO_DIGITS: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9]{2}$"));

fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn soft(text: &str) -> String {
    esc(text).replace('/', "/<wbr>")
}

fn section_id(doc: &Doc, key: &str) -> String {
    format!("s{}-{key}", doc.no)
}

fn cards_css(t: &str) -> String {
    format!(
        r#"
  {t} {{ display: block; }}
  {t} thead {{ position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }}
  {t} tbody {{ display: block; }}
  {t} tr {{ display: block; padding: 12px 0; border-bottom: 1px solid var(--line); }}
  {t} td {{ display: grid; grid-template-columns: 5.6em minmax(0, 1fr); column-gap: 10px; padding: 2px 0; border: 0; }}
  {t} td::before {{ content: attr(data-label); color: var(--muted); font-size: 0.82em; line-height: 1.95; }}
  {t} td:empty {{ display: none; }}
  {t} td:first-child {{ display: block; font-weight: 600; padding-bottom: 4px; }}
  {t} td:first-child::before {{ content: none; }}
  {t}.lead2 tr {{ display: grid; grid-template-columns: max-content minmax(0, 1fr); column-gap: 10px; }}
  {t}.lead2 td:nth-child(2) {{ display: block; font-weight: 600; padding-bottom: 4px; }}
  {t}.lead2 td:nth-child(2)::before {{ content: none; }}
  {t}.lead2 td:nth-child(n + 3) {{ grid-column: 1 / -1; }}
  {t}.lead2 td:first-child {{ color: var(--muted); font-weight: 500; }}
  {t} tr:has(+ tr.int) {{ border-bottom: 0; padding-bottom: 6px; }}
  {t} tr.int, {t}.lead2 tr.int {{ display: block; padding-top: 0; }}
  {t} tr.int td {{ display: block; padding: 6px 10px; }}
  {t} tr.int td::before {{ display: block; }}
"#
    )
}

fn reader_css() -> String {
    format!(
        r#"
:root {{
  --bg: #ffffff; --fg: #1b1f24; --muted: #5b6470; --line: #e2e5e9; --soft: #f4f5f7; --accent: #0b5cad;
  --mark: #fff3bf; --int-bg: #fff8ea; --int-line: #d49b2a; --bar: rgba(255, 255, 255, 0.94); --shadow: rgba(20, 30, 45, 0.18);
  color-scheme: light dark;
}}
@media (prefers-color-scheme: dark) {{
  :root:not([data-theme="light"]) {{
    --bg: #14171a; --fg: #e6e8eb; --muted: #9aa4af; --line: #2b3138; --soft: #1c2126; --accent: #7db7f0;
    --mark: #4a3f12; --int-bg: #2a2314; --int-line: #9a7426; --bar: rgba(20, 23, 26, 0.94); --shadow: rgba(0, 0, 0, 0.5);
  }}
}}
* {{ box-sizing: border-box; }}
[hidden] {{ display: none !important; }}
html {{ -webkit-text-size-adjust: 100%; text-size-adjust: 100%; }}
body {{
  margin: 0; background: var(--bg); color: var(--fg);
  font: 16px/1.68 -apple-system, BlinkMacSystemFont, 'Apple SD Gothic Neo', 'Pretendard', 'Malgun Gothic', 'Noto Sans KR', sans-serif;
  word-break: keep-all; overflow-wrap: break-word;
}}
a {{ color: var(--accent); }}
button {{ font: inherit; color: inherit; }}
[id] {{ scroll-margin-top: 64px; }}
.bar {{ position: sticky; top: 0; z-index: 10; display: flex; align-items: center; gap: 12px; height: 48px; padding: 0 16px; background: var(--bar); -webkit-backdrop-filter: blur(8px); backdrop-filter: blur(8px); border-bottom: 1px solid var(--line); }}
.bar a {{ flex: none; padding: 9px 14px; margin-left: -6px; border: 1px solid var(--line); border-radius: 999px; font-size: 0.86em; font-weight: 600; text-decoration: none; color: var(--fg); background: var(--bg); line-height: 1.2; }}
#here {{ min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 0.86em; color: var(--muted); }}
.cover {{ padding: 28px 16px 8px; max-width: 1040px; margin: 0 auto; }}
.cover .title {{ margin: 6px 0 4px; font-size: 1.55em; font-weight: 700; line-height: 1.3; }}
.cover .meta {{ margin: 0 0 14px; color: var(--muted); font-size: 0.9em; }}
.badge {{ display: inline-block; margin: 0; padding: 3px 10px; border: 1px solid var(--int-line); border-radius: 999px; background: var(--int-bg); font-size: 0.8em; font-weight: 600; }}
.howto {{ margin: 0 0 12px; padding: 12px 14px 12px 30px; background: var(--soft); border-radius: 10px; font-size: 0.9em; }}
.howto li {{ margin: 2px 0; }}
.sw {{ display: inline-flex; align-items: center; gap: 8px; min-height: 44px; font-size: 0.9em; }}
.sw input {{ width: 20px; height: 20px; margin: 0; }}
html:has(#hide-int:checked) .int {{ display: none !important; }}
#toc {{ padding: 8px 16px 20px; }}
.toc-head {{ display: flex; align-items: center; justify-content: space-between; min-height: 44px; font-weight: 700; }}
.toc-head button {{ display: none; min-height: 40px; padding: 0 14px; border: 1px solid var(--line); border-radius: 999px; background: var(--bg); }}
#toc details {{ border-top: 1px solid var(--line); }}
#toc summary {{ display: flex; align-items: center; gap: 8px; min-height: 46px; cursor: pointer; list-style: none; }}
#toc summary::-webkit-details-marker {{ display: none; }}
#toc summary a {{ flex: 1; min-width: 0; padding: 10px 0; color: var(--fg); font-weight: 600; text-decoration: none; }}
#toc summary .n {{ flex: none; color: var(--muted); font-size: 0.8em; }}
#toc summary::after {{ content: '펼치기'; flex: none; padding: 4px 8px; border: 1px solid var(--line); border-radius: 6px; color: var(--muted); font-size: 0.74em; }}
#toc details[open] summary::after {{ content: '접기'; }}
#toc ol {{ margin: 0 0 10px; padding: 0; list-style: none; }}
#toc li a {{ display: block; padding: 7px 8px; border-radius: 6px; color: var(--fg); font-size: 0.9em; line-height: 1.4; text-decoration: none; }}
#toc li.l3 a {{ padding-left: 22px; color: var(--muted); font-size: 0.86em; }}
#toc a[aria-current] {{ background: var(--soft); color: var(--accent); font-weight: 600; }}
#toc .todo {{ display: flex; justify-content: space-between; gap: 8px; min-height: 46px; align-items: center; border-top: 1px solid var(--line); color: var(--muted); }}
#toc .todo span {{ font-size: 0.8em; }}
html.js #toc {{ display: none; }}
html.js.toc-open #toc {{ display: block; position: fixed; inset: 0; z-index: 20; overflow: auto; overscroll-behavior: contain; background: var(--bg); padding-bottom: 40px; }}
html.js.toc-open .toc-head {{ position: sticky; top: 0; background: var(--bg); z-index: 1; }}
html.js.toc-open .toc-head button {{ display: inline-block; }}
html.toc-open body {{ overflow: hidden; }}
main {{ padding: 0 16px 120px; max-width: 1040px; margin: 0 auto; }}
article {{ margin-top: 36px; padding-top: 26px; border-top: 6px solid var(--soft); }}
h1 {{ margin: 0 0 6px; font-size: 1.5em; line-height: 1.3; }}
h1 .no {{ margin-right: 6px; color: var(--muted); font-weight: 500; }}
.lead {{ margin: 0 0 8px; color: var(--muted); }}
h2 {{ margin: 38px 0 10px; padding-top: 16px; border-top: 1px solid var(--line); font-size: 1.2em; line-height: 1.35; }}
h3 {{ margin: 28px 0 8px; font-size: 1.04em; line-height: 1.4; }}
p, ul, ol {{ margin: 8px 0; }}
main p, main ul, main ol, .note {{ max-width: 46rem; }}
main ul, main ol {{ padding-left: 1.3em; }}
main li {{ margin: 4px 0; }}
main li.sub {{ margin-left: 1.2em; list-style-type: circle; }}
.note {{ color: var(--muted); font-size: 0.92em; }}
code {{ padding: 1px 5px; border-radius: 4px; background: var(--soft); font: 0.88em ui-monospace, 'SF Mono', Menlo, Consolas, monospace; }}
.id, a.ref {{ white-space: nowrap; font: 0.86em ui-monospace, 'SF Mono', Menlo, Consolas, monospace; }}
a.ref {{ text-decoration: underline dotted; text-underline-offset: 3px; }}
tr:target, h2:target {{ background: var(--mark); }}
.tw {{ margin: 12px 0 18px; overflow-x: auto; }}
table {{ width: 100%; border-collapse: collapse; font-size: 0.94em; }}
th {{ padding: 8px 10px; border-bottom: 2px solid var(--line); color: var(--muted); font-size: 0.84em; font-weight: 600; text-align: left; vertical-align: bottom; }}
td {{ padding: 9px 10px; border-bottom: 1px solid var(--line); vertical-align: top; }}
td:first-child, th:first-child {{ padding-left: 0; }}
table.c2 td:first-child {{ min-width: 5.5em; font-weight: 600; }}
tr:has(+ tr.int) td {{ border-bottom: 0; }}
.int {{ background: var(--int-bg); }}
tr.int {{ background: none; }}
tr.int td {{ background: var(--int-bg); border-left: 3px solid var(--int-line); border-radius: 4px; font-size: 0.92em; }}
tr.int td::before {{ content: attr(data-label); display: block; color: var(--muted); font-size: 0.82em; font-weight: 600; }}
aside.int {{ margin: 12px 0; padding: 10px 14px; max-width: 46rem; border-left: 3px solid var(--int-line); border-radius: 4px; font-size: 0.92em; }}
aside.int b {{ display: block; color: var(--muted); font-size: 0.82em; }}
aside.int p {{ margin: 4px 0; }}
.fig {{ margin: 16px 0 20px; }}
.fig button {{ display: block; width: 100%; padding: 8px; border: 1px solid var(--line); border-radius: 10px; background: #ffffff; cursor: zoom-in; }}
.fig img {{ display: block; width: 100%; height: auto; }}
.fig figcaption {{ margin-top: 6px; color: var(--muted); font-size: 0.86em; }}
.fig.shot button {{ display: inline-block; width: auto; max-width: 100%; }}
.fig.shot img {{ width: auto; max-width: 100%; max-height: 560px; }}
.fig .hint {{ display: none; }}
html.js .fig .hint {{ display: inline; }}
#sheet {{ position: fixed; left: 0; right: 0; bottom: 0; z-index: 30; max-height: 64vh; overflow: auto; overscroll-behavior: contain; padding: 10px 16px calc(14px + env(safe-area-inset-bottom)); background: var(--bg); border-top: 1px solid var(--line); border-radius: 14px 14px 0 0; box-shadow: 0 -8px 28px var(--shadow); }}
.sheet-head {{ display: flex; align-items: center; justify-content: space-between; gap: 10px; min-height: 44px; color: var(--muted); font-size: 0.84em; }}
.sheet-head button, #zoom button {{ min-height: 40px; padding: 0 14px; border: 1px solid var(--line); border-radius: 999px; background: var(--bg); }}
#sheet-body {{ font-size: 0.95em; }}
#sheet-body .kv {{ display: grid; grid-template-columns: 5.6em minmax(0, 1fr); column-gap: 10px; padding: 3px 0; }}
#sheet-body .kv > span {{ color: var(--muted); font-size: 0.82em; line-height: 1.95; }}
#sheet-body .kv.int {{ margin-top: 6px; padding: 6px 10px; border-left: 3px solid var(--int-line); border-radius: 4px; }}
#sheet-body strong {{ display: block; margin-bottom: 4px; }}
#sheet-go {{ display: inline-block; margin-top: 10px; padding: 9px 0; font-size: 0.9em; font-weight: 600; }}
#zoom {{ position: fixed; inset: 0; z-index: 40; overflow: auto; background: #ffffff; }}
#zoom img {{ display: block; width: calc(100% - 32px); min-width: 1000px; margin: 60px 16px 24px; }}
#zoom button {{ position: fixed; top: 10px; right: 12px; color: #1b1f24; background: #ffffff; border-color: #c9ced6; }}
@media (max-width: 719px) {{{}}}
@media (max-width: 1279px) {{{}}}
@media (min-width: 1100px) {{
  [id] {{ scroll-margin-top: 18px; }}
  .bar {{ display: none; }}
  .layout {{ display: grid; grid-template-columns: 300px minmax(0, 1fr); grid-template-areas: 'toc cover' 'toc main'; }}
  .cover {{ grid-area: cover; max-width: none; margin: 0; padding: 28px 32px 8px; }}
  #toc, html.js #toc {{ grid-area: toc; display: block; position: sticky; top: 0; align-self: start; height: 100vh; overflow: auto; padding: 16px 14px 40px; border-right: 1px solid var(--line); }}
  main {{ grid-area: main; margin: 0; padding: 0 32px 160px; }}
  #sheet {{ left: auto; right: 24px; bottom: 24px; width: 440px; border: 1px solid var(--line); border-radius: 14px; }}
}}
"#,
        cards_css("table.c34"),
        cards_css("table.c5")
    )
}

const CLIENT_JS: &str = r##"
(function(){
  const root = document.documentElement;
  const toc = document.getElementById('toc');
  const here = document.getElementById('here');
  const sheet = document.getElementById('sheet');
  const sheetBody = document.getElementById('sheet-body');
  const sheetWhere = document.getElementById('sheet-where');
  const sheetGo = document.getElementById('sheet-go');
  const zoom = document.getElementById('zoom');
  const zoomImg = document.getElementById('zoom-img');
  const wide = window.matchMedia('(min-width: 1100px)');
  const marks = [...document.querySelectorAll('main article, main section[id]')];
  const links = new Map([...toc.querySelectorAll('a[href^="#"]')].map((a) => [a.getAttribute('href').slice(1), a]));
  const baseTitle = here.textContent;
  let current = null, currentDoc = null, queued = false;
  const locate = () => {
    queued = false;
    const line = wide.matches ? 40 : 76;
    let found = null;
    for (const el of marks) {
      if (el.getBoundingClientRect().top <= line) found = el;
      else if (found) break;
    }
    if (found === current) return;
    current = found;
    const doc = found ? found.closest('article') : null;
    here.textContent = doc ? doc.dataset.title + (found !== doc ? ' · ' + found.dataset.title : '') : baseTitle;
    const before = toc.querySelector('[aria-current]');
    if (before) before.removeAttribute('aria-current');
    const link = found ? links.get(found.id) : null;
    if (link) link.setAttribute('aria-current', 'true');
    if (wide.matches && doc !== currentDoc) {
      for (const d of toc.querySelectorAll('details')) d.open = Boolean(doc) && d.dataset.doc === doc.id;
    }
    if (wide.matches && link) link.scrollIntoView({ block: 'nearest' });
    currentDoc = doc;
  };
  const queue = () => { if (!queued) { queued = true; requestAnimationFrame(locate); } };
  window.addEventListener('scroll', queue, { passive: true });
  window.addEventListener('resize', queue);
  locate();
  const closeToc = () => root.classList.remove('toc-open');
  const openToc = () => {
    root.classList.add('toc-open');
    if (currentDoc) for (const d of toc.querySelectorAll('details')) if (d.dataset.doc === currentDoc.id) d.open = true;
    const now = toc.querySelector('[aria-current]');
    if (now) now.scrollIntoView({ block: 'center' });
  };
  const showRef = (id) => {
    const el = document.getElementById(id);
    if (!el) return false;
    const doc = el.closest('article');
    sheetBody.textContent = '';
    sheetWhere.textContent = doc ? doc.dataset.title : '';
    if (el.tagName === 'TR') {
      const rows = [el];
      if (el.nextElementSibling && el.nextElementSibling.classList.contains('int')) rows.push(el.nextElementSibling);
      for (const tr of rows) {
        for (const td of tr.cells) {
          if (!td.textContent.trim()) continue;
          const item = document.createElement('div');
          item.className = tr === el ? 'kv' : 'kv int';
          const key = document.createElement('span');
          key.textContent = td.dataset.label || '';
          const value = document.createElement('div');
          for (const node of td.childNodes) value.append(node.cloneNode(true));
          item.append(key, value);
          sheetBody.append(item);
        }
      }
    } else {
      const title = document.createElement('strong');
      title.textContent = el.textContent;
      sheetBody.append(title);
      const note = el.parentElement.querySelector(':scope > .note');
      if (note) sheetBody.append(note.cloneNode(true));
    }
    sheetGo.setAttribute('href', '#' + id);
    sheet.hidden = false;
    sheet.scrollTop = 0;
    return true;
  };
  document.addEventListener('click', (event) => {
    const t = event.target;
    if (t.closest('.bar a')) { if (!wide.matches) { event.preventDefault(); openToc(); } return; }
    if (t.closest('#toc-close') || t.closest('#toc a')) { closeToc(); return; }
    const ref = t.closest('a.ref');
    if (ref) { if (showRef(ref.getAttribute('href').slice(1))) event.preventDefault(); return; }
    if (t.closest('#sheet-close') || t.closest('#sheet-go') || (!sheet.hidden && !t.closest('#sheet'))) sheet.hidden = true;
    const fig = t.closest('.fig button');
    if (fig) {
      const img = fig.querySelector('img');
      zoomImg.src = img.src; zoomImg.alt = img.alt;
      zoom.hidden = false; zoom.scrollTop = 0; zoom.scrollLeft = 0;
      return;
    }
    if (t.closest('#zoom-close')) zoom.hidden = true;
  });
  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') return;
    sheet.hidden = true; zoom.hidden = true; closeToc();
  });
})();
"##;

fn linkify(text: &str, self_id: Option<&str>, anchors: &HashSet<String>) -> String {
    let mut out = String::new();
    let mut last = 0usize;
    for caps in LINK_TOKEN.captures_iter(text) {
        let m = caps.get(0).unwrap();
        out.push_str(&soft(&text[last..m.start()]));
        if let Some(nums) = caps.get(1) {
            out.push_str("결정 사항 ");
            let mut cursor = 0usize;
            let raw = nums.as_str();
            for part in raw.split(',') {
                if cursor > 0 {
                    out.push(',');
                }
                let trimmed = part.trim_start();
                let lead = &part[..part.len() - trimmed.len()];
                out.push_str(lead);
                let key = format!("decision-{trimmed}");
                if anchors.contains(&key) {
                    out.push_str(&format!(r##"<a class="ref" href="#ref-{key}">{}</a>"##, esc(trimmed)));
                } else {
                    out.push_str(&esc(trimmed));
                }
                cursor += 1;
            }
        } else {
            let tok = m.as_str();
            if anchors.contains(tok) && self_id != Some(tok) {
                out.push_str(&format!(r##"<a class="ref" href="#ref-{}">{}</a>"##, esc(tok), esc(tok)));
            } else {
                out.push_str(&format!(r#"<span class="id">{}</span>"#, esc(tok)));
            }
        }
        last = m.end();
    }
    out.push_str(&soft(&text[last..]));
    out
}

fn rich(text: &str, self_id: Option<&str>, anchors: &HashSet<String>) -> String {
    let mut out = String::new();
    let mut last = 0usize;
    for caps in INLINE_TOKEN.captures_iter(text) {
        let m = caps.get(0).unwrap();
        out.push_str(&linkify(&text[last..m.start()], self_id, anchors));
        if let Some(bold) = caps.get(1) {
            out.push_str("<strong>");
            out.push_str(&linkify(bold.as_str(), self_id, anchors));
            out.push_str("</strong>");
        } else if let Some(code) = caps.get(2) {
            out.push_str("<code>");
            out.push_str(&soft(code.as_str()));
            out.push_str("</code>");
        }
        last = m.end();
    }
    out.push_str(&linkify(&text[last..], self_id, anchors));
    out
}

fn render_table(columns: &[String], rows: &[Row], markdown: bool, internal: bool, anchors: &HashSet<String>, row_id: &dyn Fn(&Row) -> Option<String>) -> String {
    let n = columns.len().max(1);
    let mut cls = vec![if n <= 2 { "c2" } else if n <= 4 { "c34" } else { "c5" }];
    if n > 2 && columns.first().map(String::as_str) == Some("번호") {
        cls.push("lead2");
    }
    let mut body = Vec::new();
    for row in rows {
        let id = row_id(row);
        let self_id = id.as_deref().filter(|s| !s.starts_with("decision-"));
        let mut tds = String::new();
        for (i, text) in row.cells.iter().enumerate() {
            let label = columns.get(i).map(String::as_str).unwrap_or("");
            if text.is_empty() {
                tds.push_str(&format!(r#"<td data-label="{}"></td>"#, esc(label)));
            } else {
                let rendered = if markdown { rich(text, self_id, anchors) } else { linkify(text, self_id, anchors) };
                tds.push_str(&format!(r#"<td data-label="{}"><span>{rendered}</span></td>"#, esc(label)));
            }
        }
        let tr_id = id.as_deref().map(|s| format!(r#" id="ref-{}""#, esc(s))).unwrap_or_default();
        let mut line = format!("<tr{tr_id}>{tds}</tr>");
        if internal && !row.internal.is_empty() {
            line.push_str(&format!("\n<tr class=\"int\"><td colspan=\"{n}\" data-label=\"내부 메모\"><span>{}</span></td></tr>", linkify(&row.internal, None, anchors)));
        }
        body.push(line);
    }
    let ths: String = columns.iter().map(|c| format!("<th>{}</th>", esc(c))).collect();
    format!("<div class=\"tw\"><table class=\"{}\"><thead><tr>{ths}</tr></thead><tbody>\n{}\n</tbody></table></div>", cls.join(" "), body.join("\n"))
}

fn shot_html(shots: Option<&HashMap<String, Vec<u8>>>, screen: &str, title: &str) -> String {
    let Some(png) = shots.and_then(|map| map.get(screen)) else { return String::new() };
    let src = format!("data:image/png;base64,{}", STANDARD.encode(png));
    format!(
        "<figure class=\"fig shot\"><button type=\"button\" aria-label=\"화면 그림 크게 보기: {t}\"><img alt=\"{t} 화면\" src=\"{src}\" loading=\"lazy\"></button><figcaption>{t} 화면(기본 상태)<span class=\"hint\"> · 누르면 크게 보임</span></figcaption></figure>\n",
        t = esc(title)
    )
}

/// 설계 폴더(`design/` 또는 `versions/<버전>/`)의 문서를 읽기용 한 파일 HTML 로 만든다.
/// `shots` 에 화면별 PNG를 넣으면 화면 정의서의 각 화면 절 위에 기본 상태 그림을 싣는다.
pub fn render_folder(base: &Path, label: &str, date: &str, internal: bool, shots: Option<&HashMap<String, Vec<u8>>>) -> Result<String, String> {
    let raw: Value = fs::read_to_string(base.join("model.json")).map_err(|_| "원본(model.json)을 찾지 못했습니다".to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| format!("원본을 읽지 못했습니다: {e}")))?;
    let project = raw.pointer("/meta/project").and_then(Value::as_str).unwrap_or("").to_string();
    // 회의용은 내부 메모와 함께, 예전 초안이 보이는 칸에 남긴 기존 코드 경로도 뺀다(회의용 보기와 같은 원본)
    let model = if internal { raw } else { check::strip_legacy_paths(check::strip_internal(&raw)) };
    let model_docs = docs::build_docs(&model);

    let mut names: Vec<String> = fs::read_dir(base.join("docs")).map(|entries| entries.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|f| prose::prose_no(f).is_some()).collect()).unwrap_or_default();
    names.sort();
    let mut prose_docs = Vec::new();
    let mut plain_texts = Vec::new();
    for file in names {
        let no = prose::prose_no(&file).expect("번호");
        let text = fs::read_to_string(base.join("docs").join(&file)).map_err(|e| format!("docs/{file} 을 읽지 못했습니다: {e}"))?;
        let kept = if internal { text } else { prose::strip_internal_blocks(&text, false) };
        let doc = prose::parse_prose(&kept, no);
        if !doc.problems.is_empty() {
            return Err(format!("docs/{file} 의 형식이 맞지 않아 내보내지 않았습니다(검사로 확인):\n{}", doc.problems.join("\n")));
        }
        plain_texts.push((file, kept));
        prose_docs.push(doc);
    }

    let mut composed = docs::compose_docs(model_docs.clone(), &prose_docs);
    for doc in &composed {
        if !doc.problems.is_empty() {
            return Err(format!("{} {} 의 글과 뽑은 표가 맞지 않아 내보내지 않았습니다(검사로 확인):\n{}", doc.no, doc.title, doc.problems.join("\n")));
        }
    }
    if !prose_docs.is_empty() {
        composed.push(docs::build_trace(&model, &prose_docs));
    }
    composed.sort_by(|a, b| a.no.cmp(&b.no));

    // 회의용이면 내부 표기 검사(Markdown 내보내기와 같은 기준)
    if !internal {
        let policy = CheckPolicy::load(base);
        if !policy.config_errors.is_empty() {
            return Err(policy.config_errors.join("\n"));
        }
        let mut hits = Vec::new();
        for (name, text) in &plain_texts {
            for (n, line) in text.split('\n').enumerate() {
                if let Some(hit) = policy.export_leak_in(line) {
                    hits.push(format!("{name} {}행: {hit}", n + 1));
                }
            }
        }
        for doc in &model_docs {
            let md = docs::doc_to_markdown(doc, false);
            for (n, line) in md.split('\n').enumerate() {
                if let Some(hit) = policy.export_leak_in(line) {
                    hits.push(format!("{} {} {}행: {hit}", doc.no, doc.title, n + 1));
                }
            }
        }
        if !hits.is_empty() {
            return Err(format!("내부 표기가 남아 있어 내보내지 않았습니다:\n{}", hits.into_iter().take(20).collect::<Vec<_>>().join("\n")));
        }
    }

    Ok(render_docs(&project, label, date, internal, &composed, |src| fs::read(base.join("assets").join(src)).ok(), shots))
}

pub fn render_docs(project: &str, label: &str, date: &str, internal: bool, all_docs: &[Doc], read_figure: impl Fn(&str) -> Option<Vec<u8>>, shots: Option<&HashMap<String, Vec<u8>>>) -> String {
    let mut anchors: HashSet<String> = HashSet::new();
    for doc in all_docs {
        if doc.prose {
            if doc.no == "01" {
                for num in prose::decision_numbers(doc) {
                    anchors.insert(format!("decision-{num}"));
                }
            }
            for section in &doc.sections {
                if ONLY_REF.is_match(&section.number) {
                    anchors.insert(section.number.clone());
                }
                for b in &section.blocks {
                    if let Block::Table { generated: Some(_), rows, .. } = b {
                        for row in rows {
                            if ONLY_REF.is_match(&row.target.id) {
                                anchors.insert(row.target.id.clone());
                            }
                        }
                    }
                }
            }
            continue;
        }
        if doc.derived {
            continue;
        }
        for section in &doc.sections {
            if ONLY_REF.is_match(&section.id) {
                anchors.insert(section.id.clone());
            }
            for row in &section.rows {
                if ONLY_REF.is_match(&row.target.id) {
                    anchors.insert(row.target.id.clone());
                }
            }
        }
    }

    let render_block = |doc: &Doc, section: &Section, b: &Block| -> String {
        match b {
            Block::P { text, .. } => format!("<p>{}</p>", rich(text, None, &anchors)),
            Block::List { ordered, items } => {
                let tag = if *ordered { "ol" } else { "ul" };
                let lis: String = items.iter().map(|it| format!("<li{}>{}</li>", if it.depth > 0 { r#" class="sub""# } else { "" }, rich(&it.text, None, &anchors))).collect();
                format!("<{tag}>{lis}</{tag}>")
            }
            Block::Table { columns, rows, generated, .. } => {
                let decisions = doc.no == "01" && section.number == "4.2";
                if generated.is_some() {
                    render_table(columns, rows, false, internal, &anchors, &|row| anchors.contains(&row.target.id).then(|| row.target.id.clone()))
                } else {
                    render_table(columns, rows, true, internal, &anchors, &|row| {
                        let first = row.cells.first()?;
                        let key = format!("decision-{first}");
                        (decisions && anchors.contains(&key)).then_some(key)
                    })
                }
            }
            Block::Figure { alt, src, .. } => match read_figure(src) {
                Some(bytes) => {
                    let mime = if src.ends_with(".png") { "image/png" } else { "image/svg+xml" };
                    let data = format!("data:{mime};base64,{}", STANDARD.encode(bytes));
                    format!(
                        "<figure class=\"fig\"><button type=\"button\" aria-label=\"그림 크게 보기: {a}\"><img alt=\"{a}\" src=\"{data}\"></button><figcaption>{a}<span class=\"hint\"> · 누르면 크게 보임</span></figcaption></figure>",
                        a = esc(alt)
                    )
                }
                None => format!("<p class=\"note\">(그림 없음: {})</p>", esc(src)),
            },
            Block::Internal { text } if internal => {
                let ps: String = text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|line| format!("<p>{}</p>", rich(line, None, &anchors))).collect();
                format!("<aside class=\"int\"><b>내부 메모</b>{ps}</aside>")
            }
            _ => String::new(),
        }
    };

    let mut articles = Vec::new();
    for doc in all_docs {
        let body = if doc.prose {
            doc.sections
                .iter()
                .map(|section| {
                    let inner: String = section.blocks.iter().map(|b| render_block(doc, section, b)).collect::<Vec<_>>().join("\n");
                    if section.number == "0" {
                        return inner;
                    }
                    let tag = if section.level == 2 { "h2" } else { "h3" };
                    let ref_id = if ONLY_REF.is_match(&section.number) && anchors.contains(&section.number) { format!(r#" id="ref-{}""#, esc(&section.number)) } else { String::new() };
                    let shot = if !section.screen.is_empty() { shot_html(shots, &section.screen, &section.title) } else { String::new() };
                    format!("<section id=\"{}\" data-title=\"{}\">\n<{tag}{ref_id}>{}</{tag}>\n{shot}{inner}\n</section>", esc(&section_id(doc, &section.number)), esc(&section.title), esc(&section.title))
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            let mut parts = Vec::new();
            if !doc.intro.is_empty() {
                parts.push(format!("<p class=\"lead\">{}</p>", esc(&doc.intro)));
            }
            for section in &doc.sections {
                let ref_id = if anchors.contains(&section.id) { format!(r#" id="ref-{}""#, esc(&section.id)) } else { String::new() };
                let note = if section.note.is_empty() { String::new() } else { format!("<p class=\"note\">{}</p>", linkify(&section.note, None, &anchors)) };
                let shot = if !section.screen.is_empty() { shot_html(shots, &section.screen, &section.title) } else { String::new() };
                let derived = doc.derived;
                let rows = render_table(&section.columns, &section.rows, false, internal, &anchors, &|row| (!derived && anchors.contains(&row.target.id)).then(|| row.target.id.clone()));
                parts.push(format!(
                    "<section id=\"{}\" data-title=\"{}\">\n<h2{ref_id}>{}</h2>\n{shot}{note}\n{rows}\n</section>",
                    esc(&section_id(doc, &section.id)),
                    esc(&section.title),
                    linkify(&section.title, Some(&section.id), &anchors)
                ));
            }
            parts.join("\n")
        };
        articles.push(format!("<article id=\"d{}\" data-title=\"{}\">\n<h1><span class=\"no\">{}</span>{}</h1>\n{body}\n</article>", esc(&doc.no), esc(&format!("{} {}", doc.no, doc.title)), esc(&doc.no), esc(&doc.title)));
    }

    // 목차(01 설계 개요 1.2 문서 목록에 있는 미작성 문서까지 표시)
    let mut listed: HashMap<String, String> = HashMap::new();
    if let Some(d01) = all_docs.iter().find(|d| d.prose && d.no == "01")
        && let Some(sec) = d01.sections.iter().find(|s| s.number == "1.2")
        && let Some(Block::Table { rows, .. }) = sec.blocks.iter().find(|b| matches!(b, Block::Table { .. }))
    {
        for r in rows {
            if let Some(no) = r.cells.first().filter(|c| TWO_DIGITS.is_match(c)) {
                listed.insert(no.clone(), r.cells.get(1).cloned().unwrap_or_default());
            }
        }
    }
    let have: HashMap<&str, &Doc> = all_docs.iter().map(|d| (d.no.as_str(), d)).collect();
    let mut numbers: BTreeSet<String> = listed.keys().cloned().collect();
    numbers.extend(all_docs.iter().map(|d| d.no.clone()));
    let missing = numbers.iter().filter(|no| !have.contains_key(no.as_str())).count();
    let mut toc = Vec::new();
    for no in &numbers {
        if let Some(doc) = have.get(no.as_str()) {
            let count = docs::size_label(doc);
            let items: String = doc
                .sections
                .iter()
                .filter(|s| s.number != "0")
                .map(|s| {
                    let cls = if doc.prose && s.level == 3 { "l3" } else { "l2" };
                    let key = if doc.prose { &s.number } else { &s.id };
                    format!("<li class=\"{cls}\"><a href=\"#{}\">{}</a></li>", esc(&section_id(doc, key)), esc(&s.title))
                })
                .collect();
            toc.push(format!("<details data-doc=\"d{no}\"><summary><a href=\"#d{no}\">{no} {}</a><span class=\"n\">{count}</span></summary><ol>{items}</ol></details>", esc(&doc.title)));
        } else {
            let title = listed.get(no).map(String::as_str).unwrap_or("");
            toc.push(format!("<div class=\"todo\">{no} {}<span>작성 전</span></div>", esc(title)));
        }
    }

    let title = if project.is_empty() { "설계 문서".to_string() } else { format!("{project} 설계 문서") };
    let missing_note = if missing > 0 { format!(", {missing}종 작성 전") } else { String::new() };
    let meta = format!("{label} 기준 · {date} 만듦 · 문서 {}종 수록{missing_note}", all_docs.len());
    let mut howto = vec!["밑줄 친 번호를 누르면 그 항목의 내용이 화면 아래에 뜸", "그림을 누르면 원래 크기로 보임"];
    if internal {
        howto.push("노란 띠가 붙은 글은 내부 메모. 회의용 보기와 제출본에는 없음");
    }
    let howto_li: String = howto.iter().map(|l| format!("<li>{}</li>", esc(l))).collect();
    let badge = if internal { "<p class=\"badge\">내부 열람용 · 밖으로 보내지 않음</p>" } else { "" };
    let hide_toggle = if internal { "<label class=\"sw\"><input type=\"checkbox\" id=\"hide-int\">내부 메모 숨기기</label>" } else { "" };

    format!(
        "<!doctype html>\n<html lang=\"ko\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{t}</title>\n<script>document.documentElement.className = 'js';</script>\n<style>{css}</style>\n</head>\n<body>\n<header class=\"bar\"><a href=\"#toc\">목차</a><span id=\"here\">{t}</span></header>\n<div class=\"layout\">\n<div class=\"cover\" id=\"top\">\n{badge}\n<p class=\"title\">{t}</p>\n<p class=\"meta\">{meta}</p>\n<ul class=\"howto\">{howto_li}</ul>\n{hide_toggle}\n</div>\n<nav id=\"toc\" aria-label=\"목차\">\n<div class=\"toc-head\"><span>목차</span><button type=\"button\" id=\"toc-close\">닫기</button></div>\n{toc}\n</nav>\n<main>\n{articles}\n</main>\n</div>\n<div id=\"sheet\" role=\"dialog\" aria-label=\"가리키는 항목\" hidden>\n<div class=\"sheet-head\"><span id=\"sheet-where\"></span><button type=\"button\" id=\"sheet-close\">닫기</button></div>\n<div id=\"sheet-body\"></div>\n<a id=\"sheet-go\" href=\"#top\">이 항목이 있는 곳으로 이동</a>\n</div>\n<div id=\"zoom\" hidden><button type=\"button\" id=\"zoom-close\">닫기</button><img id=\"zoom-img\" alt=\"\"></div>\n<script>{js}</script>\n</body>\n</html>\n",
        t = esc(&title),
        css = reader_css(),
        meta = esc(&meta),
        toc = toc.join("\n"),
        articles = articles.join("\n"),
        js = CLIENT_JS,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn renders_self_contained_html_and_respects_internal_flag() {
        let dir = std::env::temp_dir().join(format!("feedev-html-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::create_dir_all(dir.join("assets/figures")).unwrap();
        let model = json!({
            "meta": { "project": "예시 프로젝트" },
            "apps": [{ "id": "web", "label": "사용자", "widths": ["pc"] }],
            "requirements": [{ "id": "RQ-EX-01", "text": "공지 보기", "source": "계약 1조", "internal": { "note": "비밀 메모" } }],
            "functions": [{ "id": "FN-EX-01", "name": "공지 조회", "actor": "사용자", "requirements": ["RQ-EX-01"] }],
            "rules": [{ "id": "RL-EX-01", "name": "정렬", "text": "최신순 정렬", "status": "설계 기준" }],
            "processes": [{ "id": "PR-EX-01", "name": "확인", "steps": [{ "id": "PR-EX-01-01", "actor": "사용자", "text": "열기", "screen": "UI-EX-010", "functions": ["FN-EX-01"] }] }],
            "interfaces": [{ "id": "IF-EX-01", "name": "공지", "method": "GET", "path": "/notices", "service": "api", "function": "FN-EX-01" }],
            "actions": [{ "id": "ACT-EX-01", "interface": "IF-EX-01", "access": "로그인 사용자", "steps": [{ "node": "svc:api", "text": "조회", "rules": ["RL-EX-01"] }] }],
            "screens": [{ "id": "UI-EX-010", "app": "web", "title": "공지 목록", "desc": "목록을 보는 화면", "states": [{ "id": "normal", "label": "기본" }],
                "elements": [{ "id": "UI-EX-010-01", "label": "목록", "type": "목록", "desc": "공지를 나열함", "function": "FN-EX-01", "rules": ["RL-EX-01"], "action": "ACT-EX-01" }] }]
        });
        fs::write(dir.join("model.json"), serde_json::to_string(&model).unwrap()).unwrap();
        fs::write(dir.join("assets/figures/sys.svg"), "<svg></svg>").unwrap();
        fs::write(dir.join("docs/01-설계-개요.md"), "# 설계 개요\n\n## 1. 개요\n\n조건 RL-EX-01 과 결정 사항 1 참고.\n\n![그림](figures/sys.svg)\n\n:::internal\n내부 전용 글\n:::\n\n## 4.2 결정 사항\n\n| 번호 | 항목 |\n|---|---|\n| 1 | 정렬 기준 |\n\n## 9. 계약 요건과의 대응\n\n| 계약 요건 | 이 문서의 위치 |\n|---|---|\n| 조항 1 | 1 |\n").unwrap();

        let ext = render_folder(&dir, "v0.1", "2026-11-23", false, None).unwrap();
        assert!(ext.contains("예시 프로젝트 설계 문서") && ext.contains("href=\"#ref-RL-EX-01\"") && ext.contains("href=\"#ref-decision-1\""));
        assert!(ext.contains("data:image/svg+xml;base64,"));
        assert!(!ext.contains("비밀 메모") && !ext.contains("내부 전용 글") && !ext.contains("내부 열람용"));

        let mut shots = HashMap::new();
        shots.insert("UI-EX-010".to_string(), vec![137, 80, 78, 71]);
        let int = render_folder(&dir, "v0.1", "2026-11-23", true, Some(&shots)).unwrap();
        assert!(int.contains("비밀 메모") && int.contains("내부 전용 글") && int.contains("내부 열람용"));
        assert!(int.contains("data:image/png;base64,"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// 예전 초안으로 이미 만든 버전은 요구사항 출처에 기존 코드 파일 경로를 적었다. 회의용으로 내보내는 문서(HTML·Markdown)에는
    /// 그 경로 대신 '기존 시스템'이 나오고, 내부용 내보내기에는 경로가 남는다(회의용 보기와 같은 거르기)
    #[test]
    fn meeting_exports_of_old_drafts_show_no_legacy_code_paths() {
        let dir = std::env::temp_dir().join(format!("feedev-html-legacy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("docs")).unwrap();
        let model = json!({
            "meta": { "project": "주문 관리 리빌드" },
            "apps": [{ "id": "web", "label": "사용자", "widths": ["pc"] }],
            "requirements": [
                { "id": "RQ-AN-01", "text": "주문 목록 조회", "source": "src/main/java/com/acme/order/web/OrderController.java" },
                { "id": "RQ-AN-02", "text": "주문 취소", "source": "계약 2조" }
            ],
            "functions": [{ "id": "FN-AN-01", "name": "주문 목록", "actor": "사용자", "requirements": ["RQ-AN-01", "RQ-AN-02"] }],
            "interfaces": [{ "id": "IF-AN-01", "name": "주문 목록", "method": "GET", "path": "/api/orders", "service": "api", "function": "FN-AN-01",
                "asIs": { "method": "GET", "path": "/api/orders", "file": "src/main/java/com/acme/order/web/OrderController.java", "disposition": "현행 유지" } }],
            "screens": [{ "id": "UI-AN-010", "app": "web", "title": "주문 목록", "desc": "주문을 보는 화면", "asIsSource": "src/main/resources/templates/order-list.html", "states": [{ "id": "normal", "label": "기본" }],
                "elements": [{ "id": "UI-AN-010-01", "label": "목록", "type": "목록", "desc": "주문을 나열함", "function": "FN-AN-01" }] }]
        });
        fs::write(dir.join("model.json"), serde_json::to_string(&model).unwrap()).unwrap();
        fs::write(dir.join("docs/02-요구사항-정의서.md"), "# 요구사항 정의서\n\n## 1. 개요\n\n- 기능 요구사항 목록임\n\n## 2. 요구사항 목록\n\n@표 requirements\n").unwrap();

        // HTML 은 긴 경로를 줄 바꿀 수 있게 '/' 뒤에 <wbr> 를 넣는다. 글자만 보려고 뺀다
        let page = render_folder(&dir, "v0.1", "2026-11-30", false, None).unwrap().replace("<wbr>", "");
        let md = crate::design::export::markdown(&dir, false).unwrap();
        let md_text: String = md.files.iter().map(|f| f.text.as_str()).collect();
        for out in [&page, &md_text] {
            assert!(!out.contains("src/main") && !out.contains(".java") && !out.contains("templates/"), "회의용 내보내기에 기존 코드 경로");
            assert!(out.contains("기존 시스템") && out.contains("계약 2조"), "출처 칸이 비거나 자료 출처가 사라짐");
        }
        let int = render_folder(&dir, "v0.1", "2026-11-30", true, None).unwrap().replace("<wbr>", "");
        assert!(int.contains("src/main/java/com/acme/order/web/OrderController.java"), "내부용 내보내기에는 출처 경로가 남아야 함");
        fs::remove_dir_all(&dir).unwrap();
    }
}
