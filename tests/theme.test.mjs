// node --test tests/theme.test.mjs
// 브라우저 저장소와 미디어 설정만 대역으로 두고 실제 전환 모듈을 로드한다.
import { strict as assert } from 'node:assert';
import { test } from 'node:test';
import { readFile } from 'node:fs/promises';

const code = await readFile(new URL('../shell/theme.js', import.meta.url), 'utf8');
let run = 0;
async function mount({ search = '', saved = null, dark = false, reduce = false, animate = false } = {}) {
  const style = new Map();
  const root = { dataset: {}, classList: { add() {}, remove() {}, toggle() {} }, style: { setProperty: (key, value) => style.set(key, value) } };
  const button = {
    setAttribute(key, value) { this[key] = value; },
    addEventListener(key, fn) { this[key] = fn; },
    getBoundingClientRect: () => ({ left: 970, top: 10, width: 20, height: 20 }),
  };
  const system = { matches: dark, addEventListener(key, fn) { this[key] = fn; } };
  const calls = [];
  const document = { documentElement: root, getElementById: () => button };
  if (animate) document.startViewTransition = (apply) => {
    const transition = { ready: Promise.resolve(), finished: Promise.resolve(), apply, skipTransition() { this.skipped = true; } };
    calls.push(transition);
    return transition;
  };
  const storage = new Map([['feedev-theme', saved]]);
  Object.assign(globalThis, {
    document, location: { search }, innerWidth: 1000, innerHeight: 700,
    window: { addEventListener() {} },
    matchMedia: query => query.includes('reduced-motion') ? { matches: reduce } : system,
    localStorage: { getItem: (key) => storage.get(key), setItem: (key, value) => storage.set(key, value) },
  });
  const { applyTheme } = await import('data:text/javascript;base64,' + Buffer.from(code).toString('base64') + '#' + ++run);
  return { root, style, button, calls, storage, system, applyTheme };
}

test('버튼 중앙에서 가장 먼 모서리까지 펼치며 마지막 클릭을 유지한다', async () => {
  const { root, button, calls, storage, style } = await mount({ animate: true });
  button.click();
  assert.equal(style.get('--theme-origin'), '980px 20px');
  assert.equal(style.get('--theme-radius'), Math.ceil(Math.hypot(980, 680)) + 'px');
  button.click();
  assert.equal(calls[0].skipped, true);
  calls[1].apply();
  calls[0].apply();
  assert.equal(root.dataset.theme, 'light');
  assert.equal(storage.get('feedev-theme'), 'light');
});

test('시스템을 따르다가 직접 선택하면 고정하고 동작 줄이기에서는 즉시 전환한다', async () => {
  const { root, button, calls, system } = await mount({ dark: true, animate: true, reduce: true });
  assert.equal(root.dataset.theme, 'dark');
  button.click();
  system.change();
  assert.equal(root.dataset.theme, 'light');
  assert.equal(button['aria-pressed'], 'false');
  assert.equal(calls.length, 0);
});

test('내장 화면은 앱의 테마만 받아들이며 브라우저 설정을 바꾸지 않는다', async () => {
  const { root, button, storage, applyTheme } = await mount({ search: '?embed=1&theme=dark', saved: 'light' });
  assert.equal(root.dataset.theme, 'dark');
  assert.equal(button.click, undefined);
  applyTheme(false);
  assert.equal(root.dataset.theme, 'light');
  applyTheme(true);
  assert.equal(storage.get('feedev-theme'), 'light');
});

test('전환 API가 없어도 저장한 설정을 불러오고 버튼으로 바꿀 수 있다', async () => {
  const { root, button, storage } = await mount({ saved: 'dark' });
  assert.equal(root.dataset.theme, 'dark');
  button.click();
  assert.equal(storage.get('feedev-theme'), 'light');
});
