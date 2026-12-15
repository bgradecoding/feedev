// node --test tests/lint-source.test.mjs
import { strict as assert } from 'node:assert';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const source = await readFile(new URL('../shell/lint-source.js', import.meta.url), 'utf8');
const { elementSelector, ruleText, annotatedRule, insertRules, loadSource } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const html = '<!doctype html>\r\n<html><head>\r\n  <title>시험</title>\r\n</head>\r\n<body><button data-rid="item">시험</button><script>run()</script></body></html>';
const rule = ruleText("button[data-rid='item']", { 'min-height': '44px' });

test('화면 원본·클릭 코드·줄바꿈을 유지하고 현재 폭에만 스타일과 근거를 더한다', () => {
  const annotated = annotatedRule({ title: '터치 영역', before: '32px', after: '44px', reason: '누를 영역을 넓힙니다.', rule });
  const out = insertRules(html, [annotated], 'phone');
  assert.ok(out.includes('/* 터치 영역 · 32px → 44px · 누를 영역을 넓힙니다. */'));
  assert.ok(out.includes("button[data-rid='item']:not(:disabled):not([aria-disabled='true'])"));
  assert.match(out, /max-width: 600px/);
  assert.equal(out.replace(/<style data-design-lint="phone">[\s\S]*?<\/style>\r\n/, ''), html);
  assert.doesNotMatch(out, /(?<!\r)\n/);
  const both = insertRules(out, [ruleText("button[data-rid='item']", { color: '#767676' })], 'pc');
  assert.match(both, /min-width: 601px/);
  assert.ok(both.includes(annotated));
});

test('스크립트·외부 자원·임의 선언·모호한 삽입 지점은 허용하지 않는다', () => {
  for (const styles of [{ color: 'red; top: 0' }, { 'background-image': 'url(x)' }, { position: 'fixed' }, { 'font-size': 'var(--value)' }]) {
    assert.equal(ruleText('span', styles), '');
  }
  assert.equal(ruleText("span[id='</style>']", { color: 'red' }), '');
  const note = annotatedRule({ title: '값', before: '*/', after: '</style>', reason: '<script>', rule });
  assert.equal((note.match(/\*\//g) || []).length, 1);
  assert.doesNotMatch(note, /<script|<\/style/);
  assert.throws(() => insertRules('<p>화면</p>', [rule], 'pc'));
  assert.throws(() => insertRules(html + '</head>', [rule], 'pc'));
  assert.throws(() => insertRules(html, ['</style>'], 'pc'));
  assert.throws(() => insertRules(html, [rule], 'unknown'));
});

test('상태별로 되풀이되는 화면 항목은 고유한 상위 상태를 포함한다', () => {
  const doc = { querySelectorAll: (s) => s.startsWith('section') ? [1] : [1, 2] };
  const section = { ownerDocument: doc, localName: 'section', getAttribute: (k) => k === 'data-state' ? 'error' : null };
  const el = { ownerDocument: doc, parentElement: section, localName: 'button', getAttribute: (k) => k === 'data-rid' ? 'action' : null, matches: () => true };
  assert.equal(elementSelector(el), "section[data-state='error'] > button[data-rid='action']");
  doc.querySelectorAll = () => [1, 2];
  assert.equal(elementSelector(el), null);
});

test('고정 버전과 작업본이 일치할 때만 반영하고 되돌리기에는 저장 직후의 리비전을 쓴다', async (t) => {
  const writes = [];
  let work = { writable: true, revision: 'r1', content: html };
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    assert.ok(url.startsWith('/api/projects/demo/design/file'));
    if (options.method === 'PUT') {
      const body = JSON.parse(options.body);
      writes.push(body);
      work = { ...work, content: body.content, revision: 'r2' };
    }
    const result = url.includes('version=v0.1') ? { revision: 'r1', content: html } : work;
    return { ok: true, json: async () => result };
  });
  globalThis.document = { implementation: { createHTMLDocument: () => ({ documentElement: {} }) } };
  t.after(() => { delete globalThis.document; });
  const read = () => loadSource('/p/demo', 'screens/example.html', 'v0.1');
  const snapshot = await read();
  assert.equal(writes.length, 0);
  const undo = await snapshot.save([rule], 'pc');
  assert.deepEqual(writes[0], { path: 'design/screens/example.html', expectedRevision: 'r1', content: insertRules(html, [rule], 'pc') });
  await assert.rejects(read, /작업본이 이 버전과 다릅니다/);
  await undo();
  assert.deepEqual(writes[1], { path: 'design/screens/example.html', expectedRevision: 'r2', content: html });
  work.writable = false;
  await assert.rejects(read, /편집 권한/);
  await assert.rejects(() => loadSource('/p/demo', '../screens/example.html', 'work'));
  assert.equal(writes.length, 2);
});
