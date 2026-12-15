import { scanScreen } from './lint-rules.js';
import { annotatedRule, elementSelector, ruleText, loadSource, scopedCss } from './lint-source.js';
import { createMotion } from './lint-motion.js';

// 한 번의 검사는 한 버전·화면·상태·기기 폭에만 속한다. 고정 버전과 작업본 모두
// 먼저 격리된 시연 화면에서 고친 뒤, 선택한 결과만 작업본 한 파일에 반영한다.
export function createDesignLint({ $, h, S, frame, frameDoc, currentState, screen, canInternal, fit, toast, base, panel }) {
  const host = $('stage-primary');
  const button = $('btn-design-lint');
  const allowed = () => canInternal() && S.mode === 'demo' && S.versionId && screen() && !S.docId && !S.stepId;
  const context = () => JSON.stringify([S.versionId, S.screenId, screen()?.file, currentState(), S.width]);
  const btn = (label, onclick, cls = '') => h('button', { class: 'lint-btn ' + cls, type: 'button', onclick }, label);
  let run = null;

  function close() {
    const r = run;
    if (!r) return;
    run = null;
    r.abort.abort();
    r.motion.destroy();
    r.nodes.forEach((el) => el.remove());
    host.classList.remove('is-lint', 'lint-phone', 'lint-clean');
    frame.inert = false;
    button.setAttribute('aria-expanded', 'false');
    // 작업본에 저장한 결과만 계속 보인다. 고정 버전의 시연에는 흔적을 남기지 않는다.
    if (r.undo && r.work) {
      r.style.dataset.designLint = r.width;
      r.style.textContent = r.saved;
    } else r.style.remove();
    if (r.doc === frameDoc()) r.doc.defaultView?.scrollTo({ ...r.scroll, behavior: 'instant' });
    panel(false, r.right);
    fit();
  }

  function sync() {
    button.hidden = !allowed();
    if (run && (button.hidden || run.doc !== frameDoc() || run.key !== context())) close();
  }

  function start() {
    sync();
    if (run) return run.exit.focus();
    const doc = frameDoc(), sc = screen();
    if (!allowed() || !doc?.body || doc.readyState !== 'complete' ||
        doc.location.pathname !== new URL(`${base}/v/${S.versionId}/${sc.file}`, location.href).pathname ||
        (doc.body.dataset.screen && doc.body.dataset.screen !== sc.id)) {
      return toast('화면이 열린 뒤 디자인 린트를 실행하세요.');
    }
    const abort = new AbortController();
    const win = doc.defaultView;
    const style = doc.createElement('style');
    doc.head.append(style);
    const r = run = {
      doc, style, abort, key: context(), width: S.width, height: frame.clientHeight, work: S.versionId === 'work',
      right: !$('body').classList.contains('no-right'),
      scroll: { top: win.scrollY, left: win.scrollX }, motion: createMotion({ h, host, frame }),
      nodes: [], items: [], original: false, busy: false, undo: null,
    };
    const live = () => run === r && r.key === context() && frameDoc() === doc;
    const source = loadSource(base, sc.file, S.versionId, abort.signal).catch((e) => {
      r.readOnly = e.message;
      return null;
    });

    const status = h('strong', { role: 'status' }, '화면 검사 중');
    const count = h('span', { class: 'lint-count' });
    const fill = h('span');
    const track = h('div', { class: 'lint-progress', role: 'progressbar', 'aria-label': '디자인 린트 진행률', 'aria-valuenow': '0' }, fill);
    const skip = btn('결과 바로 보기', () => { r.motion.skip(); skip.disabled = true; });
    const exit = r.exit = btn('취소', close);
    const head = h('header', { class: 'lint-head' }, status, count, h('span', { class: 'spacer' }), skip, exit, track);
    const a = h('div', { class: 'lint-rail' }), b = h('div', { class: 'lint-rail' });
    const lists = h('section', { class: 'lint-lists', 'aria-label': '수정 항목' }, a, b);
    const title = h('strong', {}, '현재 화면의 표시 상태를 확인합니다.');
    const reason = h('span', {}, '여백 · 글자 · 색상 대비 · 조작 영역 · 컴포넌트');
    const details = h('div', { class: 'lint-detail', 'aria-live': 'polite' }, title, reason);
    const compare = btn('원본 보기', () => {
      r.original = !r.original;
      preview();
      compare.textContent = r.original ? '수정본 보기' : '원본 보기';
      compare.setAttribute('aria-pressed', String(r.original));
      summary();
    });
    const save = btn('작업본에 반영', () => persist(), 'lint-save');
    const footer = h('footer', { class: 'lint-foot' }, details, compare, save);
    save.hidden = compare.hidden = true;
    r.nodes = [head, lists, footer];
    host.append(...r.nodes);
    host.classList.add('is-lint');
    host.classList.toggle('lint-phone', S.width === 'phone');
    button.setAttribute('aria-expanded', 'true');
    panel(true);
    frame.inert = true;
    fit();
    exit.focus({ preventScroll: true });
    const selected = () => r.items.filter((item) => item.enabled);
    const preview = () => {
      style.textContent = r.original ? '' : selected().map((x) => x.rule).join('\n');
    };
    const describe = (item) => {
      const rid = item.element.closest('[data-rid]')?.dataset.rid;
      const label = S.ix?.elements.get(rid)?.label;
      title.textContent = [label, item.name, `${item.before} → ${item.after}`].filter(Boolean).join(' · ');
      reason.textContent = item.reason;
    };
    const focus = (item) => {
      r.current?.row.classList.remove('is-current');
      r.current = item;
      item.row.classList.add('is-current');
      describe(item);
      return r.motion.focus(item);
    };
    const progress = (n) => {
      const percent = Math.round(100 * n / (r.items.length || 1));
      fill.style.width = percent + '%';
      track.setAttribute('aria-valuenow', String(percent));
    };
    const updateGroup = (g) => {
      const done = g.items.filter((x) => x.enabled).length;
      g.count.textContent = `${done} / ${g.items.length}`;
    };
    const summary = () => {
      const manual = r.items.filter((x) => !x.rule).length;
      const n = selected().length;
      count.textContent = `${n}건 수정${manual ? ' · ' + manual + '건 검토' : ''}`;
      compare.hidden = !n;
      save.hidden = !r.source || !r.items.some((x) => x.rule);
      save.disabled = r.busy || (!r.undo && (!n || r.original));
      if (!r.items.length) {
        host.classList.add('lint-clean');
        title.textContent = '자동 수정이 필요한 항목이 없습니다.';
        reason.textContent = '여백 · 글자 · 색상 대비 · 조작 영역 · 컴포넌트 검사 완료';
      } else if (r.undo) {
        title.textContent = '작업본에 반영했습니다.';
        reason.textContent = '이 창에서 저장 직전으로 되돌릴 수 있습니다.';
      } else {
        title.textContent = r.original ? '수정 전 원본입니다.' : r.work ? '작업본 미리보기' : '고정 버전 미리보기';
        reason.textContent = r.readOnly || (r.original ? '수정본 보기로 돌아가면 선택한 수정이 표시됩니다.' :
          save.hidden ? '항목을 눌러 직접 확인이 필요한 이유를 살펴보세요.' :
          '항목을 누르면 수정 근거가 표시됩니다. 선택한 수정과 근거를 작업본에 저장합니다.');
      }
    };

    async function persist() {
      if (!live() || r.busy || save.disabled) return;
      const undoing = Boolean(r.undo);
      r.busy = true;
      save.disabled = exit.disabled = compare.disabled = true;
      save.textContent = undoing ? '되돌리는 중…' : '저장 중…';
      for (const x of r.items) x.check.disabled = true;
      try {
        if (undoing) {
          await r.undo();
          r.undo = null;
          if (run === r) close();
          else style.remove();
          toast('작업본을 수정 전으로 되돌렸습니다.');
          return;
        }
        const items = selected();
        if (items.some((x) => !x.element.isConnected || doc.querySelector(x.selector) !== x.element || doc.querySelectorAll(x.selector).length !== 1)) {
          throw new Error('검사 중 화면이 달라졌습니다. 다시 검사하세요.');
        }
        const rules = items.map(annotatedRule);
        r.saved = scopedCss(rules, r.width);
        r.undo = await r.source.save(rules, r.width);
        if (!live()) {
          toast(`${sc.title} 화면의 작업본에 반영했습니다.`);
          return;
        }
        summary();
      } catch (e) {
        if (!live()) return toast(e.message);
        title.textContent = undoing ? '되돌리지 못했습니다.' : '저장하지 못했습니다.';
        reason.textContent = e.message;
      } finally {
        r.busy = false;
        exit.disabled = compare.disabled = save.disabled = false;
        save.textContent = r.undo ? '저장 되돌리기' : '작업본에 반영';
        for (const x of r.items) x.check.disabled = !x.rule || Boolean(r.undo);
      }
    }

    function prepare() {
      const groups = new Map();
      const totals = new Map();
      for (const item of r.items) totals.set(item.title, (totals.get(item.title) || 0) + 1);
      for (const item of r.items) {
        item.selector = item.styles && elementSelector(item.element);
        item.rule = ruleText(item.selector, item.styles);
        if (item.styles && (!item.rule || (r.source && !r.source.matches(item.selector)))) {
          item.rule = '';
          item.reason += ' 원본에서 같은 항목을 특정하기 어려워 직접 확인이 필요합니다.';
        }
        if (!groups.has(item.kind)) {
          const count = h('small');
          const list = h('section', { class: 'lint-group' }, h('h3', {}, item.group, count));
          const left = ['spacing', 'type', 'size'].includes(item.kind);
          (left ? a : b).append(list);
          groups.set(item.kind, { list, items: [], count });
        }
        const g = item.section = groups.get(item.kind);
        g.items.push(item);
        item.name = totals.get(item.title) > 1 ? `${item.title} ${g.items.length}` : item.title;
        const check = item.check = h('input', {
          type: 'checkbox', disabled: true, 'aria-label': `${item.name} 수정 포함`,
          onchange: () => {
            item.enabled = check.checked;
            r.original = false;
            compare.textContent = '원본 보기';
            compare.setAttribute('aria-pressed', 'false');
            preview();
            updateGroup(g);
            summary();
            focus(item);
          },
        });
        const name = h('span', {}, item.name);
        const value = h('small', {}, item.rule ? item.after : '검토');
        const show = item.show = h('button', { type: 'button', disabled: true, onclick: () => focus(item),
          title: `${item.before} → ${item.after} · ${item.reason}` }, name, value);
        item.row = h('div', { class: 'lint-row' + (item.rule ? '' : ' needs-review') }, check, show);
        item.row.hidden = true;
        g.list.append(item.row);
        g.list.hidden = true;
      }
      for (const g of groups.values()) updateGroup(g);
    }

    async function play() {
      const sweep = r.motion.start();
      r.items = scanScreen(doc);
      r.source = await source;
      if (!live()) return;
      prepare();
      await sweep;
      if (!live()) return;
      for (const [index, item] of r.items.entries()) {
        if (!live()) return;
        if (!item.element.isConnected) throw new Error('화면이 달라졌습니다. 다시 검사하세요.');
        item.section.list.hidden = item.row.hidden = false;
        status.textContent = item.rule ? '자동 수정 중' : '검토 필요';
        count.textContent = `${index + 1} / ${r.items.length}`;
        if (!r.motion.fast) await focus(item);
        if (!live()) return;
        if (item.rule) {
          await r.motion.change(item, () => {
            item.enabled = true;
            preview();
          });
          if (!live()) return;
          item.check.checked = true;
          updateGroup(item.section);
        }
        progress(index + 1);
      }
      r.current?.row.classList.remove('is-current');
      r.motion.finish();
      win.scrollTo({ ...r.scroll, behavior: r.motion.fast ? 'instant' : 'smooth' });
      progress(r.items.length || 1);
      status.textContent = '검사 완료';
      skip.hidden = true;
      exit.textContent = '닫기';
      for (const x of r.items) {
        x.check.disabled = !x.rule;
        x.show.disabled = false;
      }
      summary();
    }

    play().catch((e) => {
      if (run !== r) return;
      close();
      toast(`디자인 린트 중단 · ${e.message}`, 6000);
    });
  }

  button.addEventListener('click', () => run ? close() : start());
  return { start, sync, close, active: () => Boolean(run), height: () => run?.height };
}
