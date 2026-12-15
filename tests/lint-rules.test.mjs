// node --test tests/lint-rules.test.mjs
import { strict as assert } from 'node:assert';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const code = await readFile(new URL('../shell/lint-rules.js', import.meta.url), 'utf8');
const { scanScreen } = await import('data:text/javascript;base64,' + Buffer.from(code).toString('base64'));

// 같은 문서의 기하와 계산된 스타일만 제공한다. 텍스트는 동작 유무에만 쓰고 검사 결과에 포함하지 않는다.
function box(tag, { text = false, style = {}, width = 240, height = 48, top = 0, visible = true, children = [] } = {}) {
  const node = {
    style: {
      visibility: 'visible', opacity: '1', position: 'static', transform: 'none', filter: 'none', mixBlendMode: 'normal',
      display: 'block', fontSize: '16px', lineHeight: '24px', fontWeight: '400', color: 'rgb(0, 0, 0)',
      backgroundImage: 'none', backgroundColor: 'rgba(0, 0, 0, 0)', textShadow: 'none', borderTopWidth: '0px', boxShadow: 'none',
      getPropertyValue(key) { return this[key] || '0px'; }, ...style,
    },
    getBoundingClientRect() { return { left: 0, right: width, width, height, top, bottom: top + height }; },
    checkVisibility: () => visible,
    matches: (selector) => selector.split(', ').includes(tag),
    closest(selector) { return this.matches(selector) ? this : this.parentElement?.closest(selector); },
    children, childElementCount: children.length,
    childNodes: text ? [...children, { nodeType: 3, nodeValue: '예시 글자' }] : children,
    querySelectorAll() { return children.flatMap((child) => [child, ...child.querySelectorAll()]); },
    querySelector(selector) { return this.querySelectorAll().find((child) => child.matches(selector)); },
  };
  children.forEach((child, i) => { child.parentElement = node; child.previousElementSibling = children[i - 1]; });
  return node;
}

function scan(children, innerWidth = 390) {
  return scanScreen({
    body: box('body', { children, style: { backgroundColor: 'rgb(255, 255, 255)' } }),
    defaultView: { innerWidth, getComputedStyle: (el) => el.style },
  });
}

test('화면 아래쪽 글자도 검사하되 숨김 상태, 비활성 항목, 장식과 시연 내용은 제외한다', () => {
  const small = (visible = true) => box('p', { text: true, visible, top: 2000, style: { fontSize: '10px', lineHeight: '12px' } });
  const offscreen = small();
  const items = scan([offscreen, small(false), ...['[hidden]', ':disabled', '[aria-hidden="true"]', '.skip'].map((tag) => box(tag, { children: [small()] }))]);
  assert.deepEqual(items.map((it) => it.styles), [{ 'font-size': '12px' }, { 'line-height': '1.5' }]);
  for (const { element, ...item } of items) {
    assert.equal(element, offscreen);
    assert.doesNotMatch(JSON.stringify(item), /예시 글자/);
  }
  assert.equal(offscreen.style.fontSize, '10px');
  assert.deepEqual(scanScreen(null), []);
});

test('목록과 조작 영역이 실제로 맞닿을 때만 여백을 제안한다', () => {
  const list = box('ul');
  const actions = (top) => box('div', { top, style: { marginTop: '0px', display: 'flex' }, children: [box('button')] });
  assert.deepEqual(scan([list, actions(48)]).map((it) => it.styles), [{ 'margin-top': '8px' }]);
  assert.deepEqual(scan([list, actions(56)]), []);
});

test('여백은 작은 편차만 맞추고 격자 간격은 한 번만 넓힌다', () => {
  const style = { display: 'grid', 'padding-left': '15px', 'padding-right': '16px', 'padding-top': '16px', 'padding-bottom': '32px', 'row-gap': '2px' };
  const card = box('div', { style, children: [box('div'), box('div', { top: 50 })] });
  const changes = scan([card]).map((it) => it.styles);
  assert.deepEqual(changes, [{ 'padding-left': '16px' }, { 'row-gap': '4px' }]);
  Object.assign(card.style, ...changes);
  assert.deepEqual(scan([card]), []);
  card.style['column-gap'] = '2px';
  assert.deepEqual(scan([card]), []);
});

test('명암비는 실제 바탕과 글자 크기로 계산하며 그라데이션·반투명·필터는 추측하지 않는다', () => {
  const text = (style = {}) => box('span', { text: true, style: { color: 'rgb(136, 136, 136)', ...style } });
  const sample = text();
  const [fix] = scan([sample]);
  assert.equal(fix.kind, 'color');
  assert.equal(fix.before, '3.54:1');
  assert.equal(fix.styles.color, '#767676');
  assert.ok(parseFloat(fix.after) >= 4.5);
  sample.style.color = 'rgb(118, 118, 118)';
  assert.deepEqual(scan([sample, text({ fontSize: '24px' }), text({ fontSize: '19px', fontWeight: '700' })]), []);
  for (const style of [{ backgroundImage: 'linear-gradient(...)' }, { backgroundColor: 'rgba(255, 255, 255, 0.5)' }, { filter: 'blur(1px)' }, { opacity: '0.5' }]) {
    assert.deepEqual(scan([box('div', { style, children: [text()] })]), []);
  }
  const dark = text({ color: 'rgb(60, 60, 60)', backgroundColor: 'rgb(0, 0, 0)' });
  assert.equal(scan([dark])[0].styles.color, '#757575');
});

test('독립된 텍스트 동작만 외곽선 버튼으로 바꾸고 문장 속 링크는 유지한다', () => {
  const link = box('a[href]', { text: true, width: 88, height: 28, style: { display: 'inline-flex' } });
  const [item] = scan([box('div', { children: [link] })], 1280);
  assert.equal(item.kind, 'component');
  assert.equal(item.element, link);
  assert.equal(item.styles.border, '1px solid currentColor');
  assert.equal(item.styles['min-height'], '44px');
  assert.deepEqual(scan([box('p', { text: true, children: [box('a[href]', { text: true, height: 16, style: { display: 'inline' } })] })]), []);
});

test('작은 조작 영역을 폭에 따라 구분하고 겹침과 중첩은 수동 확인으로 남긴다', () => {
  const small = box('button', { width: 40, height: 32 });
  assert.deepEqual(scan([small])[0].styles, { 'min-height': '44px', 'min-width': '44px' });
  assert.deepEqual(scan([small], 1280), []);
  const adjacent = scan([small, box('button')]);
  assert.equal(adjacent[0].styles, null);
  const nested = scan([box('button', { children: [box('a[href]')] })]);
  assert.equal(nested[0].styles, null);
});
