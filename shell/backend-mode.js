// 매트릭스 백엔드 · API X-Ray 인스펙터 모듈.
// 화면 위 요소([data-rid])와 백엔드 API(IF-*), 입출력 계약(contract), DB 엔티티(ENT-*), 실시간 로컬 서버 호출을 하나로 잇는다.

import { belowRoom, callerNames, explainPlace, pathForms, pickState, placePill, placePills, placeTag } from './xray-layout.js';

const GLYPHS = '01アイウエオカキクケコサシスセソタチツテトGETPOST200SQLAPI{}[]';

// 데스크톱 앱(core::review::API_COMMENT_PRESETS)과 같아야 한다(시험이 맞춰 본다). 회의에서 합의한 것처럼 보이지 않게 '합의'는 쓰지 않는다
export const API_COMMENT_PRESETS = [
  { label: '+ 응답 필드 추가', kind: '의견', text: '응답 데이터에 [필드명]([타입]) 항목을 추가하고 화면 표시에 반영 필요' },
  { label: '요청 검증 강화', kind: '의견', text: '필수 입력 범위 및 형식 오류 시 400 응답 사유 코드를 명확히 분리 필요' },
  { label: '권한·인증 조건', kind: '결정 필요', text: '호출 가능한 역할 범위와 본인 소유 리소스 검증 기준 확정 필요' },
  { label: '페이지네이션·성능', kind: '의견', text: '대량 조회 대비 기본 조회 건수 제한 및 인덱스 기준 점검 필요' },
  { label: '기존 API 호환', kind: '의견', text: '기존 클라이언트 호환을 위해 경로 및 응답 필드 이름을 현행과 동일하게 유지' },
];

// 필드·오류 빠른 반영 칸의 빈 초안. editing 은 [편집]으로 불러온 행({ key: 원래 이름(오류는 상태), loc: 원래 위치 }).
// auto 는 기존 항목에서 저절로 채운 칸, touched 는 사람이 손댄 칸(저절로 채우거나 비우지 않는다)
const freshFieldDraft = (section = 'response', loc = 'query') => ({
  section,
  name: '',
  loc,
  type: 'string',
  required: true,
  desc: '',
  status: '422',
  code: 'UNPROCESSABLE',
  when: '',
  editing: null,
  auto: {},
  touched: {},
});
// 컬럼 편집기의 빈 초안. editing 은 [편집]으로 불러온 컬럼의 원래 이름. 엔티티는 지금 보이는 인터페이스의 연결 엔티티에서 고른다(renderEntitiesTab)
const freshColDraft = (entityId = '') => ({ entityId, name: '', type: 'string', nullable: false, desc: '', editing: '', auto: {}, touched: {} });

// 이름·타입·코드는 낱말 경계에서만 줄을 바꾼다: 소문자·숫자 뒤 대문자 앞(camelCase), 대문자 낱말 뒤 대문자+소문자 앞(HTTPServer),
// 밑줄·점·/·<·>·쉼표·- 뒤, 빈칸 뒤('timestamp with time zone'), 여는 괄호 앞('varying(255)' → 'varying' + '(255)').
// 한 낱말도 칸에 들어가지 않을 때만 그 칸에서 아무 데서나 끊는다(fitTables)
const WORD_BREAK = /(?<=[_./<>,-])|(?<=\s)(?=\S)|(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])|(?=\()/;
const wordParts = (text) => String(text ?? '').split(WORD_BREAK).filter((p) => p !== '');

// 인터페이스가 대응하는 기존 API 한 줄: 'GET /api/orders/{id} (src/…/OrderController.java:42 · detail) · 현행 유지'.
// 리빌드 초안은 코드 위치를 asIs.internal(file·line·handler)에 두고, 예전 원본은 asIs.file(그보다 앞은 source)에 둔다.
// 회의용 보기의 원본에는 위치가 없으므로(서버가 뺀다) 그때는 위치 괄호를 붙이지 않는다. 글 한 줄로 적은 asIs 는 그대로 쓴다.
// 화면의 호출 흐름 카드(내부용 보기)와 백엔드 지시문이 같은 꼴을 쓴다. 대응이 없으면 빈 글
export const asIsSummary = (asIs) => {
  if (!asIs) return '';
  if (typeof asIs === 'string') return asIs.trim();
  if (typeof asIs !== 'object') return '';
  const inner = asIs.internal && typeof asIs.internal === 'object' ? asIs.internal : {};
  const file = String(inner.file || asIs.file || asIs.source || '').trim();
  const line = Number(inner.line ?? asIs.line);
  const handler = String(inner.handler || asIs.handler || '').trim();
  const where = file ? [Number.isInteger(line) && line > 0 ? `${file}:${line}` : file, handler].filter(Boolean).join(' · ') : '';
  const api = [asIs.method, asIs.path].filter(Boolean).join(' ').trim();
  if (!api && !where) return '';
  return [api, where ? `(${where})` : '', asIs.disposition ? `· ${asIs.disposition}` : ''].filter(Boolean).join(' ');
};

// 글의 앞부분을 글자(코드 포인트) 단위로 딴다. 이모지를 반으로 잘라 깨진 글자를 보이지 않는다(앱의 chars().take(n) 과 같은 셈)
const clipChars = (text, max) => {
  const chars = Array.from(String(text ?? ''));
  return chars.length > max ? chars.slice(0, max).join('') : chars.join('');
};

// 오늘 날짜(이 컴퓨터 시각). 1-클릭 등록의 출처 메모에 쓴다
const today = () => {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
};

export function createBackendController(ctx) {
  const { $, h, icon, api, S, toast, guard, isOpen, comments, countFor, frameDoc, currentState, setState, go, setTarget, focusTarget, playAction, reloadModelAndRender, selectPickedVersion, confirmBox, EMBED, tell, emptyNotice, retryOpen } = ctx;

  const B = {
    bundle: null,
    loadedKey: '',
    loading: false,
    // 검토 기록을 읽지 못한 빈 상태에서 [다시 시도]로 다시 받는 중
    reopening: false,
    // 번들 요청 번호와 받는 중인 열쇠('버전|보기'). 늦게 온 앞 요청의 응답은 버린다
    bundleSeq: 0,
    loadingKey: '',
    // 지금 열쇠의 번들을 받지 못한 까닭({ key, message }). 옛 번들로 그리지 않고 까닭과 [다시 시도]를 보인다
    bundleError: null,
    scope: 'screen', // 'screen' | 'all'
    query: '',
    expanded: false,
    selectedIf: null,
    // 마우스를 올린 카드나 키보드 초점이 간 카드의 API. 마우스 자리와 초점에서 다시 찾는다(syncHover)
    hoverIf: null,
    // 인스펙터 위의 마지막 마우스 자리({ x, y }). 카드를 새로 그려 mouseleave 가 오지 않아도 마우스 아래 카드를 다시 찾는다. 인스펙터를 떠나면 null
    pointer: null,
    // 마지막으로 카드를 가리킨 길('pointer' | 'focus'). 마우스와 키보드 초점이 다른 카드에 있으면 나중에 움직인 쪽을 따른다
    hoverVia: '',
    // 앞서 그린 강조 API 와 마우스·초점 여부. 바뀔 때만 상자·가림막이 나타나는 움직임을 준다(스크롤로 다시 그릴 때는 움직이지 않게)
    lastActiveIf: null,
    lastHovering: false,
    // 키보드로 옮긴 초점인지(초점이 갈 때 정한다), 인스펙터를 다시 그리는 중인지
    focusByKey: false,
    redrawing: false,
    // 꼬리표·꼬리 단추를 둔 쪽(같은 API·크기에서는 그대로 둔다), 설명 줄이 차지할 높이({ key, screen, place, h }), 앞서 fit 에 준 기기 아래 자리
    xraySides: { key: '', of: new Map() },
    explainRoom: { key: '', of: '', screen: null, place: '', h: 0 },
    roomUsed: 0,
    tab: 'payload', // 'payload' | 'runner' | 'entities' | 'amend'
    scenario: 'ok', // 'ok' | 'empty' | '400' | '401' | '403' | '500'
    // 실행기 상태
    runMode: 'mock', // 'mock' | 'live'
    baseUrl: (() => {
      try {
        return localStorage.getItem('feedev-live-backend-url') || 'http://127.0.0.1:18080';
      } catch {
        return 'http://127.0.0.1:18080';
      }
    })(),
    authHeader: '',
    pathParams: {},
    queryParams: {},
    headerParams: {},
    reqBodyText: '',
    reqBodyForIf: '',
    simBusy: false,
    simResult: null,
    // 실행 결과·입력값을 둔 열쇠('버전|보기'). 열쇠가 바뀌면 결과를 버리고, 보기가 바뀌면 입력값도 예시로 되돌린다
    // (내부용에서 한 실호출의 주소·응답 본문·차이가 회의용 보기에 남지 않게)
    runKey: '',
    runViewer: '',
    // 실호출에서 확인할 것: '' 은 성공 경로, 숫자는 일부러 보낸 오류 요청의 기대 상태(계약에 선언한 오류)
    expectError: '',
    // 계약에 없는 쿼리 행([{ name, value }]). 실호출에서만 보낸다
    extraQuery: [],
    // 동작 비교(같은 요청을 AS-IS·TO-BE 에 나란히 보내 응답끼리 견주기). 새 시스템(TO-BE) 주소와 값 비교에서 뺄 칸(null 이면 서버의 기본 칸)
    toBeUrl: (() => {
      try {
        return localStorage.getItem('feedev-live-tobe-url') || '';
      } catch {
        return '';
      }
    })(),
    ignoreText: (() => {
      try {
        return localStorage.getItem('feedev-compare-ignore');
      } catch {
        return null;
      }
    })(),
    // 모든 API 비교에서 쓰기 요청(POST·PUT·PATCH·DELETE)도 보낼지(두 서버의 데이터가 바뀐다. 보내기 전에 묻는다)
    includeWrites: false,
    // 저장된 비교 결과({ key: '버전|보기', byIf: { API: 결과 }, summary, skipped }). 열쇠가 바뀌면 버리고 다시 받는다(내부용 보기의 설계 작업자에게만)
    cmp: null,
    // 받는 중인 열쇠와 한 번 받아 본 열쇠(받지 못했을 때 다시 그릴 때마다 또 받지 않게. [다시 불러오기]로 다시 받는다)
    cmpLoading: '',
    cmpTried: '',
    cmpError: '',
    // 비교 결과를 바꾼 차례. 받는 중에 새로 견준 결과가 오면 늦게 온 저장 결과(견주기 전의 것)로 덮지 않는다
    cmpSeq: 0,
    // 비교 중: '' · 'one'(이 API) · 'all'(이 버전의 모든 API)
    cmpBusy: '',
    // [비교 기록 지우기]를 보내는 중
    cmpClearing: false,
    // [작업본에서 계약에 반영]으로 작업본에 옮긴 뒤 같은 요청을 다시 실행할 API
    rerunIf: null,
    // 반영할 확정 세션(코멘트 근거·백엔드 지시문). 버전을 바꿔 세션이 닫혀도 남는다. 번호와 받아 둔 세션, 받는 중인 번호
    refSessionId: '',
    refSession: null,
    refLoading: '',
    // 마지막으로 본 지금 세션 번호(바뀌었을 때만 확정 세션으로 잡는다)
    seenSession: '',
    // 계약 편집기 상태
    fieldDraft: freshFieldDraft(),
    colDraft: freshColDraft(),
    // 반영 칸 안에 보일 거부 까닭({ form: 'field' | 'column', text }). 알림(토스트)이 사라져도 고치는 동안 보인다
    formNote: null,
    // 계약 편집의 근거로 고른 코멘트({ session, comment }). 이름(label)은 서버가 세션 기록으로 만든다
    activeBasis: null,
    editBusy: false,
    // 앱 안(끼워 넣기)에서 한 번 눌러 둔 × 단추(한 번 더 눌러야 지운다)
    armedRemove: null,
    // 인스펙터 입력 칸에서 글을 쓰는 동안 미뤄 둔 다시 그리기(코멘트 받아 오기 등)
    renderPending: false,
    // 불러오는 중 화면으로 바꾸기 전에 그려져 있던 본문의 API·탭과 스크롤({ shown, body, strip }). 새 번들로 같은 API·탭을 그리면 되돌린다
    heldView: null,
    // 사람이 고르지 않은 API 바뀜(검색·범위·화면 이동)에서 보관한 API 번호별 고치던 초안({ field, col, note })
    draftStash: new Map(),
    // 레인 애니메이션
    rainRaf: 0,
    rainBoostUntil: 0,
    drops: [],
    lastXraySig: '',
  };

  // 번들의 열쇠: 버전과 보기. 보기마다 권한(지시문·실호출·DDL)이 달라 번들을 따로 받는다
  const bundleKey = () => `${S.versionId}|${S.view}`;
  // 지금 버전·보기로 받은 번들인지. 아니면(받는 중, 받지 못함) 번들에서 온 내용(권한·예시·DDL·화면 배지)을 그리지 않고
  // 불러오는 중이나 까닭을 보인다(앞 보기의 내부용 내용이 회의용 보기에 보이지 않게, 앞 번들의 권한으로 탭·실행 방식을 바꾸지 않게)
  const bundleFresh = () => Boolean(B.bundle) && B.loadedKey === bundleKey();
  // 내부용 보기의 설계 작업자인지. 작업 방식·도구 이름(실호출, 작업본 편집, 지시문)은 이 사람에게만 보이고,
  // 회의용 보기와 고객에게는 한국어 업무 문구만 보인다
  const designer = () => bundleFresh() && Boolean(B.bundle.canUseAgent);
  // 작업본을 열 수 없는 프로젝트(작업본 보이기가 꺼짐)에서 작업본으로 가려 할 때의 안내. 설계 작업자에게만 보인다.
  // 작업본 보이기는 데스크톱 앱의 프로젝트 설정에만 있다. 그 설정을 바꿀 수 있는 사람(프로젝트 설정 권한)에게는 설정 이름을,
  // 아니면 관리자에게 부탁하라고 알린다
  const workHidden = () =>
    B.bundle?.canChangeSettings
      ? '작업본이 숨겨져 있습니다. 데스크톱 앱의 프로젝트 설정에서 [내부용 보기에 작업본 표시]를 켜세요.'
      : '작업본이 숨겨져 있습니다. 프로젝트 관리자에게 작업본 표시를 요청하세요.';
  // 위쪽 안내문. 작업본 계약을 고친다는 말은 지금 그 일을 할 수 있을 때만(작업본이 있고 고칠 권한이 있을 때) 한다
  const syncHint = (tool) => {
    const el = $('mode-hint');
    if (!el) return;
    const b = tool ? B.bundle : null;
    const hint = S.docId || S.stepId ? '목록에서 API 선택' : '화면 요소를 눌러 API 확인';
    el.textContent = !b?.canEditWork ? hint
      : S.versionId === 'work' ? '작업본에서 계약 편집 가능'
      : b.hasWork ? '계약을 수정하려면 [작업본 편집]' : hint;
    // 좁은 폭에서는 말줄임으로 줄어드므로 전체 글을 툴팁으로 보인다
    el.title = el.textContent;
  };

  const copyText = async (text, msg = '클립보드에 복사했습니다') => {
    try {
      await navigator.clipboard.writeText(text);
      toast(msg);
    } catch {
      const ta = h('textarea', { value: text, style: 'position:fixed;left:-9999px' });
      document.body.append(ta);
      ta.select();
      try {
        document.execCommand('copy');
        toast(msg);
      } catch {
        toast('복사하지 못했습니다');
      }
      ta.remove();
    }
  };

  // ---- 1. 매트릭스 전환 애니메이션 (스캔빔 + 디지털 레인 캔버스) ---------------
  let beamTimer = null;
  const reducedMotion = () => window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;

  const stopRain = () => {
    if (B.rainRaf) {
      cancelAnimationFrame(B.rainRaf);
      B.rainRaf = 0;
    }
    const cvs = $('matrix-rain');
    if (cvs) {
      const g = cvs.getContext('2d');
      g?.clearRect(0, 0, cvs.width, cvs.height);
    }
  };

  const startRain = (boostMs = 720) => {
    if (reducedMotion()) return;
    const cvs = $('matrix-rain');
    if (!cvs) return;
    const g = cvs.getContext('2d');
    if (!g) return;
    B.rainBoostUntil = performance.now() + boostMs;
    if (B.rainRaf) return;

    let lastTick = 0;
    const step = (now) => {
      if (S.mode !== 'backend') return stopRain();
      B.rainRaf = requestAnimationFrame(step);
      if (document.hidden) return;
      const boosting = now < B.rainBoostUntil;
      const interval = boosting ? 34 : 95;
      if (now - lastTick < interval) return;
      lastTick = now;

      const rect = cvs.parentElement?.getBoundingClientRect();
      if (!rect || rect.width < 10 || rect.height < 10) return;
      const w = Math.floor(rect.width);
      const hgt = Math.floor(rect.height);
      if (cvs.width !== w || cvs.height !== hgt) {
        cvs.width = w;
        cvs.height = hgt;
        const cols = Math.max(8, Math.floor(w / 18));
        B.drops = Array.from({ length: cols }, () => Math.random() * -30);
      }
      g.fillStyle = boosting ? 'rgba(3, 11, 6, 0.22)' : 'rgba(3, 11, 6, 0.34)';
      g.fillRect(0, 0, w, hgt);
      g.font = '12px ui-monospace, SFMono-Regular, Menlo, monospace';
      for (let i = 0; i < B.drops.length; i += 1) {
        if (!boosting && i % 2 === 1) continue;
        const ch = GLYPHS[Math.floor(Math.random() * GLYPHS.length)];
        const x = i * 18 + 4;
        const y = B.drops[i] * 15;
        g.fillStyle = boosting ? 'rgba(0, 255, 136, 0.34)' : 'rgba(0, 230, 118, 0.08)';
        g.fillText(ch, x, y);
        if (y > hgt && Math.random() > (boosting ? 0.92 : 0.985)) B.drops[i] = 0;
        B.drops[i] += boosting ? 1.35 : 0.55;
      }
    };
    B.rainRaf = requestAnimationFrame(step);
  };

  const animateTransition = (entering) => {
    const root = document.documentElement;
    root.classList.remove('anim-enter-backend', 'anim-exit-backend');
    if (!reducedMotion()) {
      void root.offsetWidth;
      root.classList.add(entering ? 'anim-enter-backend' : 'anim-exit-backend');
      clearTimeout(beamTimer);
      beamTimer = setTimeout(() => root.classList.remove('anim-enter-backend', 'anim-exit-backend'), 650);
    }
    if (entering) startRain(760);
    else stopRain();
  };

  // ---- 2. 화면(iframe) X-Ray 스타일 주입 & 요소 배지 배치 ----------------------
  const syncIframeXray = () => {
    const doc = frameDoc();
    if (!doc?.head || !doc?.documentElement) return;
    let st = doc.getElementById('rv-xray-style');
    if (!st) {
      st = doc.createElement('style');
      st.id = 'rv-xray-style';
      st.textContent = `
        /* 시연본의 배경과 글자색은 한 쌍이다. 검토 도구는 연결 표시만 덧그린다. */
        html.rv-backend [data-rid] {
          outline: 1px dashed rgba(5, 148, 99, 0.55) !important;
          outline-offset: 2px !important;
          cursor: pointer !important;
          transition: outline-color 0.18s ease, box-shadow 0.18s ease !important;
        }
        html.rv-backend [data-rid]:hover {
          outline: 2px solid #008963 !important;
          box-shadow: 0 0 0 4px rgba(34, 211, 238, 0.2) !important;
        }
      `;
      doc.head.append(st);
    }
    doc.documentElement.classList.toggle('rv-backend', S.mode === 'backend');
  };

  // 화면 배지·이 화면 API 는 지금 버전의 번들로만 그린다(받는 중에는 앞 버전의 묶음을 쓰지 않는다)
  const screenBinding = () => (bundleFresh() ? (B.bundle.screenBindings ?? []) : []).find((sb) => sb.screenId === S.screenId) ?? null;

  // 인터페이스에 연결된 엔티티(지금 번들의 연결로)
  const linkedOf = (itf) => (B.bundle?.interfaceEntities?.[itf.id] ?? []).map((eid) => (S.model?.entities ?? []).find((e) => e.id === eid)).filter(Boolean);

  const interfaceCountComments = (iid) =>
    countFor((c) => c.target.id === iid || c.target.id.startsWith(`${iid}:`) || c.target.id.startsWith(`${iid}.`));

  // 빠른 반영 칸·컬럼 칸에 고치던 글이 있는지: [편집]으로 불러온 행, 사람이 손댄 칸, 친 이름(오류는 바꾼 상태)
  const fieldDirty = (fd) => Boolean(fd.editing) || Object.keys(fd.touched).length > 0 || fd.name.trim() !== '' || String(fd.status).trim() !== freshFieldDraft().status;
  const colDirty = (cd) => Boolean(cd.editing) || Object.keys(cd.touched).length > 0 || cd.name.trim() !== '';
  // 알림에 쓰는 고치던 항목의 이름(IF-EX-01 response.items, IF-EX-01 오류 401, ENT-EX-01.body)
  const draftLabel = (iid) => {
    const fd = B.fieldDraft;
    const cd = B.colDraft;
    const parts = [];
    if (fieldDirty(fd)) {
      const key = fd.editing?.key ?? (fd.section === 'errors' ? String(fd.status).trim() : fd.name.trim());
      parts.push(fd.section === 'errors' ? `${iid} 오류 ${key || '(새 항목)'}` : `${iid} ${fd.section}.${key || '(새 항목)'}`);
    }
    if (colDirty(cd)) parts.push(`${cd.entityId || iid}.${cd.editing || cd.name.trim() || '(새 컬럼)'}`);
    return parts.join(' · ');
  };

  // 고른 API 를 바꾼다. 바뀌면 실행 결과·실행 입력값·컬럼 초안을 새로 둔다(앞 API 의 결과나 엔티티로 등록·반영하지 않게).
  // 카드·배지를 누를 때, 검색·범위·화면이 바뀌어 고른 API 가 목록에서 빠질 때, 코멘트 대상으로 갈 때 모두 이 길로 간다.
  // 고치던 초안은 다른 API 에 쓰지 않는다. 사람이 고르지 않은 바뀜(auto: 검색·범위·화면 이동, 번들을 받은 뒤)이면 그 API 번호로 보관했다가
  // 그 API 로 돌아오면 되살리고, 사람이 다른 API 를 고르면 비우고 비웠다고 알린다(고치던 글이 알림 없이 사라지지 않게)
  const selectInterface = (iid, auto = false) => {
    if (B.selectedIf === iid) return false;
    const prev = B.selectedIf;
    if (prev && (fieldDirty(B.fieldDraft) || colDirty(B.colDraft))) {
      if (auto) B.draftStash.set(prev, { field: B.fieldDraft, col: B.colDraft, note: B.formNote });
      else toast(`${draftLabel(prev)} 고치던 글은 저장하지 않고 닫았습니다`);
    }
    B.selectedIf = iid;
    B.simResult = null;
    const kept = iid ? B.draftStash.get(iid) : null;
    if (kept) {
      B.draftStash.delete(iid);
      B.fieldDraft = kept.field;
      B.colDraft = kept.col;
      B.formNote = kept.note;
    } else {
      // 고치던 행([편집])은 앞 API 의 것이므로 고치기를 끝내고 칸을 비운다(구분·위치는 그대로)
      B.fieldDraft = freshFieldDraft(B.fieldDraft.section, B.fieldDraft.loc);
      B.colDraft = freshColDraft();
      B.formNote = null;
    }
    B.armedRemove = null;
    if (iid) syncRunnerDefaults(iid);
    return true;
  };

  const pickInterface = (iid, play = false) => {
    if (!iid || !S.ix?.interfaces.has(iid)) return;
    // 검색에 가려진 연결 요소를 시연 화면에서 직접 선택한 경우에도 그 API를 연다.
    if (B.query && !visibleInterfaces().some((item) => item.id === iid)) B.query = '';
    selectInterface(iid);
    B.lastXraySig = '';
    renderInspector();
    if (play) {
      const act = [...(S.ix?.actions.values() ?? [])].find((a) => a.interface === iid);
      if (act) playAction(act.id, S.screenId);
    }
  };

  // 화면 요소가 부르는 API. 지금 번들이면 번들의 화면 연결로, 번들을 받는 중(버전·보기를 바꾼 직후)이면 지금 버전의 원본(요소의 동작 → 그 동작의 API)으로
  // 찾는다. 서버도 같은 규칙으로 화면 연결을 만든다. 받는 중에 API 에 연결된 요소를 눌렀을 때 그 요소의 코멘트 칸이 열리지 않게
  const elementBinding = (rid) => {
    if (bundleFresh()) return screenBinding()?.elements?.find((x) => x.elementId === rid) ?? null;
    const el = S.ix?.elements.get(rid);
    const iid = el?.action ? S.ix?.actions.get(el.action)?.interface : null;
    return iid && S.ix?.interfaces.has(iid) ? { elementId: rid, elementLabel: el.label ?? '', interfaceId: iid } : null;
  };

  const onIframeClickInBackend = (e) => {
    if (S.mode !== 'backend') return false;
    const ridEl = e.target.closest?.('[data-rid]');
    if (!ridEl) return false;
    const rid = ridEl.dataset.rid;
    const bind = elementBinding(rid);
    e.preventDefault();
    e.stopPropagation();
    if (bind?.interfaceId) {
      pickInterface(bind.interfaceId, true);
      if (e.shiftKey) {
        const itf = S.ix.interfaces.get(bind.interfaceId);
        setTarget({
          type: 'interface',
          id: bind.interfaceId,
          label: `${itf.method} ${itf.path} (${itf.name})`,
          context: `연동 화면 항목: ${rid} ${bind.elementLabel}`,
          screen: S.screenId ?? '',
          state: currentState(),
        });
      }
      return true;
    }
    // API 가 직접 매핑되지 않은 화면 요소면 화면 요소 코멘트 대상으로 연결
    const elMeta = S.ix.elements.get(rid);
    setTarget({ type: 'element', id: rid, label: elMeta?.label ?? '', screen: S.screenId ?? '', state: currentState() });
    return true;
  };

  // ---- 2-1. 강조한 API 의 호출·데이터·보내는 값 영역 ------------------------------------
  // 강조할 API 는 마우스를 올린 카드나 키보드 초점이 간 카드의 API(B.hoverIf), 없으면 고른 API(B.selectedIf)다.
  // 호출 영역은 그 API 를 부르는 요소(화면 진입 API 면 시연 화면 테두리와 기기 아래 '화면 진입' 단추)이고, 데이터 영역은 서버가 화면 연결에
  // 넣어 준 dataElements(설계에 적은 data, 없으면 스스로 조회하는 요소와 기능·결과 글) 가운데 그 API 의 것이다. 부르는 요소가 곧 데이터가 보이는
  // 곳이면(새로고침하는 목록) 상자를 하나만 그리고 두 꼬리표를 함께 단다.
  // 마우스·초점이 있는 동안에는 강조 영역에 구멍을 낸 가림막으로 나머지를 살짝 어둡게 하고, 다른 API 는 꼬리 단추 없이 흐린 상자만 남긴다.
  // 고른 API 만 있으면 가림막 없이 상자만 두고(시연 화면을 계속 쓸 수 있게), 다른 API 의 꼬리 단추는 강조한 것을 가리지 않는 것만 둔다.
  // 무엇을 강조했는지는 설명 줄이 글로 적는다(둘 곳은 xray-layout.js explainPlace)
  const AREA_TAG = { call: '호출', data: '데이터', input: '보내는 값' };
  const css = (el) => el.ownerDocument.defaultView.getComputedStyle(el);

  // 그 점에서 el 을 가리는 요소(배경이 비치지 않는 것). 맨 위에 el 이나 el 의 안팎 요소가 있으면 null. 대화 상자 뒤의 반투명 막은 가리는 것으로 치지 않는다
  const coverAt = (el, x, y) => {
    let found = null;
    for (let hit = el.ownerDocument.elementFromPoint(x, y); hit && !el.contains(hit) && !hit.contains(el); hit = hit.parentElement) {
      const s = css(hit);
      const alpha = (/^rgba\(.*,\s*([\d.]+)\)$/.exec(s.backgroundColor) ?? /\/\s*([\d.]+)\)$/.exec(s.backgroundColor))?.[1];
      if (s.backgroundImage !== 'none' || Number(alpha ?? 1) > 0.6 || /^(IMG|VIDEO|CANVAS|IFRAME)$/.test(hit.tagName)) found = hit;
    }
    return found;
  };

  // 요소에서 지금 시연 화면에 보이는 부분(iframe 좌표). 스크롤 칸 밖으로 나간 부분과 붙박이 단추·머리띠에 가린 부분은 뺀다.
  // 남는 것이 없으면 어느 쪽으로 굴리면 보이는지(above·below·side), 굴려도 보이지 않으면 hidden
  const seenPart = (el, viewW, viewH) => {
    const root = el.ownerDocument.documentElement;
    const full = el.getBoundingClientRect();
    const box = { l: full.left, t: full.top, r: full.right, b: full.bottom };
    const minW = Math.min(6, full.width);
    const minH = Math.min(6, full.height);
    const gone = () => box.r - box.l < minW || box.b - box.t < minH;
    const clip = (c) => {
      box.l = Math.max(box.l, c.l);
      box.t = Math.max(box.t, c.t);
      box.r = Math.min(box.r, c.r);
      box.b = Math.min(box.b, c.b);
      return gone();
    };
    const away = (c, node) => {
      const tall = node.scrollHeight > node.clientHeight + 1;
      if (tall && full.bottom - minH < c.t) return 'above';
      if (tall && full.top + minH > c.b) return 'below';
      return node.scrollWidth > node.clientWidth + 1 && (full.right - minW < c.l || full.left + minW > c.r) ? 'side' : 'hidden';
    };
    const view = { l: 0, t: 0, r: viewW, b: viewH };
    let room = view;
    let roller = root;
    let pos = css(el).position;
    for (let p = el.parentElement; p && p !== el.ownerDocument.body && p !== root; p = p.parentElement) {
      const s = css(p);
      // 떠 있는 요소(absolute·fixed)는 그 기준이 되는 조상부터 자른다
      if ((pos === 'fixed' && s.transform === 'none') || (pos === 'absolute' && s.position === 'static' && s.transform === 'none')) continue;
      if (s.overflowX !== 'visible' || s.overflowY !== 'visible') {
        const r = p.getBoundingClientRect();
        const c = { l: r.left + p.clientLeft, t: r.top + p.clientTop };
        c.r = c.l + p.clientWidth;
        c.b = c.t + p.clientHeight;
        const rolls = /auto|scroll/.test(`${s.overflowX} ${s.overflowY}`);
        if (clip(c)) return { where: rolls ? away(c, p) : 'hidden' };
        if (rolls && roller === root && p.scrollHeight > p.clientHeight + 1) [room, roller] = [c, p];
      }
      pos = s.position;
    }
    if (clip(view)) return { where: away(view, root) };
    // 위에 겹쳐 붙은 것: 옆으로 다 덮고 위나 아래 끝에 붙어 있으면 그만큼 잘라 내고, 다 가렸으면 보이지 않는 것으로 친다
    const covers = [[0.5, 0.5], [0.08, 0.08], [0.92, 0.08], [0.08, 0.92], [0.92, 0.92]].map(([fx, fy]) => coverAt(el, box.l + (box.r - box.l) * fx, box.t + (box.b - box.t) * fy));
    if (covers.some(Boolean)) {
      let bar = null;
      for (const c of new Set(covers.filter(Boolean))) {
        const q = c.getBoundingClientRect();
        if (q.left > box.l + 2 || q.right < box.r - 2) continue;
        if (q.top <= box.t + 2) box.t = Math.max(box.t, q.bottom);
        else if (q.bottom >= box.b - 2) box.b = Math.min(box.b, q.top);
        else continue;
        bar = q;
      }
      if (bar && gone()) {
        const strip = bar.height < (room.b - room.t) * 0.6;
        if (strip && bar.bottom >= room.b - 2 && roller.scrollTop + roller.clientHeight < roller.scrollHeight - 1) return { where: 'below' };
        if (strip && bar.top <= room.t + 2 && roller.scrollTop > 0) return { where: 'above' };
        return { where: 'hidden' };
      }
      if (!bar && covers.every(Boolean)) return { where: 'hidden' };
    }
    // rolls: 시연 화면을 굴리면 나갈 수 있는 자리(설명 줄에 덧말이 붙을 수 있다)
    return { where: 'in', x: Math.round(box.l), y: Math.round(box.t), w: Math.round(box.r - box.l), h: Math.round(box.b - box.t), rolls: roller.scrollHeight > roller.clientHeight + 1 };
  };

  const copiesOf = (rid) => [...(frameDoc()?.querySelectorAll(`[data-rid="${CSS.escape(rid)}"]`) ?? [])];
  // 지금 상태에서 그려진 사본인지(가려졌거나 스크롤 밖이어도 그려진 것이다)
  const isDrawn = (el) => {
    const r = el.getClientRects().length ? el.getBoundingClientRect() : null;
    return Boolean(r) && r.width >= 4 && r.height >= 4 && css(el).visibility === 'visible';
  };

  // 요소가 어느 상태에서 실제로 보였는지. 스크립트가 상태마다 다르게 채우는 칸(진료실의 채팅·파일)은 지금 문서만 보고는 알 수 없어, 상태를 옮겨 다니며 본 것을 적어 둔다.
  // seen·missed 는 지금 문서에서 마지막으로 보았을 때 보인 상태와 보이지 않은 상태(다시 안내하지 않는다), was 는 앞서 연 문서에서 보인 상태다
  const sights = new Map();
  let arrived = { key: '', at: 0 };
  const sightOf = (rid) => {
    const key = [S.versionId, S.view, S.screenId, S.width, rid].join('|');
    if (!sights.has(key)) sights.set(key, { seen: new Set(), missed: new Set(), was: new Set() });
    return sights.get(key);
  };
  const noteSights = () => {
    const cur = currentState();
    if (!cur || frameDoc()?.body?.dataset.screen !== S.screenId) return;
    const key = [S.versionId, S.screenId, S.width, cur].join('|');
    const now = performance.now();
    if (arrived.key !== key) arrived = { key, at: now };
    // 상태나 폭을 바꾼 직후에는 아직 그리는 중일 수 있다
    if (now - arrived.at < 600) return;
    for (const el of S.ix?.screens.get(S.screenId)?.elements ?? []) {
      const s = sightOf(el.id);
      const drawn = copiesOf(el.id).some(isDrawn);
      s[drawn ? 'seen' : 'missed'].add(cur);
      s[drawn ? 'missed' : 'seen'].delete(cur);
    }
  };
  const forgetSights = () => {
    arrived = { key: '', at: 0 };
    for (const s of sights.values()) {
      for (const id of s.seen) s.was.add(id);
      s.seen.clear();
      s.missed.clear();
    }
  };

  // 시연 화면의 상태 이름(원본 screens[].states 의 label)
  const stateLabel = (id) => S.ix?.screens.get(S.screenId)?.states?.find((st) => st.id === id)?.label || id;

  // 그 상태 구역이 나오기만 하면 보일 사본인지(구역 안에서 탭·옆 칸·접힌 묶음이 따로 감추지 않았는지)
  const opensWith = (el, section) => {
    for (let p = el; p && p !== section; p = p.parentElement) {
      const s = css(p);
      if (s.display === 'none' || s.visibility !== 'visible') return false;
      if (p !== el && p.tagName === 'DETAILS' && !p.open && !p.querySelector(':scope > summary')?.contains(el)) return false;
    }
    return true;
  };
  // 안에 든 것이 없는 칸(동작을 한 뒤에 스크립트가 채운다). 상태만 바꿔서는 보이지 않는다
  const isBlank = (el) => !el.childElementCount && !el.textContent.trim() && !/^(input|textarea|select|button|img|video|audio|canvas|iframe|svg|hr|progress|meter)$/i.test(el.tagName);
  const stateFor = (rid, copies) => {
    const cur = currentState();
    const shown = new Set();
    const buried = new Set();
    for (const el of copies) {
      const section = el.closest('.state[data-state]');
      if (section && section.dataset.state !== cur) (opensWith(el, section) && !isBlank(el) ? shown : buried).add(section.dataset.state);
    }
    const { seen, was, missed } = sightOf(rid);
    const order = (S.ix?.screens.get(S.screenId)?.states ?? []).map((st) => st.id).filter((id) => id !== cur);
    return pickState({ order, shown, buried, seen: new Set([...was, ...seen]), missed, absent: !copies.length, label: S.ix?.elements.get(rid)?.label ?? '', nameOf: stateLabel });
  };

  // 요소 하나가 지금 시연 화면 어디에 있는지. 같은 번호가 여러 곳이면(목록의 줄마다) 시연 화면 안에 보이는 첫 자리.
  // in: 보이는 부분의 상자(iframe 좌표) · above/below/side: 굴리면 보임 · state: 다른 상태에서 보임(그 상태 번호, sure 가 거짓이면 짐작) · hidden: 지금은 보이지 않음
  const locateElement = (rid, viewW, viewH) => {
    if (!rid) return { where: 'hidden' };
    const copies = copiesOf(rid);
    let off = null;
    for (const el of copies) {
      if (!isDrawn(el)) continue;
      const at = seenPart(el, viewW, viewH);
      if (at.where === 'in') return at;
      if (at.where !== 'hidden') off ??= at;
    }
    if (off) return off;
    const other = stateFor(rid, copies);
    return other ? { where: 'state', ...other } : { where: 'hidden' };
  };

  // 데이터 영역의 근거(설계 작업자의 툴팁): 설계에 적음 · 스스로 조회함 · 같은 기능 · 동작 결과 글 · 화면의 목록 하나
  const basisNote = (d) => {
    if (d.basis === 'explicit') return `설계에 적음(${d.actionId})`;
    if (d.basis === 'caller') return `이 요소가 스스로 조회함(${d.actionId})`;
    if (d.basis === 'function') return `같은 기능 ${S.ix?.elements.get(d.elementId)?.function ?? ''}`.trim();
    if (d.basis === 'result') return `동작 결과 글(${d.actionId})`;
    if (d.basis === 'list') return `화면의 목록 하나(${d.actionId})`;
    return d.basis;
  };
  // 설계에 적었거나 스스로 조회하는 요소는 짐작이 아니다
  const isGuess = (d) => !['explicit', 'caller'].includes(d.basis);

  // 지금 보이지 않는 영역의 덧말. 고른 API(눌러서 고정)면 상태 이름을 단추로 두어 누르면 그 상태로 바꾼다
  const whereNote = (at, pinned) => {
    const say = (...text) => [' ', h('span', { class: 'xr-where' }, '(', ...text, ')')];
    if (at.where === 'state') {
      const label = stateLabel(at.state);
      const name = pinned
        ? h('button', { type: 'button', class: 'xray-go', 'data-state': at.state, 'data-fk': `xray-state-${at.state}`, title: `${label} 상태로 바꾸기`, onclick: (ev) => (ev.stopPropagation(), setState(at.state)) }, label)
        : label;
      return say(name, at.sure ? ' 상태에서 보임' : ' 상태에서 보일 수 있음');
    }
    if (at.where === 'above') return say('위로 스크롤하면 보임');
    if (at.where === 'below') return say('아래로 스크롤하면 보임');
    if (at.where === 'side') return say('옆으로 스크롤하면 보임');
    if (at.where === 'hidden') return say('지금은 보이지 않음');
    return [];
  };

  // 강조한 API 의 사실: 이 화면에서 부르는지, 부르는 요소·데이터·보내는 값 영역(지금 자리까지), 이 화면에서 부르지 않으면 부르는 화면
  const factsOf = (iid, sb, viewW, viewH) => {
    const at = (list) => list.map((e) => ({ ...e, at: locateElement(e.elementId, viewW, viewH) }));
    const calledHere = (sb.interfaces ?? []).includes(iid);
    const calls = at((sb.elements ?? []).filter((e) => e.interfaceId === iid));
    const areas = at((sb.dataElements ?? []).filter((d) => d.interfaceId === iid)).map((d) => ({ ...d, byCaller: calls.some((c) => c.elementId === d.elementId) }));
    const callers = calledHere
      ? []
      : callerNames(
          (B.bundle?.screenBindings ?? [])
            .filter((b) => b.screenId !== S.screenId && (b.interfaces ?? []).includes(iid))
            .map((b) => {
              const sc = S.ix.screens.get(b.screenId);
              return { id: b.screenId, title: b.screenTitle || sc?.title || b.screenId, app: (S.model?.apps ?? []).find((a) => a.id === sc?.app)?.label ?? '' };
            }),
          S.ix.screens.get(S.screenId)?.title ?? '',
        );
    return { itf: S.ix.interfaces.get(iid), sb, calledHere, onLoadHere: sb.onLoadInterface === iid, calls, areas, callers };
  };

  // 설명 줄: 'GET /institutions · 호출: 화면 진입 · 데이터: 기관 목록, 기관 이미지'. 툴팁은 고객에게는 보이는 글 그대로,
  // 설계 작업자에게는 요소 번호와 짐작 근거까지 적는다. 지금 강조한 API 의 카드 단추가 aria-describedby 로 이 줄을 가리킨다
  const explainLine = ({ itf, sb, calledHere, onLoadHere, calls, areas, callers }, { pinned, tool, enter = '', id = 'xray-explain' }) => {
    const head = `${String(itf.method ?? '').toUpperCase()} ${itf.path}`;
    const tips = [tool ? `${head} (${itf.id})` : head];
    const parts = [h('span', { class: 'xr-api' }, head)];
    const notes = [];
    // 가름점은 앞 낱말에 붙이고(줄 첫머리에 오지 않게), 색 견본과 이름표('호출:')는 한 덩어리로 둔다
    const SEP = '\u00a0· ';
    const key = (role, text) => h('span', { class: 'xr-key' }, h('span', { class: `xr-sw is-${role}`, 'aria-hidden': 'true' }), text);
    const names = (entries) =>
      entries.flatMap((e, i) => [i ? ', ' : '', h('span', { class: 'xr-name', title: tool ? e.tip : null }, e.text, ...whereNote(e.at, pinned))]);
    if (!calledHere) {
      parts.push(SEP, h('span', { class: 'xr-miss' }, '이 화면에서는 부르지 않습니다'));
      tips.push('이 화면에서는 부르지 않습니다');
      if (callers.length) {
        const shown = callers.slice(0, 3);
        const more = callers.length > shown.length ? ` 외 ${callers.length - shown.length}곳` : '';
        parts.push(
          SEP,
          '부르는 화면: ',
          ...shown.flatMap((c, i) => [
            i ? ', ' : '',
            pinned
              ? h('button', { type: 'button', class: 'xray-go', 'data-screen': c.id, 'data-fk': `xray-screen-${c.id}`, title: `${tool ? `${c.id} ` : ''}${c.name} 화면으로 가기`, onclick: (ev) => (ev.stopPropagation(), go(c.id)) }, c.name)
              : h('span', { class: 'xr-name', title: tool ? c.id : null }, c.name),
          ]),
          more,
        );
        tips.push(`부르는 화면: ${callers.map((c) => (tool ? `${c.id} ${c.name}` : c.name)).join(', ')}`);
      } else {
        parts.push(SEP, '어느 화면에서도 부르지 않습니다');
        tips.push('어느 화면에서도 부르지 않습니다');
      }
    } else {
      // 호출 시점: 화면 진입 동작과 부르는 요소의 동작 trigger(같은 글은 하나로). 부르는 요소가 지금 보이지 않으면 어디서 보이는지 덧붙인다
      const triggers = [];
      if (onLoadHere) {
        const act = S.ix?.actions.get(sb.onLoadAction);
        triggers.push({ text: String(act?.trigger ?? '').trim() || '화면 진입', at: { where: 'in' }, tip: `화면 진입 → ${sb.onLoadAction}` });
      }
      for (const c of calls) {
        const act = S.ix?.actions.get(c.actionId);
        const text = String(act?.trigger ?? '').trim() || `[${c.elementLabel}] 누름`;
        const same = triggers.find((t) => t.text === text);
        if (same) {
          if (same.at.where !== 'in' && c.at.where === 'in') same.at = c.at;
          continue;
        }
        triggers.push({ text, at: c.at, tip: `${c.elementId} ${c.elementLabel} → ${c.actionId}` });
      }
      if (triggers.length) {
        parts.push(SEP, key('call', '호출: '), ...names(triggers));
        tips.push(`호출: ${triggers.map((t) => (tool ? `${t.text}(${t.tip})` : t.text)).join(', ')}`);
      }
      const nameOf = (d) => `${d.elementLabel}${d.byCaller ? '(부르는 곳)' : ''}`;
      const entry = (d) => ({ text: nameOf(d), at: d.at, tip: `${d.elementId} · ${basisNote(d)}` });
      const data = areas.filter((d) => d.role !== 'input');
      const inputs = areas.filter((d) => d.role === 'input');
      if (data.length) parts.push(SEP, key('data', '데이터: '), ...names(data.map(entry)));
      if (inputs.length) parts.push(SEP, key('input', '보내는 값: '), ...names(inputs.map(entry)));
      for (const d of areas) {
        const what = d.role === 'input' ? '보내는 값' : '데이터';
        tips.push(tool ? `${what}: ${d.elementId} ${nameOf(d)} · ${basisNote(d)}` : `${what}: ${nameOf(d)}`);
      }
      if (!data.length) notes.push('데이터를 보여 주는 영역을 설계에서 찾지 못했습니다');
      if (areas.some(isGuess)) notes.push('점선은 설계의 기능·결과 글로 짐작한 영역입니다');
    }
    tips.push(...notes);
    return h(
      'div',
      { id, class: `xray-explain${pinned ? ' is-pinned' : ''}${enter}`, title: tips.join('\n') },
      h('div', { class: 'xr-line' }, ...parts),
      notes.length ? h('div', { class: 'xr-note' }, notes.join(SEP)) : null,
    );
  };

  // 강조 영역에 구멍을 낸 가림막(iframe 좌표). 겹친 상자(목록 안의 이미지)도 구멍이 메워지지 않게 마스크로 뚫는다
  const scrimOf = (holes, viewW, viewH, enter) => {
    const NS = 'http://www.w3.org/2000/svg';
    const el = (tag, attrs) => {
      const node = document.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v));
      return node;
    };
    const svg = el('svg', { class: `xray-scrim${enter}`, width: viewW, height: viewH, viewBox: `0 0 ${viewW} ${viewH}`, 'aria-hidden': 'true', focusable: 'false' });
    const defs = el('defs', {});
    const mask = el('mask', { id: 'xray-scrim-mask', maskUnits: 'userSpaceOnUse', x: 0, y: 0, width: viewW, height: viewH });
    mask.append(el('rect', { x: 0, y: 0, width: viewW, height: viewH, fill: '#fff' }));
    for (const b of holes) mask.append(el('rect', { x: b.x - 4, y: b.y - 4, width: b.w + 8, height: b.h + 8, rx: 7, fill: '#000' }));
    defs.append(mask);
    svg.append(defs, el('rect', { x: 0, y: 0, width: viewW, height: viewH, fill: 'rgba(1, 9, 5, 0.55)', mask: 'url(#xray-scrim-mask)' }));
    return svg;
  };

  // 글 폭(px). 꼬리 단추·꼬리표를 그리기 전에 자리를 정하려고 미리 잰다
  const inkWidth = (() => {
    const kept = new Map();
    let pen = null;
    return (text, font) => {
      const key = `${font}|${text}`;
      if (!kept.has(key)) {
        pen ??= document.createElement('canvas').getContext('2d');
        pen.font = font;
        if (kept.size > 800) kept.clear();
        kept.set(key, pen.measureText(text).width);
      }
      return kept.get(key);
    };
  })();
  const FONTS = {};
  const textWidth = (text, size, family) => {
    FONTS[family] ??= getComputedStyle(document.documentElement).getPropertyValue(family).trim() || 'sans-serif';
    return inkWidth(text, `800 ${size}px ${FONTS[family]}`);
  };
  // 시연 화면에 보이는 글의 자리(iframe 좌표). 꼬리표가 제목이나 값을 덮지 않는 자리를 고르는 데만 쓴다
  const demoTexts = (viewW, viewH) => {
    const doc = frameDoc();
    const out = [];
    const walker = doc.createTreeWalker(doc.body, 4 /* SHOW_TEXT */);
    const range = doc.createRange();
    for (let n = walker.nextNode(), i = 0; n && i < 2500; n = walker.nextNode(), i++) {
      if (!n.nodeValue.trim()) continue;
      range.selectNodeContents(n);
      for (const r of range.getClientRects()) {
        if (r.width > 1 && r.height > 1 && r.bottom > 0 && r.top < viewH && r.right > 0 && r.left < viewW) out.push({ x: r.left, y: r.top, w: r.width, h: r.height });
      }
    }
    // 입력 칸에 적힌 값과 안내 글은 글 마디가 아니다. 칸과 함께 그 글의 자리도 글 폭으로 어림해 센다(칸의 빈 쪽을 덮는 편이 낫다)
    for (const el of doc.querySelectorAll('input, select, textarea')) {
      const r = el.getClientRects().length ? el.getBoundingClientRect() : null;
      if (!r || r.bottom <= 0 || r.top >= viewH) continue;
      out.push({ x: r.left, y: r.top, w: r.width, h: r.height });
      const text = el.tagName === 'SELECT' ? el.selectedOptions[0]?.textContent.trim() : /^(checkbox|radio|range|color|file)$/.test(el.type) ? '' : el.value || el.placeholder;
      if (!text) continue;
      const s = css(el);
      const x = r.left + parseFloat(s.borderLeftWidth) + parseFloat(s.paddingLeft);
      const h = Math.min(r.height, parseFloat(s.fontSize) * 1.4);
      const y = el.tagName === 'TEXTAREA' ? r.top + parseFloat(s.paddingTop) : r.top + (r.height - h) / 2;
      out.push({ x, y, w: Math.max(4, Math.min(inkWidth(text, `${s.fontWeight} ${s.fontSize} ${s.fontFamily}`), r.right - x)), h });
    }
    return out;
  };

  // 설명 줄이 지금 말하는 API 의 카드만 그 줄을 가리킨다(다른 카드를 읽을 때 엉뚱한 설명을 읽지 않게)
  const describeCard = (iid) => {
    const host = $('backend-inspector');
    const mine = iid ? host?.querySelector(`.bx-api-card[data-if="${CSS.escape(iid)}"] .bx-api-pick`) : null;
    for (const b of host?.querySelectorAll('.bx-api-pick[aria-describedby]') ?? []) if (b !== mine) b.removeAttribute('aria-describedby');
    if (mine && !mine.hasAttribute('aria-describedby')) mine.setAttribute('aria-describedby', 'xray-explain');
  };

  // 다시 그려 사라지는 단추(상태·화면 이름, 꼬리 단추)에 초점이 있었으면 기억했다가, 그린 뒤 같은 단추로 돌려준다. 없어졌으면 같은 종류의 단추나
  // 지금 API 의 카드로 준다(키보드로 누른 뒤 초점이 문서 처음으로 튀지 않게). 그사이 사람이 다른 곳에 초점을 두었으면 그대로 둔다
  let heldFocus = null;
  const holdFocus = () => {
    const el = document.activeElement;
    if (el && ($('xray-layer').contains(el) || explainSlot.contains(el))) heldFocus = { fk: el.dataset.fk ?? '', kind: el.dataset.state ? 'state' : el.dataset.screen ? 'screen' : '', until: performance.now() + 5000 };
  };
  const giveFocus = (iid) => {
    if (!heldFocus) return;
    const { fk, kind, until } = heldFocus;
    const free = !document.activeElement || document.activeElement === document.body;
    const all = [...$('xray-layer').querySelectorAll('button'), ...explainSlot.querySelectorAll('button')];
    const next = free
      ? all.find((b) => fk && b.dataset.fk === fk) ??
        (kind ? all.find((b) => b.dataset[kind]) ?? $('backend-inspector')?.querySelector(`.bx-api-card[data-if="${CSS.escape(iid ?? '')}"] .bx-api-pick`) : null)
      : null;
    // 시연 화면을 새로 여는 사이에는 돌려줄 곳이 아직 없다. 다음에 그릴 때 다시 본다
    if (!free || next || !kind || performance.now() > until) heldFocus = null;
    next?.focus({ preventScroll: true });
  };

  // 무대가 좁을 때 설명 줄을 두는 자리(API 카드 목록 바로 아래). 인스펙터를 다시 그려도 같은 마디를 다시 끼운다(place)
  const explainSlot = h('div', { class: 'bx-explain', hidden: true });
  // 설명 줄을 넣거나 비운다. 보기·버전을 바꿔 시연 화면이나 번들을 다시 받는 사이(waiting)에는 글만 비우고 자리는 그대로 둔다. 자리가 사라졌다 생기면
  // 그사이 다시 그린 아래 본문의 읽던 자리(restoreView)가 그 높이만큼 당겨진다
  const fillSlot = (line, waiting) => {
    explainSlot.replaceChildren(...(line ? [line] : []));
    explainSlot.hidden = !line && !(waiting && !explainSlot.hidden);
  };

  // 설명 줄이 차지할 높이. 지금 목록의 API 설명을 지금 폭·상태로 모두 재어 가장 높은 것에 맞춘다(시연 화면을 굴리면 붙을 덧말까지). 카드마다 맞추면
  // 마우스를 옮길 때마다 시연 화면 크기나 아래 탭의 자리가 흔들린다. 같은 화면·폭에서 상태나 목록 범위를 바꾸면 다시 재되 늘리기만 한다
  const fitExplain = ({ place, host, lineW, line, facts, tool }) => {
    const key = [S.versionId, S.view, S.screenId, place, lineW].join('|');
    const of = `${currentState()}|${B.scope}`;
    const room = B.explainRoom;
    if (room.key !== key) B.explainRoom = { key, of: '', screen: S.screenId, place, h: 0 };
    if (B.explainRoom.of !== of) {
      const far = (list) => list.map((e) => (e.at.rolls ? { ...e, at: { where: 'below' } } : e));
      const probe = h(
        'div',
        { class: 'xray-probe', 'aria-hidden': 'true', style: `width:${lineW}px` },
        ...facts().map((f) => explainLine({ ...f, calls: far(f.calls), areas: far(f.areas) }, { pinned: true, tool, id: null })),
      );
      host.append(probe);
      B.explainRoom.h = Math.max(B.explainRoom.h, ...[...probe.children].map((el) => el.offsetHeight));
      B.explainRoom.of = of;
      probe.remove();
    }
    B.explainRoom.h = Math.max(B.explainRoom.h, line.offsetHeight);
  };

  // 시연 화면 크기가 바뀌는 중인 때의 끝(아래 transitionrun)
  let resizeUntil = 0;
  const layoutXray = () => {
    const layer = $('xray-layer');
    if (!layer) return;
    const ready = !S.docId && !S.stepId && Boolean(frameDoc()?.body);
    if (ready) noteSights();
    const active = S.mode === 'backend' && ready;
    layer.hidden = !active;
    if (!active) {
      if (S.mode === 'backend') holdFocus();
      else heldFocus = null;
      // 숨긴 층의 설명 줄도 비운다(카드의 aria-describedby 가 옛 설명을 읽지 않게, 다시 보일 때 옛 강조가 잠깐 남지 않게)
      if (layer.firstChild) layer.replaceChildren();
      fillSlot(null, S.mode === 'backend' && !S.docId && !S.stepId);
      describeCard(null);
      B.lastXraySig = '';
      B.lastActiveIf = null;
      B.lastHovering = false;
      return;
    }
    const fr = $('frame');
    const viewW = fr.clientWidth;
    const viewH = fr.clientHeight;
    // 크기가 바뀌는 동안에는(0.38초 전환) 지금 그려진 배율로 맞추고, 꼬리표가 글을 피하는 셈은 다 바뀐 뒤에 한다
    const moving = performance.now() < resizeUntil;
    const scale = Math.round((fr.getBoundingClientRect().width / fr.offsetWidth) * 1e4) / 1e4 || S.scale;
    const stage = $('stage-area');
    const place = explainPlace(stage.clientWidth, $('stage-split').clientWidth);
    const belowW = Math.max(150, stage.clientWidth - (place === 'panel' ? 8 : 40));
    const sb = screenBinding();
    const tool = designer();
    const hoverIf = B.hoverIf && S.ix?.interfaces.has(B.hoverIf) ? B.hoverIf : null;
    const activeIf = hoverIf || (B.selectedIf && S.ix?.interfaces.has(B.selectedIf) ? B.selectedIf : null);
    const hovering = Boolean(hoverIf);
    const pinned = Boolean(activeIf) && activeIf === B.selectedIf;

    // 모든 API 의 호출 요소. 시연 화면 안에 보이는 것만
    const items = [];
    for (const eb of sb?.elements ?? []) {
      const at = locateElement(eb.elementId, viewW, viewH);
      if (at.where !== 'in') continue;
      items.push({ rid: eb.elementId, label: eb.elementLabel, iid: eb.interfaceId, method: eb.method, path: eb.path, x: at.x, y: at.y, w: at.w, h: at.h });
    }
    // 지금 버전의 화면 연결이 없으면(번들을 받는 중) 앞 번들로 그리지 않는다
    const facts = activeIf && sb ? factsOf(activeIf, sb, viewW, viewH) : null;
    describeCard(facts ? activeIf : null);
    const sig = JSON.stringify([
      S.screenId, S.versionId, S.view, currentState(), Boolean(sb), sb?.onLoadInterface, items, activeIf, hovering, pinned,
      facts?.calls.map((c) => [c.elementId, c.at]), facts?.areas.map((d) => [d.elementId, d.role, d.basis, d.at]), facts?.callers.map((c) => c.id),
      scale, moving, S.width, viewW, viewH, place, belowW, explainSlot.parentElement?.clientWidth ?? 0, tool, S.session?.comments?.length ?? 0,
    ]);
    if (sig === B.lastXraySig) return;
    B.lastXraySig = sig;
    // 강조가 바뀔 때만 나타나는 움직임을 준다(스크롤·크기 바뀜으로 다시 그릴 때는 그대로 둔다)
    const enter = activeIf !== B.lastActiveIf || hovering !== B.lastHovering ? ' is-enter' : '';
    B.lastActiveIf = activeIf;
    B.lastHovering = hovering;

    const nodes = [];
    // 화면 진입 API 면 시연 화면 테두리 전체를 강조한다. 마우스·초점이 있을 때는 '화면 진입 때 호출' 꼬리표도 단다
    if (facts?.onLoadHere) {
      nodes.push(
        h('div', { class: `xray-ring${hovering ? ' is-hover' : ''}${enter}`, 'aria-hidden': 'true' }, hovering ? h('span', { class: 'xray-ring-tag' }, '화면 진입 때 호출') : null),
      );
    }

    // 요소 상자·꼬리표는 시연 화면과 같은 비율로 맞춘다(iframe 좌표). 테두리 굵기와 꼬리표·꼬리 단추는 화면에서 같은 크기로 보이게 거꾸로 키운다(k).
    // 시연 화면이 작게 보이면(PC 폭, 좁은 창) 작은 꼬리표를 쓴다
    const k = 1 / scale;
    const mini = scale < 0.5 || viewW * scale < 240;
    const size = mini ? { tag: 9.5, tagH: 13, pill: 9.5, pillH: 16, chip: 9, pad: 10 } : { tag: 10.5, tagH: 17, pill: 11, pillH: 20, chip: 10.5, pad: 16 };
    const view = { w: viewW, h: viewH };
    // 강조 테두리는 요소 바깥에 두른다(안쪽에 두르면 여백 없는 글의 첫 글자가 덮인다). 시연 화면 끝에 닿은 것은 바깥 테두리가 잘리므로 안쪽에 두른다.
    // 꼬리표와 꼬리 단추는 그 테두리만큼 더 띄운다
    const atEdge = (b) => Math.min(b.x, b.y, viewW - b.x - b.w, viewH - b.y - b.h) < 3 * k;
    const gapOf = (b, chips = 0) => (atEdge(b) ? 2 : chips ? 5 : 3) * k;
    const calls = items.filter((it) => it.iid === activeIf);
    const areas = (facts?.areas ?? []).filter((d) => d.at.where === 'in');
    // 부르는 요소가 곧 데이터(보내는 값) 영역이면 상자를 하나 더 그리지 않고 호출 상자에 그 꼬리표를 함께 단다
    const merged = (item) => ['data', 'input'].flatMap((role) => areas.find((d) => d.elementId === item.rid && (d.role === 'input') === (role === 'input')) ?? []);
    const apart = areas.filter((d) => !calls.some((c) => c.rid === d.elementId));
    const keep = [...calls, ...apart.map((d) => d.at)];
    const lit = keep.length > 0;
    const taken = [];
    let texts = null;
    const demo = () => (texts ??= moving ? [] : demoTexts(viewW, viewH));
    // 앞서 고른 쪽을 기억해 시연 화면을 굴리거나 마우스를 뗄 때 꼬리표가 옮겨 다니지 않게 한다. API·상태·크기가 바뀌면 새로 고른다
    const sidesKey = moving ? '' : [S.screenId, currentState(), activeIf, scale, viewW, viewH].join('|');
    if (B.xraySides.key !== sidesKey) B.xraySides = { key: sidesKey, of: new Map() };
    const sides = B.xraySides.of;

    const boxOf = (item, on, spot, chips) => {
      const count = interfaceCountComments(item.iid);
      const full = `${item.method} ${item.path}`;
      return h(
        'div',
        {
          class: `xray-box${on ? ` is-active${enter}` : ''}${chips.map((c) => ` has-${c.role}`).join('')}${on && atEdge(item) ? ' is-edge' : ''}${hovering && !on ? ' is-dim' : ''}`,
          'data-el': item.rid,
          style: `left:${item.x}px;top:${item.y}px;width:${item.w}px;height:${item.h}px`,
        },
        spot
          ? h(
              'button',
              {
                type: 'button',
                class: `xray-pill${mini ? ' is-mini' : ''}`,
                'data-side': spot.side,
                'data-fk': `xray-pill-${item.rid}`,
                'aria-label': `${full} 열기${count ? `, 코멘트 ${count}건` : ''}`,
                style: `left:${spot.x - item.x}px;top:${spot.y - item.y}px;max-width:${viewW * scale}px;transform:scale(${k})`,
                // 고객에게는 요소 번호 대신 이름을 보인다
                title: [
                  `${tool ? `${item.rid} → ${item.iid}` : `${item.label} →`} ${full} (클릭: 데이터 보기, Shift+클릭: 코멘트)`,
                  ...chips.map((c) => `${AREA_TAG[c.role]}: ${tool ? `${c.elementId} ${c.elementLabel} · ${basisNote(c)}` : c.elementLabel}`),
                ].join('\n'),
                onclick: (ev) => {
                  ev.stopPropagation();
                  pickInterface(item.iid, true);
                  if (ev.shiftKey) {
                    const itfOf = S.ix.interfaces.get(item.iid);
                    setTarget({
                      type: 'interface',
                      id: item.iid,
                      label: `${itfOf.method} ${itfOf.path}`,
                      context: `화면 항목 ${item.rid}`,
                      screen: S.screenId ?? '',
                      state: currentState(),
                    });
                  }
                },
              },
              on ? h('span', { class: 'xray-tag is-call', 'aria-hidden': 'true' }, AREA_TAG.call) : null,
              ...chips.map((c) => h('span', { class: `xray-tag is-chip is-${c.role}`, 'aria-hidden': 'true' }, AREA_TAG[c.role])),
              spot.text ? h('span', { class: 'xr-path' }, spot.text) : null,
              count ? h('span', {}, `💬${count}`) : null,
            )
          : null,
      );
    };
    const formsOf = (item, on, chips) => {
      const count = interfaceCountComments(item.iid);
      const tagsW = [...(on ? [AREA_TAG.call] : []), ...chips.map((c) => AREA_TAG[c.role])].reduce((sum, t) => sum + textWidth(t, size.chip, '--font') + 10 + 5, 0);
      const rest = size.pad + 3 + tagsW + (count ? textWidth(`💬${count}`, size.pill, '--mono') + 5 : 0);
      // 강조한 API 의 이름은 설명 줄에도 있으므로, 경로까지 놓을 자리가 없으면 메서드만, 부르는 요소가 여럿이거나 시연 화면이 아주 작으면(위쪽 띠) '호출' 꼬리표만으로도 줄인다.
      // 강조한 것이 없어 모두 달아야 할 때는 다른 API 의 것도 서로 겹칠 때만 메서드만 남긴다
      const words = [...pathForms(item.path).map((p) => `${item.method} ${p}`), ...(on || !lit ? [item.method] : []), ...(on && (calls.length > 1 || viewW * scale < 100) ? [''] : [])];
      return words.map((text) => ({ text, w: (text ? rest + textWidth(text, size.pill, '--mono') : rest - 5) * k, dear: !on && text === item.method ? 3 : 0 }));
    };

    const regions = [];
    const tags = [];
    const own = [];
    for (const item of calls) {
      const chips = merged(item).map((d) => ({ ...d, role: d.role === 'input' ? 'input' : 'data' }));
      const spot = placePill(item, {
        forms: formsOf(item, true, chips), h: size.pillH * k, gap: gapOf(item, chips.length), view, taken, texts: demo(), last: sides.get(`call|${item.rid}`),
        keep: keep.filter((b) => b !== item),
      });
      if (spot) {
        taken.push(spot);
        sides.set(`call|${item.rid}`, spot.side);
      }
      own.push(boxOf(item, true, spot, chips));
    }
    // 데이터·보내는 값 영역. 설계에 적은 것은 실선, 짐작한 것은 점선. 꼬리표는 강조한 영역을 가리지 않는 자리에만 단다
    for (const d of apart) {
      const role = d.role === 'input' ? 'input' : 'data';
      const label = AREA_TAG[role];
      const { at } = d;
      regions.push(
        h('div', {
          class: `xray-area is-${role}${isGuess(d) ? ' is-guess' : ''}${atEdge(at) ? ' is-edge' : ''}${enter}`,
          'data-el': d.elementId,
          'data-role': role,
          'data-basis': d.basis,
          style: `left:${at.x}px;top:${at.y}px;width:${at.w}px;height:${at.h}px`,
        }),
      );
      const spot = placeTag(at, {
        w: (textWidth(label, size.tag, '--font') + (mini ? 8 : 14)) * k, h: size.tagH * k, gap: gapOf(at), view, keep, taken, texts: demo(), last: sides.get(`${role}|${d.elementId}`),
      });
      if (!spot) continue;
      taken.push(spot);
      sides.set(`${role}|${d.elementId}`, spot.side);
      tags.push(
        h(
          'span',
          {
            class: `xray-tag is-${role}${mini ? ' is-mini' : ''}${enter}`,
            'aria-hidden': 'true',
            'data-el': d.elementId,
            style: `left:${spot.x}px;top:${spot.y}px;transform:scale(${k})`,
          },
          label,
        ),
      );
    }
    // 다른 API 의 상자. 마우스·초점이 있는 동안에는 꼬리 단추를 달지 않고, 고른 API 만 있으면 강조한 것을 가리지 않는 꼬리 단추만 단다.
    // 강조한 것이 없으면(이 화면이 부르지 않는 API 를 고른 때 포함) 예전처럼 모두 단다
    // 강조한 호출 요소 바로 위아래에는 다른 API 의 꼬리 단추를 두지 않는다(그 요소의 것으로 읽힌다)
    const near = (size.pillH + 4) * k;
    const clear = [...keep, ...calls.map((c) => ({ x: c.x, y: c.y - near, w: c.w, h: c.h + near * 2 }))];
    const rest = items.filter((it) => it.iid !== activeIf);
    const spots = hovering
      ? []
      : placePills(
          rest.map((it) => ({ box: it, forms: formsOf(it, false, []), last: sides.get(`other|${it.rid}`) })),
          { h: size.pillH * k, gap: 2 * k, view, keep: clear, taken, texts: demo(), must: !lit },
        );
    spots.forEach((spot, i) => spot && sides.set(`other|${rest[i].rid}`, spot.side));
    const others = rest.map((it, i) => boxOf(it, false, spots[i] ?? null, []));
    if (items.length || regions.length) {
      const scrim = hovering && lit ? scrimOf(keep, viewW, viewH, enter) : null;
      nodes.push(
        h('div', { class: 'xray-regions', style: `width:${viewW}px;height:${viewH}px;transform:scale(${scale});--k:${k}` }, scrim, ...others, ...regions, ...own, ...tags),
      );
    }

    // 기기 아래: 화면 진입 API 단추와 설명 줄(시연 화면의 강조 영역을 가리지 않는 자리). 무대가 좁으면 설명 줄은 카드 목록 아래에 둔다
    const below = [];
    if (sb?.onLoadInterface && S.ix?.interfaces.has(sb.onLoadInterface)) {
      const ol = S.ix.interfaces.get(sb.onLoadInterface);
      const cCnt = interfaceCountComments(ol.id);
      const isHi = activeIf === ol.id;
      below.push(
        h(
          'button',
          {
            type: 'button',
            class: `xray-onload${isHi ? ' is-active' : ''}${hovering && !isHi ? ' is-dim' : ''}`,
            'data-fk': 'xray-onload',
            // 고객에게는 인터페이스 번호를 빼고 보인다
            title: `화면 진입 시 호출 · ${tool ? `${ol.id} · ` : ''}${ol.method} ${ol.path}`,
            'aria-label': `화면 진입 시 호출 · ${ol.method} ${ol.path} 열기`,
            onclick: (ev) => (ev.stopPropagation(), pickInterface(ol.id, true)),
          },
          `${tool ? 'onLoad' : '화면 진입'} · ${ol.method}`,
          cCnt ? ` (${cCnt})` : '',
        ),
      );
    }
    const line = facts ? explainLine(facts, { pinned, tool, enter }) : null;
    if (line && place !== 'panel') below.push(line);
    if (below.length) nodes.push(h('div', { class: `xray-below${place === 'beside' ? ' is-inline' : ''}`, style: `width:${belowW}px` }, ...below));
    layer.classList.toggle('is-hovering', hovering && Boolean(facts));
    holdFocus();
    layer.replaceChildren(...nodes);
    // 설명 줄의 자리가 늘어도 끝까지 내려 둔 인스펙터 본문은 끝에 둔다
    const body = $('backend-inspector')?.querySelector(':scope > .bx-body');
    const atEnd = Boolean(body?.scrollTop) && body.scrollTop + body.clientHeight >= body.scrollHeight - 1;
    fillSlot(place === 'panel' ? line : null, place === 'panel' && !bundleFresh());
    if (line?.isConnected) {
      const inner = (el) => el.clientWidth - parseFloat(getComputedStyle(el).paddingLeft) - parseFloat(getComputedStyle(el).paddingRight);
      const button = place === 'beside' ? layer.querySelector('.xray-onload')?.offsetWidth ?? 0 : 0;
      fitExplain({
        place, line, tool, host: place === 'panel' ? explainSlot : layer,
        lineW: place === 'panel' ? inner(explainSlot) : Math.min(760, belowW - (button ? button + 8 : 0)),
        facts: () => visibleInterfaces().map((itf) => factsOf(itf.id, sb, viewW, viewH)),
      });
      explainSlot.style.minHeight = place === 'panel' ? `${B.explainRoom.h}px` : '';
    }
    if (atEnd) body.scrollTop = body.scrollHeight;
    if (roomBelow(place) !== B.roomUsed) ctx.fit?.();
    giveFocus(activeIf);
  };
  // 기기 아래에 남길 자리. 설명 줄의 높이는 이 화면에서 잰 것만 쓴다(다른 화면에서 잰 높이로 크기를 잡았다가 다시 바꾸지 않게)
  const roomBelow = (place) => belowRoom(place, B.explainRoom.screen === S.screenId && B.explainRoom.place === place ? B.explainRoom.h : 0);

  // 인스펙터의 마우스 자리·키보드 초점으로 강조할 카드(API)를 다시 찾는다. 카드를 새로 그려 mouseleave 가 오지 않아도
  // (검색·범위·다시 그리기) 지금 마우스 아래·초점에 있는 카드를 따르고, 없으면 고른 API 로 돌아간다
  const cardIfAt = (x, y) => document.elementFromPoint(x, y)?.closest?.('#backend-inspector .bx-api-card[data-if]')?.dataset.if ?? null;
  // 키보드로 초점이 간 카드. 마우스로 눌러 생긴 초점은 강조로 치지 않는다(누른 뒤 마우스를 떼면 고른 API 로 돌아간다).
  // 어느 쪽인지는 초점이 갈 때 한 번 정한다(B.focusByKey). 나중에 다시 물으면 Shift 같은 키만 눌러도 :focus-visible 이 켜진다
  const focusedCardIf = () => {
    const el = document.activeElement;
    return B.focusByKey && el?.matches?.('#backend-inspector .bx-api-pick') ? el.closest('.bx-api-card[data-if]')?.dataset.if ?? null : null;
  };
  const syncHover = (relayout = false) => {
    let next = null;
    if (S.mode === 'backend') {
      const pointed = B.pointer ? cardIfAt(B.pointer.x, B.pointer.y) : null;
      const focused = focusedCardIf();
      next = (B.hoverVia === 'focus' ? focused || pointed : pointed || focused) || null;
    } else {
      B.pointer = null;
    }
    if (next !== B.hoverIf) {
      B.hoverIf = next;
      relayout = true;
    }
    if (relayout) layoutXray();
  };
  {
    const host = $('backend-inspector');
    let pressing = false;
    host?.addEventListener('pointermove', (e) => {
      if (e.pointerType === 'touch') return;
      B.pointer = { x: e.clientX, y: e.clientY };
      const pointed = cardIfAt(e.clientX, e.clientY);
      if (pointed && pointed !== B.hoverIf) B.hoverVia = 'pointer';
      syncHover();
    });
    host?.addEventListener('pointerleave', () => {
      B.pointer = null;
      syncHover();
    });
    host?.addEventListener(
      'pointerdown',
      () => {
        pressing = true;
        setTimeout(() => (pressing = false), 0);
      },
      true,
    );
    host?.addEventListener('focusin', (e) => {
      // 인스펙터를 다시 그리며 되돌린 초점은 처음 정한 대로 둔다
      if (!B.redrawing) {
        let byKey = !pressing;
        try {
          byKey &&= e.target.matches(':focus-visible');
        } catch {
          // :focus-visible 을 모르는 브라우저
        }
        B.focusByKey = byKey;
      }
      if (focusedCardIf()) B.hoverVia = 'focus';
      syncHover();
    });
    host?.addEventListener('focusout', () => setTimeout(() => syncHover(), 0));
    // 카드 목록을 굴리면 마우스 아래 카드가 바뀐다(스크롤은 거품이 일지 않으므로 잡아서 듣는다)
    host?.addEventListener('scroll', () => B.pointer && syncHover(), true);
  }
  // 시연 화면을 굴리면 상자가 바로 따라간다(250ms 마다 맞추는 것보다 빨리)
  let xrayFrame = 0;
  const followFrameScroll = () => {
    if (xrayFrame || S.mode !== 'backend') return;
    xrayFrame = requestAnimationFrame(() => {
      xrayFrame = 0;
      layoutXray();
    });
  };
  // 시연 화면 크기가 바뀌는 동안(폭 단추, 창 크기, 패널 여닫기) 프레임마다 다시 맞춘다. 상자가 바뀐 크기의 자리에 먼저 가 있거나 뒤늦게 따라가지 않게
  $('frame')?.addEventListener('transitionrun', (e) => {
    if (S.mode !== 'backend' || e.target !== e.currentTarget || !['width', 'height', 'transform'].includes(e.propertyName)) return;
    const running = performance.now() < resizeUntil;
    resizeUntil = performance.now() + 450;
    if (running) return;
    const step = () => {
      const more = performance.now() < resizeUntil;
      layoutXray();
      if (more && S.mode === 'backend') requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  });

  // ---- 3. 백엔드 데이터 번들 로드 ----------------------------------------------
  // 요청마다 번호를 둔다. 응답이 왔을 때 더 새 요청이 있으면 버리고(그 요청이 그린다), 그사이 버전·보기가 바뀌었으면
  // 버리고 지금 열쇠로 다시 받는다(늦게 온 앞 보기의 번들이 지금 보기의 번들을 덮지 않게).
  // 다른 열쇠의 번들을 받지 못하면 옛 번들을 쓰지 않고 까닭과 [다시 시도]를 보인다. 같은 열쇠를 다시 받다 못 받으면(계약 반영 뒤,
  // 10초 받아 오기) 그려 둔 번들은 두고 머리 아래에 '최신 내용을 받지 못함'과 [다시 시도]를 보인다(renderInspector).
  // 같은 열쇠를 다시 받을 때는 받는 동안 다시 그리지 않고, 받은 뒤에도 인스펙터에 글을 쓰는 중이거나 단추를 누르는 중이면
  // 다시 그리기를 미룬다(쓰던 칸과 한글 조합이 끊기지 않게. onCommentsChanged 와 같다)
  const ensureBundle = async (force = false) => {
    if (!S.versionId) return;
    const key = bundleKey();
    if (!force && B.loadedKey === key && B.bundle) return;
    if (!force && B.loading && B.loadingKey === key) return;
    const seq = ++B.bundleSeq;
    const refresh = bundleFresh();
    B.loading = true;
    B.loadingKey = key;
    B.bundleError = null;
    if (!refresh) renderInspector();
    let bundle = null;
    let failed = '';
    try {
      bundle = await api('GET', `/api/versions/${encodeURIComponent(S.versionId)}/backend?view=${encodeURIComponent(S.view)}`);
    } catch (err) {
      // 연결이 끊긴 경우(fetch 가 던진 TypeError)는 브라우저의 영어 글 대신 사실을 한국어로 알린다
      failed = err instanceof TypeError ? '서버에 연결하지 못했습니다' : err.message || '요청을 처리하지 못했습니다';
    }
    if (seq !== B.bundleSeq) return;
    B.loading = false;
    if (key !== bundleKey()) return ensureBundle(true);
    if (failed) {
      B.bundleError = { key, message: failed };
    } else {
      B.bundle = bundle;
      B.loadedKey = key;
      autoSelectInterface();
    }
    B.lastXraySig = '';
    if (refresh && (typingInInspector() || pointerHeld)) B.renderPending = true;
    else renderInspector();
    layoutXray();
  };

  const linkedInterfaceIds = () => {
    if (S.stepId) {
      const step = S.ix?.steps.get(S.stepId);
      return new Set((step?.actions ?? []).map((id) => S.ix?.actions.get(id)?.interface).filter(Boolean));
    }
    return new Set(S.docId ? [] : screenBinding()?.interfaces ?? []);
  };

  const visibleInterfaces = () => {
    const all = S.model?.interfaces ?? [];
    const ids = linkedInterfaceIds();
    const list = B.scope === 'screen' && ids.size ? all.filter((item) => ids.has(item.id)) : all;
    const q = B.query.trim().toLowerCase();
    if (!q) return list;
    return list.filter(
      (i) =>
        i.id.toLowerCase().includes(q) ||
        i.name.toLowerCase().includes(q) ||
        i.path.toLowerCase().includes(q) ||
        i.method.toLowerCase().includes(q) ||
        (i.service ?? '').toLowerCase().includes(q),
    );
  };

  const autoSelectInterface = () => {
    const vis = visibleInterfaces();
    // 빈 검색 결과에서는 실행 대상을 노출하지 않고 기존 입력과 선택을 유지한다.
    if (!vis.length && B.query.trim()) return;
    if (B.selectedIf && vis.some((i) => i.id === B.selectedIf)) {
      if (B.reqBodyForIf !== B.selectedIf) syncRunnerDefaults(B.selectedIf);
      return;
    }
    // 사람이 고르지 않은 바뀜: 고치던 초안은 보관한다(selectInterface)
    selectInterface(vis[0]?.id ?? S.model?.interfaces?.[0]?.id ?? null, true);
  };

  // 실행 입력값의 기본값(번들의 예시 요청). 지금 번들이 아니면 비워 두고, 지금 번들이 오면 다시 채운다(autoSelectInterface)
  const syncRunnerDefaults = (iid) => {
    const samp = bundleFresh() ? B.bundle.samples?.[iid]?.request : null;
    B.reqBodyForIf = bundleFresh() ? iid : '';
    B.pathParams = {};
    B.queryParams = {};
    B.headerParams = {};
    B.extraQuery = [];
    B.expectError = '';
    for (const [k, v] of Object.entries(samp?.pathParams ?? {})) B.pathParams[k] = String(v ?? '');
    for (const [k, v] of Object.entries(samp?.queryParams ?? {})) B.queryParams[k] = String(v ?? '');
    B.reqBodyText = samp?.body != null ? JSON.stringify(samp.body, null, 2) : '';
  };

  const runnerViewer = () => JSON.stringify([S.viewer?.login, S.viewer?.role, designer()]);
  // 실행 결과는 그 결과를 받은 버전·보기에서만 보인다. 열쇠가 바뀌면 결과를 버린다(다른 버전의 계약으로 판정한 결과, 내부용에서 한 실호출).
  // 보기가 바뀌면(내부용 ↔ 회의용) 친 경로값·쿼리·본문도 그 API 의 예시로 되돌린다(내부용에서 넣은 실제 번호·본문이 회의용 보기에 남지 않게).
  // 같은 보기에서 버전만 바꾸면 입력값은 둔다([작업본에서 계약에 반영]이 같은 요청을 작업본에서 다시 보내게)
  const syncRunKey = () => {
    const key = bundleKey();
    const viewer = runnerViewer();
    const changedViewer = B.runViewer !== viewer;
    if (B.runKey === key && !changedViewer) return;
    const prevView = B.runKey ? B.runKey.split('|').pop() : '';
    B.runKey = key;
    B.runViewer = viewer;
    B.simResult = null;
    // 동작 비교 결과(이 컴퓨터 주소·실제 응답 본문)도 그 버전·보기의 것만 둔다. 내부용으로 돌아오면 저장된 결과를 다시 받는다
    if (changedViewer || B.cmp?.key !== key) B.cmp = null;
    B.cmpTried = '';
    B.cmpError = '';
    if (changedViewer || (prevView && prevView !== S.view)) {
      B.authHeader = '';
      if (B.selectedIf) syncRunnerDefaults(B.selectedIf);
    }
  };

  // 경로 템플릿에 실행 칸의 경로값을 넣는다({id}·:id). 값이 없으면 자리 표시를 그대로 둔다(빈 값을 보낸 것처럼 보이지 않게)
  const fillPath = (path, values) =>
    String(path ?? '')
      .split('/')
      .map((seg) => {
        const name = seg.startsWith(':') ? (seg.slice(1).match(/^[A-Za-z0-9_]+/)?.[0] ?? '') : /^\{[^}]+\}$/.test(seg) ? seg.slice(1, -1) : '';
        if (!name) return seg;
        const v = String(values?.[name] ?? '').trim();
        return v ? encodeURIComponent(v) + (seg.startsWith(':') ? seg.slice(1 + name.length) : '') : seg;
      })
      .join('/');
  // 실행 칸이 보낼 쿼리: 계약의 쿼리 칸과, 실호출이면 계약에 없는 쿼리 행
  const runQuery = (live) => {
    const q = { ...B.queryParams };
    if (live) for (const row of B.extraQuery) if (row.name.trim()) q[row.name.trim()] = row.value;
    return q;
  };
  // 쓰기 요청에는 계약에 빠진 중복 방지 키도 직접 입력할 수 있다. 예시 값은 전송하지 않는다.
  const idempotencyKey = 'Idempotency-Key';
  const headerFields = (itf) => {
    const declared = (itf.contract?.params ?? []).filter((p) => p.in === 'header');
    const fields = declared.filter((p) => /^(?:accept-language|x-[a-z0-9-]+)$/i.test(p.name));
    if (['POST', 'PUT', 'PATCH', 'DELETE'].includes(itf.method.toUpperCase())) {
      const required = declared.some((p) => /^idempotency-key$/i.test(p.name) && p.required);
      fields.push({ name: idempotencyKey, required });
    }
    return fields;
  };
  const updateAuthorization = (e) => {
    const value = e.target.value;
    // 인증 주체를 바꾼 뒤 이전 사용자의 요청을 재시도하지 않는다.
    if (value.trim() !== B.authHeader.trim() && B.headerParams[idempotencyKey]) {
      delete B.headerParams[idempotencyKey];
      const input = $('backend-inspector')?.querySelector(`[data-fk="rn-header-${idempotencyKey}"]`);
      if (input) input.value = '';
      toast('인증 값이 바뀌어 중복 방지 키를 지웠습니다.');
    }
    B.authHeader = value;
  };
  const runHeaders = (itf) => {
    const headers = {};
    for (const { name } of headerFields(itf)) {
      const value = B.headerParams[name]?.trim();
      if (value) headers[name] = value;
    }
    return headers;
  };
  // 셸 작은따옴표 안에 넣을 글
  const shq = (text) => String(text).replaceAll("'", "'\\''");
  // cURL 명령: 실행 탭의 주소·경로값·쿼리·인증·본문을 그대로 채운다(본문이 있으면 Content-Type 도)
  const curlCommand = (itf) => {
    const qs = Object.entries(runQuery(true))
      .filter(([k, v]) => k.trim() && String(v ?? '').trim())
      .map(([k, v]) => `${encodeURIComponent(k.trim())}=${encodeURIComponent(String(v).trim())}`)
      .join('&');
    const base = (B.baseUrl.trim() || 'http://127.0.0.1:18080').replace(/\/+$/, '');
    const url = `${base}${fillPath(itf.path, B.pathParams)}${qs ? `?${qs}` : ''}`;
    const parts = [`curl -X ${itf.method.toUpperCase()} '${shq(url)}'`, `-H 'Accept: application/json'`];
    for (const [name, value] of Object.entries(runHeaders(itf))) parts.push(`-H '${shq(`${name}: ${value}`)}'`);
    if (B.authHeader.trim()) parts.push(`-H '${shq(`Authorization: ${B.authHeader.trim()}`)}'`);
    if (['POST', 'PUT', 'PATCH'].includes(itf.method.toUpperCase()) && B.reqBodyText.trim()) {
      let body = B.reqBodyText.trim();
      try {
        body = JSON.stringify(JSON.parse(body));
      } catch {
        // JSON 이 아니면 친 글 그대로 보낸다
      }
      parts.push(`-H 'Content-Type: application/json'`, `--data-raw '${shq(body)}'`);
    }
    return parts.join(' \\\n  ');
  };

  // ---- 4. 타겟 & 코멘트 헬퍼 ---------------------------------------------------
  const targetForInterface = (itf) => ({
    type: 'interface',
    id: itf.id,
    label: `${itf.method} ${itf.path} (${itf.name})`,
    context: `서비스 ${itf.service}${S.screenId ? ` · 화면 ${S.screenId}` : ''}`,
    screen: S.screenId ?? '',
    state: S.docId || S.stepId ? '' : currentState(),
  });

  const targetForApiField = (itf, section, fieldName, fieldType, desc) => ({
    type: 'api-field',
    id: `${itf.id}:${section}.${fieldName}`,
    label: `${itf.method} ${itf.path} · ${section}.${fieldName}`,
    context: [fieldType ? `타입 ${fieldType}` : '', desc || ''].filter(Boolean).join(' · '),
    screen: S.screenId ?? '',
    state: S.docId || S.stepId ? '' : currentState(),
  });

  const targetForEntity = (ent, colName = null, colType = '') => ({
    type: 'entity',
    id: colName ? `${ent.id}.${colName}` : ent.id,
    label: colName ? `${ent.table}.${colName}` : `${ent.name} (${ent.table})`,
    context: colName ? `컬럼 타입 ${colType}` : ent.desc || '데이터베이스 테이블',
    screen: S.screenId ?? '',
    state: '',
  });

  // 미리 채울 글·종류는 setTarget 에 넘긴다(앱 안에서는 앱의 코멘트 칸으로 간다)
  const askComment = (target, presetText = '', presetKind = '') => setTarget(target, { text: presetText, kind: presetKind });

  // 작업본(work)으로 옮긴다. 앱 안(끼워 넣기)에서는 버전 고르기를 앱이 하므로 앱에 부탁만 하고, 앱이 시키면 옮긴다
  // (화면이 앱 모르게 버전을 바꾸면 앱의 버전·세션 표시와 어긋난다). 작업본이 보이지 않는 프로젝트면 옮기지 않고 까닭을 알린다.
  // 번들의 작업본 여부는 받을 때의 것이므로 버전 목록(10초마다 받는다)에도 작업본이 있어야 옮긴다(그사이 작업본 보이기가 꺼졌으면 옮기지 않는다)
  const openWork = async () => {
    if (!B.bundle?.hasWork || !S.versions.some((v) => v.work)) {
      toast(workHidden(), 6000);
      return false;
    }
    if (EMBED) {
      tell({ type: 'version-request', id: 'work' });
      return true;
    }
    try {
      // 사람이 버전을 고른 것으로 센다(세션을 받는 사이 눌러도 세션 고르기가 그 세션의 버전으로 되돌리지 않게)
      await selectPickedVersion('work');
      return true;
    } catch (err) {
      // 버전을 옮기지 못하면 보던 버전에 그대로 있다(selectVersion 이 되돌린다). 작업본 보이기가 막 꺼진 때 등
      toast(`작업본을 열지 못했습니다: ${err.message}`, 6000);
      return false;
    }
  };

  // ---- 5. 계약 편집 호출 (작업본 실시간 반영) -----------------------------------
  // 반영 결과 알림. 편집 전부터 있던 검사 오류를 함께 알린다(서식을 살리지 못한 편집은 서버가 반영하지 않고 409 로 돌려준다)
  const contractPatchNotice = (res) => {
    const pre = res.preexistingErrors;
    const kept = Array.isArray(pre) ? pre.length : Number(pre) || 0;
    toast(kept ? `작업본 반영 완료: ${res.action} · 기존 검사 오류 ${kept}건은 그대로 남아 있음` : `작업본 반영 완료: ${res.action}`);
  };

  // 보낸 요청(실호출·동작 비교·계약 반영)이 실패했을 때의 알림. 보낼 때와 같은 버전·보기의 설계 작업자에게만 서버 글을 보인다
  // (서버 글에는 이 컴퓨터 주소·요청 경로·작업본 검사 결과가 들 수 있다). 응답을 기다리는 동안 버전·보기를 바꿨으면 내부용 보기에서는
  // 주소 없는 글만 보이고, 회의용 보기에서는 아무것도 띄우지 않는다(C-G: 회의 화면에 이 컴퓨터 주소·작업 알림을 두지 않음)
  const failNotice = (sentKey, err, ms = 2600) => {
    const text = err instanceof TypeError ? '서버에 연결하지 못했습니다' : err.message || '요청을 처리하지 못했습니다';
    if (bundleKey() === sentKey && designer()) return toast(text, ms);
    if (S.view === 'internal') toast('앞서 보낸 요청이 실패했습니다. 그사이 버전·보기를 바꿔 결과는 그리지 않았습니다. 돌아가 다시 보내십시오');
  };

  // 작업본에 반영했으면 true. 거부되면 까닭을 알리고 false(입력 칸은 비우지 않는다).
  // form('field' | 'column')을 주면 거부 까닭을 그 반영 칸 안에도 적어 둔다(알림이 사라진 뒤에도 고치는 동안 보이게).
  // 응답을 기다리는 동안 버전·보기를 바꿨으면(회의용 등) 반영 알림을 띄우지 않고 작업본으로 옮기지도 않는다(지금 보는 원본만 다시 받는다)
  const applyContractPatch = async (reqBody, form = '') => {
    B.editBusy = true;
    B.formNote = null;
    renderInspector();
    let applied = false;
    const sentKey = bundleKey();
    try {
      const basis = B.activeBasis ? { session: B.activeBasis.session, comment: B.activeBasis.comment } : null;
      const payload = basis ? { ...reqBody, basis } : reqBody;
      const res = await api('PATCH', '/api/backend/contract', payload);
      applied = true;
      B.activeBasis = null;
      if (bundleKey() !== sentKey) {
        await reloadModelAndRender();
      } else {
        contractPatchNotice(res);
        if (S.versionId !== 'work') {
          await openWork();
        } else {
          await reloadModelAndRender();
        }
      }
      await ensureBundle(true);
    } catch (err) {
      // 검사에서 막힌 까닭(새로 생긴 오류 목록)을 읽을 수 있게 조금 길게 보인다
      failNotice(sentKey, err, 6000);
      if (!applied && form) B.formNote = { form, text: `반영하지 않음: ${err.message}` };
    } finally {
      B.editBusy = false;
      renderInspector();
    }
    return applied;
  };

  // ---- 6. Mock & Live API 실행기 -----------------------------------------------
  // 지금 쓸 실행 방식. 실호출은 지금 번들이 허용할 때만이고(서버가 정한다), 고른 방식(B.runMode)은 바꾸지 않는다
  // (보기·버전을 바꾸는 동안 허용이 없는 번들로 그려도 고른 실호출이 풀리지 않게)
  const liveNow = () => B.runMode === 'live' && designer() && Boolean(B.bundle?.liveAllowed);

  const executeSimulation = guard(async (itf) => {
    if (B.selectedIf !== itf.id || B.runViewer !== runnerViewer()) return;
    const live = liveNow();
    let parsedBody = null;
    if (['POST', 'PUT', 'PATCH'].includes(itf.method.toUpperCase()) && B.reqBodyText.trim()) {
      try {
        parsedBody = JSON.parse(B.reqBodyText);
      } catch {
        return toast('요청 본문(JSON)이 올바른 JSON 형식이 아닙니다');
      }
    }
    if (live) {
      try {
        localStorage.setItem('feedev-live-backend-url', B.baseUrl.trim());
      } catch {}
    }
    B.simBusy = true;
    renderInspector();
    // 보낼 때의 API 와 열쇠(버전|보기). 응답이 오기 전에 다른 API 를 골랐거나 버전·보기를 바꿨으면 그 결과는 버린다
    // (다른 API 의 계약에 등록되지 않게, 내부용에서 보낸 실호출 결과가 회의용 보기에 그려지지 않게)
    const iid = itf.id;
    const sentKey = bundleKey();
    const sentViewer = B.runViewer;
    try {
      const headers = live ? runHeaders(itf) : {};
      if (live && B.authHeader.trim()) headers.authorization = B.authHeader.trim();
      const res = await api('POST', '/api/backend/simulate', {
        version: S.versionId,
        view: S.view,
        interfaceId: iid,
        mode: live ? 'live' : 'mock',
        scenario: B.scenario,
        baseUrl: B.baseUrl.trim(),
        pathParams: B.pathParams,
        queryParams: runQuery(live),
        headers,
        body: parsedBody,
        // 실호출에서 일부러 보낸 오류 요청이면 그 기대 상태(없으면 성공 경로를 확인하는 호출)
        expectError: live && B.expectError ? Number(B.expectError) : null,
      });
      if (B.selectedIf === iid && res.interfaceId === iid && bundleKey() === sentKey && runnerViewer() === sentViewer) {
        B.simResult = res;
        B.runKey = sentKey;
        // 호출 흐름도 결과를 받아 둘 때만 재생한다(버린 늦은 응답이 지금 고른 API 와 다른 흐름을 띄우고 흐름 기록·앱에 남기지 않게)
        const act = [...(S.ix?.actions.values() ?? [])].find((a) => a.interface === iid);
        if (act) playAction(act.id, S.screenId);
      }
    } catch (err) {
      // 실패 글(로컬 백엔드 주소·요청 경로)은 보낼 때와 같은 버전·보기에서만 보인다(회의용 보기로 바꾼 뒤 뜨지 않게)
      failNotice(sentKey, err);
    } finally {
      B.simBusy = false;
      renderInspector();
    }
  });

  // ---- 6-2. 동작 비교: 같은 요청을 AS-IS(기존 시스템)·TO-BE(새 시스템)에 나란히 보내 응답끼리 견준다 ----------
  // 실호출과 같은 관문(서버가 정한다)을 따르고, 내부용 보기의 설계 작업자에게만 보인다(회의용 보기에는 주소·응답 본문을 그리지 않음).
  // 결과는 서버에 저장되어 다시 들어와도 보이고, 설계 계약과 견주는 이름 대조 이관률과는 따로 센다
  const VERDICT_LABEL = { same: '같음', different: '다름', error: '오류', skipped: '건너뜀' };
  const DIFF_LABEL = {
    status: '상태 다름',
    header: '머리글 다름',
    name: '이름 다름',
    missing: '새 시스템에 없음',
    extra: '새 시스템에만 있음',
    type: '타입 다름',
    value: '값 다름',
    length: '목록 길이 다름',
    body: '본문 다름',
  };
  const compareAllowed = () => designer() && Boolean(B.bundle?.liveAllowed);
  const cmpFresh = () => Boolean(B.cmp) && B.cmp.key === bundleKey();
  // 같지만 성공(2xx)이 아닌 결과(로그인으로 보낸 3xx, 두 시스템의 같은 오류): 같은 동작이지만 업무 응답(성공 경로)을 견준 것이 아니다(F-2).
  // 서버 요약 줄('성공 경로 미확인…')과 같은 기준(기존 시스템의 상태가 2xx 가 아님)으로 같음과 나눠 보이고 세며, 통과율에 넣지 않는다고 알린다.
  // 저장 결과(asIs.status)와 요약 항목(asIsStatus)을 함께 읽는다
  const statusOf = (r) => Number(r?.asIsStatus ?? r?.asIs?.status);
  const unconfirmed = (r) => {
    const st = statusOf(r);
    return r?.verdict === 'same' && Number.isFinite(st) && (st < 200 || st >= 300);
  };
  // 동작 비교 통과율이 보이는 곳(데스크톱 앱의 [구현 · 추적])
  const PASS_RATE = `${EMBED ? '' : '데스크톱 앱의 '}[구현 · 추적]의 동작 비교 통과율`;
  // 값 비교에서 뺄 칸(쉼표·줄바꿈으로 나눔). 사람이 아직 고치지 않았으면 서버의 기본 칸(시각류)
  const ignoreText = () => (B.ignoreText ?? (B.bundle?.compareIgnore ?? []).join(', '));
  const ignoreList = () =>
    ignoreText()
      .split(/[,\n]/)
      .map((t) => t.trim())
      .filter(Boolean);
  const shortWhen = (iso) => {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? '' : d.toLocaleString('ko-KR', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  };
  // 요약: 같음 n · 다름 m · 오류 k / 전체 API t(아직 견주지 않은 API 가 있으면 함께).
  // 같음 가운데 성공 경로를 확인하지 않은 것(2xx 가 아님)은 '성공 경로 미확인 u'로 따로 센다(데스크톱 카드와 같은 셈)
  const compareSummaryText = (sum) => {
    if (!sum) return '';
    const done = (sum.same ?? 0) + (sum.different ?? 0) + (sum.errors ?? 0);
    const rest = Math.max(0, (sum.total ?? 0) - done);
    const loose = (sum.items ?? []).filter(unconfirmed).length;
    return `같음 ${(sum.same ?? 0) - loose}${loose ? ` · 성공 경로 미확인 ${loose}` : ''} · 다름 ${sum.different ?? 0} · 오류 ${sum.errors ?? 0} / 전체 API ${sum.total ?? 0}${rest ? ` · 아직 견주지 않음 ${rest}` : ''}`;
  };
  // 그린 뒤에 다시 그린다. 인스펙터에 글을 쓰는 중이거나 단추를 누르는 중이면 미룬다(ensureBundle 과 같다)
  const redrawSoon = () => {
    if (typingInInspector() || pointerHeld) B.renderPending = true;
    else renderInspector();
  };
  // 저장된 비교 결과를 받는다(지금 버전·보기). 같은 열쇠는 한 번만 받는다(받지 못하면 까닭과 [다시 불러오기])
  const ensureComparisons = async (force = false) => {
    if (!compareAllowed()) return;
    const key = bundleKey();
    if (!force && (cmpFresh() || B.cmpLoading === key || B.cmpTried === key)) return;
    B.cmpLoading = key;
    B.cmpTried = key;
    const seq = ++B.cmpSeq;
    try {
      const res = await api('GET', `/api/backend/equivalence?version=${encodeURIComponent(S.versionId)}&view=${encodeURIComponent(S.view)}`);
      // 버전·보기가 바뀌었거나, 받는 사이에 새로 견준 결과가 왔으면(compareApis) 이 응답은 버린다
      if (key !== bundleKey() || seq !== B.cmpSeq) return;
      B.cmp = { key, byIf: Object.fromEntries((res.results ?? []).map((r) => [r.interfaceId, r])), summary: res.summary ?? null, skipped: [] };
      B.cmpError = '';
    } catch (err) {
      if (key === bundleKey() && seq === B.cmpSeq) B.cmpError = `저장된 비교 결과를 불러오지 못했습니다: ${err instanceof TypeError ? '서버에 연결하지 못했습니다' : err.message}`;
    } finally {
      if (B.cmpLoading === key) B.cmpLoading = '';
    }
    if (key === bundleKey() && B.tab === 'runner') redrawSoon();
  };

  // 이 API(실행 칸의 요청) 또는 이 버전의 모든 API(계약의 예시 요청)를 두 주소에 보내 견준다. 쓰기 요청을 함께 보내면 먼저 묻는다
  const compareApis = guard(async (itf, all) => {
    if (!B.toBeUrl.trim()) {
      toast('TO-BE 주소(새 시스템)를 먼저 적으십시오');
      $('backend-inspector')?.querySelector('[data-fk="rn-tobe"]')?.focus();
      return;
    }
    const method = String(itf.method ?? '').toUpperCase();
    let parsedBody = null;
    if (!all && ['POST', 'PUT', 'PATCH'].includes(method) && B.reqBodyText.trim()) {
      try {
        parsedBody = JSON.parse(B.reqBodyText);
      } catch {
        return toast('요청 본문(JSON)이 올바른 JSON 형식이 아닙니다');
      }
    }
    // 물을 때의 열쇠(버전|보기). 묻는 동안 바뀌면 보내지 않는다(아래)
    const askedKey = bundleKey();
    const askedViewer = B.runViewer;
    // 한 API 의 나란히 비교도 쓰기 요청(GET·HEAD 가 아님)이면 보내기 전에 묻는다. 같은 요청이 두 시스템에 모두 가서 데이터를 바꿀 수 있다
    if (!all && !['GET', 'HEAD'].includes(method)) {
      const answer = await confirmBox({
        title: '쓰기 요청 나란히 보내기',
        text: `${method} ${itf.path} 요청을 기존 시스템(AS-IS)과 새 시스템(TO-BE)에 함께 보냅니다. 이 요청이 두 시스템의 데이터를 만들거나 바꾸거나 지울 수 있습니다. 시험용 데이터가 있는 서버에만 보내십시오.`,
        ok: '두 시스템에 보내기',
      });
      if (!answer.ok) return;
    }
    if (all && B.includeWrites) {
      const answer = await confirmBox({
        title: '쓰기 요청도 보내기',
        text: '이 버전의 모든 API 를 계약의 예시 요청으로 두 시스템에 보냅니다. 쓰기 요청(POST·PUT·PATCH·DELETE)이 기존 시스템과 새 시스템의 데이터를 바꿉니다. 시험용 데이터가 있는 서버에만 보내십시오.',
        ok: '쓰기 요청도 보내기',
      });
      if (!answer.ok) return;
    }
    // 묻는 동안 버전·보기가 바뀌었으면(앱이 버전·보기 명령을 보냄 등) 보내지 않는다. 확인한 API·계약과 다른 버전으로 쓰기 요청을 두 시스템에 보내지 않게.
    // 알림은 내부용 보기에서만(회의 화면에 작업 알림을 두지 않음)
    if (bundleKey() !== askedKey) {
      if (S.view === 'internal') toast('묻는 동안 버전·보기가 바뀌어 보내지 않았습니다. 지금 보는 API 에서 다시 누르십시오', 5000);
      return;
    }
    if (!liveNow() || runnerViewer() !== askedViewer || (!all && B.selectedIf !== itf.id)) {
      if (S.view === 'internal') toast('API 또는 실행 권한이 바뀌어 보내지 않았습니다.');
      return;
    }
    try {
      localStorage.setItem('feedev-live-backend-url', B.baseUrl.trim());
      localStorage.setItem('feedev-live-tobe-url', B.toBeUrl.trim());
    } catch {}
    // 보낼 때의 열쇠(버전|보기). 응답이 오기 전에 버전·보기를 바꿨으면 그 결과는 그리지 않는다(저장은 서버가 이미 했다)
    const sentKey = bundleKey();
    B.cmpBusy = all ? 'all' : 'one';
    renderInspector();
    try {
      const headers = all ? {} : runHeaders(itf);
      if (B.authHeader.trim()) headers.authorization = B.authHeader.trim();
      const res = await api('POST', '/api/backend/equivalence', {
        version: S.versionId,
        view: S.view,
        interfaceId: all ? '' : itf.id,
        all,
        includeWrites: all && B.includeWrites,
        asIsUrl: B.baseUrl.trim(),
        toBeUrl: B.toBeUrl.trim(),
        pathParams: B.pathParams,
        queryParams: runQuery(true),
        headers,
        body: parsedBody,
        ignoreFields: ignoreList(),
      });
      if (bundleKey() !== sentKey || runnerViewer() !== askedViewer) return;
      const byIf = { ...(cmpFresh() ? B.cmp.byIf : {}) };
      for (const r of res.results ?? []) if (r.verdict !== 'skipped') byIf[r.interfaceId] = r;
      // 받는 중인 저장 결과(견주기 전의 것)가 늦게 와서 이 결과를 덮지 않게 차례를 올린다
      B.cmpSeq += 1;
      B.cmp = {
        key: sentKey,
        byIf,
        summary: res.summary ?? null,
        skipped: all ? (res.results ?? []).filter((r) => r.verdict === 'skipped') : (B.cmp?.skipped ?? []),
        capped: all ? Boolean(res.capped) : Boolean(B.cmp?.capped),
        cappedAt: all ? (res.results ?? []).length : (B.cmp?.cappedAt ?? 0),
        dropped: res.droppedHeaders ?? [],
      };
      B.cmpError = '';
      const one = (res.results ?? [])[0];
      toast(all ? `이 버전의 모든 API 를 견줬습니다 · ${compareSummaryText(res.summary)}` : `나란히 비교: ${VERDICT_LABEL[one?.verdict] ?? '끝남'}${one?.diffSummary ? ` · ${one.diffSummary}` : ''}`, 5000);
    } catch (err) {
      // 막힌 까닭·실패 글(이 컴퓨터 주소)은 보낼 때와 같은 버전·보기에서만 보인다
      failNotice(sentKey, err);
    } finally {
      B.cmpBusy = '';
      renderInspector();
      // 결과 칸을 보이는 곳으로(실행 칸 아래에 있다)
      $('backend-inspector')?.querySelector('[data-fk="cmp-card"]')?.scrollIntoView({ block: 'nearest' });
    }
  });

  // [비교 기록 지우기](F-3): 이 버전의 저장된 동작 비교 기록을 모두 지운다. 되돌릴 수 없으므로 먼저 묻는다.
  // 잘못 견준 기록(틀린 TO-BE 주소로 모두 오류 등)을 지우고 다시 견줄 때 쓴다. 지우면 이 칸의 결과·요약과 통과율이 남은 기록으로 다시 셈한다
  const clearComparisons = guard(async () => {
    const key = bundleKey();
    const count = (cmpFresh() ? B.cmp.summary?.items?.length : 0) ?? 0;
    const label = S.versionId === 'work' ? '작업본' : `${S.versionId} 버전`;
    const answer = await confirmBox({
      title: '비교 기록 지우기',
      text: `${label}에서 견준 API ${count}개의 동작 비교 기록을 모두 지웁니다. 되돌릴 수 없습니다. 설계 계약과 두 시스템의 데이터는 그대로이며, ${PASS_RATE}은 지운 뒤 남은 기록으로 다시 셉니다.`,
      ok: '지우기',
    });
    // 묻는 동안 버전·보기를 바꿨으면 지우지 않는다(보던 버전이 아닌 기록을 지우지 않게). 알림은 내부용 보기에서만
    if (!answer.ok) return;
    if (key !== bundleKey()) {
      if (S.view === 'internal') toast(`묻는 동안 버전·보기가 바뀌어 ${label}의 비교 기록을 지우지 않았습니다. 지울 버전에서 다시 누르십시오`, 5000);
      return;
    }
    B.cmpClearing = true;
    renderInspector();
    try {
      const res = await api('DELETE', `/api/backend/equivalence?version=${encodeURIComponent(S.versionId)}&view=${encodeURIComponent(S.view)}`);
      if (key === bundleKey()) {
        // 받는 중인 저장 결과(지우기 전의 것)가 늦게 와서 덮지 않게 차례를 올리고, 남은 기록을 다시 받는다
        B.cmpSeq += 1;
        B.cmp = null;
        B.cmpTried = '';
        toast(`${label}의 동작 비교 기록 ${res.deleted ?? 0}건을 지웠습니다. 다시 견주려면 [나란히 비교]나 [이 버전의 모든 API 비교]를 누르십시오`, 5000);
      }
    } catch (err) {
      failNotice(key, err);
    } finally {
      B.cmpClearing = false;
      renderInspector();
    }
    if (key === bundleKey()) await ensureComparisons(true);
  });

  // JSON 을 줄마다 그 줄의 자리와 함께 편다. 자리는 서버의 차이 자리와 같은 꼴(article.title, articles[0].id)이라 다른 칸의 줄을 강조할 수 있다
  const jsonLines = (value) => {
    const lines = [];
    const walk = (v, path, depth, label, last) => {
      const pad = '  '.repeat(depth);
      const head = label != null ? `${JSON.stringify(label)}: ` : '';
      const comma = last ? '' : ',';
      if (v && typeof v === 'object') {
        const isArr = Array.isArray(v);
        const entries = isArr ? v.map((x, i) => [i, x]) : Object.entries(v);
        if (!entries.length) return lines.push({ text: `${pad}${head}${isArr ? '[]' : '{}'}${comma}`, path });
        lines.push({ text: `${pad}${head}${isArr ? '[' : '{'}`, path });
        entries.forEach(([k, x], i) => walk(x, isArr ? `${path}[${k}]` : path ? `${path}.${k}` : k, depth + 1, isArr ? null : k, i === entries.length - 1));
        return lines.push({ text: `${pad}${isArr ? ']' : '}'}${comma}`, path });
      }
      return lines.push({ text: `${pad}${head}${JSON.stringify(v)}${comma}`, path });
    };
    walk(value, '', 0, null, true);
    return lines;
  };
  // 한쪽 응답에서 강조할 자리: 값·타입·길이는 그 자리, 없는 칸은 기존 쪽, 더한 칸은 새 쪽, 이름이 다른 칸은 양쪽의 그 칸 전체
  const hitTest = (diffs, side) => {
    const exact = new Set();
    const tree = [];
    for (const d of diffs ?? []) {
      if (['status', 'header', 'body'].includes(d.kind)) continue;
      if (d.kind === 'missing') {
        if (side === 'asIs') tree.push(d.path);
      } else if (d.kind === 'extra') {
        if (side === 'toBe') tree.push(d.path);
      } else if (d.kind === 'name') {
        const cut = d.path.lastIndexOf('.');
        tree.push(side === 'toBe' ? `${cut >= 0 ? `${d.path.slice(0, cut)}.` : ''}${d.toBe}` : d.path);
      } else exact.add(d.path);
    }
    return (path) => exact.has(path) || tree.some((p) => path === p || path.startsWith(`${p}.`) || path.startsWith(`${p}[`));
  };
  const diffValue = (v) => (v == null ? '(없음)' : typeof v === 'string' ? v : JSON.stringify(v));
  // 보내지 않은 API 를 까닭(서버가 적은 diffSummary)으로 묶는다: [[까닭, [결과…]], …] (처음 나온 차례)
  const skippedGroups = (list) => {
    const groups = new Map();
    for (const r of list) {
      const why = r.diffSummary || '보내지 않음';
      if (!groups.has(why)) groups.set(why, []);
      groups.get(why).push(r);
    }
    return [...groups.entries()];
  };
  // [비교 결과 복사]: 판정과 다른 자리만 담는다(이 컴퓨터 주소와 응답 본문·값은 넣지 않는다)
  const compareMarkdown = (itf, res) => {
    const diffs = res.differences ?? [];
    return [
      `### 동작 비교 결과 · ${itf.id} ${itf.method} ${itf.path}`,
      `- 보낸 요청: ${res.method} ${res.url} (같은 요청을 기존 시스템·새 시스템에 보냄)`,
      `- 판정: ${VERDICT_LABEL[res.verdict] ?? res.verdict}${res.diffSummary ? ` · ${res.diffSummary}` : ''}`,
      `- 응답 상태: 기존 ${res.asIs?.status ?? '응답 없음'} · 새 ${res.toBe?.status ?? '응답 없음'}`,
      ...diffs.slice(0, 30).map((d) => `- ${DIFF_LABEL[d.kind] ?? d.kind}: ${d.path || '(본문)'}${d.kind === 'name' ? ` → ${d.toBe}` : ''}`),
      diffs.length > 30 ? `- 외 ${diffs.length - 30}건` : null,
      res.ignored?.length ? `- 값을 견주지 않은 칸: ${res.ignored.join(', ')}` : null,
      `- 기준 계약: ${S.versionId === 'work' ? '작업본' : S.versionId}`,
      '- (주소와 응답 본문은 넣지 않음)',
    ]
      .filter(Boolean)
      .join('\n');
  };

  // ---- 7. AI 에이전트용 백엔드 구현/수정 프롬프트 조립 --------------------------
  // 반영할 확정 세션(코멘트 근거·지시문에 쓰는 세션). 확정해 공유한 세션만 쓴다(작업 입력은 확정본뿐). 버전과 상관없이 고른다
  const sharedSessions = () => (S.sessions ?? []).filter((s) => s.status === 'shared');
  // 지금 고른 확정 세션(받아 둔 것). 지금 세션이 그 세션이면 지금 세션을 쓴다(10초 받아 오기로 새것).
  // 그 세션이 그사이 확정이 아니게 되었으면(폐기·공유 취소. 지금 세션과 10초마다 받는 세션 목록으로 안다) 고르기를 풀고 알린다
  // (받아 둔 옛 사본의 코멘트를 확정본으로 지시문·근거에 쓰지 않게. C-G·UX-17 '확정된 세션의 코멘트만')
  const refSession = () => {
    const id = B.refSessionId;
    if (!id) return null;
    // 지금 세션(그 세션이면)과 세션 목록 가운데 하나라도 확정이 아니라고 하면 푼다(10초 받아 오기는 목록을 먼저, 세션을 뒤에 받는다)
    const gone = [S.session?.id === id ? S.session : null, (S.sessions ?? []).find((x) => x.id === id)].find((x) => x && x.status !== 'shared');
    if (gone) {
      dropRefSession(id, gone.status);
      return null;
    }
    if (S.session?.id === id) return S.session;
    return B.refSession?.id === id ? B.refSession : null;
  };
  // 반영할 확정 세션 고르기를 푼다. 그 세션의 코멘트를 근거로 잡아 둔 계약 편집도 푼다(서버도 확정이 아닌 세션의 근거는 받지 않는다).
  // 알림은 내부용 보기에서만 띄운다(회의 화면에 작업 방식을 두지 않음)
  const dropRefSession = (id, status) => {
    B.refSessionId = '';
    B.refSession = null;
    if (B.activeBasis?.session === id) B.activeBasis = null;
    if (S.view === 'internal')
      toast(`반영할 확정 세션(${id})이 ${status === 'discarded' ? '폐기' : '공유 취소'}되어 고르기를 풀었습니다. 그 세션의 코멘트는 지시문과 계약 근거에 쓰지 않습니다`, 6000);
  };
  // 10초 받아 오기·코멘트 바뀜 뒤: 고른 확정 세션이 그사이 폐기·공유 취소되었으면 고르기를 풀고 다시 그린다(옛 사본으로 그린 지시문이 남지 않게)
  const checkRefSession = () => {
    if (!B.refSessionId) return false;
    refSession();
    return !B.refSessionId;
  };
  // 지금 세션이 바뀌었고 확정 세션이면 반영할 세션으로 잡는다. 버전을 바꿔 세션이 닫혀도(작업본으로 옮김) 잡은 세션은 남는다
  const captureRefSession = () => {
    const id = S.session?.id ?? '';
    if (id === B.seenSession) return;
    B.seenSession = id;
    if (S.session?.status === 'shared') {
      B.refSessionId = id;
      B.refSession = S.session;
    }
  };
  // 반영할 확정 세션을 고른다(빈 번호면 고르지 않음). 지금 세션이 아니면 받아 온다. 확정해 공유한 세션일 때만 잡는다
  // (목록은 확정 세션만 보이지만, 고른 사이에 폐기·공유 취소되었을 수 있다)
  const pickRefSession = async (id) => {
    B.refSessionId = id || '';
    B.refSession = null;
    if (id && S.session?.id === id) {
      if (S.session.status === 'shared') B.refSession = S.session;
      else dropRefSession(id, S.session.status);
      return renderInspector();
    }
    if (!id) return renderInspector();
    B.refLoading = id;
    renderInspector();
    try {
      const sess = await api('GET', `/api/sessions/${encodeURIComponent(id)}`);
      if (B.refSessionId === id) {
        if (sess.status === 'shared') B.refSession = sess;
        else dropRefSession(id, sess.status);
      }
    } catch (err) {
      if (B.refSessionId === id) {
        B.refSessionId = '';
        B.refSession = null;
        toast(`확정 세션을 불러오지 못했습니다: ${err.message}`, 6000);
      }
    } finally {
      if (B.refLoading === id) B.refLoading = '';
      renderInspector();
    }
  };
  // 이 API·연결 엔티티에 달린 코멘트인지
  const aboutApi = (itf, linkedEntities) => {
    const entIds = new Set(linkedEntities.map((e) => e.id));
    return (c) => {
      const tid = c.target?.id ?? '';
      return tid === itf.id || tid.startsWith(`${itf.id}:`) || tid.startsWith(`${itf.id}.`) || entIds.has(tid) || [...entIds].some((eid) => tid.startsWith(`${eid}.`));
    };
  };
  // 확정 세션의 코멘트 가운데 이 API 에 단 것(공유에서 뺀 코멘트는 늘 뺀다. 내부용 보기에서는 내부 메모도 확정본에 든다)
  const refComments = (itf, linkedEntities) => {
    const ref = refSession();
    if (!ref) return { ref: null, list: [], excluded: 0 };
    const about = aboutApi(itf, linkedEntities);
    const mine = (ref.comments ?? []).filter((c) => about(c) && (S.view === 'internal' || !c.internal));
    return { ref, list: mine.filter((c) => c.include !== false), excluded: mine.filter((c) => c.include === false).length };
  };
  // 근거로 잡을 수 있는 확정 코멘트인지: 내부 메모가 아니고 공유 대상(서버도 같은 규칙으로 막는다)
  const basisOk = (c) => !c.internal && c.include !== false;
  // 근거로 잡는다. 화면에 보일 글(발언자·세션·본문 앞부분)을 함께 둔다. 서버에 보내는 것은 세션·코멘트 번호뿐
  const takeBasis = (ref, c) => {
    B.activeBasis = { session: ref.id, comment: c.id, speaker: c.speaker ?? '', text: clipChars(c.text, 160), version: ref.versionId ?? '' };
  };

  const buildAgentBackendPrompt = (itf, linkedEntities, apiComments, meta = {}) => {
    const act = [...(S.ix?.actions.values() ?? [])].find((a) => a.interface === itf.id);
    const fn = S.ix?.functions.get(itf.function);
    const reqIds = fn?.requirements ?? [];
    const rules = (act?.steps ?? []).flatMap((st) => st.rules ?? []).map((rid) => S.ix?.rules.get(rid)).filter(Boolean);
    const refs = [
      ...reqIds,
      fn?.id,
      itf.id,
      act?.id,
      ...linkedEntities.map((e) => e.id),
      ...rules.map((r) => r.id),
    ].filter(Boolean);
    const normPath = itf.path.replace(/:([A-Za-z0-9_]+)/g, '{$1}');
    const oaOp = B.bundle?.openapiJson?.paths?.[normPath]?.[itf.method.toLowerCase()] ?? itf.contract ?? {};
    // 기존 API 와 코드 위치(내부용 보기의 원본에만 있음). 위치를 모르면 빈 괄호를 붙이지 않는다
    const asIsInfo = itf.asIs ? asIsSummary(itf.asIs) || '기존 API(위치 정보 없음)' : '신규';

    // 코멘트는 확정한 세션의 확정본(공유 대상)만 넣는다. 확정 전 세션의 코멘트는 넣지 않고 넣지 않았다고 적는다
    const ref = meta.ref ?? null;
    const commentLines = [
      ref
        ? `(확정한 피드백 세션 ${ref.id} · ${ref.title ?? ''} · 기준 ${ref.versionId ?? ''}의 확정본 코멘트만 넣음${meta.excluded ? ` · 공유에서 뺀 ${meta.excluded}건은 넣지 않음` : ''})`
        : '(반영할 확정 세션을 고르지 않음 — 지금 계약을 기준으로 구현·검증)',
      ...(apiComments.length
        ? apiComments.map((c) => `- [${c.id} · ${c.kind} · ${c.speaker ?? ''}${c.internal ? ' · 내부 메모' : ''} · ${c.target.id}] ${c.text}`)
        : [ref ? '- (이 API·데이터에 단 확정 코멘트 없음)' : '- (등록된 코멘트 없음 — 현재 설계 계약을 기준으로 구현·검증)']),
      meta.pending ? `- 참고: 확정 전 세션 ${meta.pending.id} 의 코멘트 ${meta.pending.count}건은 넣지 않았습니다(확정해 공유한 뒤 반영)` : null,
    ]
      .filter(Boolean)
      .join('\n');

    const entLines = linkedEntities.length
      ? linkedEntities
          .map((e) => `- ${e.id} 테이블 \`${e.table}\`: ${(e.columns ?? []).map((col) => `${col.name}(${col.type}${col.pk ? ', PK' : ''})`).join(', ')}`)
          .join('\n')
      : '- 연결된 엔티티 없음';

    return [
      `# FEEDEV 백엔드 API 구현 · 수정 지시문`,
      `대상 인터페이스: ${itf.id} — ${itf.method} ${itf.path} (${itf.name})`,
      `계약 기준: ${S.versionId === 'work' ? '작업본(최신 계약)' : `고정 버전 ${S.versionId}`}${ref ? ` · 코멘트: 확정 세션 ${ref.id}` : ''}`,
      `연결 화면: ${S.screenId ? `${S.screenId} (${S.ix?.screens.get(S.screenId)?.title ?? ''})` : '공통'}`,
      `AS-IS 매핑: ${asIsInfo}`,
      `추적 설계 번호: ${refs.join(', ')}`,
      ``,
      `## 1. 반영할 검토 코멘트 · 요구사항`,
      commentLines,
      ``,
      `## 2. 데이터 모델 (Entities)`,
      entLines,
      ``,
      `## 3. OpenAPI 3.1 계약 요약`,
      '```json',
      JSON.stringify(oaOp, null, 2),
      '```',
      ``,
      `## 4. 구현 및 검증 규칙`,
      `1. 라우트 핸들러와 테스트 상단에 \`// @feedev ${refs.slice(0, 5).join(' ')}\` 추적 주석을 남긴다.`,
      `2. 요청 파라미터·본문 검증(400), 인증·역할 권한 검사(401/403), 명세된 응답 스키마를 일치시킨다.`,
      `3. 단위/통합 테스트를 추가·갱신하고 테스트 스위트를 통과시킨다.`,
    ].join('\n');
  };

  // ---- 8. 탭별 렌더링 ----------------------------------------------------------
  // 응답 상태: [번호, 표시 이름, 화면 상태]. 두 탭 모두 계약 예시의 HTTP 상태 코드를 쓴다.
  const scenarioList = (samp) => [
    ['ok', `${samp?.responses?.ok?.status ?? samp?.okStatus ?? 200} 정상`, 'normal'],
    ['empty', `${samp?.responses?.empty?.status ?? 200} 빈 데이터`, 'empty'],
    ['400', '400 입력오류', null],
    ['401', '401 미인증', 'denied'],
    ['403', '403 권한없음', 'denied'],
    ['500', '500 서버오류', 'error'],
  ];

  // 두 탭의 선택값은 공유하되 페이로드 탭에서만 시연 화면 상태도 바꾼다.
  const scenarioPicker = (samp, syncScreen) => {
    const choices = scenarioList(samp);
    return h(
      'label',
      { class: 'row bx-scenario' },
      '응답 상태',
      h(
        'select',
        {
          value: B.scenario,
          'data-fk': 'scenario',
          onchange: (e) => {
            B.scenario = e.target.value;
            const uiState = choices.find(([id]) => id === B.scenario)?.[2];
            if (syncScreen && uiState && !S.docId && !S.stepId && S.ix?.screens.get(S.screenId)?.states.some((st) => st.id === uiState)) {
              setState(uiState);
            }
            renderInspector();
          },
        },
        choices.map(([id, label]) => h('option', { value: id }, label)),
      ),
    );
  };

  const iconButton = (name, label, props) =>
    h('button', { type: 'button', class: 'tb mini icon', title: label, 'aria-label': label, ...props }, icon(name));

  const commentAction = (target) =>
    isOpen() ? iconButton('comment', `${target.label} 코멘트`, {
      onclick: (e) => {
        e.stopPropagation();
        askComment(target);
      },
    }) : null;

  // 이름·타입·코드 칸: 낱말 경계에만 줄바꿈 자리(wbr)를 두고, 가장 긴 낱말의 글자 수를 적어 둔다(fitTables 가 마지막 수단을 고를 때 씀).
  // 낱말 뒤의 빈칸은 세지 않는다(빈칸과 괄호 앞에서 줄을 바꿀 수 있는 'character varying(255)' 은 가장 긴 낱말이 'character')
  const wordCell = (cls, text, ...before) => {
    const parts = wordParts(text);
    const longest = parts.reduce((m, p) => Math.max(m, p.trim().length), 0);
    return h(
      'td',
      { class: cls, 'data-longest': String(longest) },
      ...before,
      h('span', { class: 'bx-word' }, parts.flatMap((part, i) => (i ? [h('wbr'), part] : [part]))),
    );
  };

  const renderPayloadTab = (itf, samp, canEdit) => {
    const contract = itf.contract ?? {};
    const params = contract.params ?? [];
    const reqFields = contract.request ?? [];
    const resFields = contract.response ?? [];
    const errors = contract.errors ?? [];
    const pickedResp = samp?.responses?.[B.scenario];

    // 구분 표는 짧게(매개변수는 위치 query·path·header) 두어 기본 폭 인스펙터에서도 설명 칸이 읽히게 한다
    const fieldRows = [
      ...params.map((p) => ({ sec: 'params', tag: p.in || 'query', name: p.name, type: p.type || 'string', req: Boolean(p.required || p.in === 'path'), desc: p.desc || '', loc: p.in || 'query' })),
      ...reqFields.map((f) => ({ sec: 'request', tag: '요청', name: f.name, type: f.type || 'string', req: Boolean(f.required), desc: f.desc || '' })),
      ...resFields.map((f) => ({ sec: 'response', tag: '응답', name: f.name, type: f.type || 'string', req: Boolean(f.required), desc: f.desc || '' })),
      ...errors.map((er) => ({ sec: 'errors', tag: '오류', name: String(er.status), type: er.code || 'ERROR', req: true, desc: er.when || '' })),
    ];

    return [
      samp?.request?.body != null
        ? h(
            'div',
            {},
            h('div', { class: 'row' }, h('span', { class: 'sec' }, '요청 본문'), h('span', { class: 'spacer' }), iconButton('copy', '요청 JSON 복사', { onclick: () => copyText(JSON.stringify(samp.request.body, null, 2), '요청 JSON을 복사했습니다') })),
            h('pre', { class: 'bx-code' }, JSON.stringify(samp.request.body, null, 2)),
          )
        : null,
      h(
        'div',
        {},
        h(
          'div',
          { class: 'row' },
          scenarioPicker(samp, true),
          h('span', { class: 'spacer' }),
          iconButton('copy', '응답 JSON 복사', { onclick: () => copyText(JSON.stringify(pickedResp?.body ?? {}, null, 2), '응답 JSON을 복사했습니다') }),
        ),
        h('pre', { class: 'bx-code' }, JSON.stringify(pickedResp?.body ?? {}, null, 2)),
      ),
      h(
        'div',
        {},
        h('div', { class: 'sec' }, `필드와 오류 (${fieldRows.length})`),
        fieldRows.length
          ? h(
              'table',
              { class: 'bx-table' },
              // 구분은 이름 칸 위에 작은 표로 둔다(기본 폭 인스펙터에서도 설명이 읽히고 단추가 칸 안에 들어오게)
              h('thead', {}, h('tr', {}, [['구분 · 이름/상태', ''], ['타입/코드', ''], ['필수', 'bx-req'], ['설명', 'bx-desc'], ['', 'bx-act']].map(([t, c]) => h('th', { class: c }, t)))),
              h(
                'tbody',
                {},
                fieldRows.map((fr) => {
                  const tgt = targetForApiField(itf, fr.sec, fr.name, fr.type, fr.desc);
                  const cnt = countFor((c) => c.target.id === tgt.id);
                  return h(
                    'tr',
                    {
                      class: S.focusId === tgt.id ? 'is-focused' : '',
                      onclick: () => isOpen() && askComment(tgt),
                    },
                    wordCell('mono bx-name', fr.name, h('span', { class: 'chip' }, fr.tag)),
                    wordCell('mono bx-type', fr.type),
                    h('td', { class: 'bx-req' }, fr.req ? '필수' : '선택'),
                    h('td', { class: 'bx-desc' }, fr.desc || '-'),
                    h(
                      'td',
                      { class: 'bx-act' },
                      cnt ? h('button', { type: 'button', class: 'count', style: 'margin-right:4px;border:0', onclick: (ev) => (ev.stopPropagation(), focusTarget(tgt)) }, String(cnt)) : null,
                      commentAction(tgt),
                      canEdit
                        ? iconButton('edit', `${fr.name} 편집`, {
                            disabled: B.editBusy,
                            'data-fk': `edit-${fr.sec}-${fr.name}${fr.sec === 'params' ? `-${fr.loc}` : ''}`,
                            onclick: (ev) => {
                              ev.stopPropagation();
                              loadFieldDraft(fr);
                            },
                          })
                        : null,
                      canEdit ? removeButton(itf, fr) : null,
                    ),
                  );
                }),
              ),
            )
          : // 계약을 고칠 수 있을 때만 '추가'를 말한다(고객·회의용 보기에는 편집 칸이 없다). 세션이 열려 있지 않으면 코멘트도 말하지 않는다
            h(
              'div',
              { class: 'card empty', 'data-fk': 'fields-empty' },
              canEdit
                ? isOpen()
                  ? '정의된 세부 필드가 없습니다. 아래에서 계약 필드를 추가하거나 코멘트로 요청하십시오.'
                  : '정의된 세부 필드가 없습니다. 아래에서 계약 필드를 추가하십시오.'
                : isOpen()
                  ? '정의된 세부 필드가 없습니다. 필요한 필드는 코멘트로 요청하십시오.'
                  : '정의된 세부 필드가 없습니다.',
            ),
      ),
      // 작업본에서 고치는 동안 반영할 확정 세션의 코멘트를 함께 본다(근거로 잡을 수 있다)
      canEdit ? [renderRefCommentsBox(itf, linkedOf(itf)), renderFieldQuickEditor(itf)] : renderWorkSwitchHint(),
    ];
  };

  // 작업본 전환은 항상 보이는 머리글에 한 번만 둔다. 전환할 수 없을 때만 설정 방법을 안내한다.
  const renderWorkSwitchHint = () =>
    designer() && B.bundle?.canEditWork && S.versionId !== 'work' && !B.bundle.hasWork
      ? h('div', { class: 'bx-form' }, h('div', { class: 'meta' }, workHidden()))
      : null;

  // 작업본 계약 항목 지우기. 브라우저에서는 확인창으로 묻고, 앱 안(끼워 넣기, 대화상자를 쓰지 않음)에서는 3초 안에 한 번 더 눌러야 지운다
  const removeButton = (itf, fr) => {
    const key = `${itf.id}:${fr.sec}.${fr.name}${fr.sec === 'params' ? `@${fr.loc}` : ''}`;
    const armed = B.armedRemove === key;
    return h(
      'button',
      {
        type: 'button',
        class: armed ? 'tb mini danger' : 'tb mini icon',
        disabled: B.editBusy,
        title: armed ? '한 번 더 누르면 작업본 계약에서 지웁니다' : '작업본 계약에서 이 항목 제거',
        'aria-label': `${fr.sec}.${fr.name} ${armed ? '삭제 확인' : '항목 삭제'}`,
        'data-fk': `remove-${key}`,
        onclick: async (ev) => {
          ev.stopPropagation();
          if (EMBED) {
            if (!armed) {
              B.armedRemove = key;
              renderInspector();
              setTimeout(() => {
                if (B.armedRemove !== key) return;
                B.armedRemove = null;
                renderInspector();
              }, 3000);
              return;
            }
            B.armedRemove = null;
          } else {
            const answer = await confirmBox({ title: '계약 항목 삭제', text: `${itf.id} ${fr.sec}.${fr.name} 항목을 작업본에서 지웁니다(설명·예시 포함).`, ok: '삭제' });
            if (!answer.ok) return;
          }
          // 매개변수는 위치(in)를 함께 보낸다(이름이 같은 path·query 매개변수 가운데 이 행만 지우게)
          applyContractPatch({ op: 'remove_field', interfaceId: itf.id, section: fr.sec, key: fr.name, ...(fr.sec === 'params' ? { payload: { in: fr.loc } } : {}) });
        },
      },
      armed ? '삭제 확인' : icon('trash'),
    );
  };

  // 표의 한 항목을 빠른 반영 칸에 불러와 그 행을 '고치기' 상태로 둔다(원래 이름·위치를 기억한다).
  // 반영하면 원래 이름(prevKey)과 매개변수는 원래 위치(prevIn)를 함께 보내, 이름을 바꾸거나 위치를 옮겨도 그 행이 바뀐다
  // (서버는 그 행을 고르고, 바꾼 이름·위치가 다른 행과 겹치면 409 로 거부한다)
  const loadFieldDraft = (fr) => {
    const fd = freshFieldDraft(fr.sec, fr.loc || B.fieldDraft.loc);
    if (fr.sec === 'errors') {
      fd.status = fr.name;
      fd.code = fr.type === 'ERROR' ? '' : fr.type;
      fd.when = fr.desc;
      fd.editing = { key: String(fr.name), loc: '' };
    } else {
      fd.name = fr.name;
      fd.type = fr.type;
      fd.required = fr.req;
      fd.desc = fr.desc;
      fd.editing = { key: fr.name, loc: fr.sec === 'params' ? fr.loc : '' };
    }
    B.fieldDraft = fd;
    B.formNote = null;
    renderInspector();
    $('backend-inspector')?.querySelector(`[data-fk="${fr.sec === 'errors' ? 'fd-when' : 'fd-desc'}"]`)?.focus();
  };

  // 폼을 다시 그리지 않고 칸 값만 바꾼다. change 는 초점이 다음 칸으로 옮겨 가는 중에 오므로, 폼을 다시 그리면
  // 초점이 사라지고 이어 치는 글자가 단축키로 간다(백엔드 모드가 꺼지는 등)
  const setFormValue = (fk, value) => {
    const el = $('backend-inspector')?.querySelector(`[data-fk="${fk}"]`);
    if (!el) return;
    if (el.type === 'checkbox') {
      el.checked = Boolean(value);
      return;
    }
    if (el.tagName === 'SELECT' && ![...el.options].some((o) => o.value === value)) el.prepend(h('option', { value }, value));
    el.value = value;
  };

  // 빠른 반영 칸이 지금 보낼 동작. 머리 글·단추 글·보낼 본문이 모두 이것으로 정해진다(누르는 순간 다른 동작이 나가지 않게).
  // - 고치기 상태([편집]으로 불러온 행): 원래 이름(오류는 상태)·위치를 prevKey·prevIn 으로 보낸다.
  //   이름이 같으면 '고치기', 이름을 바꾸면 '이름 바꾸기', 매개변수의 위치만 바꾸면 '위치 옮기기', 오류 상태를 바꾸면 '상태 바꾸기'
  // - 추가 상태: 서버가 같은 열쇠의 행을 고르는 규칙 그대로 미리 본다. 같은 이름(매개변수는 이름·위치)의 행이 있으면 '고치기',
  //   매개변수가 그 위치에는 없고 같은 이름이 다른 위치에 하나뿐이면 서버가 그 행을 옮기므로 '위치 옮기기', 없으면 '새로 추가'
  const FIELD_DEFAULT_TITLE = '+ 작업본(model.json) 필드 · 오류 빠른 반영';
  const FIELD_BUTTON = { add: '새로 추가', edit: '고치기', rename: '이름 바꾸기', move: '위치 옮기기', restatus: '상태 바꾸기' };
  // 오류 상태 칸의 글을 보낼 상태 번호로 읽는다(숫자만, 앞의 0 은 뗀다: '0401' → '401'). HTTP 상태 범위(100~599)만 받는다(서버도 같다).
  // 받지 못하면 status 는 null 이고 why 에 까닭: 숫자가 아님(빈 칸, 'default'·'4XX' 같은 손으로 적은 상태) 또는 범위 밖('0', '600', '4040')
  const STATUS_NOT_NUMBER = '상태는 숫자로 적으십시오(예: 404)';
  const STATUS_OUT_OF_RANGE = '상태는 100~599 사이의 숫자로 적으십시오(예: 404)';
  const readStatus = (text) => {
    const t = String(text ?? '').trim();
    if (!/^\d+$/.test(t)) return { status: null, why: STATUS_NOT_NUMBER };
    const n = Number(t);
    return n >= 100 && n <= 599 ? { status: String(n), why: '' } : { status: null, why: STATUS_OUT_OF_RANGE };
  };
  const fieldIntent = (itf) => {
    const fd = B.fieldDraft;
    const sec = fd.section;
    const list = itf.contract?.[sec] ?? [];
    if (sec === 'errors') {
      // 보낼 상태(status)로 머리·단추 글과 본문을 함께 정한다. 숫자가 아니면 보내지 않고(blocked) 반영 칸 안에 까닭을 보인다
      // (예전처럼 400 으로 바꿔 보내면 고치던 행의 상태가 400 으로 바뀌거나 400 행을 고친다)
      const typed = String(fd.status).trim();
      const { status, why } = readStatus(typed);
      if (fd.editing) {
        const key = fd.editing.key;
        if (typed === key) {
          // 상태는 그대로 두고 코드·조건만 고친다. 원래 상태가 숫자가 아니거나(손으로 적은 'default' 등) 범위 밖이면 이 칸으로는 고칠 수 없다
          const kept = /^\d+$/.test(key)
            ? `HTTP 상태 범위(100~599) 밖의 상태(${key})는 이 칸에서 고칠 수 없습니다. 상태를 100~599 사이의 숫자로 바꾸거나 작업본 원본에서 고치십시오`
            : `숫자가 아닌 상태(${key})는 이 칸에서 고칠 수 없습니다. 상태를 숫자로 바꾸거나 작업본 원본에서 고치십시오`;
          return status === null
            ? { kind: 'edit', prevKey: key, row: null, title: `고치기: 오류 ${key}`, blocked: kept }
            : { kind: 'edit', prevKey: key, row: null, status, title: `고치기: 오류 ${key}` };
        }
        if (status === null) return { kind: 'restatus', prevKey: key, row: null, title: `상태 바꾸기: 오류 ${key} → ${typed || '(빈 상태)'}`, blocked: why };
        return status === key
          ? { kind: 'edit', prevKey: key, row: null, status, title: `고치기: 오류 ${key}` }
          : { kind: 'restatus', prevKey: key, row: null, status, title: `상태 바꾸기: 오류 ${key} → ${status}` };
      }
      if (!typed) return { kind: 'add', row: null, title: FIELD_DEFAULT_TITLE, blocked: why };
      if (status === null) return { kind: 'add', row: null, title: `새 항목 추가: 오류 ${typed}`, blocked: why };
      const row = list.find((e) => String(e.status) === status) ?? null;
      return { kind: row ? 'edit' : 'add', row, status, title: row ? `고치기: 오류 ${status}` : `새 항목 추가: 오류 ${status}` };
    }
    const name = fd.name.trim();
    if (sec === 'params') {
      const loc = fd.loc;
      if (fd.editing) {
        const { key, loc: from } = fd.editing;
        const kind = name === key ? (loc === from ? 'edit' : 'move') : 'rename';
        const title =
          kind === 'edit' ? `고치기: params.${key}(${from})` : kind === 'move' ? `위치 옮기기: params.${key}(${from}) → ${key}(${loc})` : `이름 바꾸기: params.${key}(${from}) → ${name || '(빈 이름)'}(${loc})`;
        return { kind, prevKey: key, prevIn: from, row: null, title };
      }
      if (!name) return { kind: 'add', row: null, title: FIELD_DEFAULT_TITLE };
      const byName = list.filter((p) => p.name === name);
      const here = byName.find((p) => (p.in || 'query') === loc);
      const row = here ?? (byName.length === 1 ? byName[0] : null);
      if (!row) return { kind: 'add', row: null, title: `새 항목 추가: params.${name}(${loc})` };
      const at = row.in || 'query';
      return at === loc ? { kind: 'edit', row, title: `고치기: params.${name}(${loc})` } : { kind: 'move', row, title: `위치 옮기기: params.${name}(${at}) → ${name}(${loc})` };
    }
    if (fd.editing) {
      const key = fd.editing.key;
      return name === key ? { kind: 'edit', prevKey: key, row: null, title: `고치기: ${sec}.${key}` } : { kind: 'rename', prevKey: key, row: null, title: `이름 바꾸기: ${sec}.${key} → ${name || '(빈 이름)'}` };
    }
    const row = name ? (list.find((f) => f.name === name) ?? null) : null;
    return { kind: row ? 'edit' : 'add', row, title: !name ? FIELD_DEFAULT_TITLE : row ? `고치기: ${sec}.${name}` : `새 항목 추가: ${sec}.${name}` };
  };

  // 사람이 손댄 칸: 이 칸은 저절로 채우거나 비우지 않는다
  const touchField = (draft, key) => {
    draft.touched[key] = true;
    delete draft.auto[key];
  };
  // 추가 상태에서 이름(오류는 상태)·위치·구분이 바뀌면 고를 행이 바뀐다. 그 행이 있으면 사람이 손대지 않은 칸을 그 행의 값으로 채우고,
  // 없으면 앞서 저절로 채웠던 칸만 기본값으로 비운다(다른 행의 설명·타입이 새 항목이나 다른 위치의 행으로 넘어가지 않게).
  // 폼은 다시 그리지 않고 칸 값만 바꾼다(초점과 한글 조합이 끊기지 않게)
  const refillField = (itf) => {
    const fd = B.fieldDraft;
    if (fd.editing) return;
    const { row } = fieldIntent(itf);
    const base = freshFieldDraft();
    const keys = fd.section === 'errors' ? ['code', 'when'] : ['type', 'required', 'desc'];
    const valueOf = (k) =>
      k === 'type' ? row.type || 'string' : k === 'required' ? Boolean(row.required || row.in === 'path') : k === 'desc' ? row.desc || '' : k === 'code' ? row.code || '' : row.when || '';
    for (const k of keys) {
      if (fd.touched[k]) continue;
      if (row) {
        fd[k] = valueOf(k);
        fd.auto[k] = true;
      } else if (fd.auto[k]) {
        fd[k] = base[k];
        delete fd.auto[k];
      } else {
        continue;
      }
      setFormValue(`fd-${k}`, fd[k]);
    }
  };
  // 머리 글과 단추 글을 지금 동작에 맞춘다(칸을 칠 때마다. change 를 기다리지 않는다).
  // 보낼 수 없는 입력(숫자가 아닌 오류 상태)이면 단추를 막고 반영 칸 안에 까닭을 보인다
  const syncFieldForm = (itf) => {
    const host = $('backend-inspector');
    const intent = fieldIntent(itf);
    const title = host?.querySelector('[data-fk="fd-title"]');
    if (title) title.textContent = intent.title;
    const apply = host?.querySelector('[data-fk="fd-apply"]');
    if (apply && !B.editBusy) {
      apply.textContent = FIELD_BUTTON[intent.kind];
      apply.disabled = Boolean(intent.blocked);
    }
    const check = host?.querySelector('[data-fk="fd-check"]');
    if (check) {
      check.textContent = intent.blocked ?? '';
      check.hidden = !intent.blocked;
    }
  };

  // 근거로 고른 코멘트 표시와 해제 단추. 고치는 동안 근거의 글·발언자·세션(기준 버전)을 함께 보인다
  const basisChip = () =>
    B.activeBasis
      ? [
          h('span', { class: 'chip 합의' }, `근거: ${B.activeBasis.comment}`),
          h(
            'span',
            { class: 'meta', 'data-fk': 'basis-detail', title: B.activeBasis.text || '' },
            [
              B.activeBasis.speaker,
              `${B.activeBasis.session}${B.activeBasis.version ? `(기준 ${B.activeBasis.version})` : ''}`,
              B.activeBasis.text ? `“${Array.from(B.activeBasis.text).length > 48 ? `${clipChars(B.activeBasis.text, 48)}…` : B.activeBasis.text}”` : '',
            ]
              .filter(Boolean)
              .join(' · '),
          ),
          h('button', { type: 'button', class: 'tb mini', 'data-fk': 'basis-clear', onclick: () => ((B.activeBasis = null), renderInspector()) }, '근거 해제'),
        ]
      : null;

  // 작업본에서 계약을 고치는 동안 보는 확정 코멘트(이 API·데이터에 단 것). 고르면 그 코멘트를 근거로 잡는다
  const renderRefCommentsBox = (itf, linkedEntities) => {
    const { ref, list } = refComments(itf, linkedEntities);
    if (!ref || !list.length) return null;
    return h(
      'div',
      { class: 'bx-form', 'data-fk': 'ref-comments' },
      h('div', { class: 'row' }, h('strong', { style: 'font-size:12px' }, `확정 코멘트 · ${ref.id}(기준 ${ref.versionId}) ${list.length}건`), h('span', { class: 'meta' }, '읽기 전용 · [근거로]를 누르면 고칠 때 근거가 함께 남습니다')),
      ...list.map((c) =>
        h(
          'div',
          { class: 'row', 'data-fk': `ref-${c.id}` },
          h('span', { class: 'mono' }, c.id),
          h('span', { class: 'chip' }, c.kind),
          h('span', { class: 'meta' }, c.speaker ?? ''),
          c.internal ? h('span', { class: 'chip 내부' }, '내부') : null,
          h('span', { style: 'flex:1;min-width:120px' }, c.text),
          basisOk(c)
            ? h(
                'button',
                {
                  type: 'button',
                  class: 'tb mini',
                  'data-fk': `ref-basis-${c.id}`,
                  disabled: B.activeBasis?.session === ref.id && B.activeBasis?.comment === c.id,
                  onclick: () => {
                    takeBasis(ref, c);
                    renderInspector();
                  },
                },
                '근거로',
              )
            : null,
        ),
      ),
    );
  };

  // 선택지에 지금 값이 없으면(원본에 다른 타입이 적힌 항목) 그 값도 선택지로 넣어 보이게 한다
  const withCurrent = (options, current) => (current && !options.includes(current) ? [current, ...options] : options);

  // 반영 칸 안의 안내 줄: 서버가 거부한 까닭(409 겹침, 검사 오류 등). 알림(토스트)과 달리 고치는 동안 남는다
  const formNoteLine = (form, fk) =>
    B.formNote?.form === form ? h('div', { class: 'bx-form-note', role: 'alert', 'data-fk': fk }, B.formNote.text) : null;

  const renderFieldQuickEditor = (itf) => {
    const fd = B.fieldDraft;
    const isErr = fd.section === 'errors';
    const intent = fieldIntent(itf);
    return h(
      'div',
      { class: 'bx-form' },
      h(
        'div',
        { class: 'row' },
        h('strong', { style: 'font-size:12px;color:#00ff88', 'data-fk': 'fd-title' }, intent.title),
        basisChip(),
        h('span', { class: 'spacer' }),
        // 고치기를 그만두고 빈 칸에서 새로 시작한다(구분·위치는 그대로)
        h(
          'button',
          {
            type: 'button',
            class: 'tb mini',
            'data-fk': 'fd-new',
            title: '고치던 항목을 놓고 빈 칸에서 새 항목을 시작',
            onclick: () => {
              B.fieldDraft = freshFieldDraft(fd.section, fd.loc);
              B.formNote = null;
              renderInspector();
            },
          },
          '새 항목',
        ),
      ),
      h(
        'div',
        { class: 'row' },
        h(
          'select',
          {
            value: fd.section,
            'aria-label': '항목 구분',
            'data-fk': 'fd-section',
            // 구분을 바꾸면 고치기를 끝낸다(다른 구분의 행 값으로 새 항목을 만들지 않게). 추가 상태면 새 구분에서 같은 이름의 행을 다시 찾는다
            onchange: (e) => {
              if (fd.editing) {
                B.fieldDraft = freshFieldDraft(e.target.value, fd.loc);
              } else {
                fd.section = e.target.value;
                refillField(itf);
              }
              renderInspector();
            },
          },
          h('option', { value: 'response' }, '응답 필드(response)'),
          h('option', { value: 'request' }, '요청 필드(request)'),
          h('option', { value: 'params' }, '매개변수(params)'),
          h('option', { value: 'errors' }, '오류 상태(errors)'),
        ),
        // 이름(오류는 상태)을 칠 때마다 고를 행과 머리·단추 글을 바로 맞춘다
        isErr
          ? h('input', {
              style: 'width:80px',
              placeholder: '상태(422)',
              'aria-label': '오류 상태 코드',
              'data-fk': 'fd-status',
              value: fd.status,
              oninput: (e) => {
                fd.status = e.target.value;
                refillField(itf);
                syncFieldForm(itf);
              },
            })
          : h('input', {
              style: 'flex:1;min-width:110px',
              placeholder: '필드명(예: readingTime)',
              'aria-label': '필드명',
              'data-fk': 'fd-name',
              value: fd.name,
              oninput: (e) => {
                fd.name = e.target.value;
                refillField(itf);
                syncFieldForm(itf);
              },
            }),
        isErr
          ? h('input', {
              style: 'width:120px',
              placeholder: '코드(INVALID)',
              'aria-label': '오류 코드',
              'data-fk': 'fd-code',
              value: fd.code,
              oninput: (e) => ((fd.code = e.target.value), touchField(fd, 'code')),
            })
          : h(
              'select',
              { value: fd.type, 'aria-label': '타입', 'data-fk': 'fd-type', onchange: (e) => ((fd.type = e.target.value), touchField(fd, 'type')) },
              withCurrent(['string', 'integer', 'number', 'boolean', 'uuid', 'date', 'timestamptz', 'email', 'array', 'object'], fd.type).map((t) => h('option', { value: t }, t)),
            ),
        // 위치: 고치기 상태면 그 행을 옮기고(위치 옮기기), 추가 상태면 (이름, 새 위치)의 행을 다시 고른다
        fd.section === 'params'
          ? h(
              'select',
              {
                value: fd.loc,
                'aria-label': '매개변수 위치',
                'data-fk': 'fd-loc',
                onchange: (e) => {
                  fd.loc = e.target.value;
                  refillField(itf);
                  syncFieldForm(itf);
                },
              },
              ['query', 'path', 'header'].map((l) => h('option', { value: l }, l)),
            )
          : null,
      ),
      h(
        'div',
        { class: 'row' },
        h('input', {
          style: 'flex:1',
          placeholder: isErr ? '오류 발생 조건(예: 제목이 비어 있을 때)' : '필드 설명(예: 예상 읽기 소요 분)',
          'aria-label': isErr ? '오류 발생 조건' : '필드 설명',
          'data-fk': isErr ? 'fd-when' : 'fd-desc',
          value: isErr ? fd.when : fd.desc,
          oninput: (e) => {
            if (isErr) {
              fd.when = e.target.value;
              touchField(fd, 'when');
            } else {
              fd.desc = e.target.value;
              touchField(fd, 'desc');
            }
          },
        }),
        !isErr
          ? h(
              'label',
              { class: 'check' },
              h('input', { type: 'checkbox', checked: fd.required, 'data-fk': 'fd-required', onchange: (e) => ((fd.required = e.target.checked), touchField(fd, 'required')) }),
              '필수',
            )
          : null,
        h(
          'button',
          {
            type: 'button',
            class: 'tb mini primary',
            disabled: B.editBusy || Boolean(intent.blocked),
            'data-fk': 'fd-apply',
            onclick: () => {
              // 보낼 동작은 머리·단추 글을 정한 것과 같은 판단으로 정한다. 보낼 수 없는 입력이면 보내지 않는다(단추도 막혀 있다)
              const now = fieldIntent(itf);
              if (now.blocked) return;
              const payload = isErr
                ? { status: Number(now.status), code: fd.code, when: fd.when }
                : { name: fd.name, ...(fd.section === 'params' ? { in: fd.loc } : {}), type: fd.type, required: fd.required, desc: fd.desc };
              const req = { op: 'upsert_field', interfaceId: itf.id, section: fd.section, payload };
              if (now.prevKey != null) req.prevKey = now.prevKey;
              if (now.prevIn) req.prevIn = now.prevIn;
              applyContractPatch(req, 'field').then((ok) => {
                // 반영했으면 고치기를 끝내고 빈 칸으로(구분·위치는 그대로). 그사이 다른 API 로 옮겨 다른 초안이 들어와 있으면 건드리지 않는다
                if (!ok || B.fieldDraft !== fd) return;
                B.fieldDraft = freshFieldDraft(fd.section, fd.loc);
                renderInspector();
              });
            },
          },
          B.editBusy ? '검사·반영 중…' : FIELD_BUTTON[intent.kind],
        ),
      ),
      // 보낼 수 없는 입력의 까닭(칠 때마다 syncFieldForm 이 맞춘다)
      h('div', { class: 'bx-form-note', role: 'status', 'data-fk': 'fd-check', hidden: !intent.blocked }, intent.blocked ?? ''),
      formNoteLine('field', 'fd-note'),
    );
  };

  // 실행 결과를 코멘트나 이슈에 붙일 Markdown. 응답 본문은 넣지 않는다(개인정보가 들 수 있음). 로컬 백엔드 주소도 넣지 않는다(경로만)
  const resultMarkdown = (itf, sr) => {
    const d = sr.contractCheck ?? {};
    // 보낸 경로(이 컴퓨터 주소 없음). 서버가 비밀값 이름의 경로값·쿼리 값(?access_token=…)을 가린 경로(shownPath)를 주면 그것을 쓴다
    // (이 글은 코멘트·이슈에 붙여 넣으므로 친 토큰이 고객에게 보이는 코멘트·저장 기록에 남지 않게. 동작 비교 결과의 보낸 주소와 같은 규칙)
    const path = typeof sr.shownPath === 'string' && sr.shownPath ? sr.shownPath : (() => {
      try {
        const u = new URL(sr.url, 'http://local');
        return `${u.pathname}${u.search}`;
      } catch {
        return String(sr.url ?? '');
      }
    })();
    const line = (label, list) => (list?.length ? `- ${label}: ${list.join(', ')}` : null);
    return [
      `### ${sr.mode === 'live' ? '레거시 실호출' : '계약 예시 실행'} 결과 · ${itf.id} ${itf.method} ${itf.path}`,
      `- 보낸 요청: ${sr.method} ${path}${sr.mode === 'live' ? ` (확인할 것: ${sr.expectError ? `일부러 보낸 오류 요청 ${sr.expectError}` : '성공 경로'})` : ''}`,
      `- 응답: HTTP ${sr.status}${sr.durationMs != null ? ` · ${sr.durationMs}ms` : ''} (계약의 성공 상태 ${d.expectedStatus ?? '-'})`,
      `- 판정: ${d.checked !== false && d.passed ? (d.warnings?.length ? '⚠' : '✓') : '⚠'} ${d.summary ?? ''}`,
      line('필수 누락 필드', d.missingFields),
      line('타입 불일치', d.typeMismatches),
      line('이름 표기 차이', (d.nameVariants ?? []).map((v) => `${v.declared} ↔ ${v.actual}`)),
      line('미선언 응답 필드', d.undeclaredFields),
      line('응답에 없는 선택 필드(정보)', d.optionalMissing),
      line('경고', d.warnings),
      line('보내지 않은 머리글', sr.droppedHeaders),
      sr.headers?.location ? `- Location: ${sr.headers.location}` : null,
      `- 기준 계약: ${S.versionId === 'work' ? '작업본' : S.versionId}`,
      '- (응답 본문은 넣지 않음)',
    ]
      .filter(Boolean)
      .join('\n');
  };

  // 버전·세션 고르기 칸이 있는 곳: 브라우저에서는 위쪽 막대, 데스크톱 앱(끼워 넣기)에서는 앱의 왼쪽 패널(shell.js 의 PICKERS_AT 과 같은 낱말)
  const PICKERS_AT = EMBED ? '왼쪽' : '위의';
  // 차이를 코멘트로 남기는 길(지금 코멘트를 달 수 없을 때). 코멘트 칸의 안내(shell.js commentHint)와 같은 판단으로 지금 이 자리에서 할 수 있는 일을 알린다:
  // 다른 버전의 진행 중 세션을 고른 채면 그 버전으로 돌아가기, 작업본이면 고정된 버전을 고른 뒤 [새 세션](작업본에는 세션을 열 수 없음),
  // 이 버전에 진행 중 세션이 있으면 [피드백 세션]에서 고르기. 고정 버전에 진행 중 세션이 없으면 담당자는 [새 세션](start), 아니면 담당자에게 요청(ask)
  const sessionWay = (goal, start, ask) => {
    const owner = S.viewer?.role === 'owner';
    const work = Boolean((S.versions ?? []).find((v) => v.id === S.versionId)?.work);
    // 돌아가는 단추 이름: 웹 코멘트 칸은 'v0.2 버전으로 돌아가 코멘트 달기', 데스크톱 앱(끼워 넣기)의 코멘트 칸은 'v0.2 로 돌아가 코멘트 달기'(review/right.rs)
    if (S.session && S.session.versionId !== S.versionId && S.session.status === 'open')
      return `${goal} 고른 세션(${S.session.id})의 기준 버전(${S.session.versionId})으로 돌아가 코멘트를 다십시오(코멘트 칸의 [${S.session.versionId}${EMBED ? ' 로' : ' 버전으로'} 돌아가 코멘트 달기]).`;
    if (work)
      return owner
        ? `${goal} ${PICKERS_AT} [버전]에서 고정된 버전을 고른 뒤 [새 세션]으로 피드백 세션을 시작하십시오(작업본에는 세션을 열 수 없습니다).`
        : `${goal} ${PICKERS_AT} [버전]에서 고정된 버전을 고른 뒤 진행 중인 세션을 고르거나, 담당자에게 피드백 세션을 열어 달라고 요청하십시오.`;
    if ((S.sessions ?? []).some((x) => x.versionId === S.versionId && x.status === 'open')) return `${goal} ${PICKERS_AT} [피드백 세션]에서 진행 중인 세션을 고르십시오.`;
    return owner ? start : ask;
  };

  // 실행 결과 다음에 할 일(내부용 보기의 설계 작업자). 권한과 지금 보는 버전에 맞춰 계약에 반영하는 길과 코멘트로 남기는 길을 알린다
  const renderNextSteps = (itf, sr, canEdit, issues) => {
    const parts = [];
    if (issues) {
      if (canEdit) parts.push(h('div', { class: 'meta', 'data-fk': 'rn-edit-here' }, '작업본 계약에 바로 반영할 수 있습니다: 위의 [+ … 계약 등록]·[… 로 바꾸기]를 누르거나 [페이로드]에서 고치십시오.'));
      else if (B.bundle?.canEditWork && B.bundle?.hasWork)
        parts.push(
          h(
            'div',
            { class: 'row' },
            h('span', { class: 'meta' }, `지금은 고정 버전(${S.versionId})이라 계약을 고칠 수 없습니다.`),
            h(
              'button',
              {
                type: 'button',
                class: 'tb mini primary',
                'data-fk': 'rn-to-work',
                title: '작업본으로 옮겨 같은 요청을 다시 보냅니다(등록·이름 바꾸기 단추가 작업본에서 나옵니다)',
                onclick: async () => {
                  B.rerunIf = itf.id;
                  if (!(await openWork())) B.rerunIf = null;
                },
              },
              '작업본에서 계약에 반영',
            ),
          ),
        );
      else if (B.bundle?.canEditWork) parts.push(h('div', { class: 'meta', 'data-fk': 'rn-work-hidden' }, workHidden()));
      else parts.push(h('div', { class: 'meta', 'data-fk': 'rn-no-edit' }, '이 프로젝트는 이 화면에서 계약을 고치지 않습니다. [설계 작업]에서 작업 공간을 받아 고친 뒤 올리고, [결과 복사]로 차이를 지시문에 붙이십시오.'));
      if (!isOpen())
        parts.push(
          h(
            'div',
            { class: 'meta', 'data-fk': 'rn-no-session' },
            sessionWay(
              '차이를 코멘트로 남기려면',
              '차이를 코멘트로 남기려면 [새 세션]으로 피드백 세션을 시작하십시오.',
              '차이를 코멘트로 남기려면 담당자에게 피드백 세션을 열어 달라고 요청하십시오.',
            ),
          ),
        );
    }
    parts.push(
      h(
        'div',
        { class: 'row' },
        h('button', { type: 'button', class: 'tb mini', 'data-fk': 'rn-copy-result', onclick: () => copyText(resultMarkdown(itf, sr), '실행 결과를 Markdown 으로 복사했습니다') }, '결과 복사(Markdown)'),
        h('span', { class: 'meta' }, '코멘트·이슈에 붙일 수 있게 판정과 차이만 담습니다(응답 본문은 넣지 않음)'),
      ),
    );
    return h('div', { class: 'bx-form', 'data-fk': 'rn-next' }, h('strong', { style: 'font-size:12px' }, issues ? '다음 할 일' : '결과 남기기'), ...parts);
  };

  const renderRunnerTab = (itf, canEdit, samp) => {
    // 실호출은 내부용 보기의 설계 작업자에게만 보인다. 허용은 서버가 정한다(권한·접속 경로). 막혔으면 까닭을 보이고 계약 예시만 쓴다.
    // 고른 실행 방식(B.runMode)은 바꾸지 않고 지금 쓸 방식만 정한다(실호출을 허용하는 번들로 돌아오면 고른 실호출 그대로)
    const tool = designer();
    const canLive = tool && Boolean(B.bundle?.liveAllowed);
    const liveBlockedReason = tool && !canLive ? String(B.bundle?.liveBlockedReason ?? '').trim() : '';
    const live = liveNow();
    const pathKeys = Object.keys(B.pathParams);
    const queryKeys = Object.keys(B.queryParams);
    // 이 API 의 실행 결과만 보인다(다른 API 의 결과로 이 API 계약에 등록·코멘트하지 않게).
    // 실호출 결과(이 컴퓨터 주소·실제 응답 본문·차이)는 내부용 보기의 설계 작업자에게만 그린다(회의용 보기와 고객에게는 그리지 않음)
    const sr = B.simResult?.interfaceId === itf.id && (B.simResult.mode !== 'live' || tool) ? B.simResult : null;
    // 코멘트 글(회의용 보기에도 나옴)과 출처 메모에 쓰는 말
    const via = sr?.mode === 'live' ? '실제 백엔드' : '계약 예시';
    const drift = sr?.contractCheck;
    // 서버가 계약 필드를 비교하지 못한 응답(JSON 이 아니거나 잘림, 계약 없음)은 까닭만 보이고 누락·등록·코멘트 단추를 내지 않는다
    const compared = drift?.checked !== false;
    // 실행한 뒤에 계약에 등록한 이름(지금 계약의 응답 필드에 있음)은 미선언으로 보이지 않고 등록 단추도 내지 않는다
    const declared = new Set((itf.contract?.response ?? []).map((f) => f.name));
    const seen = compared ? (drift?.undeclaredFields ?? []) : [];
    const undeclared = seen.filter((uf) => !declared.has(uf));
    const registered = seen.filter((uf) => declared.has(uf));
    // 표기만 다른 이름(계약 total_amount ↔ 응답 totalAmount). 응답 이름은 1-클릭 등록 후보에서 뺀다(두 이름이 함께 계약에 남지 않게).
    // 그 사이 이름을 바꿔 계약에 응답 이름이 있으면 바꾼 것으로 본다
    const variants = (compared ? (drift?.nameVariants ?? []) : []).filter((v) => !declared.has(v.actual));
    const renamed = (compared ? (drift?.nameVariants ?? []) : []).filter((v) => declared.has(v.actual));
    const variantNames = new Set(variants.map((v) => v.actual));
    // 1-클릭 등록 후보: 서버가 붙인 이름 가운데 밑줄로 시작하는 것(본문을 감싼 표시 등)은 뺀다
    const registrable = undeclared.filter((uf) => typeof uf === 'string' && uf.trim() && !uf.startsWith('_') && !variantNames.has(uf));
    const warnings = drift?.warnings ?? [];
    const optionalMissing = compared ? (drift?.optionalMissing ?? []) : [];
    // 미선언 필드의 타입은 서버가 실제 값으로 추정한 것을 쓴다(없으면 string)
    const undeclaredType = (name) => {
      const t = drift?.undeclaredTypes?.[name];
      return typeof t === 'string' && t.trim() ? t.trim() : 'string';
    };
    // 글자로 보인 응답 본문의 설명: 서버가 준 글자 한도(앞 N자)와 응답의 content-type 으로 사실대로 적는다
    // (잘린 JSON 과 JSON 이 아닌 응답(HTML 등)을 가르고, 보이는 글자 수를 서버가 읽은 양과 섞지 않는다)
    const textNote = () => {
      const ct = String(sr.headers?.['content-type'] ?? '').split(';')[0].trim();
      const isJson = /(^|[/+])json$/i.test(ct);
      const limit = Number(sr.responseTextLimit) || 16 * 1024;
      // '앞 N자만 보임'은 서버가 글자를 실제로 잘랐을 때만(responseTextCut). 서버의 한도는 글자(유니코드 스칼라) 수라
      // 서버가 알리지 않으면 글자 수를 같은 단위로 센다(.length 는 UTF-16 단위라 이모지가 많으면 잘리지 않은 글에도 붙는다)
      const wasCut = typeof sr.responseTextCut === 'boolean' ? sr.responseTextCut : [...sr.responseText].length >= limit;
      const cut = wasCut ? ` · 앞 ${limit.toLocaleString('ko-KR')}자만 보임` : '';
      if (sr.truncated) return isJson ? `잘린 JSON 응답의 앞부분(잘려서 JSON 으로 읽지 않음)${cut}` : `JSON 이 아닌 응답(${ct || 'content-type 없음'})의 앞부분${cut}`;
      return `JSON 이 아닌 응답(${ct || 'content-type 없음'})의 앞부분(글자 그대로)${cut}`;
    };
    // 계약의 응답 필드(이름 바꾸기에 그 필드의 타입·필수·설명을 그대로 쓴다)
    const fieldOf = (name) => (itf.contract?.response ?? []).find((f) => f.name === name) ?? null;
    // 일부러 보낼 오류 요청의 후보: 계약에 선언한 오류 상태
    const declaredErrors = (itf.contract?.errors ?? []).filter((er) => /^\d{3}$/.test(String(er.status ?? '')));
    const okStatus = samp?.okStatus ?? 200;
    // 차이(실호출 결과 다음에 할 일을 보일 까닭): 실패, 비교하지 못함, 미선언·이름 표기 차이·경고
    const issues = Boolean(drift) && (!compared || !drift.passed || undeclared.length > 0 || variants.length > 0 || warnings.length > 0);
    // 실호출 응답 머리글(펼쳐서 본다). Location 은 결과 줄 아래에 따로 늘 보인다
    const headerRows = sr?.mode === 'live' ? Object.entries(sr.headers ?? {}) : [];

    return [
      h(
        'div',
        { class: 'row' },
        canLive
          ? h(
              'div',
              { class: 'seg small', role: 'group', 'aria-label': '실행 방식' },
              h('button', { type: 'button', title: '계약 예시로 실행', 'aria-pressed': String(!live), 'data-fk': 'rn-mock', onclick: () => ((B.runMode = 'mock'), renderInspector()) }, 'Mock'),
              h('button', { type: 'button', title: '로컬 백엔드 실호출', 'aria-pressed': String(live), 'data-fk': 'rn-live', onclick: () => ((B.runMode = 'live'), renderInspector()) }, '실호출'),
            )
          : h('span', { class: 'sec' }, '계약 예시'),
        h('span', { class: 'spacer' }),
        h(
          'button',
          { type: 'button', class: 'tb mini primary', disabled: B.simBusy, 'data-fk': 'rn-run', onclick: () => executeSimulation(itf) },
          icon('play'), B.simBusy ? '호출 중…' : '요청 실행',
        ),
      ),
      liveBlockedReason ? h('div', { class: 'meta', 'data-fk': 'rn-blocked' }, liveBlockedReason) : null,
      // 동작 비교(AS-IS ↔ TO-BE)도 같은 관문을 지난다. 막힌 까닭을 고치면 함께 쓸 수 있다는 것을 알린다(설계 작업자에게만)
      liveBlockedReason
        ? h('div', { class: 'meta', 'data-fk': 'rn-blocked-compare' }, '동작 비교(나란히 비교)도 쓸 수 없습니다.')
        : null,
      live
        ? h(
            'div',
            { class: 'bx-form' },
            h(
              'div',
              { class: 'meta' },
              'FEEDEV 서버의 localhost로 실제 요청을 보냅니다. 요청 실행은 AS-IS만, 나란히 비교는 두 서버를 호출합니다.',
            ),
            // 기존 시스템(AS-IS) 주소는 실호출과 나란히 비교가 함께 쓴다. 새 시스템(TO-BE) 주소는 나란히 비교에만 쓴다
            h(
              'div',
              { class: 'row' },
              h('span', { class: 'meta bx-label' }, 'AS-IS 주소'),
              h('input', { style: 'flex:1', placeholder: 'http://127.0.0.1:18080', 'aria-label': 'AS-IS 주소(기존 시스템)', 'data-fk': 'rn-base', value: B.baseUrl, oninput: (e) => (B.baseUrl = e.target.value) }),
            ),
            h(
              'div',
              { class: 'row' },
              h('span', { class: 'meta bx-label' }, 'TO-BE 주소 · 비교용'),
              h('input', { style: 'flex:1', placeholder: 'http://127.0.0.1:3000', 'aria-label': 'TO-BE 주소(새 시스템)', 'data-fk': 'rn-tobe', value: B.toBeUrl, oninput: (e) => (B.toBeUrl = e.target.value) }),
            ),
            h(
              'div',
              { class: 'row' },
              h('span', { class: 'meta bx-label' }, 'Authorization'),
              h('input', { type: 'password', autocomplete: 'off', style: 'flex:1', placeholder: 'Bearer … 또는 Token …', 'aria-label': 'Authorization 머리글', 'data-fk': 'rn-auth', value: B.authHeader, oninput: updateAuthorization }),
            ),
            ...headerFields(itf).map(({ name, required }) =>
              h(
                'div',
                { class: 'row' },
                h('span', { class: 'meta bx-label' }, name),
                h('input', {
                  style: 'flex:1', autocomplete: 'off',
                  placeholder: name === idempotencyKey ? `${required ? '필수' : '선택'} · 재시도 시 같은 키 사용` : required ? '필수 머리글' : '선택 · 빈 값은 보내지 않음',
                  'aria-label': `${name} 머리글`, 'data-fk': `rn-header-${name}`,
                  value: B.headerParams[name] ?? '', oninput: (e) => (B.headerParams[name] = e.target.value),
                }),
              ),
            ),
            // 세션 쿠키로 로그인하는 레거시는 로그인 상태를 재현할 수 없다는 것을 미리 알린다
            h('div', { class: 'meta', 'data-fk': 'rn-cookie-note' }, '쿠키(Cookie) 머리글은 보내지 않습니다. 인증에는 Authorization을 사용하세요.'),
            // 무엇을 확인하는 호출인지: 성공 경로(기본)인지, 계약에 선언한 오류를 일부러 내는 요청인지. 성공 경로에 온 4xx 는 '선언된 오류와 일치'로 통과시키지 않는다
            h(
              'div',
              { class: 'row' },
              h('span', { class: 'meta bx-label' }, '기대 응답'),
              h(
                'select',
                { value: B.expectError, 'aria-label': '기대 응답', 'data-fk': 'rn-expect', onchange: (e) => ((B.expectError = e.target.value), renderInspector()) },
                h('option', { value: '' }, `${okStatus} 성공`),
                ...declaredErrors.map((er) => h('option', { value: String(er.status) }, `${er.status}${er.code ? ` ${er.code}` : ''}${er.when ? ` (${er.when})` : ''}`)),
              ),
            ),
          )
        : scenarioPicker(samp, false),
      pathKeys.length || queryKeys.length || live
        ? h(
            'div',
            { class: 'bx-form' },
            pathKeys.map((pk) =>
              h(
                'div',
                { class: 'row' },
                h('span', { class: 'mono', style: 'min-width:90px' }, `path.${pk}`),
                h('input', { style: 'flex:1', 'aria-label': `path.${pk}`, 'data-fk': `rn-path-${pk}`, value: B.pathParams[pk], oninput: (e) => (B.pathParams[pk] = e.target.value) }),
              ),
            ),
            queryKeys.map((qk) =>
              h(
                'div',
                { class: 'row' },
                h('span', { class: 'mono', style: 'min-width:90px' }, `query.${qk}`),
                h('input', { style: 'flex:1', 'aria-label': `query.${qk}`, 'data-fk': `rn-query-${qk}`, value: B.queryParams[qk], oninput: (e) => (B.queryParams[qk] = e.target.value) }),
              ),
            ),
            // 계약에 없는 쿼리(레거시의 검색 조건 등)를 실호출에 더한다. 계약은 바꾸지 않는다
            live
              ? [
                  ...B.extraQuery.map((row, i) =>
                    h(
                      'div',
                      { class: 'row', 'data-fk': `rn-qx-${i}` },
                      h('input', { style: 'width:110px', placeholder: '쿼리 이름', 'aria-label': `계약에 없는 쿼리 ${i + 1} 이름`, 'data-fk': `rn-qx-name-${i}`, value: row.name, oninput: (e) => (row.name = e.target.value) }),
                      h('input', { style: 'flex:1', placeholder: '값', 'aria-label': `계약에 없는 쿼리 ${i + 1} 값`, 'data-fk': `rn-qx-value-${i}`, value: row.value, oninput: (e) => (row.value = e.target.value) }),
                      h('button', { type: 'button', class: 'tb mini', 'aria-label': `계약에 없는 쿼리 ${i + 1} 지우기`, 'data-fk': `rn-qx-del-${i}`, onclick: () => (B.extraQuery.splice(i, 1), renderInspector()) }, '×'),
                    ),
                  ),
                  h(
                    'div',
                    { class: 'row' },
                    h('button', { type: 'button', class: 'tb mini', 'data-fk': 'rn-qx-add', title: '계약을 바꾸지 않고 이번 요청에만 쿼리 추가', onclick: () => (B.extraQuery.push({ name: '', value: '' }), renderInspector()) }, icon('plus'), '쿼리 추가'),
                  ),
                ]
              : null,
          )
        : null,
      ['POST', 'PUT', 'PATCH'].includes(itf.method.toUpperCase())
        ? h(
            'div',
            { class: 'bx-form' },
            h('span', { class: 'meta' }, '요청 본문(JSON)'),
            h('textarea', { value: B.reqBodyText, 'aria-label': '요청 JSON 본문', 'data-fk': 'rn-body', oninput: (e) => (B.reqBodyText = e.target.value) }),
          )
        : null,
      sr
        ? h(
            'div',
            { style: 'display:grid;gap:8px' },
            h(
              'div',
              { class: 'row' },
              h('span', { class: `m-badge ${sr.status < 400 ? 'GET' : 'DELETE'}` }, `HTTP ${sr.status}`),
              h('span', { class: 'mono' }, `${sr.method} ${sr.url}`),
              h('span', { class: 'spacer' }),
              // Mock 은 네트워크를 타지 않으므로 서버가 시간을 주지 않는다(durationMs: null)
              h(
                'span',
                { class: 'meta' },
                sr.mode === 'live' ? (sr.durationMs != null ? `${sr.durationMs}ms · 실서버 응답` : '실서버 응답') : tool ? '계약 Mock · 네트워크 호출 없음' : '계약 예시 · 서버 호출 없음',
              ),
            ),
            sr.truncated ? h('div', { class: 'meta', 'data-fk': 'rn-truncated' }, '응답이 커서 앞 256KB만 읽음') : null,
            // 3xx 가 보낸 곳(Location)과 보내지 않은 요청 머리글(cookie 등)
            sr.headers?.location && sr.mode === 'live' ? h('div', { class: 'meta', 'data-fk': 'rn-location' }, `Location: ${sr.headers.location}`) : null,
            sr.droppedHeaders?.length
              ? h('div', { class: 'meta', 'data-fk': 'rn-dropped' }, `보내지 않은 머리글: ${sr.droppedHeaders.join(', ')} (FEEDEV 는 Authorization·Accept·X-* 머리글만 넘깁니다)`)
              : null,
            drift
              ? h(
                  'div',
                  { class: `bx-drift${!compared ? ' warn' : !drift.passed ? ' fail' : undeclared.length || variants.length || warnings.length ? ' warn' : ''}` },
                  // 판정 요약은 실행했을 때의 것이다. 그 뒤 계약에 등록한 이름이 있으면 바로 아래 '계약에 등록함'과 어긋나지 않게 등록 전 판정이라고 밝힌다
                  h(
                    'strong',
                    { 'data-fk': 'drift-summary' },
                    `${compared && drift.passed && !warnings.length ? '✓' : '⚠'} ${drift.summary}${registered.length || renamed.length ? ' (등록 전 판정)' : ''}`,
                  ),
                  compared && drift.missingFields?.length ? h('div', {}, `필수 누락 필드: ${drift.missingFields.join(', ')}`) : null,
                  compared && drift.typeMismatches?.length ? h('div', {}, `타입 불일치: ${drift.typeMismatches.join(', ')}`) : null,
                  // 이름 표기 차이: 계약 이름을 레거시 이름으로 바꾸거나(작업본), 계약 이름을 두기로 한 까닭을 코멘트로 남긴다
                  ...variants.map((v) =>
                    h(
                      'div',
                      { class: 'row', 'data-fk': `variant-${v.declared}` },
                      h('span', {}, `이름 표기 차이: ${v.declared} ↔ ${v.actual}${v.required ? ' (필수)' : ''}`),
                      canEdit && fieldOf(v.declared)
                        ? h(
                            'button',
                            {
                              type: 'button',
                              class: 'tb mini primary',
                              disabled: B.editBusy,
                              title: `작업본 계약의 ${v.declared} 를 레거시 응답 이름 ${v.actual} 로 바꿉니다(타입·필수·설명은 그대로)`,
                              'data-fk': `rename-${v.declared}`,
                              onclick: () => {
                                const f = fieldOf(v.declared);
                                applyContractPatch({
                                  op: 'upsert_field',
                                  interfaceId: itf.id,
                                  section: 'response',
                                  prevKey: v.declared,
                                  payload: { name: v.actual, type: f?.type || v.actualType || 'string', required: Boolean(f?.required), desc: f?.desc ?? '' },
                                });
                              },
                            },
                            `${v.actual} 로 바꾸기`,
                          )
                        : null,
                      isOpen()
                        ? h(
                            'button',
                            {
                              type: 'button',
                              class: 'tb mini',
                              'data-fk': `keep-name-${v.declared}`,
                              onclick: () =>
                                askComment(
                                  targetForApiField(itf, 'response', v.declared, fieldOf(v.declared)?.type ?? '', fieldOf(v.declared)?.desc ?? ''),
                                  `${via} 응답은 ${v.actual} 로 보내지만 계약은 ${v.declared} 입니다. 계약 이름(${v.declared})을 유지하고 차이는 새 시스템에서 맞출지 확인 필요`,
                                  '결정 필요',
                                ),
                            },
                            '기존 이름 유지 코멘트',
                          )
                        : null,
                    ),
                  ),
                  renamed.length ? h('div', { class: 'meta', 'data-fk': 'renamed' }, `계약 이름을 바꿈: ${renamed.map((v) => `${v.declared} → ${v.actual}`).join(', ')} (다시 실행하면 새로 판정)`) : null,
                  registered.length ? h('div', { class: 'meta', 'data-fk': 'registered' }, `계약에 등록함: ${registered.join(', ')} (다시 실행하면 새로 판정)`) : null,
                  undeclared.filter((uf) => !variantNames.has(uf)).length
                    ? h(
                        'div',
                        { class: 'row' },
                        h('span', {}, `미선언 응답 필드: ${undeclared.filter((uf) => !variantNames.has(uf)).join(', ')}`),
                        // 이름은 서버가 준 그대로 등록한다(목록 원소의 필드는 item.필드). 설명은 지어 넣지 않고 비워 두며, 출처는 내부 메모로만 남긴다
                        canEdit
                          ? [
                              ...registrable.slice(0, 4).map((uf) => {
                                const type = undeclaredType(uf);
                                return h(
                                  'button',
                                  {
                                    type: 'button',
                                    class: 'tb mini primary',
                                    disabled: B.editBusy,
                                    title: `응답 계약에 ${uf}(${type}) 항목 추가(설명은 등록한 뒤 [편집]으로 적음)`,
                                    'data-fk': `register-${uf}`,
                                    onclick: () =>
                                      applyContractPatch({
                                        op: 'upsert_field',
                                        interfaceId: itf.id,
                                        section: 'response',
                                        payload: { name: uf, type, required: false, desc: '', internalNote: `${via} 응답에서 발견(${today()})` },
                                      }),
                                  },
                                  `+ ${uf} 계약 등록`,
                                );
                              }),
                              registrable.length > 4 ? h('span', { class: 'meta' }, `외 ${registrable.length - 4}건`) : null,
                            ]
                          : null,
                        isOpen()
                          ? h(
                              'button',
                              {
                                type: 'button',
                                class: 'tb mini',
                                onclick: () =>
                                  askComment(
                                    targetForInterface(itf),
                                    `${via} 응답에서 미선언 필드(${undeclared.join(', ')})가 확인됨. 계약에 반영할지 응답에서 제외할지 검토 필요`,
                                    '결정 필요',
                                  ),
                              },
                              '코멘트로 기록',
                            )
                          : null,
                      )
                    : null,
                  // 경고(성공 상태가 다름, 선택 필드의 이름 표기 차이)와 정보(응답에 없는 선택 필드)
                  ...warnings.map((w) => h('div', { 'data-fk': 'drift-warning' }, `경고 · ${w}`)),
                  optionalMissing.length ? h('div', { class: 'meta', 'data-fk': 'drift-optional' }, `응답에 없는 선택 필드(정보): ${optionalMissing.join(', ')}`) : null,
                  compared && !drift.passed && isOpen()
                    ? h(
                        'div',
                        { class: 'row' },
                        h(
                          'button',
                          {
                            type: 'button',
                            class: 'tb mini',
                            onclick: () =>
                              askComment(
                                targetForInterface(itf),
                                `${via} 검증 불일치(${drift.summary}): 누락 [${(drift.missingFields ?? []).join(', ')}] / 타입 불일치 [${(drift.typeMismatches ?? []).join(', ')}] 수정 필요`,
                                // 회의에서 합의한 것처럼 기록되지 않게 '의견'으로 남긴다
                                '의견',
                              ),
                          },
                          '불일치 수정 코멘트 등록',
                        ),
                      )
                    : null,
                )
              : null,
            // 다음 할 일: 계약에 반영하는 길(작업본·작업본 보이기·권한)과 코멘트로 남기는 길, 결과 복사(내부용 보기의 설계 작업자)
            tool && sr.mode === 'live' ? renderNextSteps(itf, sr, canEdit, issues) : null,
            // 응답 머리글(실호출). Location 은 값까지, Set-Cookie 는 쿠키 이름만(서버가 값을 버린다)
            headerRows.length
              ? h(
                  'details',
                  { class: 'meta', 'data-fk': 'rn-headers' },
                  h('summary', {}, `응답 머리글 ${headerRows.length}개`),
                  h('pre', { class: 'bx-code' }, headerRows.map(([k, v]) => `${k}: ${v}`).join('\n')),
                )
              : null,
            // JSON 으로 읽지 못한 응답은 서버가 준 앞부분 글자를 그대로 보인다(잘린 응답은 JSON 이어도 읽지 않는다)
            sr.responseBody == null && typeof sr.responseText === 'string' ? h('div', { class: 'meta', 'data-fk': 'rn-text-note' }, textNote()) : null,
            h('pre', { class: 'bx-code' }, sr.responseBody == null && typeof sr.responseText === 'string' ? sr.responseText : JSON.stringify(sr.responseBody, null, 2)),
          )
        : null,
      // 동작 비교(AS-IS ↔ TO-BE): 실호출을 고른 설계 작업자에게 보인다. 실호출을 고르지 않았으면 저장된 결과가 있다는 것만 한 줄로 알린다
      canLive ? (live ? renderCompareCard(itf, canEdit) : renderSavedCompareLine(itf)) : null,
    ];
  };

  // 실호출을 고르지 않았을 때: 이 API 의 저장된 동작 비교 결과가 있으면 한 줄로 알리고 실호출로 바꾸는 단추를 둔다
  const renderSavedCompareLine = (itf) => {
    ensureComparisons();
    const res = cmpFresh() ? B.cmp.byIf[itf.id] : null;
    if (!res) return null;
    return h(
      'div',
      { class: 'row', 'data-fk': 'cmp-saved-line' },
      h('span', { class: `chip cmp-${res.verdict}` }, `동작 비교 ${VERDICT_LABEL[res.verdict] ?? res.verdict}${unconfirmed(res) ? ' · 성공 경로 미확인' : ''}`),
      h('span', { class: 'meta' }, `저장된 AS-IS ↔ TO-BE 비교 · ${shortWhen(res.checkedAt)}${res.checkedBy ? ` · ${res.checkedBy}` : ''}`),
      h('span', { class: 'spacer' }),
      h('button', { type: 'button', class: 'tb mini', 'data-fk': 'cmp-open', onclick: () => ((B.runMode = 'live'), renderInspector()) }, '비교 결과 보기'),
    );
  };

  // 동작 비교 칸: 뺄 칸·쓰기 요청을 정하고 [나란히 비교]·[이 버전의 모든 API 비교]를 누른다. 이 API 의 결과(새로 견준 것 또는 저장된 것)와 이 버전의 목록을 보인다
  const renderCompareCard = (itf, canEdit) => {
    ensureComparisons();
    const cmp = cmpFresh() ? B.cmp : null;
    const res = cmp?.byIf?.[itf.id] ?? null;
    const sum = cmp?.summary ?? null;
    const busy = B.cmpBusy;
    const skipped = cmp?.skipped ?? [];
    return h(
      'div',
      { class: 'bx-form cmp-card', 'data-fk': 'cmp-card' },
      h(
        'div',
        { class: 'row' },
        h('strong', { style: 'font-size:12px' }, '동작 비교 · AS-IS ↔ TO-BE'),
        h('span', { class: 'spacer' }),
        sum ? h('span', { class: 'meta', 'data-fk': 'cmp-summary' }, `요약: ${compareSummaryText(sum)}`) : null,
      ),
      h(
        'div',
        { class: 'meta' },
        '두 서버의 응답 상태, 헤더, 본문을 비교해 결과를 저장합니다.',
      ),
      h(
        'div',
        { class: 'row' },
        h('span', { class: 'meta bx-label' }, '값 비교에서 뺄 칸'),
        h('input', {
          style: 'flex:1',
          placeholder: '예: createdAt, updatedAt, id',
          'aria-label': '값 비교에서 뺄 칸(쉼표로 나눔)',
          'data-fk': 'rn-ignore',
          value: ignoreText(),
          oninput: (e) => {
            B.ignoreText = e.target.value;
            try {
              localStorage.setItem('feedev-compare-ignore', B.ignoreText);
            } catch {}
          },
        }),
      ),
      h('div', { class: 'meta' }, '이름(id)은 모든 위치에, 경로(article.id)는 해당 위치에만 적용됩니다. 필드 유무와 타입은 계속 비교합니다.'),
      h(
        'div',
        { class: 'row' },
        // 비교 기록을 지우는 동안에도 끈다(지우기와 겹쳐 방금 견준 결과가 함께 지워지지 않게)
        h(
          'button',
          { type: 'button', class: 'tb mini primary', disabled: Boolean(busy) || B.simBusy || B.cmpClearing, 'data-fk': 'rn-compare', onclick: () => compareApis(itf, false) },
          busy === 'one' ? '견주는 중…' : '나란히 비교',
        ),
        h(
          'button',
          { type: 'button', class: 'tb mini', disabled: Boolean(busy) || B.simBusy || B.cmpClearing, 'data-fk': 'rn-compare-all', onclick: () => compareApis(itf, true) },
          busy === 'all' ? '모든 API 를 견주는 중…' : '이 버전의 모든 API 비교',
        ),
        h(
          'label',
          { class: 'check' },
          h('input', { type: 'checkbox', checked: B.includeWrites, 'data-fk': 'rn-compare-writes', onchange: (e) => (B.includeWrites = e.target.checked) }),
          '쓰기 요청(POST·PUT·PATCH·DELETE)도 보내기',
        ),
      ),
      h('div', { class: 'meta' }, '전체 비교에는 계약 예시를 씁니다. 쓰기 요청을 포함하면 두 서버의 데이터가 변경됩니다.'),
      !B.toBeUrl.trim() ? h('div', { class: 'meta', 'data-fk': 'cmp-need-tobe' }, '위의 TO-BE 주소(새 시스템)를 적으면 같은 요청을 두 곳에 보내 응답을 견줄 수 있습니다.') : null,
      cmp?.dropped?.length ? h('div', { class: 'meta', 'data-fk': 'cmp-dropped' }, `보내지 않은 머리글: ${cmp.dropped.join(', ')} (FEEDEV 는 Authorization·Accept·X-* 머리글만 넘깁니다)`) : null,
      B.cmpError
        ? h(
            'div',
            { class: 'row', role: 'alert', 'data-fk': 'cmp-error' },
            h('span', { class: 'meta' }, B.cmpError),
            h('button', { type: 'button', class: 'tb mini', 'data-fk': 'cmp-reload', onclick: () => ensureComparisons(true) }, '다시 불러오기'),
          )
        : null,
      res
        ? renderComparison(itf, res, canEdit)
        : B.cmpLoading === bundleKey()
          ? h('div', { class: 'meta', 'data-fk': 'cmp-loading' }, '저장된 비교 결과를 불러오는 중…')
          : cmp
            ? h('div', { class: 'meta', 'data-fk': 'cmp-none' }, '이 API 는 아직 견주지 않았습니다.')
            : null,
      // 보내지 않은 API: 까닭(쓰기 요청, 시간 한도, 맞지 않는 메서드)마다 한 줄
      skipped.length
        ? h(
            'div',
            { class: 'meta', 'data-fk': 'cmp-skipped' },
            skippedGroups(skipped).map(([why, list]) =>
              h(
                'div',
                {},
                `보내지 않은 API ${list.length}개 · ${why}: ${list
                  .slice(0, 6)
                  .map((r) => `${r.method} ${r.path}`)
                  .join(', ')}${list.length > 6 ? ' …' : ''}`,
              ),
            ),
          )
        : null,
      cmp?.capped
        ? h('div', { class: 'meta', 'data-fk': 'cmp-capped' }, `API 가 많아 앞 ${cmp.cappedAt}개만 견줬습니다. 나머지는 API 를 골라 [나란히 비교]로 견주십시오.`)
        : null,
      sum?.items?.length ? renderCompareList(itf, sum) : null,
      // 저장된 기록이 있으면 지우는 길(F-3). 잘못 견준 기록을 지우고 다시 견줄 때 쓴다(누르면 먼저 묻는다)
      sum?.items?.length
        ? h(
            'div',
            { class: 'row', 'data-fk': 'cmp-clear-row' },
            h(
              'button',
              { type: 'button', class: 'tb mini danger', disabled: Boolean(busy) || B.cmpClearing, 'data-fk': 'cmp-clear', onclick: () => clearComparisons() },
              B.cmpClearing ? '지우는 중…' : '비교 기록 지우기',
            ),
            h('span', { class: 'meta' }, `${S.versionId === 'work' ? '작업본' : `${S.versionId} 버전`}의 비교 기록 전체를 삭제합니다.`),
          )
        : null,
    );
  };

  // 이 버전에서 견준 API 목록(다름·오류·성공 경로 미확인 먼저). 누르면 그 API 로 옮겨 결과를 본다
  const renderCompareList = (itf, sum) => {
    const order = { different: 0, error: 1, same: 3 };
    const rank = (it) => (unconfirmed(it) ? 2 : (order[it.verdict] ?? 4));
    const items = [...sum.items].sort((a, b) => rank(a) - rank(b));
    const loose = items.filter(unconfirmed).length;
    // 목록 단추: 목록은 이 버전에서 견준 API 전부라 이 화면에 묶이지 않은 API 가 많다. 지금 목록(이 화면 API·검색)에 없는 API 면
    // 전체 API 로 넓힌 뒤 고른다(그대로 두면 다시 그릴 때 목록의 첫 API 로 되돌아간다. onFocusTarget 과 같은 규칙)
    const pickListed = (iid) => {
      if (!visibleInterfaces().some((i) => i.id === iid)) {
        B.scope = 'all';
        B.query = '';
      }
      pickInterface(iid, false);
    };
    return h(
      'details',
      { class: 'cmp-list', 'data-fk': 'cmp-list', open: (sum.different ?? 0) + (sum.errors ?? 0) + loose > 0 },
      h('summary', {}, `이 버전에서 견준 API ${items.length}개${sum.lastCheckedAt ? ` · 최근 ${shortWhen(sum.lastCheckedAt)}` : ''}`),
      ...items.slice(0, 40).map((it) =>
        h(
          'div',
          { class: 'row', 'data-fk': `cmp-item-${it.interfaceId}` },
          h('span', { class: `chip cmp-${it.verdict}` }, VERDICT_LABEL[it.verdict] ?? it.verdict),
          // 같지만 성공(2xx)이 아닌 결과는 같은 동작이지만 성공 경로를 확인한 것이 아니다(통과율에 넣지 않는다)
          unconfirmed(it) ? h('span', { class: 'chip cmp-unconfirmed', 'data-fk': `cmp-unchecked-${it.interfaceId}` }, '성공 경로 미확인') : null,
          h(
            'button',
            { type: 'button', class: 'tb mini', 'data-fk': `cmp-pick-${it.interfaceId}`, disabled: it.interfaceId === itf.id, onclick: () => pickListed(it.interfaceId) },
            `${it.method} ${it.path}`,
          ),
          it.diffSummary ? h('span', { class: 'meta' }, it.diffSummary) : null,
        ),
      ),
      items.length > 40 ? h('div', { class: 'meta' }, `외 ${items.length - 40}개`) : null,
    );
  };

  // 한 API 의 비교 결과: 왼쪽은 기존 응답, 오른쪽은 새 응답(다른 칸의 줄을 강조), 다른 점 목록, 다음 할 일
  const renderComparison = (itf, res, canEdit) => {
    const diffs = res.differences ?? [];
    const statusDiff = diffs.some((d) => d.kind === 'status');
    const headerDiffs = diffs.filter((d) => d.kind === 'header');
    const side = (label, sd, which, fk) => {
      const hit = hitTest(diffs, which);
      const body = sd?.body;
      return h(
        'div',
        { class: 'cmp-side', 'data-fk': fk },
        h(
          'div',
          { class: 'row' },
          h('strong', {}, label),
          sd?.error
            ? h('span', { class: 'chip cmp-error' }, '응답 없음')
            : h('span', { class: `chip cmp-status${statusDiff ? ' cmp-hit' : ''}`, 'data-fk': `${fk}-status` }, `HTTP ${sd?.status ?? '-'}`),
          h('span', { class: 'spacer' }),
          sd?.durationMs != null ? h('span', { class: 'meta' }, `${sd.durationMs}ms`) : null,
        ),
        ...headerDiffs.map((d) => h('div', { class: 'meta cmp-hit' }, `${d.path}: ${diffValue(which === 'asIs' ? d.asIs : d.toBe)}`)),
        sd?.error ? h('div', { class: 'meta', 'data-fk': `${fk}-error` }, sd.error) : null,
        body != null
          ? h(
              'pre',
              { class: 'bx-code cmp-code', 'data-fk': `${fk}-body` },
              jsonLines(body).map((ln) => h('span', { class: `cmp-line${hit(ln.path) ? ' cmp-hit' : ''}` }, `${ln.text}\n`)),
            )
          : typeof sd?.text === 'string'
            ? h('pre', { class: 'bx-code cmp-code', 'data-fk': `${fk}-body` }, sd.text)
            : !sd?.error
              ? h('div', { class: 'meta' }, '본문 없음')
              : null,
        sd?.bodyCut ? h('div', { class: 'meta' }, '본문이 커서 앞부분 글자만 보입니다') : null,
      );
    };
    const rows = diffs.filter((d) => d.kind !== 'status').slice(0, 40);
    return h(
      'div',
      { class: 'cmp-result', 'data-fk': 'cmp-result' },
      h(
        'div',
        { class: 'row' },
        h('span', { class: `chip cmp-${res.verdict}`, 'data-fk': 'cmp-verdict' }, VERDICT_LABEL[res.verdict] ?? res.verdict),
        unconfirmed(res) ? h('span', { class: 'chip cmp-unconfirmed', 'data-fk': 'cmp-unconfirmed' }, '성공 경로 미확인') : null,
        h('span', { class: 'mono' }, `${res.method} ${res.url}`),
        h('span', { class: 'spacer' }),
        h('span', { class: 'meta', 'data-fk': 'cmp-when' }, `${shortWhen(res.checkedAt)}${res.checkedBy ? ` · ${res.checkedBy}` : ''} · 저장됨`),
      ),
      res.diffSummary ? h('div', { class: 'meta', 'data-fk': 'cmp-diff-line' }, res.diffSummary) : null,
      ...(res.notes ?? []).map((n) => h('div', { class: 'meta', 'data-fk': 'cmp-note' }, n)),
      h(
        'div',
        { class: 'cmp-grid' },
        side(`AS-IS(기존) · ${res.asIsUrl ?? ''}`, res.asIs, 'asIs', 'cmp-left'),
        side(`TO-BE(새) · ${res.toBeUrl ?? ''}`, res.toBe, 'toBe', 'cmp-right'),
      ),
      rows.length
        ? h(
            'table',
            { class: 'cmp-diffs', 'data-fk': 'cmp-diffs' },
            h('thead', {}, h('tr', {}, h('th', {}, '다른 점'), h('th', {}, '자리'), h('th', {}, 'AS-IS(기존)'), h('th', {}, 'TO-BE(새)'))),
            h(
              'tbody',
              {},
              rows.map((d) =>
                h(
                  'tr',
                  { 'data-fk': `cmp-diff-${d.kind}` },
                  h('td', {}, DIFF_LABEL[d.kind] ?? d.kind),
                  h('td', { class: 'mono' }, d.path || '(본문)'),
                  h('td', {}, d.kind === 'extra' ? '(없음)' : diffValue(d.asIs)),
                  h('td', {}, d.kind === 'missing' ? '(없음)' : diffValue(d.toBe)),
                ),
              ),
            ),
          )
        : null,
      res.differencesCut || diffs.length > rows.length + (statusDiff ? 1 : 0) ? h('div', { class: 'meta' }, '다른 점이 많아 앞부분만 보입니다') : null,
      renderCompareNext(itf, res, canEdit),
    );
  };

  // 비교 결과 다음에 할 일: 다르면 설계 계약을 고칠지 새 코드를 고칠지 정하게 하고, 그 길(복사·계약 편집·코멘트)을 둔다
  const renderCompareNext = (itf, res, canEdit) => {
    const copy = h(
      'button',
      { type: 'button', class: 'tb mini', 'data-fk': 'cmp-copy', onclick: () => copyText(compareMarkdown(itf, res), '비교 결과를 Markdown 으로 복사했습니다 · 다음: 코드 에이전트나 코멘트에 붙여 넣으십시오') },
      '비교 결과 복사(Markdown)',
    );
    // 두 시스템이 같은 응답이지만 성공(2xx)이 아닌 '같음'(로그인으로 보낸 3xx, 같은 오류)은 같은 동작이지만 성공 경로를 확인한 것이 아니다.
    // 통과율에는 넣지 않고 '성공 경로 미확인'으로 따로 센다(F-2, 서버 요약 줄·데스크톱 카드와 같은 기준)
    const status = statusOf(res);
    const unconfirmedText = () =>
      status >= 300 && status < 400
        ? `두 시스템이 같은 곳으로 보냈습니다(HTTP ${status}). 같은 동작이지만 성공 경로는 확인하지 않았으니 ${PASS_RATE}에는 넣지 않고 '성공 경로 미확인'으로 따로 셉니다. 쿠키(Cookie)는 보내지 않으므로, 세션으로 로그인하는 레거시는 Authorization 으로 인증하는 길로 다시 견주십시오.`
        : `두 시스템이 같은 오류(HTTP ${status})를 돌려줬습니다. 같은 동작이지만 성공 경로는 확인하지 않았으니 ${PASS_RATE}에는 넣지 않고 '성공 경로 미확인'으로 따로 셉니다. 경로값·요청 본문·Authorization 을 맞춰 다시 견주십시오.`;
    if (res.verdict === 'same')
      return h(
        'div',
        { class: 'row', 'data-fk': 'cmp-next' },
        h('span', { class: 'meta' }, unconfirmed(res) ? unconfirmedText() : `기존 시스템과 새 시스템이 같은 응답을 돌려줍니다. 이 결과는 ${PASS_RATE}에 들어갑니다.`),
        copy,
      );
    if (res.verdict === 'error')
      return h(
        'div',
        { class: 'bx-form', 'data-fk': 'cmp-next' },
        h('strong', { style: 'font-size:12px' }, '다음 할 일'),
        h(
          'div',
          { class: 'meta' },
          '위의 까닭을 보고 고친 뒤 다시 견주십시오. 연결 실패면 두 서버가 떠 있는지와 주소·포트를, 응답 시간 초과면 서버가 준비됐는지(한 번 더 견주기)와 조회 범위를, 응답이 256KB 를 넘으면 경로값·쿼리로 응답을 줄이십시오.',
        ),
      );
    const contractWay = canEdit
      ? '[페이로드]에서 작업본 계약을 고치십시오'
      : B.bundle?.canEditWork && B.bundle?.hasWork
        ? `작업본에서 계약을 고치십시오(지금은 고정 버전 ${S.versionId})`
        : `${EMBED ? '' : '데스크톱 앱의 '}[설계 작업]에서 계약을 고친 뒤 올리십시오`;
    return h(
      'div',
      { class: 'bx-form', 'data-fk': 'cmp-next' },
      h('strong', { style: 'font-size:12px' }, '다음 할 일 · 설계 계약을 고칠지, 새 코드를 고칠지 정하십시오'),
      h('div', { class: 'meta' }, '기존 시스템의 동작을 지켜야 하면: 새 코드를 고칩니다. [비교 결과 복사]로 다른 점을 코드 에이전트에 붙여 넣으십시오.'),
      h('div', { class: 'meta' }, `새 시스템의 동작이 맞으면: 설계 계약을 고칩니다. ${contractWay}.`),
      h(
        'div',
        { class: 'row' },
        copy,
        canEdit
          ? h('button', { type: 'button', class: 'tb mini primary', 'data-fk': 'cmp-edit', onclick: () => ((B.tab = 'payload'), renderInspector()) }, '페이로드 · 필드에서 계약 고치기')
          : B.bundle?.canEditWork && B.bundle?.hasWork
            ? h('button', { type: 'button', class: 'tb mini primary', 'data-fk': 'cmp-to-work', onclick: () => openWork() }, '작업본에서 계약 고치기')
            : null,
        isOpen()
          ? h(
              'button',
              {
                type: 'button',
                class: 'tb mini',
                'data-fk': 'cmp-comment',
                onclick: () =>
                  askComment(
                    targetForInterface(itf),
                    `기존 시스템과 새 시스템의 응답이 다름(${res.diffSummary || '다른 점 있음'}). 설계 계약을 고칠지, 새 코드를 고칠지 결정 필요`,
                    '결정 필요',
                  ),
              },
              '결정 필요 코멘트',
            )
          : null,
      ),
      !isOpen()
        ? h(
            'div',
            { class: 'meta', 'data-fk': 'cmp-no-session' },
            sessionWay(
              '어느 쪽으로 할지 고객과 정해 코멘트로 남기려면',
              '어느 쪽으로 할지 고객과 정하려면 [새 세션]으로 피드백 세션을 시작해 코멘트로 남기십시오.',
              '어느 쪽으로 할지 정하려면 담당자에게 피드백 세션을 열어 달라고 요청하십시오.',
            ),
          )
        : null,
    );
  };

  const renderEntitiesTab = (itf, linkedEntities, canEdit) => {
    const act = [...(S.ix?.actions.values() ?? [])].find((a) => a.interface === itf.id);
    const ruleIds = [...new Set((act?.steps ?? []).flatMap((st) => st.rules ?? []))];
    const cd = B.colDraft;
    // 컬럼을 넣을 엔티티는 지금 보이는 테이블 가운데에서만 고른다(앞서 본 인터페이스의 엔티티로 쓰지 않게)
    if (!linkedEntities.some((e) => e.id === cd.entityId)) cd.entityId = linkedEntities[0]?.id ?? '';
    const draftEntity = linkedEntities.find((e) => e.id === cd.entityId) ?? null;
    // 기존 컬럼을 불러와 그 컬럼을 '고치기' 상태로 둔다: 그 컬럼의 지금 값(타입·NULL 허용·설명)에서 시작하고 원래 이름을 기억한다.
    // 반영하면 원래 이름을 prevKey 로 보내 이름을 바꿔도 그 컬럼이 바뀐다(다른 컬럼과 겹치면 서버가 409). pk·ref·unique 는 보내지 않아 서버가 그대로 둔다
    const loadColumn = (ent, col) => {
      B.colDraft = { ...freshColDraft(ent.id), name: col.name, type: col.type || 'string', nullable: Boolean(col.nullable), desc: col.desc || '', editing: col.name };
      B.formNote = null;
      renderInspector();
      $('backend-inspector')?.querySelector('[data-fk="cd-desc"]')?.focus();
    };
    // 지금 보낼 동작(머리·단추 글과 보낼 본문이 이것으로 정해진다). 고치기 상태: 이름이 같으면 '컬럼 고치기', 바꾸면 '컬럼 이름 바꾸기'.
    // 추가 상태: 같은 이름의 컬럼이 있으면 서버가 그 컬럼을 고치므로 '컬럼 고치기', 없으면 '새 컬럼 추가'
    const colIntent = () => {
      const name = cd.name.trim();
      const eid = cd.entityId;
      if (cd.editing) {
        return name === cd.editing
          ? { kind: 'edit', prevKey: cd.editing, row: null, title: `컬럼 고치기: ${eid}.${cd.editing}` }
          : { kind: 'rename', prevKey: cd.editing, row: null, title: `컬럼 이름 바꾸기: ${eid}.${cd.editing} → ${name || '(빈 이름)'}` };
      }
      const row = name ? ((draftEntity?.columns ?? []).find((c) => c.name === name) ?? null) : null;
      return { kind: row ? 'edit' : 'add', row, title: !name ? '+ 엔티티 컬럼 추가 · 수정' : row ? `컬럼 고치기: ${eid}.${name}` : `새 컬럼 추가: ${eid}.${name}` };
    };
    const COL_BUTTON = { add: '컬럼 추가', edit: '컬럼 고치기', rename: '컬럼 이름 바꾸기' };
    // 추가 상태에서 이름이 기존 컬럼이면 사람이 손대지 않은 칸을 그 컬럼 값으로 채우고, 아니면 저절로 채웠던 칸만 비운다. 폼은 다시 그리지 않는다(초점이 남게)
    const refillColumn = () => {
      if (cd.editing) return;
      const { row } = colIntent();
      const base = freshColDraft();
      const valueOf = (k) => (k === 'type' ? row.type || 'string' : k === 'nullable' ? Boolean(row.nullable) : row.desc || '');
      for (const k of ['type', 'nullable', 'desc']) {
        if (cd.touched[k]) continue;
        if (row) {
          cd[k] = valueOf(k);
          cd.auto[k] = true;
        } else if (cd.auto[k]) {
          cd[k] = base[k];
          delete cd.auto[k];
        } else {
          continue;
        }
        setFormValue(`cd-${k}`, cd[k]);
      }
    };
    // 머리 글과 단추 글을 칠 때마다 지금 동작에 맞춘다(change 를 기다리지 않는다. 누르는 순간 글이 바뀌어 다른 동작이 나가지 않게)
    const syncColForm = () => {
      const host = $('backend-inspector');
      const intent = colIntent();
      const title = host?.querySelector('[data-fk="cd-title"]');
      if (title) title.textContent = intent.title;
      const apply = host?.querySelector('[data-fk="cd-apply"]');
      if (apply && !B.editBusy) apply.textContent = COL_BUTTON[intent.kind];
    };
    const colNow = colIntent();

    return [
      linkedEntities.length
        ? linkedEntities.map((ent) => {
            const entTarget = targetForEntity(ent);
            const entCnt = countFor((c) => c.target.id === ent.id);
            return h(
              'div',
              { class: 'card' },
              h(
                'div',
                { class: 'row' },
                h('span', { class: 'mono' }, ent.id),
                h('strong', {}, `${ent.name} `),
                h('span', { class: 'chip' }, `테이블 ${ent.table}`),
                h('span', { class: 'spacer' }),
                entCnt ? h('button', { type: 'button', class: 'count', style: 'border:0', onclick: () => focusTarget(entTarget) }, String(entCnt)) : null,
                isOpen() ? h('button', { type: 'button', class: 'tb mini', onclick: () => askComment(entTarget) }, '테이블 코멘트') : null,
              ),
              ent.desc ? h('p', { class: 'note' }, ent.desc) : null,
              h(
                'table',
                { class: 'bx-table' },
                h('thead', {}, h('tr', {}, [['컬럼', ''], ['타입', ''], ['제약', ''], ['설명', 'bx-desc'], ['', 'bx-act']].map(([t, c]) => h('th', { class: c }, t)))),
                h(
                  'tbody',
                  {},
                  (ent.columns ?? []).map((col) => {
                    const cTarget = targetForEntity(ent, col.name, col.type);
                    const cCnt = countFor((c) => c.target.id === cTarget.id);
                    const flags = [col.pk ? 'PK' : '', col.unique ? 'UNIQUE' : '', col.nullable ? 'NULL' : 'NOT NULL', col.ref ? `FK→${col.ref}` : '']
                      .filter(Boolean)
                      .join(' · ');
                    return h(
                      'tr',
                      { class: S.focusId === cTarget.id ? 'is-focused' : '', onclick: () => isOpen() && askComment(cTarget) },
                      wordCell('mono bx-name', col.name),
                      wordCell('mono bx-type', col.type || 'string'),
                      h('td', { class: 'meta' }, flags),
                      h('td', { class: 'bx-desc' }, col.desc || '-'),
                      h(
                        'td',
                        { class: 'bx-act' },
                        cCnt ? h('button', { type: 'button', class: 'count', style: 'margin-right:4px;border:0', onclick: (ev) => (ev.stopPropagation(), focusTarget(cTarget)) }, String(cCnt)) : null,
                        commentAction(cTarget),
                        canEdit
                          ? iconButton('edit', `${col.name} 편집`, {
                              'data-fk': `col-edit-${ent.id}-${col.name}`,
                              onclick: (ev) => (ev.stopPropagation(), loadColumn(ent, col)),
                            })
                          : null,
                      ),
                    );
                  }),
                ),
              ),
            );
          })
        : h('div', { class: 'card empty' }, '이 인터페이스에 연결된 데이터 엔티티가 아직 없습니다.'),
      canEdit ? renderRefCommentsBox(itf, linkedEntities) : null,
      canEdit && linkedEntities.length
        ? h(
            'div',
            { class: 'bx-form' },
            h(
              'div',
              { class: 'row' },
              h('strong', { style: 'font-size:12px;color:#00ff88', 'data-fk': 'cd-title' }, colNow.title),
              basisChip(),
              h('span', { class: 'spacer' }),
              // 고치기를 그만두고 빈 칸에서 새 컬럼을 시작한다(엔티티는 그대로)
              h(
                'button',
                {
                  type: 'button',
                  class: 'tb mini',
                  'data-fk': 'cd-new',
                  title: '고치던 컬럼을 놓고 빈 칸에서 새 컬럼을 시작',
                  onclick: () => {
                    B.colDraft = freshColDraft(cd.entityId);
                    B.formNote = null;
                    renderInspector();
                  },
                },
                '새 항목',
              ),
            ),
            h(
              'div',
              { class: 'row' },
              h(
                'select',
                {
                  value: cd.entityId,
                  'aria-label': '컬럼을 넣을 엔티티',
                  'data-fk': 'cd-entity',
                  // 엔티티를 바꾸면 고치기를 끝내고 비운다(고치던 컬럼의 이름·설명으로 다른 테이블에 새 컬럼을 만들지 않게).
                  // 추가 상태면 새 엔티티에서 같은 이름의 컬럼을 다시 찾는다
                  onchange: (e) => {
                    if (cd.editing) {
                      B.colDraft = freshColDraft(e.target.value);
                    } else {
                      cd.entityId = e.target.value;
                      const ent = linkedEntities.find((x) => x.id === cd.entityId);
                      const row = (ent?.columns ?? []).find((c) => c.name === cd.name.trim());
                      for (const k of ['type', 'nullable', 'desc']) {
                        if (cd.touched[k]) continue;
                        if (row) {
                          cd[k] = k === 'type' ? row.type || 'string' : k === 'nullable' ? Boolean(row.nullable) : row.desc || '';
                          cd.auto[k] = true;
                        } else if (cd.auto[k]) {
                          cd[k] = freshColDraft()[k];
                          delete cd.auto[k];
                        }
                      }
                    }
                    renderInspector();
                  },
                },
                linkedEntities.map((e) => h('option', { value: e.id, selected: e.id === cd.entityId }, `${e.id} (${e.table})`)),
              ),
              h('input', {
                style: 'flex:1;min-width:100px',
                placeholder: '컬럼명(예: reading_time)',
                'aria-label': '컬럼명',
                'data-fk': 'cd-name',
                value: cd.name,
                oninput: (e) => {
                  cd.name = e.target.value;
                  refillColumn();
                  syncColForm();
                },
              }),
              h(
                'select',
                { value: cd.type, 'aria-label': '컬럼 타입', 'data-fk': 'cd-type', onchange: (e) => ((cd.type = e.target.value), touchField(cd, 'type')) },
                withCurrent(['string', 'integer', 'bigint', 'numeric', 'boolean', 'uuid', 'date', 'timestamptz', 'jsonb'], cd.type).map((t) => h('option', { value: t, selected: t === cd.type }, t)),
              ),
            ),
            h(
              'div',
              { class: 'row' },
              h('input', {
                style: 'flex:1',
                placeholder: '컬럼 설명',
                'aria-label': '컬럼 설명',
                'data-fk': 'cd-desc',
                value: cd.desc,
                oninput: (e) => ((cd.desc = e.target.value), touchField(cd, 'desc')),
              }),
              h(
                'label',
                { class: 'check' },
                h('input', { type: 'checkbox', checked: cd.nullable, 'data-fk': 'cd-nullable', onchange: (e) => ((cd.nullable = e.target.checked), touchField(cd, 'nullable')) }),
                'NULL 허용',
              ),
              h(
                'button',
                {
                  type: 'button',
                  class: 'tb mini primary',
                  disabled: B.editBusy,
                  'data-fk': 'cd-apply',
                  onclick: () => {
                    // 보이는 테이블이 아닌 곳에는 쓰지 않는다
                    if (!linkedEntities.some((e) => e.id === cd.entityId)) return toast('컬럼을 넣을 엔티티를 고르십시오');
                    // 보낼 동작은 머리·단추 글을 정한 것과 같은 판단으로 정한다(고치기 상태면 원래 이름을 prevKey 로)
                    const now = colIntent();
                    applyContractPatch(
                      {
                        op: 'upsert_column',
                        entityId: cd.entityId,
                        ...(now.prevKey ? { prevKey: now.prevKey } : {}),
                        // 입력 칸이 없는 표시(pk·unique·ref)는 보내지 않는다. 기존 컬럼이면 서버가 그 값을 그대로 둔다
                        payload: { name: cd.name, type: cd.type, nullable: cd.nullable, desc: cd.desc },
                      },
                      'column',
                    ).then((ok) => {
                      // 반영했으면 고치기를 끝내고 빈 칸으로(엔티티는 그대로). 그사이 다른 API 로 옮겨 다른 초안이 들어와 있으면 건드리지 않는다
                      if (!ok || B.colDraft !== cd) return;
                      B.colDraft = freshColDraft(cd.entityId);
                      renderInspector();
                    });
                  },
                },
                B.editBusy ? '검사·반영 중…' : COL_BUTTON[colNow.kind],
              ),
            ),
            formNoteLine('column', 'cd-note'),
          )
        : null,
      ruleIds.length
        ? h(
            'div',
            { class: 'card' },
            h('div', { class: 'sec' }, '적용 업무 규칙'),
            ruleIds.map((rid) => {
              const r = S.ix?.rules.get(rid);
              if (!r) return null;
              const rt = { type: 'rule', id: r.id, label: r.name, context: r.text, screen: S.screenId ?? '', state: '' };
              return h(
                'div',
                { class: 'rule' },
                h('span', { class: 'chip' }, r.status),
                h('span', {}, h('span', { class: 'mono' }, `${r.id} `), h('strong', {}, r.name), h('div', {}, r.text)),
                isOpen() ? h('button', { type: 'button', class: 'tb mini', onclick: () => askComment(rt) }, '코멘트') : null,
              );
            }),
          )
        : null,
      B.bundle?.ddlSql
        ? h(
            'div',
            {},
            h(
              'div',
              { class: 'row' },
              h('span', { class: 'sec' }, '자동 생성 PostgreSQL DDL (schema.sql)'),
              h('span', { class: 'spacer' }),
              h('button', { type: 'button', class: 'tb mini', onclick: () => copyText(B.bundle.ddlSql, 'PostgreSQL DDL 을 복사했습니다') }, 'SQL 복사'),
            ),
            h('pre', { class: 'bx-code' }, B.bundle.ddlSql),
          )
        : null,
    ];
  };

  const renderAmendTab = (itf, linkedEntities, canEdit) => {
    const about = aboutApi(itf, linkedEntities);
    // 지시문과 근거에는 반영할 확정 세션의 확정본 코멘트만 쓴다(공유에서 뺀 코멘트는 늘 뺀다)
    const { ref, list: confirmed, excluded } = refComments(itf, linkedEntities);
    // 지금 세션이 확정 전(진행 중)이면 그 코멘트는 보이되 지시문·근거에 쓰지 않는다고 밝힌다
    const pendingSession = S.session?.status === 'open' && S.session.id !== ref?.id ? S.session : null;
    const pendingList = pendingSession ? comments().filter(about) : [];
    const promptText = buildAgentBackendPrompt(itf, linkedEntities, confirmed, {
      ref,
      excluded,
      pending: pendingList.length ? { id: pendingSession.id, count: pendingList.length } : null,
    });
    const curlCmd = curlCommand(itf);
    const candidates = sharedSessions();
    // 근거를 잡은 채 작업본으로 옮길 수 있는지(작업본이 보이는 프로젝트이거나 이미 작업본)
    const canMove = B.bundle?.hasWork || S.versionId === 'work';
    const commentCard = (c, extra) =>
      h(
        'div',
        { class: 'card', 'data-fk': `amend-${extra.kind}-${c.id}` },
        h(
          'div',
          { class: 'row' },
          h('span', { class: 'mono' }, c.id),
          h('span', { class: 'chip' }, c.kind),
          c.speaker ? h('span', { class: 'meta' }, c.speaker) : null,
          c.internal ? h('span', { class: 'chip 내부' }, '내부') : null,
          extra.kind === 'pending' ? h('span', { class: 'chip 결정-필요' }, '확정 전') : null,
          h('span', { class: 'mono', style: 'color:#00ff88' }, c.target.id),
        ),
        h('p', { class: 'text' }, c.text),
        extra.basis ?? null,
      );
    // 근거 단추: 근거는 회의용 보기와 고객 원본에 나오므로 내부 메모·공유 제외 코멘트에는 내지 않는다(서버도 받지 않는다).
    // 세션은 고정 버전에 묶이고 편집은 작업본에서 하므로, 근거를 잡은 채 작업본으로 옮겨 간다.
    // 작업본이 보이지 않는 프로젝트(작업본 보이기가 꺼짐)에서는 옮길 수 없으므로 단추 대신 켜는 곳을 알린다
    const basisButton = (c) => {
      if (!B.bundle?.canEditWork || !basisOk(c)) return null;
      if (!canMove) return h('div', { class: 'meta', 'data-fk': `basis-hint-${c.id}` }, workHidden());
      return h(
        'div',
        { class: 'row' },
        h(
          'button',
          {
            type: 'button',
            class: 'tb mini primary',
            'data-fk': `basis-${c.id}`,
            onclick: async () => {
              takeBasis(ref, c);
              B.tab = c.target.type === 'entity' ? 'entities' : 'payload';
              if (S.versionId === 'work') {
                toast(`${c.id} 코멘트를 수정 근거로 잡았습니다. 계약을 고치면 근거가 함께 남습니다`);
                return renderInspector();
              }
              if (await openWork()) toast(`${c.id} 코멘트를 수정 근거로 잡았습니다. 작업본에서 계약을 고치면 근거가 함께 남습니다`);
              else B.activeBasis = null;
              renderInspector();
            },
          },
          '이 코멘트를 근거로 계약 편집',
        ),
      );
    };

    return [
      h(
        'div',
        { class: 'card' },
        h('div', { class: 'row' }, h('strong', {}, '에이전트 지시문')),
        h('p', { class: 'note' }, 'API 계약, DB 엔티티, 추적 태그와 선택한 세션의 확정 코멘트를 포함합니다.'),
        h(
          'div',
          { class: 'row' },
          h('span', { class: 'meta' }, '반영할 확정 세션'),
          h(
            'select',
            // 색은 인스펙터의 모든 펼침 목록과 같은 규칙(shell.css '#backend-inspector select')을 쓰고, 남는 폭을 채운다(bx-grow)
            {
              class: 'bx-grow',
              value: B.refSessionId,
              'aria-label': '반영할 확정 세션',
              'data-fk': 'ref-session',
              onchange: (e) => pickRefSession(e.target.value),
            },
            h('option', { value: '' }, candidates.length ? '고르지 않음(계약만)' : '확정한 세션 없음'),
            ...candidates.map((s) => h('option', { value: s.id }, `${s.id} · ${s.title} · 기준 ${s.versionId} · 코멘트 ${s.count ?? 0}건`)),
          ),
          B.refLoading ? h('span', { class: 'meta' }, '불러오는 중…') : null,
        ),
        S.versionId !== 'work' && B.bundle?.hasWork
          ? h('div', { class: 'meta', 'data-fk': 'amend-work-hint' }, `${S.versionId} 계약 기준입니다. 작업본을 열어도 세션은 유지됩니다.`)
          : null,
        h(
          'div',
          { class: 'row' },
          h(
            'button',
            {
              type: 'button',
              class: 'tb mini primary',
              'data-fk': 'copy-prompt',
              onclick: () => {
                // 그린 뒤에 반영할 확정 세션이 폐기·공유 취소되었으면 옛 지시문을 복사하지 않고 다시 그린다(refSession 이 고르기를 풀고 알린다)
                if ((refSession()?.id ?? '') !== (ref?.id ?? '')) return renderInspector();
                copyText(promptText, '백엔드 수정 지시문을 복사했습니다 · 다음: 코드 에이전트에 붙여 넣으십시오');
              },
            },
            icon('copy'), '지시문 복사',
          ),
          B.bundle?.openapiYaml
            ? h('button', { type: 'button', class: 'tb mini', onclick: () => copyText(B.bundle.openapiYaml, 'OpenAPI 3.1 YAML 을 복사했습니다') }, 'OpenAPI YAML 복사')
            : null,
          h('button', { type: 'button', class: 'tb mini', 'data-fk': 'copy-curl', title: '실행 탭의 주소·경로값·쿼리·인증·본문으로 채운 명령', onclick: () => copyText(curlCmd, 'cURL 명령을 복사했습니다') }, 'cURL 복사'),
        ),
        // 복사한 뒤 할 일(UX-54): 이 API 만 고치면 코드 에이전트에 붙여 넣고, 확정 세션 전체를 설계에 반영하는 기본 길은 [설계 작업]이다.
        // 앱 안(끼워 넣기)에서는 옆의 [설계 작업으로]가 반영할 확정 세션을 앱에 넘긴다(앱이 그 세션을 맡기고 [설계 작업]을 연다). 브라우저에서는 안내만 한다
        h(
          'div',
          { class: 'row', 'data-fk': 'copy-next-row' },
          h(
            'span',
            { class: 'meta', 'data-fk': 'copy-next' },
            `지시문은 코드 에이전트에 붙여 넣어 사용합니다. ${ref ? `이 세션(${ref.id})` : '확정 세션'} 전체는 ${EMBED ? '' : '데스크톱 앱의 '}[설계 작업]에서 맡기십시오.`,
          ),
          EMBED
            ? h(
                'button',
                {
                  type: 'button',
                  class: 'tb mini',
                  'data-fk': 'to-work-session',
                  disabled: !ref,
                  title: ref ? `${ref.id} 세션을 [설계 작업]에서 에이전트에게 맡깁니다` : '위에서 반영할 확정 세션을 고르면 그 세션을 [설계 작업]으로 넘깁니다',
                  onclick: () => {
                    if (!ref) return;
                    // 그사이 폐기·공유 취소된 세션은 넘기지 않는다(고르기를 풀고 다시 그린다)
                    if (refSession()?.id !== ref.id) return renderInspector();
                    tell({ type: 'open-work', session: ref.id });
                    toast(`${ref.id} 세션을 [설계 작업]으로 넘깁니다`);
                  },
                },
                '설계 작업으로',
              )
            : null,
        ),
        EMBED && !ref ? h('div', { class: 'meta', 'data-fk': 'to-work-hint' }, '반영할 확정 세션을 고르면 설계 작업으로 보낼 수 있습니다.') : null,
      ),
      h('div', { class: 'sec' }, ref ? `반영할 확정 코멘트 (${ref.id} · 기준 ${ref.versionId} · ${confirmed.length}건)` : '반영할 확정 코멘트'),
      ...(ref
        ? confirmed.length
          ? confirmed.map((c) => commentCard(c, { kind: 'ref', basis: basisButton(c) }))
          : [h('div', { class: 'card empty' }, '이 확정 세션에는 이 API·데이터에 단 코멘트가 없습니다.')]
        : [
            h(
              'div',
              { class: 'card empty', 'data-fk': 'ref-none' },
              candidates.length
                ? '세션을 선택하면 확정 코멘트가 표시됩니다.'
                : '세션을 확정해 공유하면 코멘트를 반영할 수 있습니다.',
            ),
          ]),
      excluded ? h('div', { class: 'meta', 'data-fk': 'ref-excluded' }, `공유에서 뺀 코멘트 ${excluded}건은 넣지 않았습니다`) : null,
      ...(pendingSession
        ? [
            h('div', { class: 'sec' }, `지금 세션 ${pendingSession.id} 코멘트 (확정 전 · ${pendingList.length}건)`),
            h('div', { class: 'meta', 'data-fk': 'pending-note' }, '확정 전 코멘트는 지시문과 계약 근거에 쓰지 않습니다. 세션을 확정해 공유한 뒤 반영할 확정 세션으로 고르십시오.'),
            ...pendingList.map((c) => commentCard(c, { kind: 'pending' })),
          ]
        : []),
      h('div', { class: 'sec' }, '지시문 미리보기'),
      h('pre', { class: 'bx-code', 'data-fk': 'prompt-preview' }, promptText),
    ];
  };

  // ---- 9. 전체 백엔드 인스펙터 렌더링 -------------------------------------------
  // 보이지 않는 쪽은 Tab·화면 읽기에서 뺀다: 백엔드 모드가 아니면 너비 0으로 접힌 인스펙터를, 넓게 보면 가려진 화면 쪽을
  const syncInert = () => {
    const on = S.mode === 'backend';
    const host = $('backend-inspector');
    if (host) {
      host.toggleAttribute('inert', !on);
      if (on) host.removeAttribute('aria-hidden');
      else host.setAttribute('aria-hidden', 'true');
    }
    $('stage-primary')?.toggleAttribute('inert', on && B.expanded);
  };

  // 다시 그리기 전에 초점이 있던 칸(data-fk)과 글자 선택, 본문·목록의 스크롤을 기억했다가 그린 뒤에 되돌린다
  // (코멘트 받아 오기·단추 누름으로 다시 그려도 쓰던 칸과 읽던 자리를 잃지 않게).
  // 본문 스크롤은 같은 API·같은 탭을 다시 그릴 때만 되돌린다(다른 API·탭은 맨 위에서 열어 머리 카드와 실행 단추가 보이게)
  const viewState = (host) => {
    const el = document.activeElement;
    const key = el && host.contains(el) ? el.getAttribute('data-fk') : null;
    let sel = null;
    try {
      if (key && typeof el.selectionStart === 'number') sel = [el.selectionStart, el.selectionEnd, el.selectionDirection];
    } catch {
      sel = null;
    }
    const scrollOf = (q) => host.querySelector(q)?.scrollTop ?? 0;
    // 지금 그려진 본문이 어느 API·탭인지(그릴 때 적어 둔 것. 고른 API·탭은 다시 그리기 전에 이미 바뀌어 있을 수 있다)
    return { key, sel, body: scrollOf(':scope > .bx-body'), strip: scrollOf(':scope > .bx-api-strip'), shown: host.dataset.shown ?? '' };
  };
  // `shown` 은 이번에 그리는 본문의 API·탭
  const restoreView = (host, st, shown) => {
    const body = host.querySelector(':scope > .bx-body');
    const strip = host.querySelector(':scope > .bx-api-strip');
    if (body && st.body && st.shown === shown) body.scrollTop = st.body;
    host.dataset.shown = shown;
    if (strip && st.strip) strip.scrollTop = st.strip;
    const active = strip?.querySelector('.is-active');
    if (active && (st.shown !== shown || st.key === 'search')) {
      const top = active.getBoundingClientRect().top - strip.getBoundingClientRect().top;
      if (top < 0 || top + active.offsetHeight > strip.clientHeight) strip.scrollTop += top;
    }
    if (!st.key) return;
    const el = host.querySelector(`[data-fk="${CSS.escape(st.key)}"]`);
    if (!el || el === document.activeElement) return;
    el.focus({ preventScroll: true });
    if (st.sel) {
      try {
        el.setSelectionRange(st.sel[0], st.sel[1], st.sel[2] ?? 'none');
      } catch {
        // 선택을 받지 않는 칸
      }
    }
  };
  // 계약·컬럼 표가 인스펙터 폭을 넘으면 먼저 설명 칸(글)의 최소 폭을 줄이고(96px → 88·80px, 설명이 읽히는 폭까지), 그래도 넘칠 때만 가장 긴 낱말이 든
  // 이름·타입 칸부터 하나씩 아무 데서나 끊게 한다(마지막 수단). 글은 어디서나 줄을 바꿔도 읽히지만 이름·타입(식별자)은 낱말 가운데서 끊으면
  // 다른 이름처럼 읽힌다('publis|hed_at'). 표가 들어가면 멈추고, 끊게 한 칸 가운데 되돌려도 표가 드는 칸은 나중에 끊은 것부터 되돌린 뒤
  // (끊을 필요가 없던 칸이 남지 않게), 표가 드는 데까지 설명 칸을 다시 넓힌다. 그래서 낱말이 칸에 들어가는 동안은 낱말 경계(빈칸·괄호 앞 포함)에서만
  // 줄이 바뀌고, 들어가지 않는 낱말이 든 칸만 끊긴다
  const DESC_FLOORS = [96, 88, 80];
  const fitTables = (host) => {
    for (const table of host.querySelectorAll('.bx-table')) {
      for (const td of table.querySelectorAll('td.bx-squeeze')) td.classList.remove('bx-squeeze');
      // 설명 칸(머리 칸 포함)의 최소 폭은 스타일시트의 값(shell.css 의 96px)으로 되돌린 뒤 잰다. 줄일 때는 칸마다 최소 폭을 덮어쓴다
      const descCells = [...table.querySelectorAll('.bx-desc')];
      for (const el of descCells) el.style.removeProperty('min-width');
      const box = table.parentElement;
      if (!box) continue;
      const cs = getComputedStyle(box);
      const room = box.clientWidth - parseFloat(cs.paddingLeft || '0') - parseFloat(cs.paddingRight || '0');
      // 접히는 중(백엔드 모드로 들어가며 폭이 자라는 중)에는 재지 않는다. 다 펴지면 크기 바뀜을 보고 다시 잰다
      if (room < 200) continue;
      const fits = () => table.getBoundingClientRect().width <= room + 0.5;
      if (fits()) continue;
      const floor = (px) => {
        for (const el of descCells) el.style.minWidth = `${px}px`;
      };
      const hasDesc = descCells.length > 0;
      if (hasDesc) {
        for (const px of DESC_FLOORS.slice(1)) {
          floor(px);
          if (fits()) break;
        }
        if (fits()) continue;
      }
      const cells = [...table.querySelectorAll('td[data-longest]')].sort((a, b) => Number(b.dataset.longest) - Number(a.dataset.longest));
      const squeezed = [];
      for (const td of cells) {
        if (fits()) break;
        if (Number(td.dataset.longest) < 2) break;
        td.classList.add('bx-squeeze');
        squeezed.push(td);
      }
      if (!fits()) continue;
      for (const td of squeezed.slice(0, -1).reverse()) {
        td.classList.remove('bx-squeeze');
        if (!fits()) td.classList.add('bx-squeeze');
      }
      // 넓은 폭부터 다시 넓혀 본다(96 → 88). 하나도 들지 않으면 가장 좁은 폭(80)으로 둔다
      const widened = (px) => {
        floor(px);
        return fits();
      };
      if (hasDesc && !DESC_FLOORS.slice(0, -1).some(widened)) floor(DESC_FLOORS.at(-1));
    }
  };
  let fitTimer = 0;
  let fitWidth = 0;
  const inspectorHost = $('backend-inspector');
  if (inspectorHost && typeof ResizeObserver === 'function') {
    new ResizeObserver(() => {
      const w = Math.round(inspectorHost.getBoundingClientRect().width);
      if (w === fitWidth) return;
      fitWidth = w;
      clearTimeout(fitTimer);
      fitTimer = setTimeout(() => fitTables(inspectorHost), 90);
    }).observe(inspectorHost);
  }

  // 인스펙터의 글 쓰는 칸에 초점이 있는지
  const typingInInspector = () => {
    const el = document.activeElement;
    return Boolean(el && $('backend-inspector')?.contains(el) && el.matches('input:not([type=checkbox]):not([type=radio]), textarea'));
  };
  // 글을 쓰는 동안 미뤄 둔 다시 그리기는 초점이 글 칸을 떠나면 한다.
  // 단추를 누르는 중(누름과 뗌 사이)에는 그리지 않는다. 그 사이에 단추가 새로 그려지면 클릭이 사라진다
  let pointerHeld = false;
  const flushPending = () => {
    if (!B.renderPending || pointerHeld || typingInInspector()) return;
    B.renderPending = false;
    renderInspector();
  };
  window.addEventListener('pointerdown', () => (pointerHeld = true), true);
  for (const type of ['pointerup', 'pointercancel']) {
    window.addEventListener(
      type,
      () => {
        pointerHeld = false;
        // 클릭 처리(뗌 다음에 온다)가 끝난 뒤에 그린다
        if (B.renderPending) setTimeout(flushPending, 0);
      },
      true,
    );
  }
  $('backend-inspector')?.addEventListener('focusout', () => setTimeout(flushPending, 0));

  // 아직 연 버전이 없을 때의 안내. 가운데 안내와 같은 글(shell.js emptyNotice: 검토 기록을 읽지 못한 까닭, 볼 버전을 열지 못한 까닭과 고를 곳,
  // 앱 안에서 아직 고르지 않은 버전, 버전을 만드는 곳, 고객에게는 담당자가 공유하면 볼 수 있다는 안내)을 보이고,
  // 읽거나 열지 못했으면 [다시 시도]로 처음 열 때와 같이 다시 연다
  const noVersionCard = () => {
    const { title, lines, failed } = emptyNotice();
    return h(
      'div',
      { class: 'card empty', 'data-fk': 'bundle-none', role: failed ? 'alert' : null },
      h('strong', {}, title),
      ...lines.map((t) => h('p', {}, t)),
      failed
        ? h(
            'div',
            { class: 'row' },
            h('button', { type: 'button', class: 'tb mini primary', 'data-fk': 'bundle-none-retry', disabled: B.reopening, onclick: () => reopen() }, B.reopening ? '다시 받는 중…' : '다시 시도'),
          )
        : null,
    );
  };
  // [다시 시도]: 처음 띄울 때와 같이 검토 기록을 다시 받아 볼 버전을 연다(shell.js retryOpen → openReview. 다시 여는 중이면 그 열기를 기다린다).
  // 받는 동안 단추를 막고, 끝나면 지금 상태로 다시 그린다
  const reopen = async () => {
    if (B.reopening) return;
    B.reopening = true;
    renderInspector();
    try {
      await retryOpen();
    } finally {
      B.reopening = false;
      renderInspector();
    }
  };

  // 인스펙터를 다시 그린 뒤에는 마우스 아래·초점에 있는 카드로 강조를 다시 맞춘다(옛 카드의 mouseleave 는 오지 않는다)
  const renderInspector = (opts) => {
    B.redrawing = true;
    try {
      drawInspector(opts);
    } finally {
      B.redrawing = false;
    }
    syncHover(true);
  };
  const drawInspector = ({ keepToolbar = false } = {}) => {
    const host = $('backend-inspector');
    if (!host) return;
    if (S.mode !== 'backend') return;
    B.renderPending = false;
    const view = viewState(host);

    $('stage-split')?.classList.toggle('is-expanded', B.expanded);
    syncInert();

    // 아직 연 버전이 없다(설계 버전이 없거나, 검토 기록을 읽지 못했거나, 버전을 열지 못함): 받을 번들이 없으므로 불러오는 중 대신 빈 상태를 보인다(ensureBundle 도 받지 않는다)
    if (!S.versionId) {
      syncHint(false);
      host.dataset.shown = '';
      return host.replaceChildren(
        h('div', { class: 'bx-head' }, h('span', { class: 'bx-title' }, '백엔드 API')),
        h('div', { class: 'bx-body' }, noVersionCard()),
      );
    }

    // 지금 버전·보기의 번들이 아니면(받는 중, 받지 못함) 번들에서 온 내용을 그리지 않는다. 앞 번들의 권한·DDL·예시를 쓰지 않고,
    // 고른 탭·실행 방식도 그대로 둔다(새 번들이 오면 그것으로 판단한다). 받지 못했으면 까닭과 [다시 시도]를 보인다.
    // 앞서 그린 본문의 API·탭과 읽던 자리(스크롤)는 기억해 두었다가, 새 번들로 같은 API·탭을 그리면 그 자리로 되돌린다(place)
    if (!bundleFresh()) {
      syncHint(false);
      if (view.shown) B.heldView = { shown: view.shown, body: view.body, strip: view.strip };
      host.dataset.shown = '';
      const failed = !B.loading && B.bundleError?.key === bundleKey() ? B.bundleError.message : '';
      return host.replaceChildren(
        h('div', { class: 'bx-head' }, h('span', { class: 'bx-title' }, failed ? '백엔드 API · 불러오지 못함' : '백엔드 API · 불러오는 중')),
        h(
          'div',
          { class: 'bx-body' },
          failed
            ? h(
                'div',
                { class: 'card empty', role: 'alert', 'data-fk': 'bundle-error' },
                h('p', {}, `백엔드 API 계약 및 데이터 스키마를 불러오지 못했습니다: ${failed}`),
                h('div', { class: 'row' }, h('button', { type: 'button', class: 'tb mini primary', 'data-fk': 'bundle-retry', onclick: () => ensureBundle(true) }, '다시 시도')),
              )
            : h('div', { class: 'card empty', 'data-fk': 'bundle-loading' }, '백엔드 API 계약 및 데이터 스키마를 불러오는 중입니다…'),
        ),
      );
    }

    // 실행 결과·입력값은 받은 버전·보기에서만 둔다. 지금 세션이 확정 세션이면 반영할 세션으로 잡는다
    syncRunKey();
    captureRefSession();
    autoSelectInterface();
    const allIfs = S.model?.interfaces ?? [];
    const sb = screenBinding();
    const screenIfCount = linkedInterfaceIds().size;
    const vis = visibleInterfaces();
    const itf = vis.find((i) => i.id === B.selectedIf);
    const samp = itf ? B.bundle?.samples?.[itf.id] : null;
    const entIds = itf ? B.bundle?.interfaceEntities?.[itf.id] ?? [] : [];
    const allEntities = S.model?.entities ?? [];
    const linkedEntities = entIds.map((eid) => allEntities.find((e) => e.id === eid)).filter(Boolean);
    // 계약 편집·실호출·지시문은 내부용 보기의 설계 작업자에게만(회의용 보기와 고객에게는 작업 방식·도구 이름을 보이지 않는다)
    const tool = designer();
    const canEdit = tool && Boolean(B.bundle?.canEditWork) && S.versionId === 'work';
    syncHint(tool);

    const head = h(
      'div',
      { class: 'bx-head' },
      h('span', {
        class: 'bx-title',
        title: B.bundle.coverage ? `API ${B.bundle.coverage.interfacesTotal} · 엔티티 ${B.bundle.coverage.entitiesTotal}` : null,
      }, tool ? 'API X-Ray' : '백엔드 API'),
      h('span', { class: 'chip' }, tool ? `${S.versionId}${canEdit ? ' · 계약 편집 가능' : ''}` : S.versionId === 'work' ? '작업본' : S.versionId),
      h('span', { class: 'spacer' }),
      tool && S.versionId !== 'work' && B.bundle?.hasWork
        ? h('button', { type: 'button', class: 'tb mini primary', 'data-fk': 'head-work', onclick: () => openWork() }, B.bundle.canEditWork ? '작업본 편집' : '작업본 열기')
        : null,
      iconButton(B.expanded ? 'split' : 'expand', B.expanded ? '시연 화면과 함께 보기' : 'API 패널 넓히기', {
        'data-fk': 'head-expand',
        'aria-pressed': String(B.expanded),
        onclick: () => {
          B.expanded = !B.expanded;
          renderInspector();
          setTimeout(() => ctx.fit?.(), 50);
        },
      }),
    );

    const toolbar = h(
      'div',
      { class: 'bx-toolbar' },
      screenIfCount
        ? h(
            'div',
            { class: 'seg small', role: 'group', 'aria-label': 'API 범위' },
            [['screen', `${S.stepId ? '이 단계' : '이 화면'} API (${screenIfCount})`], ['all', `전체 API (${allIfs.length})`]].map(([scope, label]) =>
              h('button', {
                type: 'button',
                'aria-pressed': String(B.scope === scope),
                'data-fk': `scope-${scope}`,
                onclick: () => {
                  B.scope = scope;
                  renderInspector();
                },
              }, label),
            ),
          )
        : h('span', { class: 'meta' }, `전체 API (${allIfs.length})`),
      h('input', {
        type: 'search',
        class: 'bx-search',
        placeholder: 'API 검색',
        title: '메서드, 경로, 이름, ID 또는 서비스로 검색',
        'aria-label': 'API 검색',
        'data-fk': 'search',
        value: B.query,
        // 검색 칸은 그대로 두고 아래(목록·본문)만 다시 그린다. 칸을 새로 만들면 초점과 한글 조합이 끊겨 다음 글자가 단축키로 간다
        oninput: (e) => {
          B.query = e.target.value;
          renderInspector({ keepToolbar: true });
        },
      }),
    );

    const apiStrip = h(
      'div',
      { class: 'bx-api-strip' },
      ...(vis.length
        ? vis.map((item) => {
            const isOnLoad = sb?.onLoadInterface === item.id;
            const boundEls = (sb?.elements ?? []).filter((e) => e.interfaceId === item.id);
            const cCnt = interfaceCountComments(item.id);
            const permRow = (B.bundle?.permissions ?? []).find((p) => p.interfaceId === item.id);
            // 카드에 마우스를 올리거나 키보드 초점을 두면 시연 화면에 그 API 의 호출·데이터 영역을 보인다.
            // 마우스 자리와 초점은 인스펙터 전체에서 듣는다(syncHover: 카드를 새로 그려도 남은 강조가 없게)
            return h(
              'div',
              {
                class: `bx-api-card${B.selectedIf === item.id ? ' is-active' : ''}`,
                'data-if': item.id,
              },
              // 키보드로도 API를 고를 수 있게 한다. 코멘트는 선택한 API에 한 번만 노출한다.
              h(
                'button',
                {
                  type: 'button',
                  class: 'bx-api-pick',
                  'aria-pressed': String(B.selectedIf === item.id),
                  'data-fk': `api-${item.id}`,
                  onclick: () => pickInterface(item.id, false),
                },
                h('span', { class: `m-badge ${item.method.toUpperCase()}` }, item.method.toUpperCase()),
                h(
                  'span',
                  { class: 'bx-api-info' },
                  h('span', { class: 'bx-path', title: item.path }, item.path),
                  h(
                    'span',
                    { class: 'bx-sub' },
                    h('span', {}, item.name),
                    isOnLoad ? h('span', { class: 'chip 합의' }, tool ? 'onLoad' : '화면 진입') : null,
                    boundEls.length ? h('span', { class: 'chip' }, boundEls.map((e) => e.elementLabel).join(', ')) : null,
                    permRow?.access ? h('span', { class: 'bx-access' }, icon('lock'), permRow.access) : null,
                    // 기존 API 대응 표시는 내부용 보기에서만 둔다(화면 항목·호출 흐름 카드와 같은 규칙. 회의용 보기와 고객 화면에는 AS-IS 표시가 없다).
                    // 마우스를 올리면 기존 API 와 코드 위치를 보인다
                    S.view === 'internal' && item.asIs
                      ? h('span', { class: 'chip as-is', 'data-fk': `api-as-is-${item.id}`, title: asIsSummary(item.asIs) || '기존 API 대응' }, 'AS-IS')
                      : null,
                  ),
                ),
              ),
              cCnt ? h('span', { class: 'count', title: `코멘트 ${cCnt}건` }, String(cCnt)) : null,
            );
          })
        : []),
    );

    // 코드 에이전트 지시문·명세 내보내기 탭은 내부용 보기의 설계 작업자에게만 보인다(회의 화면에 작업 방식·도구 이름을 두지 않음).
    // 그 탭이 없는 보기에서는 '페이로드 · 필드'를 그리되 고른 탭(B.tab)은 그대로 둔다(내부용 보기로 돌아오면 고른 탭 그대로)
    const canUseAgent = tool;
    const tab = B.tab === 'amend' && !canUseAgent ? 'payload' : B.tab;

    // 같은 열쇠의 번들을 다시 받다 못 받았으면(계약 반영 뒤, 10초 받아 오기) 그려 둔 번들은 두고 머리 아래에 알린다.
    // 예시 응답·권한·화면 연결이 반영 전 내용일 수 있다는 것과 [다시 시도]
    const staleNote =
      B.bundleError?.key === bundleKey()
        ? h(
            'div',
            { class: 'row', role: 'alert', 'data-fk': 'bundle-stale', style: 'flex-shrink:0;padding:6px 12px;border-bottom:1px solid var(--line-2);flex-wrap:nowrap' },
            h('span', { class: 'bx-form-note', style: 'flex:1' }, `최신 내용을 받지 못함: ${B.bundleError.message}`),
            h('button', { type: 'button', class: 'tb mini', 'data-fk': 'bundle-stale-retry', onclick: () => ensureBundle(true) }, '다시 시도'),
          )
        : null;

    // 검색 칸을 칠 때는 툴바(검색 칸)를 그대로 두고 나머지만 바꾼다(칸을 옮기면 초점과 한글 조합이 끊긴다)
    const place = (...parts) => {
      const oldToolbar = keepToolbar ? host.querySelector(':scope > .bx-toolbar') : null;
      if (oldToolbar) {
        for (const child of [...host.children]) if (child !== oldToolbar) child.remove();
        oldToolbar.before(head, ...(staleNote ? [staleNote] : []));
        oldToolbar.after(...parts);
      } else {
        host.replaceChildren(head, ...(staleNote ? [staleNote] : []), toolbar, ...parts);
      }
      // 불러오는 중 화면 다음에 처음 그리면, 그 화면 앞에 그렸던 본문의 API·탭과 읽던 자리로 되돌린다(같은 API·탭일 때만)
      const held = !view.shown && B.heldView ? { ...view, ...B.heldView } : view;
      B.heldView = null;
      restoreView(host, held, `${B.selectedIf ?? ''}|${tab}`);
      fitTables(host);
    };

    if (!itf) {
      place(explainSlot, h('div', { class: 'bx-body' },
        h('p', { class: 'meta', role: 'status', 'data-fk': 'no-api' },
          allIfs.length ? '검색 결과가 없습니다. 다른 검색어를 입력하세요.' : '이 버전에 등록된 API가 없습니다.',
        ),
      ));
      return;
    }

    const tabs = h(
      'div',
      { class: 'bx-tabs', role: 'group', 'aria-label': 'API 상세' },
      [
        ['payload', '페이로드', '요청과 응답, 필드와 오류'],
        ['runner', tool ? '실행' : '응답 확인', tool ? '실행 · Drift 검증' : '계약 예시로 응답 확인'],
        ['entities', '데이터', `연결된 엔티티 ${linkedEntities.length}개와 동작 조건`],
        canUseAgent ? ['amend', '코멘트 · 에이전트', '확정 코멘트와 에이전트 지시문'] : null,
      ]
        .filter(Boolean)
        .map(([id, label, title]) =>
          h(
            'button',
            {
              type: 'button',
              title,
              'aria-pressed': String(tab === id),
              'data-fk': `tab-${id}`,
              onclick: () => {
                B.tab = id;
                renderInspector();
              },
            },
            label,
          ),
        ),
    );

    const bodyParts =
      tab === 'runner'
        ? renderRunnerTab(itf, canEdit, samp)
        : tab === 'entities'
          ? renderEntitiesTab(itf, linkedEntities, canEdit)
          : tab === 'amend'
            ? renderAmendTab(itf, linkedEntities, canEdit)
            : renderPayloadTab(itf, samp, canEdit);

    const body = h(
      'div',
      { class: 'bx-body' },
      h(
        'div',
        { class: 'row bx-context' },
        h('span', { class: 'mono', 'data-fk': 'api-id' }, itf.id),
        h('span', { class: 'meta' }, [itf.service, itf.function].filter(Boolean).join(' · ')),
        h('span', { class: 'spacer' }),
        isOpen()
          ? h('button', { type: 'button', class: 'tb mini', 'data-fk': 'api-comment', onclick: () => askComment(targetForInterface(itf)) }, icon('comment'), '이 API 코멘트')
          : null,
      ),
      ...bodyParts.filter(Boolean),
    );

    place(apiStrip, explainSlot, tabs, body);
    // [작업본에서 계약에 반영]으로 작업본에 왔으면 같은 요청을 작업본 계약으로 다시 보낸다(1-클릭 등록·이름 바꾸기 단추가 작업본에서 나오게)
    // 작업본 번들로 처음 그릴 때 한 번만 본다(그 사이 다른 API 로 바뀌었으면 다시 보내지 않는다)
    if (B.rerunIf && tool && S.versionId === 'work') {
      const again = B.rerunIf === itf.id && !B.simBusy;
      B.rerunIf = null;
      if (again) setTimeout(() => executeSimulation(itf), 0);
    }
  };

  // ---- 10. 외부 연결 API -------------------------------------------------------
  return {
    onModeChanged(prevMode, nextMode) {
      const entering = nextMode === 'backend' && prevMode !== 'backend';
      const exiting = prevMode === 'backend' && nextMode !== 'backend';
      document.documentElement.classList.toggle('is-backend', nextMode === 'backend');
      syncIframeXray();
      if (entering || exiting) animateTransition(entering);
      if (nextMode === 'backend') {
        ensureBundle(false);
        renderInspector();
      } else {
        B.expanded = false;
        $('stage-split')?.classList.remove('is-expanded');
        // 백엔드 모드를 떠나면 마우스·초점 강조를 잊고 X-Ray 층을 숨기며 비운다
        B.pointer = null;
        B.hoverVia = '';
        syncHover(true);
      }
      syncInert();
      setTimeout(() => ctx.fit?.(), 60);
      setTimeout(() => ctx.fit?.(), 460);
    },
    onFrameLoaded() {
      syncIframeXray();
      forgetSights();
      // 시연 화면을 굴리면 상자가 바로 따라간다(새 문서마다 단다)
      frameDoc()?.addEventListener('scroll', followFrameScroll, { capture: true, passive: true });
      B.lastXraySig = '';
      layoutXray();
      if (S.mode === 'backend') renderInspector();
    },
    onModelOrScreenChanged(forceBundle = false) {
      B.lastXraySig = '';
      if (S.mode === 'backend') {
        ensureBundle(forceBundle);
        renderInspector();
      }
    },
    // 받아 둔 번들의 받은 표시를 지운다(백엔드 모드가 아닐 때). 보던 버전이 목록에서 빠져 다른 버전으로 옮길 때 부른다:
    // 받아 둔 번들은 작업본이 보이던 때의 것이라(작업본 여부·[작업본 편집]) 다음에 백엔드 모드에 들어올 때 새로 받게 한다.
    // 백엔드 모드면 버전을 옮기며(selectVersion) 새 버전의 번들을 받는다
    forgetBundle() {
      if (S.mode !== 'backend') B.loadedKey = '';
    },
    // 아직 연 버전이 없어 가운데 안내(shell.js renderEmpty)를 다시 그렸을 때 부른다. 인스펙터의 빈 상태 안내도 같은 글로 맞춘다
    // (버전을 열지 못한 까닭이 바뀌거나 이미 풀린 읽기 실패 안내가 남지 않게)
    onEmptyShown() {
      if (!S.versionId && S.mode === 'backend') renderInspector();
    },
    // 10초 받아 오기마다 부른다. 버전 목록이 바뀌었거나(작업본 보이기를 켜고 끔, 새 버전), 내부용 보기의 번들이 말하는 작업본 여부가
    // 버전 목록(작업본이 있는지)과 어긋나면 번들을 다시 받는다(작업본 여부·근거 단추·안내가 새 설정을 따르게).
    // 지금 열쇠로 다시 받다 못 받았으면(보던 작업본이 보이지 않게 되어 404 등) 어긋남만으로는 다시 받지 않는다(받아 오기마다
    // 실패를 되풀이하지 않게. 까닭과 [다시 시도]는 머리 아래에 보인다). 백엔드 모드가 아니면 다음에 들어올 때 받도록 받은 표시만 지운다
    onVersionsPolled(changed) {
      // 받아 온 세션 목록에서 반영할 확정 세션이 폐기·공유 취소되었으면 고르기를 풀고 다시 그린다(옛 사본으로 그린 지시문·근거가 남지 않게)
      if (checkRefSession() && S.mode === 'backend') redrawSoon();
      // 아직 연 버전이 없으면(버전이 없던 프로젝트, 읽거나 열지 못함) 빈 상태 안내만 다시 그린다. 버전이 생기면 여는 것은 shell.js 받아 오기가 한다
      // (처음 열 때와 같은 규칙과 세션 고르기로. 여기서 따로 고르면 두 번 고르게 된다). 앱 안(끼워 넣기)에서는 ready 를 알린 뒤에는 앱이 고른다
      if (!S.versionId) {
        if (S.mode === 'backend') renderInspector();
        return;
      }
      const workListed = S.versions.some((v) => v.work);
      const failedHere = B.bundleError?.key === bundleKey();
      const stale = !failedHere && bundleFresh() && S.view === 'internal' && Boolean(B.bundle.hasWork) !== workListed;
      if (!changed && !stale) return;
      if (S.mode === 'backend') ensureBundle(true);
      else B.loadedKey = '';
    },
    onCommentsChanged() {
      B.lastXraySig = '';
      // 지금 세션이 바뀌었으면(다른 사람이 폐기·공유 취소) 반영할 확정 세션 고르기를 풀어 둔다(다시 그리면 지시문·근거에 쓰지 않는다)
      checkRefSession();
      if (S.mode !== 'backend') return;
      // 인스펙터 칸에 글을 쓰는 중이거나 단추를 누르는 중(누름과 뗌 사이)이면(다른 사람 코멘트 받아 오기 등) 다시 그리기를 미룬다.
      // 누르는 중에 그리면 눌린 단추가 새 요소로 바뀌어 클릭이 사라진다
      if (typingInInspector() || pointerHeld) {
        B.renderPending = true;
        return;
      }
      renderInspector();
    },
    // 코멘트 대상(API·필드·데이터 모델)을 인스펙터에서 보인다. 백엔드 API 모드에서만 받고(모드를 바꾸지 않는다), 아니면 false
    onFocusTarget(target) {
      if (!target || S.mode !== 'backend') return false;
      if (!['interface', 'api-field', 'entity'].includes(target.type)) return false;
      const iid =
        target.type === 'interface'
          ? target.id
          : target.type === 'api-field'
            ? target.id.split(':')[0]
            : (S.model?.interfaces ?? []).find((i) => (B.bundle?.interfaceEntities?.[i.id] ?? i.entities ?? []).includes(target.id.split('.')[0]))?.id ?? null;
      if (iid && S.ix?.interfaces.has(iid)) {
        // 지금 목록(이 화면 API, 검색)에 없는 API 면 전체 API 로 넓힌다(그대로 두면 목록의 첫 API 로 바뀐다).
        // 번들을 받는 중이면 이 화면에 묶였는지 알 수 없으므로 넓혀 둔다(번들이 온 뒤 다른 API 로 바뀌지 않게)
        if (!bundleFresh() || !visibleInterfaces().some((i) => i.id === iid)) {
          B.scope = 'all';
          B.query = '';
        }
        selectInterface(iid);
        B.tab = target.type === 'entity' ? 'entities' : 'payload';
      }
      // 앱(데스크톱)의 확정 세션 코멘트 카드에서 [근거로 계약 편집]: 그 코멘트를 근거로 잡고 작업본에서 고치게 한다.
      // 앱이 보낸 번호는 모양만 본다(확정 세션·공유 대상인지는 반영할 때 서버가 세션 기록으로 다시 본다)
      const raw = target.basis;
      if (raw && typeof raw === 'object' && /^S-[A-Za-z0-9-]{1,40}$/.test(String(raw.session ?? '')) && /^C-\d{1,6}$/.test(String(raw.comment ?? ''))) {
        B.activeBasis = {
          session: String(raw.session),
          comment: String(raw.comment),
          speaker: clipChars(raw.speaker, 10),
          text: clipChars(raw.text, 160),
          version: clipChars(raw.version, 40),
        };
        if (S.versionId === 'work') toast(`${raw.comment} 코멘트를 수정 근거로 잡았습니다. 계약을 고치면 근거가 함께 남습니다`);
        else
          openWork().then((ok) => {
            if (!ok) B.activeBasis = null;
            renderInspector();
          });
      }
      renderInspector();
      return true;
    },
    handleFrameClick: onIframeClickInBackend,
    tickLayout: layoutXray,
    // 기기 아래에 남길 자리(화면 진입 단추와 설명 줄). shell.js fit 이 묻는다
    roomBelow: (stageW, splitW) => (B.roomUsed = roomBelow(explainPlace(stageW, splitW))),
  };
}
