// 예시 데이터와, 화면 사이에 이어지는 시연 상태. 화면 검토용이다: 저장·통신을 하지 않는다.
// 이름과 값은 모두 예시다. 실제 사람이나 기관의 정보를 넣지 않는다.
window.Demo = (() => {
  const KEY = 'feedev-demo-1';
  const PAGE = 3;

  // 화면을 옮겨 다녀도 이어지는 값(탭을 닫으면 사라진다). 검토 화면의 [시연 데이터 처음으로]가 지운다.
  const seed = () => ({ shown: PAGE });
  let cache = null;
  const state = () => {
    if (cache) return cache;
    try {
      cache = JSON.parse(sessionStorage.getItem(KEY)) ?? seed();
    } catch {
      cache = seed();
    }
    return cache;
  };
  const save = (patch) => {
    cache = { ...state(), ...patch };
    try {
      sessionStorage.setItem(KEY, JSON.stringify(cache));
    } catch {
      // 저장이 막힌 보기에서는 이 화면 안에서만 이어진다.
    }
    return cache;
  };
  const reset = () => {
    cache = seed();
    try {
      sessionStorage.removeItem(KEY);
    } catch {
      // 지울 것이 없다.
    }
  };

  const notices = [
    { id: 'N-07', date: '2026-12-01', title: '12월 정기 점검 안내', body: '12월 둘째 주 일요일 새벽 2시부터 4시까지 서비스를 잠시 멈춥니다.' },
    { id: 'N-06', date: '2026-11-24', title: '이용 안내서를 새로 올렸습니다', body: '처음 쓰는 분을 위한 안내서를 자료실에 올렸습니다.' },
    { id: 'N-05', date: '2026-11-17', title: '알림 메일 받는 주소를 바꾸는 방법', body: '내 정보에서 알림을 받을 주소를 바꿀 수 있습니다.' },
    { id: 'N-04', date: '2026-11-10', title: '문의 창구 운영 시간', body: '평일 오전 9시부터 오후 6시까지 문의를 받습니다.' },
    { id: 'N-03', date: '2026-11-03', title: '11월 정기 점검을 마쳤습니다', body: '점검을 마치고 서비스를 다시 열었습니다.' },
    { id: 'N-02', date: '2026-10-27', title: '서비스 이용 약관 안내', body: '이용 약관은 화면 아래의 약관 보기에서 읽을 수 있습니다.' },
    { id: 'N-01', date: '2026-10-20', title: '서비스를 열었습니다', body: '예시 서비스를 열었습니다. 이용해 주셔서 고맙습니다.' },
  ];

  const esc = (text) => String(text ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

  // 시연에서 실제로 하지 않는 일(파일 받기, 외부 이동)을 알리는 짧은 안내. 화면에 <div class="toast demo-toast" role="status"> 가 있어야 한다.
  let noticeTimer = null;
  const notice = (text) => {
    const el = document.querySelector('.demo-toast');
    if (!el) return;
    el.textContent = text;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => (el.textContent = ''), 4000);
  };

  // 검토 화면(바깥 틀)에 '이 동작이 일어났다'고 알린다. 단독으로 열면 아무 일도 없다.
  const emit = (actionId) => {
    if (window.parent !== window) window.parent.postMessage({ source: 'feedev-demo', type: 'action', id: actionId, screen: document.body?.dataset.screen ?? null }, location.origin);
  };

  // 화면의 첫 상태가 기본 상태다(주소에 표시하지 않는다).
  const show = (name) => {
    const first = document.querySelector('.state[data-state]')?.dataset.state;
    location.hash = name === first ? '' : `#${name}`;
  };

  // 화면을 열 때 진행 상황에 맞는 상태를 고른다. 주소로 상태를 지정해 열었으면 건드리지 않는다.
  // 고르는 방법은 기억해 둔다. 오류 상태에서 돌아갈 때(data-state-link="auto") 같은 판단을 다시 한다.
  let statePicker = null;
  const currentState = () => (statePicker ? statePicker() : null);
  const autoState = (pick) => {
    statePicker = pick;
    if (window.protoExplicitState) return;
    const name = pick();
    if (name) show(name);
  };

  return { PAGE, notices, state, save, reset, esc, notice, emit, show, autoState, currentState };
})();
