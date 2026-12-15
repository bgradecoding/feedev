// 시연 DOM에는 실행 중 만든 행과 입력한 값이 있다. HTML 전체를 직렬화하지 않고,
// 원본에서 같은 대상을 찾을 수 있는 스타일만 해당 화면의 head에 추가한다.
const token = /^[a-zA-Z0-9_-]{1,120}$/;
const properties = new Set([
  'margin-top', 'padding-left', 'padding-right', 'padding-top', 'padding-bottom', 'row-gap', 'column-gap',
  'font-size', 'line-height', 'color', 'min-width', 'min-height', 'display', 'box-sizing', 'align-items',
  'justify-content', 'border', 'border-radius', 'text-decoration',
]);

// 안정된 번호부터 찾고, 같은 번호가 여러 상태에 있으면 상위 상태까지 올라간다.
export function elementSelector(element) {
  const doc = element.ownerDocument;
  const parts = [];
  for (let el = element; el && el !== doc.body; el = el.parentElement) {
    if (!token.test(el.localName)) return null;
    let part = el.localName;
    const attr = ['data-rid', 'id', 'data-state'].find((key) => token.test(el.getAttribute(key) || ''));
    if (attr) {
      part += `[${attr}='${el.getAttribute(attr)}']`;
    } else {
      const siblings = [...el.parentElement.children].filter((s) => s.localName === el.localName);
      const cls = [...el.classList].find((c) => token.test(c) && !/^(is-|active$|selected$)/.test(c));
      if (cls) part += `[class~='${cls}']`;
      part += `:nth-of-type(${siblings.indexOf(el) + 1})`;
    }
    parts.unshift(part);
    if (attr && doc.querySelectorAll(parts.join(' > ')).length === 1) break;
  }
  const selector = parts.join(' > ');
  if (!selector || doc.querySelectorAll(selector).length !== 1 || !element.matches(selector)) return null;
  return selector;
}

export function ruleText(selector, styles) {
  if (!selector || !styles || /[<>{};\r\n]/.test(selector.replaceAll(' > ', ''))) return '';
  const entries = Object.entries(styles);
  if (!entries.length || entries.some(([key, value]) => !properties.has(key) || !/^[\w#.% -]+$/.test(value))) return '';
  const values = entries.map(([key, value]) => `${key}: ${value} !important;`).join(' ');
  return `${selector}:not(:disabled):not([aria-disabled='true']) { ${values} }`;
}

// 설명은 검사기가 만든 수치와 문장만 사용한다. 시연 중 보이는 글과 폼 값은 쓰지 않는다.
export function annotatedRule({ title, before, after, reason, rule }) {
  const note = [title, `${before} → ${after}`, reason].join(' · ').replace(/[<>*/\r\n]/g, '');
  return `/* ${note} */ ${rule}`;
}

export function scopedCss(rules, width, eol = '\n') {
  if (!['phone', 'pc'].includes(width)) throw new Error('지원하지 않는 기기 폭입니다.');
  const query = width === 'phone' ? 'max-width: 600px' : 'min-width: 601px';
  return [`    @media (${query}) {`, ...rules.map((rule) => `      ${rule}`), '    }'].join(eol);
}

export function insertRules(content, rules, width) {
  const ends = [...content.matchAll(/<\/head\s*>/gi)];
  if (ends.length !== 1 || !rules.length || rules.some((rule) => /[<>\r\n]/.test(rule.replaceAll(' > ', '')))) {
    throw new Error('화면 원본에 안전하게 스타일을 추가할 수 없습니다.');
  }
  const eol = content.includes('\r\n') ? '\r\n' : '\n';
  const block = [
    `<style data-design-lint="${width}">`,
    scopedCss(rules, width, eol),
    '  </style>',
    '',
  ].join(eol);
  const pos = ends[0].index;
  return content.slice(0, pos) + block + content.slice(pos);
}

async function request(url, options) {
  let response;
  try {
    response = await fetch(url, options);
  } catch {
    throw new Error('작업본 서버에 연결할 수 없습니다.');
  }
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data.error || '작업본을 확인하지 못했습니다.');
  if (!data.revision || typeof data.content !== 'string') throw new Error('작업본 보호를 지원하는 서버에서 저장할 수 있습니다.');
  return data;
}

// 고정 버전으로 검사했을 때는 해당 HTML이 작업본과 일치할 때만 반영을 허용한다.
// 검사·저장 사이에 일어난 변경과 저장 이후의 편집은 서버의 파일 잠금 안에서 확인한다.
export async function loadSource(base, file, version, signal) {
  const slug = /^\/p\/([a-zA-Z0-9_-]+)$/.exec(base)?.[1];
  if (!slug || !/^screens\/(?:[\p{L}\p{N}_-]+\/)*[\p{L}\p{N}_.-]+\.html?$/u.test(file) || file.includes('..')) {
    throw new Error('연결된 프로젝트의 화면 파일만 저장할 수 있습니다.');
  }
  const path = 'design/' + file;
  const url = `/api/projects/${slug}/design/file`;
  const get = (v) => request(`${url}?${new URLSearchParams({ path, version: v })}`, { signal, cache: 'no-store' });
  const [work, fixed] = await Promise.all([get('work'), version === 'work' ? null : get(version)]);
  if (!work.writable) throw new Error('편집 권한이 있는 로컬 작업본에서 저장할 수 있습니다.');
  if (fixed && fixed.revision !== work.revision) throw new Error('작업본이 이 버전과 다릅니다. 작업본에서 다시 검사하세요.');
  const original = document.implementation.createHTMLDocument();
  original.documentElement.innerHTML = work.content;
  const write = (content, expectedRevision) => request(url, {
    method: 'PUT', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ path, content, expectedRevision }),
  });
  return {
    matches: (selector) => original.querySelectorAll(selector).length === 1,
    async save(rules, width) {
      const content = insertRules(work.content, rules, width);
      const saved = await write(content, work.revision);
      return () => write(work.content, saved.revision);
    },
  };
}
