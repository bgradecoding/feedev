// 글로 쓰는 설계 문서(design/docs/*.md)를 읽어, 문서 보기가 쓰는 모양으로 바꾼다.
// 같은 일을 하는 Rust 쪽은 crates/core/src/design/prose.rs 다. 두 쪽은 같은 결과를 내야 한다.
// 화면 그리기나 파일 읽기는 하지 않는다. 받은 글만 읽는다.
//
// 받는 글의 형식(AGENTS.md '글로 쓰는 설계 문서' 절과 같다)
//   # 문서 제목                      첫 줄
//   ## 1. 절 제목 · ### 1.1 소절 제목   번호가 있어야 한다. 번호가 코멘트 대상의 번호가 된다
//   문단 · 목록(- 또는 1.) · 표(| 로 시작) · 그림(![설명](figures/파일.svg))
//   :::internal … :::                내부 메모. 회의용 보기와 내보내기에서 빠진다
//   @표 이름                         원본에서 뽑는 문서(02·03·04·05·08)에 글을 붙일 때, 뽑은 표가 들어갈 자리(docs-model.js 의 composeDocs)
//
// 돌려주는 모양은 docs-model.js 의 문서와 같은 틀이다. 절마다 blocks(그릴 내용)와 rows(코멘트 대상 목록)를 가진다.

// 앞에 빈칸이 있어도 내부 메모 표시로 본다. 들여 쓴 표시를 못 알아보고 내부 메모를 내보내는 일이 없게 하려는 것이다.
const INTERNAL_OPEN = /^\s*:::internal\s*$/;
const INTERNAL_CLOSE = /^\s*:::\s*$/;
const HEADING = /^(#{2,3})\s+(\d+(?:\.\d+)*)\.?\s+(.+?)\s*$/;
const FIGURE = /^!\[([^\]]*)\]\((figures\/[A-Za-z0-9._-]+\.(?:svg|png))\)\s*$/;
const BULLET = /^(\s*)-\s+(.+)$/;
const ORDERED = /^(\s*)\d+\.\s+(.+)$/;
const TABLE_RULE = /^\|(\s*:?-{3,}:?\s*\|)+\s*$/;
/** 뽑은 표가 들어갈 자리. '@표 PR-BK-01'은 그 이름의 표 하나, '@표 *'는 아직 놓이지 않은 표 전부. */
export const SLOT = /^@표\s+(\S+)\s*$/;

// 글 문서가 다른 항목을 가리킬 때 적는 모양. 검사 도구와 읽기용 HTML 이 같은 정의를 쓴다.
// 부를 때마다 새 정규식을 돌려준다(전역 정규식은 읽은 위치를 기억하므로 함께 쓰면 어긋난다).
/** 설계 원본의 번호(요구사항·기능·동작 조건·프로세스·인터페이스·화면). */
export const refPattern = () => /\b(?:RQ|FN|RL|PR|IF)-[A-Z]{2}-\d{2}(?:-\d{2})?\b|\bUI-[A-Z]{2}-\d{3}(?:-\d{2})?\b/g;
/** '결정 사항 3' 또는 '결정 사항 3, 26'. 번호는 01 설계 개요 4.2 표의 첫 칸이다. */
export const decisionPattern = () => /결정 사항 (\d+(?:, ?\d+)*)/g;
/**
 * 01 설계 개요의 결정 사항 표(4.2)에서 번호가 있는 행을 돌려준다.
 * @param {object} doc  parseProse 로 읽은 01 설계 개요
 * @returns {Array<{ cells: string[] }>}
 */
export const decisionRows = (doc) => (doc.sections.find((sec) => sec.number === '4.2')?.blocks.find((b) => b.kind === 'table')?.rows ?? []).filter((row) => /^\d+$/.test(row.cells[0]));

/**
 * 내부 메모 묶음을 뺀 글을 돌려준다. 닫는 줄이 없는 묶음은 문서 끝까지 뺀다(덜 빼는 쪽으로 틀리지 않게).
 * @param {string} text
 * @param {{ keepLines?: boolean }} [options]  keepLines 이면 뺀 줄을 빈 줄로 남겨 행 번호를 지킨다(검사 도구용)
 * @returns {string}
 */
export function stripInternalBlocks(text, { keepLines = false } = {}) {
  const out = [];
  let inside = false;
  for (const line of text.split('\n')) {
    if (inside || INTERNAL_OPEN.test(line)) {
      inside = inside ? !INTERNAL_CLOSE.test(line) : true;
      if (keepLines) out.push('');
      continue;
    }
    out.push(line);
  }
  return keepLines ? out.join('\n') : out.join('\n').replace(/\n{3,}/g, '\n\n');
}

/**
 * 글 안의 굵게(**…**)와 코드(`…`) 표시를 조각으로 나눈다. 화면은 조각을 글자로만 넣는다(HTML 로 풀지 않는다).
 * @param {string} text
 * @returns {Array<{ t: 'text' | 'b' | 'code', v: string }>}
 */
export function inlineTokens(text) {
  const tokens = [];
  const pattern = /\*\*([^*]+)\*\*|`([^`]+)`/g;
  let last = 0;
  for (const m of text.matchAll(pattern)) {
    if (m.index > last) tokens.push({ t: 'text', v: text.slice(last, m.index) });
    tokens.push(m[1] !== undefined ? { t: 'b', v: m[1] } : { t: 'code', v: m[2] });
    last = m.index + m[0].length;
  }
  if (last < text.length) tokens.push({ t: 'text', v: text.slice(last) });
  return tokens;
}

const plain = (text) => text.replace(/\*\*([^*]+)\*\*/g, '$1').replace(/`([^`]+)`/g, '$1');
/**
 * 글의 앞부분을 UTF-16 단위로 max 개까지 딴다(Rust 쪽 `String::from_utf16_lossy` 로 딴 것과 같은 글).
 * 이모지처럼 두 단위로 된 글자의 가운데에서 잘리면 남은 반쪽은 '�'로 바꾼다. 반쪽 글자는 JSON 으로 보내면
 * 서버가 요청을 읽지 못해(코멘트 대상 이름 등) 그 항목에 코멘트를 달 수 없게 된다
 * @param {string} text
 * @param {number} max
 * @returns {string}
 */
export const clipUnits = (text, max) => {
  const t = String(text ?? '');
  if (t.length <= max) return t;
  const cut = t.slice(0, Math.max(0, max));
  return /[\uD800-\uDBFF]$/.test(cut) ? `${cut.slice(0, -1)}\uFFFD` : cut;
};
const excerpt = (text, max = 60) => {
  const t = plain(text).replace(/\s+/g, ' ').trim();
  return t.length > max ? `${clipUnits(t, max - 1)}…` : t;
};
const cells = (line) =>
  line
    .trim()
    .replace(/^\|/, '')
    .replace(/\|$/, '')
    .split(/(?<!\\)\|/)
    .map((c) => c.trim().replaceAll('\\|', '|'));

/**
 * @param {string} text  문서 한 개의 글
 * @param {{ no: string }} info  문서 번호(파일 이름 앞의 두 자리)
 * @returns {object} 문서. problems 에 형식 오류가 담긴다(검사 도구가 읽는다)
 */
export function parseProse(text, { no }) {
  const docId = `D${no}`;
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  const problems = [];
  const title = /^#\s+(.+?)\s*$/.exec(lines[0] ?? '')?.[1] ?? '';
  if (!title) problems.push('첫 줄이 문서 제목(# 제목)이 아님');
  // 내부 메모 표시는 한 줄에 그것만 적는다. 글 중간에 섞인 표시는 묶음으로 읽히지 않아 내부 메모가 그대로 나간다.
  lines.forEach((line, n) => {
    if (line.includes(':::') && !INTERNAL_OPEN.test(line) && !INTERNAL_CLOSE.test(line)) problems.push(`${n + 1}행: 내부 메모 표시(:::internal, :::)는 한 줄에 그것만 적어야 함`);
  });
  const docLabel = `${no} ${title}`;
  const target = (id, label, context) => ({ type: 'section', id, label, context, screen: '', state: '' });

  const sections = [];
  const seen = new Set();
  let section = null;
  const openSection = (number, level, heading) => {
    const id = `${docId}-${number}`;
    if (seen.has(id)) problems.push(`절 번호 중복: ${number}`);
    seen.add(id);
    section = { id, number, level, title: heading, target: target(id, heading || docLabel, docLabel), blocks: [], rows: [] };
    if (number !== '0') section.rows.push({ target: section.target });
    sections.push(section);
  };
  openSection('0', 1, '');
  const context = () => (section.title ? `${docLabel} · ${section.title}` : docLabel);
  let blockNo = 0;
  const nextId = () => `${section.id}-b${++blockNo}`;
  const add = (block, targets) => {
    section.blocks.push(block);
    for (const t of targets) section.rows.push({ target: t });
  };

  let i = 1;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      i++;
      continue;
    }
    if (INTERNAL_OPEN.test(line)) {
      const body = [];
      i++;
      while (i < lines.length && !INTERNAL_CLOSE.test(lines[i])) body.push(lines[i++]);
      if (i >= lines.length) problems.push('닫지 않은 내부 메모 묶음(:::internal)');
      i++;
      add({ kind: 'internal', text: body.join('\n').trim() }, []);
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading) {
      blockNo = 0;
      openSection(heading[2], heading[1].length, `${heading[2]}${heading[1].length === 2 ? '.' : ''} ${heading[3]}`);
      i++;
      continue;
    }
    if (line.startsWith('#')) {
      problems.push(`${i + 1}행: 절 제목에는 번호가 필요함(## 1. 제목, ### 1.1 제목)`);
      i++;
      continue;
    }
    const figure = FIGURE.exec(line);
    if (figure) {
      const t = target(nextId(), `그림: ${figure[1]}`, context());
      add({ kind: 'figure', target: t, alt: figure[1], src: figure[2] }, [t]);
      i++;
      continue;
    }
    if (line.startsWith('![')) {
      problems.push(`${i + 1}행: 그림은 ![설명](figures/파일.svg) 형식이어야 함`);
      i++;
      continue;
    }
    if (line.trim().startsWith('|')) {
      const rows = [];
      while (i < lines.length && lines[i].trim().startsWith('|')) rows.push(lines[i++]);
      if (rows.length < 2 || !TABLE_RULE.test(rows[1].trim())) {
        problems.push(`${i}행: 표의 둘째 줄은 구분선(|---|---|)이어야 함`);
        continue;
      }
      const id = nextId();
      const columns = cells(rows[0]);
      const body = rows.slice(2).map((row, n) => {
        const c = cells(row);
        if (c.length !== columns.length) problems.push(`${section.title || '머리말'}의 표 ${n + 1}행: 칸 수가 제목 줄과 다름`);
        return { target: target(`${id}-r${n + 1}`, excerpt(c.slice(0, 2).join(' · '), 80), context()), cells: c };
      });
      add({ kind: 'table', columns, rows: body }, body.map((r) => r.target));
      continue;
    }
    const slot = SLOT.exec(line.trim());
    if (slot) {
      add({ kind: 'slot', ref: slot[1] }, []);
      i++;
      continue;
    }
    if (BULLET.test(line) || ORDERED.test(line)) {
      const ordered = ORDERED.test(line);
      const id = nextId();
      const items = [];
      while (i < lines.length && (BULLET.test(lines[i]) || ORDERED.test(lines[i]))) {
        const m = BULLET.exec(lines[i]) ?? ORDERED.exec(lines[i]);
        items.push({ target: target(`${id}-i${items.length + 1}`, excerpt(m[2]), context()), text: m[2], depth: m[1].length >= 2 ? 1 : 0 });
        i++;
      }
      add({ kind: 'list', ordered, items }, items.map((it) => it.target));
      continue;
    }
    if (INTERNAL_CLOSE.test(line)) {
      problems.push(`${i + 1}행: 여는 줄(:::internal)이 없는 내부 메모 닫는 줄`);
      i++;
      continue;
    }
    // 여기까지 온 줄은 문단의 첫 줄이다. 첫 줄은 반드시 읽고 넘어간다(같은 줄에서 멈춰 있지 않게).
    const para = [lines[i++].trim()];
    const startsBlock = (l) => /^\s*(#|\||!\[)/.test(l) || SLOT.test(l.trim()) || INTERNAL_OPEN.test(l) || INTERNAL_CLOSE.test(l) || BULLET.test(l) || ORDERED.test(l);
    while (i < lines.length && lines[i].trim() && !startsBlock(lines[i])) para.push(lines[i++].trim());
    const body = para.join(' ');
    const t = target(nextId(), excerpt(body), context());
    add({ kind: 'p', target: t, text: body }, [t]);
  }

  return { id: docId, no, title, intro: '', prose: true, sections: sections.filter((s) => s.number !== '0' || s.blocks.length), problems };
}

/**
 * 문서 파일 이름에서 번호를 읽는다. 형식이 아니면 null.
 * @param {string} file  예: 01-설계-개요.md
 * @returns {string | null}
 */
export const proseNo = (file) => /^(\d{2})-[^/\\]+\.md$/.exec(file)?.[1] ?? null;
