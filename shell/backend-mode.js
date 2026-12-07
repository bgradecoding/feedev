// 매트릭스 백엔드 · API X-Ray 인스펙터 모듈.
// 화면 위 요소([data-rid])와 백엔드 API(IF-*), 입출력 계약(contract), DB 엔티티(ENT-*), 실시간 로컬 서버 호출을 하나로 잇는다.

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

// 오늘 날짜(이 컴퓨터 시각). 1-클릭 등록의 출처 메모에 쓴다
const today = () => {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
};

export function createBackendController(ctx) {
  const { $, h, api, S, toast, guard, isOpen, comments, countFor, frameDoc, findVisible, currentState, setState, setTarget, focusTarget, playAction, reloadModelAndRender, selectVersion, confirmBox, EMBED, tell } = ctx;

  const B = {
    bundle: null,
    loadedKey: '',
    loading: false,
    // 번들 요청 번호와 받는 중인 열쇠('버전|보기'). 늦게 온 앞 요청의 응답은 버린다
    bundleSeq: 0,
    loadingKey: '',
    // 지금 열쇠의 번들을 받지 못한 까닭({ key, message }). 옛 번들로 그리지 않고 까닭과 [다시 시도]를 보인다
    bundleError: null,
    scope: 'screen', // 'screen' | 'all'
    query: '',
    expanded: false,
    selectedIf: null,
    hoverIf: null,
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
    reqBodyText: '',
    reqBodyForIf: '',
    simBusy: false,
    simResult: null,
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
      ? "작업본이 보이지 않는 프로젝트입니다. 데스크톱 앱의 프로젝트 설정에서 \"작업본(design/)을 내부용 보기에 '작업본' 버전으로 보이기\"를 켜면 작업본에서 계약을 고칠 수 있습니다"
      : '작업본이 보이지 않는 프로젝트입니다. 프로젝트 관리자에게 작업본 보이기를 켜 달라고 요청하십시오';
  // 위쪽 안내문. 작업본 계약을 고친다는 말은 지금 그 일을 할 수 있을 때만(작업본이 있고 고칠 권한이 있을 때) 한다
  const HINT_VIEW = '백엔드 API 모드 · 화면 요소를 누르면 연동 API 를 열고, 필드·테이블을 눌러 코멘트를 남깁니다';
  const syncHint = (tool) => {
    const el = $('mode-hint');
    if (!el) return;
    const b = tool ? B.bundle : null;
    el.textContent = !b?.canEditWork
      ? HINT_VIEW
      : S.versionId === 'work'
        ? '백엔드 API 모드 · 화면 요소를 누르면 연동 API 를 열고, 필드·테이블에서 코멘트를 남기거나 작업본 계약을 고칩니다'
        : b.hasWork
          ? '백엔드 API 모드 · 화면 요소를 누르면 연동 API 를 열고, 필드·테이블에서 코멘트를 남기고, [작업본 편집]으로 작업본 계약을 고칩니다'
          : HINT_VIEW;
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
        html { transition: filter 0.38s ease, background-color 0.38s ease, color 0.3s ease; }
        html.rv-backend {
          --ink: #dcffe8;
          --muted: #82dba9;
          --line: #1a4f31;
          --bg: #05110a;
          --card: #081a10;
          --accent: #00d96f;
          --accent-ink: #02140a;
        }
        html.rv-backend body { background-color: #05110a !important; color: #dcffe8 !important; }
        html.rv-backend .topbar,
        html.rv-backend .appbar { background: #041009 !important; border-bottom-color: #18492d !important; }
        html.rv-backend .brand strong,
        html.rv-backend h1,
        html.rv-backend h2,
        html.rv-backend h3,
        html.rv-backend strong { color: #e2ffec !important; }
        html.rv-backend .brand span,
        html.rv-backend .muted { color: #7ed6a4 !important; }
        html.rv-backend .font-btn { background: #092013 !important; border-color: #1d5937 !important; color: #dcffe8 !important; }
        html.rv-backend .nav-link { background: #091d12 !important; color: #8be0af !important; border: 1px solid #164429 !important; }
        html.rv-backend .nav-link.is-active { background: #00d96f !important; color: #02140a !important; border-color: #00ff88 !important; }
        html.rv-backend .card,
        html.rv-backend .dialog,
        html.rv-backend .list,
        html.rv-backend .empty { background: #081a10 !important; border-color: #194d30 !important; color: #dcffe8 !important; }
        html.rv-backend .item-list li { background: #0b2316 !important; border-color: #1a4f31 !important; color: #dcffe8 !important; }
        html.rv-backend .badge { background: rgba(0, 230, 118, 0.14) !important; color: #6ee7b7 !important; border: 1px solid rgba(0, 230, 118, 0.32) !important; }
        html.rv-backend .search,
        html.rv-backend .input,
        html.rv-backend input,
        html.rv-backend select,
        html.rv-backend textarea { background: #04110a !important; border-color: #1d5937 !important; color: #dcffe8 !important; }
        html.rv-backend .btn { background: #00c965 !important; border-color: #00e676 !important; color: #02140a !important; }
        html.rv-backend .btn.secondary { background: #092013 !important; border-color: #00d96f !important; color: #6ee7b7 !important; }
        html.rv-backend [data-rid] {
          outline: 1.5px dashed rgba(0, 230, 118, 0.68) !important;
          outline-offset: 2px !important;
          cursor: pointer !important;
          transition: outline-color 0.18s ease, box-shadow 0.18s ease !important;
        }
        html.rv-backend [data-rid]:hover {
          outline: 2px solid #22d3ee !important;
          box-shadow: 0 0 0 4px rgba(34, 211, 238, 0.2) !important;
        }
      `;
      doc.head.append(st);
    }
    doc.documentElement.classList.toggle('rv-backend', S.mode === 'backend');
  };

  // 화면 배지·이 화면 API 는 지금 버전의 번들로만 그린다(받는 중에는 앞 버전의 묶음을 쓰지 않는다)
  const screenBinding = () => (bundleFresh() ? (B.bundle.screenBindings ?? []) : []).find((sb) => sb.screenId === S.screenId) ?? null;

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

  const layoutXray = () => {
    const layer = $('xray-layer');
    if (!layer) return;
    const active = S.mode === 'backend' && !S.docId && !S.stepId && Boolean(frameDoc()?.body);
    layer.hidden = !active;
    if (!active) {
      B.lastXraySig = '';
      return;
    }
    const fr = $('frame');
    const sb = screenBinding();
    const items = [];
    for (const eb of sb?.elements ?? []) {
      const el = findVisible(eb.elementId);
      if (!el) continue;
      const r = el.getBoundingClientRect();
      if (r.width < 4 || r.height < 4 || r.bottom < 0 || r.top > fr.clientHeight) continue;
      items.push({
        rid: eb.elementId,
        iid: eb.interfaceId,
        method: eb.method,
        path: eb.path,
        x: Math.round(r.left),
        y: Math.round(r.top),
        w: Math.round(r.width),
        h: Math.round(r.height),
      });
    }
    const activeIf = B.hoverIf || B.selectedIf;
    const sig = JSON.stringify([S.screenId, sb?.onLoadInterface, items, activeIf, S.scale, S.session?.comments?.length ?? 0]);
    if (sig === B.lastXraySig) return;
    B.lastXraySig = sig;

    const nodes = [];
    if (sb?.onLoadInterface && S.ix?.interfaces.has(sb.onLoadInterface)) {
      const itf = S.ix.interfaces.get(sb.onLoadInterface);
      const cCnt = interfaceCountComments(itf.id);
      nodes.push(
        h(
          'button',
          {
            type: 'button',
            class: `xray-onload${activeIf === itf.id ? ' is-active' : ''}`,
            style: `transform:scale(${1 / S.scale})`,
            title: `화면 진입 시 호출되는 API (${itf.id} · 누르면 오른쪽에서 자세히 보기)`,
            onclick: (ev) => (ev.stopPropagation(), pickInterface(itf.id, true)),
          },
          `${designer() ? '⚡ onLoad' : '화면 진입 시 호출'} · ${itf.method} ${itf.path}`,
          cCnt ? ` (${cCnt})` : '',
        ),
      );
    }

    for (const item of items) {
      const isHi = activeIf === item.iid;
      const cCnt = interfaceCountComments(item.iid);
      nodes.push(
        h(
          'div',
          {
            class: `xray-box${isHi ? ' is-active' : ''}`,
            style: `left:${item.x}px;top:${item.y}px;width:${item.w}px;height:${item.h}px`,
          },
          h(
            'button',
            {
              type: 'button',
              class: 'xray-pill',
              style: `transform:translateY(-100%) scale(${1 / S.scale})`,
              title: `${item.rid} → ${item.iid} ${item.method} ${item.path} (클릭: 데이터 보기, Shift+클릭: 코멘트)`,
              onclick: (ev) => {
                ev.stopPropagation();
                pickInterface(item.iid, true);
                if (ev.shiftKey) {
                  const itf = S.ix.interfaces.get(item.iid);
                  setTarget({
                    type: 'interface',
                    id: item.iid,
                    label: `${itf.method} ${itf.path}`,
                    context: `화면 항목 ${item.rid}`,
                    screen: S.screenId ?? '',
                    state: currentState(),
                  });
                }
              },
            },
            `${item.method} ${item.path}`,
            cCnt ? ` · 💬${cCnt}` : '',
          ),
        ),
      );
    }
    layer.replaceChildren(...nodes);
  };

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

  const visibleInterfaces = () => {
    if (!S.model) return [];
    const all = S.model.interfaces ?? [];
    let list = all;
    if (B.scope === 'screen' && !S.docId && !S.stepId) {
      const sb = screenBinding();
      const ids = new Set(sb?.interfaces ?? []);
      // 이 화면에 직접 묶인 API 가 하나도 없으면 자동으로 전체 API 를 보여 빈 화면을 방지한다
      if (ids.size > 0) list = all.filter((i) => ids.has(i.id));
    } else if (S.stepId) {
      const st = S.ix?.steps.get(S.stepId);
      const actIfs = new Set((st?.actions ?? []).map((aid) => S.ix?.actions.get(aid)?.interface).filter(Boolean));
      if (actIfs.size > 0) list = all.filter((i) => actIfs.has(i.id));
    }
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
    for (const [k, v] of Object.entries(samp?.pathParams ?? {})) B.pathParams[k] = String(v ?? '');
    for (const [k, v] of Object.entries(samp?.queryParams ?? {})) B.queryParams[k] = String(v ?? '');
    B.reqBodyText = samp?.body != null ? JSON.stringify(samp.body, null, 2) : '';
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
      await selectVersion('work', true);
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

  // 작업본에 반영했으면 true. 거부되면 까닭을 알리고 false(입력 칸은 비우지 않는다).
  // form('field' | 'column')을 주면 거부 까닭을 그 반영 칸 안에도 적어 둔다(알림이 사라진 뒤에도 고치는 동안 보이게)
  const applyContractPatch = async (reqBody, form = '') => {
    B.editBusy = true;
    B.formNote = null;
    renderInspector();
    let applied = false;
    try {
      const basis = B.activeBasis ? { session: B.activeBasis.session, comment: B.activeBasis.comment } : null;
      const payload = basis ? { ...reqBody, basis } : reqBody;
      const res = await api('PATCH', '/api/backend/contract', payload);
      applied = true;
      B.activeBasis = null;
      contractPatchNotice(res);
      if (S.versionId !== 'work') {
        await openWork();
      } else {
        await reloadModelAndRender();
      }
      await ensureBundle(true);
    } catch (err) {
      // 검사에서 막힌 까닭(새로 생긴 오류 목록)을 읽을 수 있게 조금 길게 보인다
      toast(err.message, 6000);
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
    // 보낼 때의 API. 응답이 오기 전에 다른 API 를 골랐으면 그 결과는 버린다(다른 API 의 계약에 등록되지 않게)
    const iid = itf.id;
    try {
      const headers = {};
      if (B.authHeader.trim()) headers.authorization = B.authHeader.trim();
      const res = await api('POST', '/api/backend/simulate', {
        version: S.versionId,
        view: S.view,
        interfaceId: iid,
        mode: live ? 'live' : 'mock',
        scenario: B.scenario,
        baseUrl: B.baseUrl.trim(),
        pathParams: B.pathParams,
        queryParams: B.queryParams,
        headers,
        body: parsedBody,
      });
      if (B.selectedIf === iid && res.interfaceId === iid) B.simResult = res;
      const act = [...(S.ix?.actions.values() ?? [])].find((a) => a.interface === iid);
      if (act) playAction(act.id, S.screenId);
    } finally {
      B.simBusy = false;
      renderInspector();
    }
  });

  // ---- 7. AI 에이전트용 백엔드 구현/수정 프롬프트 조립 --------------------------
  const buildAgentBackendPrompt = (itf, linkedEntities, apiComments) => {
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
    const asIsInfo = itf.asIs
      ? typeof itf.asIs === 'string'
        ? itf.asIs
        : `${itf.asIs.method ?? ''} ${itf.asIs.path ?? ''} (${itf.asIs.file ?? ''})`.trim()
      : '신규';

    const commentLines = apiComments.length
      ? apiComments.map((c) => `- [${c.id} · ${c.kind} · ${c.target.id}] ${c.text}`).join('\n')
      : '- (등록된 코멘트 없음 — 현재 설계 계약을 기준으로 구현·검증)';

    const entLines = linkedEntities.length
      ? linkedEntities
          .map((e) => `- ${e.id} 테이블 \`${e.table}\`: ${(e.columns ?? []).map((col) => `${col.name}(${col.type}${col.pk ? ', PK' : ''})`).join(', ')}`)
          .join('\n')
      : '- 연결된 엔티티 없음';

    return [
      `# FEEDEV 백엔드 API 구현 · 수정 지시문`,
      `대상 인터페이스: ${itf.id} — ${itf.method} ${itf.path} (${itf.name})`,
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
  // 응답 상태 시나리오: [번호, 단추 글, 화면 상태]. '페이로드 · 필드'와 '응답 확인' 탭이 같은 한국어 이름을 쓴다
  const scenarioList = (samp) => [
    ['ok', `${samp?.okStatus ?? 200} 정상`, 'normal'],
    ['empty', '200 빈 데이터', 'empty'],
    ['400', '400 입력오류', null],
    ['401', '401 미인증', 'denied'],
    ['403', '403 권한없음', 'denied'],
    ['500', '500 서버오류', 'error'],
  ];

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
    const pickedResp = samp?.responses?.[B.scenario] ?? { status: 200, body: {} };

    const scenMap = scenarioList(samp);

    // 구분 표는 짧게(매개변수는 위치 query·path·header) 두어 기본 폭 인스펙터에서도 설명 칸이 읽히게 한다
    const fieldRows = [
      ...params.map((p) => ({ sec: 'params', tag: p.in || 'query', name: p.name, type: p.type || 'string', req: Boolean(p.required || p.in === 'path'), desc: p.desc || '', loc: p.in || 'query' })),
      ...reqFields.map((f) => ({ sec: 'request', tag: '요청', name: f.name, type: f.type || 'string', req: Boolean(f.required), desc: f.desc || '' })),
      ...resFields.map((f) => ({ sec: 'response', tag: '응답', name: f.name, type: f.type || 'string', req: Boolean(f.required), desc: f.desc || '' })),
      ...errors.map((er) => ({ sec: 'errors', tag: '오류', name: String(er.status), type: er.code || 'ERROR', req: true, desc: er.when || '' })),
    ];

    return [
      h(
        'div',
        { class: 'row' },
        h('span', { class: 'sec' }, '응답 상태 시나리오'),
        h('span', { class: 'spacer' }),
        h(
          'div',
          { class: 'preset-bar' },
          scenMap.map(([id, label, uiState]) =>
            h(
              'button',
              {
                type: 'button',
                class: 'preset-chip',
                'aria-pressed': String(B.scenario === id),
                'data-fk': `sc-${id}`,
                style: B.scenario === id ? 'border-color:#00ff88;color:#00ff88;background:rgba(0,230,118,0.16)' : '',
                onclick: () => {
                  B.scenario = id;
                  if (uiState && !S.docId && !S.stepId && S.ix?.screens.get(S.screenId)?.states.some((s) => s.id === uiState)) {
                    setState(uiState);
                  }
                  renderInspector();
                },
              },
              label,
            ),
          ),
        ),
      ),
      samp?.request?.body != null
        ? h(
            'div',
            {},
            h('div', { class: 'row' }, h('span', { class: 'sec' }, `요청 페이로드 (${itf.method})`), h('span', { class: 'spacer' }), h('button', { type: 'button', class: 'tb mini', onclick: () => copyText(JSON.stringify(samp.request.body, null, 2), '요청 JSON 을 복사했습니다') }, '복사')),
            h('pre', { class: 'bx-code' }, JSON.stringify(samp.request.body, null, 2)),
          )
        : null,
      h(
        'div',
        {},
        h(
          'div',
          { class: 'row' },
          h('span', { class: 'sec' }, `응답 데이터 (HTTP ${pickedResp.status})`),
          h('span', { class: 'spacer' }),
          h('button', { type: 'button', class: 'tb mini', onclick: () => copyText(JSON.stringify(pickedResp.body ?? {}, null, 2), '응답 JSON 을 복사했습니다') }, '복사'),
        ),
        h('pre', { class: 'bx-code' }, JSON.stringify(pickedResp.body ?? {}, null, 2)),
      ),
      h(
        'div',
        {},
        h('div', { class: 'row' }, h('span', { class: 'sec' }, `입출력 필드 · 오류 계약 (${fieldRows.length}건)`), h('span', { class: 'meta' }, '행을 눌러 필드 단위 코멘트 등록')),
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
                      isOpen()
                        ? h('button', { type: 'button', class: 'tb mini', onclick: (ev) => (ev.stopPropagation(), askComment(tgt)) }, '코멘트')
                        : null,
                      canEdit
                        ? h(
                            'button',
                            {
                              type: 'button',
                              class: 'tb mini',
                              style: 'margin-left:4px',
                              disabled: B.editBusy,
                              title: '이 항목을 아래 빠른 반영 칸에 불러와 고치기',
                              'data-fk': `edit-${fr.sec}-${fr.name}${fr.sec === 'params' ? `-${fr.loc}` : ''}`,
                              onclick: (ev) => {
                                ev.stopPropagation();
                                loadFieldDraft(fr);
                              },
                            },
                            '편집',
                          )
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
      canEdit ? renderFieldQuickEditor(itf) : renderWorkSwitchHint(),
    ];
  };

  // 작업본으로 옮겨 계약을 고치라는 안내. 내부용 보기의 설계 작업자에게만 보인다(회의 화면에 작업 방식을 두지 않음).
  // 작업본이 보이지 않는 프로젝트면 옮기는 단추 대신 켜는 곳을 알린다
  const renderWorkSwitchHint = () => {
    if (!designer() || !B.bundle?.canEditWork) return null;
    if (S.versionId === 'work') return null;
    return h(
      'div',
      { class: 'bx-form' },
      h(
        'div',
        { class: 'row' },
        h(
          'span',
          { class: 'meta' },
          B.bundle?.hasWork ? `현재 고정 버전(${S.versionId})을 보고 있습니다. 계약을 직접 편집하려면 작업본(work)으로 전환하십시오.` : workHidden(),
        ),
        h('span', { class: 'spacer' }),
        B.bundle?.hasWork
          ? h('button', { type: 'button', class: 'tb mini primary', onclick: () => openWork() }, '작업본(work) 열기')
          : null,
      ),
    );
  };

  // 작업본 계약 항목 지우기. 브라우저에서는 확인창으로 묻고, 앱 안(끼워 넣기, 대화상자를 쓰지 않음)에서는 3초 안에 한 번 더 눌러야 지운다
  const removeButton = (itf, fr) => {
    const key = `${itf.id}:${fr.sec}.${fr.name}${fr.sec === 'params' ? `@${fr.loc}` : ''}`;
    const armed = B.armedRemove === key;
    return h(
      'button',
      {
        type: 'button',
        class: 'tb mini danger',
        style: 'margin-left:4px',
        disabled: B.editBusy,
        title: armed ? '한 번 더 누르면 작업본 계약에서 지웁니다' : '작업본 계약에서 이 항목 제거',
        'aria-label': `${fr.sec}.${fr.name} 항목 삭제`,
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
      armed ? '삭제 확인' : '×',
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

  // 근거로 고른 코멘트 표시와 해제 단추
  const basisChip = () =>
    B.activeBasis
      ? [
          h('span', { class: 'chip 합의' }, `근거: ${B.activeBasis.comment}`),
          h('button', { type: 'button', class: 'tb mini', 'data-fk': 'basis-clear', onclick: () => ((B.activeBasis = null), renderInspector()) }, '근거 해제'),
        ]
      : null;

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

  const renderRunnerTab = (itf, canEdit, samp) => {
    // 실호출은 내부용 보기의 설계 작업자에게만 보인다. 허용은 서버가 정한다(권한·접속 경로). 막혔으면 까닭을 보이고 계약 예시만 쓴다.
    // 고른 실행 방식(B.runMode)은 바꾸지 않고 지금 쓸 방식만 정한다(실호출을 허용하는 번들로 돌아오면 고른 실호출 그대로)
    const tool = designer();
    const canLive = tool && Boolean(B.bundle?.liveAllowed);
    const liveBlockedReason = tool && !canLive ? String(B.bundle?.liveBlockedReason ?? '').trim() : '';
    const live = liveNow();
    const pathKeys = Object.keys(B.pathParams);
    const queryKeys = Object.keys(B.queryParams);
    // 이 API 의 실행 결과만 보인다(다른 API 의 결과로 이 API 계약에 등록·코멘트하지 않게)
    const sr = B.simResult?.interfaceId === itf.id ? B.simResult : null;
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
    // 1-클릭 등록 후보: 서버가 붙인 이름 가운데 밑줄로 시작하는 것(본문을 감싼 표시 등)은 뺀다
    const registrable = undeclared.filter((uf) => typeof uf === 'string' && uf.trim() && !uf.startsWith('_'));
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

    return [
      h(
        'div',
        { class: 'row' },
        h(
          'div',
          { class: 'seg small', role: 'group' },
          h('button', { type: 'button', 'aria-pressed': String(!live), 'data-fk': 'rn-mock', onclick: () => ((B.runMode = 'mock'), renderInspector()) }, tool ? '계약 Mock 실행' : '계약 예시 실행'),
          canLive
            ? h('button', { type: 'button', 'aria-pressed': String(live), 'data-fk': 'rn-live', onclick: () => ((B.runMode = 'live'), renderInspector()) }, '⚡ 로컬 백엔드 실호출')
            : null,
        ),
        h('span', { class: 'spacer' }),
        h(
          'button',
          { type: 'button', class: 'tb mini primary', disabled: B.simBusy, 'data-fk': 'rn-run', onclick: () => executeSimulation(itf) },
          B.simBusy ? '호출 중…' : '▶ 요청 실행',
        ),
      ),
      liveBlockedReason ? h('div', { class: 'meta', 'data-fk': 'rn-blocked' }, liveBlockedReason) : null,
      live
        ? h(
            'div',
            { class: 'bx-form' },
            h('div', { class: 'meta' }, 'FEEDEV 서버가 자기 컴퓨터의 루프백(127.0.0.1 / localhost)에서 실행 중인 백엔드 서버에 실제 HTTP 요청을 보내고 계약 일치 여부를 자동 검증합니다.'),
            h(
              'div',
              { class: 'row' },
              h('input', { style: 'flex:1', placeholder: 'http://127.0.0.1:18080', 'aria-label': '로컬 백엔드 주소', 'data-fk': 'rn-base', value: B.baseUrl, oninput: (e) => (B.baseUrl = e.target.value) }),
              h('input', { style: 'flex:1', placeholder: 'Authorization (예: Token xxx 또는 Bearer xxx)', 'aria-label': 'Authorization 머리글', 'data-fk': 'rn-auth', value: B.authHeader, oninput: (e) => (B.authHeader = e.target.value) }),
            ),
          )
        : // 시나리오 단추는 '페이로드 · 필드' 탭과 같은 한국어 이름(고객·회의용 보기에도 보인다)
          h(
            'div',
            { class: 'row' },
            h('span', { class: 'meta' }, '응답 상태 시나리오:'),
            scenarioList(samp).map(([sc, label]) =>
              h(
                'button',
                {
                  type: 'button',
                  class: 'preset-chip',
                  'aria-pressed': String(B.scenario === sc),
                  'data-fk': `rn-sc-${sc}`,
                  style: B.scenario === sc ? 'border-color:#00ff88;color:#00ff88' : '',
                  onclick: () => ((B.scenario = sc), renderInspector()),
                },
                label,
              ),
            ),
          ),
      pathKeys.length || queryKeys.length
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
            drift
              ? h(
                  'div',
                  { class: `bx-drift${!compared ? ' warn' : !drift.passed ? ' fail' : undeclared.length ? ' warn' : ''}` },
                  // 판정 요약은 실행했을 때의 것이다. 그 뒤 계약에 등록한 이름이 있으면 바로 아래 '계약에 등록함'과 어긋나지 않게 등록 전 판정이라고 밝힌다
                  h('strong', { 'data-fk': 'drift-summary' }, `${compared && drift.passed ? '✓' : '⚠'} ${drift.summary}${registered.length ? ' (등록 전 판정)' : ''}`),
                  compared && drift.missingFields?.length ? h('div', {}, `필수 누락 필드: ${drift.missingFields.join(', ')}`) : null,
                  compared && drift.typeMismatches?.length ? h('div', {}, `타입 불일치: ${drift.typeMismatches.join(', ')}`) : null,
                  registered.length ? h('div', { class: 'meta', 'data-fk': 'registered' }, `계약에 등록함: ${registered.join(', ')} (다시 실행하면 새로 판정)`) : null,
                  undeclared.length
                    ? h(
                        'div',
                        { class: 'row' },
                        h('span', {}, `미선언 응답 필드: ${undeclared.join(', ')}`),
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
            // JSON 으로 읽지 못한 응답은 서버가 준 앞부분 글자를 그대로 보인다(잘린 응답은 JSON 이어도 읽지 않는다)
            sr.responseBody == null && typeof sr.responseText === 'string' ? h('div', { class: 'meta', 'data-fk': 'rn-text-note' }, textNote()) : null,
            h('pre', { class: 'bx-code' }, sr.responseBody == null && typeof sr.responseText === 'string' ? sr.responseText : JSON.stringify(sr.responseBody, null, 2)),
          )
        : null,
    ];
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
                        isOpen() ? h('button', { type: 'button', class: 'tb mini', onclick: (ev) => (ev.stopPropagation(), askComment(cTarget)) }, '코멘트') : null,
                        canEdit
                          ? h(
                              'button',
                              {
                                type: 'button',
                                class: 'tb mini',
                                style: 'margin-left:4px',
                                title: '이 컬럼을 아래 칸에 불러와 고치기',
                                'data-fk': `col-edit-${ent.id}-${col.name}`,
                                onclick: (ev) => (ev.stopPropagation(), loadColumn(ent, col)),
                              },
                              '편집',
                            )
                          : null,
                      ),
                    );
                  }),
                ),
              ),
            );
          })
        : h('div', { class: 'card empty' }, '이 인터페이스에 연결된 데이터 엔티티가 아직 없습니다.'),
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
    const entIds = new Set(linkedEntities.map((e) => e.id));
    const relatedComments = comments().filter((c) => {
      const tid = c.target.id;
      return (
        tid === itf.id ||
        tid.startsWith(`${itf.id}:`) ||
        tid.startsWith(`${itf.id}.`) ||
        entIds.has(tid) ||
        [...entIds].some((eid) => tid.startsWith(`${eid}.`))
      );
    });
    const promptText = buildAgentBackendPrompt(itf, linkedEntities, relatedComments);
    const curlCmd = `curl -X ${itf.method} "${B.baseUrl}${itf.path}" -H "Accept: application/json"${B.authHeader ? ` -H "Authorization: ${B.authHeader}"` : ''}`;

    return [
      h(
        'div',
        { class: 'card' },
        h('div', { class: 'row' }, h('strong', {}, '명세 · 코드 에이전트 연동 내보내기')),
        h('p', { class: 'note' }, '이 API에 달린 코멘트, 입출력 계약, DB 엔티티, 추적 태그(@feedev)를 묶어 백엔드 코딩 에이전트 지시문으로 바로 복사합니다.'),
        h(
          'div',
          { class: 'row' },
          h('button', { type: 'button', class: 'tb mini primary', onclick: () => copyText(promptText, '백엔드 수정 지시문을 복사했습니다') }, '백엔드 수정 지시문 복사'),
          B.bundle?.openapiYaml
            ? h('button', { type: 'button', class: 'tb mini', onclick: () => copyText(B.bundle.openapiYaml, 'OpenAPI 3.1 YAML 을 복사했습니다') }, 'OpenAPI YAML 복사')
            : null,
          h('button', { type: 'button', class: 'tb mini', onclick: () => copyText(curlCmd, 'cURL 명령을 복사했습니다') }, 'cURL 복사'),
        ),
      ),
      h('div', { class: 'sec' }, `이 API · 데이터에 등록된 코멘트 (${relatedComments.length}건)`),
      ...(relatedComments.length
        ? relatedComments.map((c) =>
            h(
              'div',
              { class: 'card' },
              h(
                'div',
                { class: 'row' },
                h('span', { class: 'mono' }, c.id),
                h('span', { class: 'chip' }, c.kind),
                c.internal ? h('span', { class: 'chip 내부' }, '내부') : null,
                h('span', { class: 'mono', style: 'color:#00ff88' }, c.target.id),
              ),
              h('p', { class: 'text' }, c.text),
              // 근거는 회의용 보기와 고객 원본에 나오므로 내부 메모 코멘트에는 단추를 내지 않는다(서버도 받지 않는다).
              // 세션은 고정 버전에 묶이고 편집은 작업본에서 하므로, 근거를 잡은 채 작업본으로 옮겨 간다.
              // 작업본이 보이지 않는 프로젝트(작업본 보이기가 꺼짐)에서는 옮길 수 없으므로 단추 대신 켜는 곳을 알린다
              B.bundle?.canEditWork && S.session && !c.internal
                ? B.bundle?.hasWork || S.versionId === 'work'
                  ? h(
                      'div',
                      { class: 'row' },
                      h(
                        'button',
                        {
                          type: 'button',
                          class: 'tb mini primary',
                          'data-fk': `basis-${c.id}`,
                          onclick: async () => {
                            B.activeBasis = { session: S.session.id, comment: c.id };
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
                    )
                  : h('div', { class: 'meta', 'data-fk': `basis-hint-${c.id}` }, workHidden())
                : null,
            ),
          )
        : [
            h(
              'div',
              { class: 'card empty' },
              '아직 이 API나 필드에 등록된 코멘트가 없습니다.',
              isOpen()
                ? h('div', { class: 'row' }, h('button', { type: 'button', class: 'tb mini primary', onclick: () => askComment(targetForInterface(itf)) }, '+ 이 API에 첫 코멘트 남기기'))
                : null,
            ),
          ]),
      h('div', { class: 'sec' }, '지시문 미리보기'),
      h('pre', { class: 'bx-code' }, promptText),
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

  const renderInspector = ({ keepToolbar = false } = {}) => {
    const host = $('backend-inspector');
    if (!host) return;
    if (S.mode !== 'backend') return;
    B.renderPending = false;
    const view = viewState(host);

    $('stage-split')?.classList.toggle('is-expanded', B.expanded);
    syncInert();

    // 설계 버전이 하나도 없는 프로젝트: 받을 번들이 없으므로 불러오는 중 대신 빈 상태를 보인다(ensureBundle 도 받지 않는다)
    if (!S.versionId) {
      syncHint(false);
      host.dataset.shown = '';
      return host.replaceChildren(
        h('div', { class: 'bx-head' }, h('span', { class: 'bx-pulse' }), h('span', { class: 'bx-title' }, '백엔드 API')),
        h('div', { class: 'bx-body' }, h('div', { class: 'card empty', 'data-fk': 'bundle-none' }, '설계 버전이 없습니다. 버전을 먼저 만드십시오')),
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
        h('div', { class: 'bx-head' }, h('span', { class: 'bx-pulse' }), h('span', { class: 'bx-title' }, failed ? '백엔드 API · 불러오지 못함' : '백엔드 API · 불러오는 중')),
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

    autoSelectInterface();
    const allIfs = S.model?.interfaces ?? [];
    const sb = screenBinding();
    const screenIfCount = sb?.interfaces?.length ?? 0;
    const vis = visibleInterfaces();
    const itf = vis.find((i) => i.id === B.selectedIf) ?? allIfs.find((i) => i.id === B.selectedIf) ?? null;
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
      h('span', { class: 'bx-pulse' }),
      h('span', { class: 'bx-title' }, tool ? 'SYS://BACKEND_XRAY' : '백엔드 API'),
      h('span', { class: 'chip' }, tool ? `${S.versionId}${canEdit ? ' · 계약 편집 가능' : ''}` : S.versionId === 'work' ? '작업본' : S.versionId),
      B.bundle?.coverage
        ? h('span', { class: 'meta' }, `API ${B.bundle.coverage.interfacesTotal} · 엔티티 ${B.bundle.coverage.entitiesTotal}`)
        : null,
      h('span', { class: 'spacer' }),
      tool && B.bundle?.canEditWork && S.versionId !== 'work' && B.bundle?.hasWork
        ? h('button', { type: 'button', class: 'tb mini primary', 'data-fk': 'head-work', onclick: () => openWork() }, '작업본 편집')
        : null,
      h(
        'button',
        {
          type: 'button',
          class: 'tb mini',
          title: '백엔드 API 보기를 넓게 펼치거나 화면과 함께 보기로 되돌리기',
          'data-fk': 'head-expand',
          onclick: () => {
            B.expanded = !B.expanded;
            renderInspector();
            setTimeout(() => ctx.fit?.(), 50);
          },
        },
        B.expanded ? '화면과 함께 보기' : '⇔ 넓게',
      ),
    );

    const toolbar = h(
      'div',
      { class: 'bx-toolbar' },
      h(
        'div',
        { class: 'seg small', role: 'group' },
        h(
          'button',
          {
            type: 'button',
            'aria-pressed': String(B.scope === 'screen'),
            'data-fk': 'scope-screen',
            onclick: () => {
              B.scope = 'screen';
              autoSelectInterface();
              renderInspector();
            },
          },
          `이 화면 API (${screenIfCount || allIfs.length})`,
        ),
        h(
          'button',
          {
            type: 'button',
            'aria-pressed': String(B.scope === 'all'),
            'data-fk': 'scope-all',
            onclick: () => {
              B.scope = 'all';
              autoSelectInterface();
              renderInspector();
            },
          },
          `전체 API (${allIfs.length})`,
        ),
      ),
      h('input', {
        type: 'search',
        class: 'bx-search',
        placeholder: '메서드 · 경로 · 이름 검색',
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
        ? vis.map((item, idx) => {
            const isOnLoad = sb?.onLoadInterface === item.id;
            const boundEls = (sb?.elements ?? []).filter((e) => e.interfaceId === item.id);
            const cCnt = interfaceCountComments(item.id);
            const permRow = (B.bundle?.permissions ?? []).find((p) => p.interfaceId === item.id);
            return h(
              'div',
              {
                class: `bx-api-card${B.selectedIf === item.id ? ' is-active' : ''}`,
                style: `animation-delay:${Math.min(idx * 28, 180)}ms`,
                onmouseenter: () => {
                  B.hoverIf = item.id;
                  layoutXray();
                },
                onmouseleave: () => {
                  B.hoverIf = null;
                  layoutXray();
                },
              },
              // 카드 고르기는 단추라 Tab 으로 가서 Enter·Space 로 고를 수 있다. [+ 코멘트]는 그 옆(안이 아님)에 둔다
              h(
                'button',
                {
                  type: 'button',
                  class: 'bx-api-pick',
                  'aria-pressed': String(B.selectedIf === item.id),
                  'data-fk': `api-${item.id}`,
                  onclick: () => pickInterface(item.id, false),
                  onfocus: () => {
                    B.hoverIf = item.id;
                    layoutXray();
                  },
                  onblur: () => {
                    B.hoverIf = null;
                    layoutXray();
                  },
                },
                h('span', { class: `m-badge ${item.method.toUpperCase()}` }, item.method.toUpperCase()),
                h(
                  'span',
                  { class: 'bx-api-info' },
                  h('span', { class: 'bx-path' }, item.path),
                  h(
                    'span',
                    { class: 'bx-sub' },
                    h('span', { class: 'mono' }, item.id),
                    h('span', {}, item.name),
                    isOnLoad ? h('span', { class: 'chip 합의' }, tool ? 'onLoad' : '화면 진입') : null,
                    boundEls.length ? h('span', { class: 'chip' }, boundEls.map((e) => e.elementLabel).join(', ')) : null,
                    permRow?.access ? h('span', { class: 'meta' }, `🔒 ${permRow.access}`) : null,
                    item.asIs ? h('span', { class: 'chip as-is' }, 'AS-IS') : null,
                  ),
                ),
              ),
              h(
                'div',
                { class: 'row', style: 'flex-wrap:nowrap' },
                cCnt ? h('span', { class: 'count' }, String(cCnt)) : null,
                isOpen()
                  ? h(
                      'button',
                      {
                        type: 'button',
                        class: 'tb mini',
                        title: '이 API 전체에 코멘트',
                        'data-fk': `api-comment-${item.id}`,
                        onclick: (ev) => {
                          ev.stopPropagation();
                          pickInterface(item.id, false);
                          askComment(targetForInterface(item));
                        },
                      },
                      '+ 코멘트',
                    )
                  : null,
              ),
            );
          })
        : [h('div', { class: 'card empty' }, '조건에 맞는 API 엔드포인트가 없습니다.')]),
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
      place(apiStrip, h('div', { class: 'bx-body' }, h('div', { class: 'card empty' }, '표시할 API 인터페이스가 없습니다.')));
      return;
    }

    const tabs = h(
      'div',
      { class: 'bx-tabs', role: 'tablist' },
      [
        ['payload', '페이로드 · 필드'],
        ['runner', tool ? '실행 · Drift 검증' : '응답 확인'],
        ['entities', `데이터 · 규칙 (${linkedEntities.length})`],
        canUseAgent ? ['amend', '코멘트 · 에이전트'] : null,
      ]
        .filter(Boolean)
        .map(([id, label]) =>
          h(
            'button',
            {
              type: 'button',
              role: 'tab',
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
        { class: 'card' },
        h(
          'div',
          { class: 'row' },
          h('span', { class: `m-badge ${itf.method.toUpperCase()}` }, itf.method.toUpperCase()),
          h('strong', { class: 'mono', style: 'font-size:13px' }, itf.path),
          h('span', { class: 'spacer' }),
          h('span', { class: 'mono' }, itf.id),
          isOpen()
            ? h('button', { type: 'button', class: 'tb mini primary', onclick: () => askComment(targetForInterface(itf)) }, '이 API 코멘트')
            : null,
        ),
        h('div', { class: 'meta' }, `${itf.name} · 서비스 ${itf.service} · 기능 ${itf.function}`),
      ),
      ...bodyParts.filter(Boolean),
    );

    place(apiStrip, tabs, body);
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
        $('xray-layer') && ($('xray-layer').hidden = true);
      }
      syncInert();
      setTimeout(() => ctx.fit?.(), 60);
      setTimeout(() => ctx.fit?.(), 460);
    },
    onFrameLoaded() {
      syncIframeXray();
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
    // 10초 받아 오기마다 부른다. 버전 목록이 바뀌었거나(작업본 보이기를 켜고 끔, 새 버전), 내부용 보기의 번들이 말하는 작업본 여부가
    // 버전 목록(작업본이 있는지)과 어긋나면 번들을 다시 받는다(작업본 여부·근거 단추·안내가 새 설정을 따르게).
    // 지금 열쇠로 다시 받다 못 받았으면(보던 작업본이 보이지 않게 되어 404 등) 어긋남만으로는 다시 받지 않는다(받아 오기마다
    // 실패를 되풀이하지 않게. 까닭과 [다시 시도]는 머리 아래에 보인다). 백엔드 모드가 아니면 다음에 들어올 때 받도록 받은 표시만 지운다
    onVersionsPolled(changed) {
      const workListed = S.versions.some((v) => v.work);
      const failedHere = B.bundleError?.key === bundleKey();
      const stale = !failedHere && bundleFresh() && S.view === 'internal' && Boolean(B.bundle.hasWork) !== workListed;
      if (!changed && !stale) return;
      if (S.mode === 'backend') ensureBundle(true);
      else B.loadedKey = '';
    },
    onCommentsChanged() {
      B.lastXraySig = '';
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
      renderInspector();
      return true;
    },
    handleFrameClick: onIframeClickInBackend,
    tickLayout: layoutXray,
  };
}
