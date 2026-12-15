// ISOS 화면 시안 공통 동작 — 상태 전환 · 탭 · 대화상자 · 단일 선택 · 큰 글씨 · 글자 수(바이트) 세기.
// 시안 검토용이다: 저장·통신·판정은 하지 않는다. 외부 의존 없음.
(() => {
  const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

  // 화면 상태(정상·빈·로딩·오류·권한 없음 …): <section class="state" data-state="…"> 중 하나만 보인다.
  function showState(name) {
    const sections = $$('.state[data-state]');
    if (!sections.length) return;
    if (!sections.some((s) => s.dataset.state === name)) name = sections[0].dataset.state;
    for (const s of sections) s.hidden = s.dataset.state !== name;
    for (const b of $$('[data-state-btn]')) b.setAttribute('aria-pressed', String(b.dataset.stateBtn === name));
    // 주소에는 #이름(예: #empty)만 쓴다 — 미리보기(아티팩트)는 #키=값을 넘기지 않는다. 읽을 때는 #state=… 도 받는다.
    const hash = name === sections[0].dataset.state ? '' : `#${name}`;
    try {
      history.replaceState(null, '', location.pathname + location.search + hash);
    } catch {
      // 격리된 미리보기(샌드박스 iframe)에서는 주소 갱신이 막힐 수 있다 — 상태 전환만 하면 된다.
    }
  }

  // 대화상자: data-open="아이디" 로 열고 data-close 로 닫는다. 겹쳐 연 순서를 기억해 Esc 는 맨 위부터 닫는다.
  const openStack = [];
  function openDialog(id, opener) {
    const el = document.getElementById(id);
    if (!el) return;
    el.hidden = false;
    el.style.zIndex = String(80 + openStack.length); // 나중에 연 대화상자가 위에 오게
    openStack.push({ el, opener });
    // 오류를 보여 주며 여는 대화상자는 data-focus 칸(오류 칸)으로, 아니면 첫 입력으로
    const focusable = el.querySelector('[data-focus]') ?? el.querySelector('input, select, textarea, button, [href], [tabindex]:not([tabindex="-1"])');
    focusable?.focus();
  }
  function closeDialog(el, restoreFocus = true) {
    if (!el) return;
    el.hidden = true;
    const i = openStack.findIndex((d) => d.el === el);
    const entry = i >= 0 ? openStack.splice(i, 1)[0] : null;
    if (restoreFocus) entry?.opener?.focus();
  }

  function focusState(name) {
    const section = document.querySelector(`.state[data-state="${name}"]`);
    if (!section) return;
    // 접근성 검토(11-05) D8: 상태가 정한 초점 대상(data-focus — 저장 결과 알림·오류 칸)이 먼저, 없으면 첫 제목
    const target = section.querySelector('[data-focus]') ?? section.querySelector('h1, h2, h3') ?? section;
    if (!target.hasAttribute('tabindex') && !target.matches('a[href], button, input, select, textarea')) target.setAttribute('tabindex', '-1');
    target.focus();
  }

  // 탭: role="tablist" 안의 role="tab" — aria-controls 로 가리킨 패널만 보인다. 좌우 화살표로 이동.
  function selectTab(tab) {
    const list = tab.closest('[role="tablist"]');
    for (const t of $$('[role="tab"]', list)) {
      const on = t === tab;
      t.setAttribute('aria-selected', String(on));
      t.tabIndex = on ? 0 : -1;
      const panel = document.getElementById(t.getAttribute('aria-controls'));
      if (panel) panel.hidden = !on;
    }
  }

  document.addEventListener('click', (e) => {
    const t = e.target;
    const stateBtn = t.closest('[data-state-btn]');
    if (stateBtn) return showState(stateBtn.dataset.stateBtn);
    // 한 버튼에 닫기·상태 전환·대화상자 열기를 함께 달 수 있다(순서: 닫기 → 상태 전환 → 열기).
    // 예: 재인증 대화상자의 [확인] = data-close + data-state-link="done", 사유 대화상자의 [계속] = data-close + data-open="reauth"
    const closer = t.closest('[data-close]');
    const stateLink = t.closest('[data-state-link]');
    const opener = t.closest('[data-open]');
    if (closer || stateLink || opener) {
      if (closer) closeDialog(closer.closest('.dialog-backdrop'), !stateLink && !opener);
      if (stateLink) {
        e.preventDefault();
        // 'auto'는 오류에서 돌아갈 때 쓴다. 고정된 상태로 가지 않고, 지금 데이터에 맞는 상태를 화면이 다시 고른다(화면이 정하지 않았으면 첫 상태).
        const target = stateLink.dataset.stateLink === 'auto' ? (window.Demo?.currentState?.() ?? document.querySelector('.state[data-state]')?.dataset.state) : stateLink.dataset.stateLink;
        showState(target);
        window.scrollTo(0, 0);
        // 접근성 C2: 단계가 바뀌면 새 단계의 제목으로 초점을 옮겨 화면낭독기가 읽게 한다
        if (!opener) focusState(target);
      }
      if (opener) openDialog(opener.dataset.open, opener);
      return;
    }
    const tab = t.closest('[role="tab"]');
    if (tab) return selectTab(tab);
    const large = t.closest('[data-toggle="large-text"]');
    if (large) {
      const on = document.documentElement.classList.toggle('large-text');
      for (const b of $$('[data-toggle="large-text"]')) b.setAttribute('aria-pressed', String(on));
      try {
        localStorage.setItem('isos-large-text', on ? '1' : '0');
      } catch {}
      return;
    }
    // 단일 선택 묶음: data-pick 안의 aria-pressed 요소 중 하나만 true. data-pick="multi" 는 각자 켜고 끈다.
    const group = t.closest('[data-pick]');
    const item = t.closest('[aria-pressed]');
    if (group && item && group.contains(item) && !item.disabled) {
      if (group.dataset.pick === 'multi') item.setAttribute('aria-pressed', String(item.getAttribute('aria-pressed') !== 'true'));
      else for (const el of $$('[aria-pressed]', group)) el.setAttribute('aria-pressed', String(el === item));
    }
  });

  document.addEventListener('keydown', (e) => {
    // Esc: 맨 위 대화상자를 닫는다. 유휴 경고(CMP-02)에서는 '계속 사용', 재인증(CMP-01)에서는 '취소'와 같다(README §2-11).
    if (e.key === 'Escape' && openStack.length) closeDialog(openStack[openStack.length - 1].el);
    // 접근성 C1: 대화상자가 열려 있으면 Tab 초점을 그 안에서만 돈다
    if (e.key === 'Tab' && openStack.length) {
      const top = openStack[openStack.length - 1].el;
      const items = $$('a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])', top).filter((x) => x.offsetParent !== null);
      if (!items.length) return;
      const first = items[0];
      const last = items[items.length - 1];
      if (!top.contains(document.activeElement)) {
        e.preventDefault();
        first.focus();
      } else if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    }
    const tab = e.target.closest?.('[role="tab"]');
    if (tab && ['ArrowRight', 'ArrowLeft', 'Home', 'End'].includes(e.key)) {
      e.preventDefault();
      const tabs = $$('[role="tab"]', tab.closest('[role="tablist"]'));
      const i = tabs.indexOf(tab);
      const next =
        e.key === 'Home' ? tabs[0] : e.key === 'End' ? tabs[tabs.length - 1] : tabs[(i + (e.key === 'ArrowRight' ? 1 : tabs.length - 1)) % tabs.length];
      selectTab(next);
      next.focus();
    }
  });

  // 글자 수(바이트) 세기: <textarea data-count-bytes="2000"> 다음의 .counter 에 표시(채팅 2KB 제한).
  document.addEventListener('input', (e) => {
    const el = e.target.closest?.('[data-count-bytes]');
    if (!el) return;
    const max = Number(el.dataset.countBytes);
    const used = new TextEncoder().encode(el.value).length;
    const counter = el.parentElement.querySelector('.counter');
    if (counter) {
      counter.textContent = `${used.toLocaleString('ko-KR')} / ${max.toLocaleString('ko-KR')}바이트`;
      counter.classList.toggle('over', used > max);
    }
  });

  // 시작: 주소의 #이름(또는 #state=이름)과 큰 글씨 설정을 반영한다.
  const fromHash = () => decodeURIComponent(location.hash.slice(1)).replace(/^state=/, '');
  // 주소로 상태를 지정해 열었는지 기억한다. 지정했으면 화면이 진행 상황에 맞춰 상태를 바꾸지 않는다(검토 화면에서 코멘트를 단 상태로 돌아갈 때).
  window.protoExplicitState = fromHash() !== '';
  showState(fromHash());
  window.addEventListener('hashchange', () => showState(fromHash()));
  try {
    if (localStorage.getItem('isos-large-text') === '1') {
      document.documentElement.classList.add('large-text');
      for (const b of $$('[data-toggle="large-text"]')) b.setAttribute('aria-pressed', 'true');
    }
  } catch {}
})();
