// 설계 검토 화면 동작.
// 화면 시연본(iframe)은 같은 출처라서 문서를 직접 읽는다. 사용자가 적은 글은 모두 텍스트로만 넣는다.
import { API_COMMENT_PRESETS, asIsSummary, createBackendController } from './backend-mode.js';
import { DOC_OF_TARGET, buildDocs, buildTrace, composeDocs } from './docs-model.js';
import { clipUnits, inlineTokens, parseProse } from './prose-model.js';
import { applyTheme } from './theme.js';
import { createDesignLint } from './design-lint.js';

const $ = (id) => document.getElementById(id);
const h = (tag, props, ...children) => {
  const el = document.createElement(tag);
  // 펼침 목록(select)의 값은 선택지(option)를 다 붙인 뒤에 넣는다. 먼저 넣으면 빈 목록이라 아무것도 골라지지 않고, 선택지가 붙으며 첫 항목이 골라진다
  let selectValue;
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (tag === 'select' && k === 'value') selectValue = v;
    else if (k in el) el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const c of children.flat(Infinity)) if (c != null && c !== false) el.append(c);
  if (selectValue !== undefined) el.value = selectValue;
  return el;
};
// 공통 선 아이콘. 버튼의 텍스트 또는 aria-label이 동작을 설명한다.
const paths = {
  left: 'M3 4h18v16H3zM9 4v16',
  right: 'M3 4h18v16H3zM15 4v16',
  expand: 'M4 10V4h6m4 0h6v6m0 4v6h-6m-4 0H4v-6',
  split: 'M3 4h18v16H3zM12 4v16',
  reset: 'M3 4v6h6M3 10a9 9 0 1 1 2 8',
  plus: 'M12 5v14M5 12h14',
  play: 'M6 4l13 8-13 8z',
  comment: 'M4 4h16v13H9l-5 4zM8 9h8m-8 4h5',
  edit: 'M4 16 16 4l4 4L8 20H4zM13 7l4 4',
  copy: 'M9 9h11v12H9zM5 15H3V3h11v2',
  lock: 'M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3m-4 5v2',
  trash: 'M3 6h18M9 6V3h6v3m-9 0 1 15h10l1-15m-8 4v7m4-7v7',
};
const icon = (name) => {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('class', 'ui-icon');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS(ns, 'path');
  path.setAttribute('d', paths[name]);
  svg.append(path);
  return svg;
};
for (const [id, name] of [['toggle-left', 'left'], ['toggle-right', 'right'], ['btn-new-session', 'plus'], ['btn-reset-demo', 'reset']]) {
  $(id).prepend(icon(name));
}
// 이 화면이 놓인 주소. 프로젝트별 주소(/p/<프로젝트>/)로 띄운 서버에서는 그 앞부분이고, 한 프로젝트만 띄운 서버에서는 비어 있다.
const BASE = location.pathname.replace(/\/+$/, '');
const api = async (method, url, body) => {
  let res;
  try {
    res = await fetch(BASE + url, method === 'GET' ? undefined : { method, headers: { 'content-type': 'application/json' }, body: JSON.stringify(body ?? {}) });
  } catch {
    // 서버에 닿지 못했다(연결 끊김 등): 브라우저의 영어 글('Failed to fetch') 대신 한국어로 알린다(빈 상태 안내·알림에 그대로 보인다)
    throw new Error('서버에 연결하지 못했습니다');
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? '요청을 처리하지 못했습니다');
  return data;
};
// 데스크톱 앱에 끼워 넣었을 때(주소에 ?embed). 앱은 가운데 영역(화면 시연, 문서, 시스템 단계)만 이 화면으로 보이고 양옆 패널은 앱이 그린다.
// 그래서 양옆과 위쪽을 감추고, 고르기는 앱이 시키는 대로 하며(window.__feedev.cmd), 화면에서 일어난 일은 앱에 알린다(tell).
// 브라우저로 열었을 때는 아무것도 달라지지 않는다.
const QUERY = new URLSearchParams(location.search);
const EMBED = QUERY.has('embed');
const tell = (message) => {
  if (!EMBED) return;
  try {
    window.ipc.postMessage(JSON.stringify(message));
  } catch {
    // 앱 밖에서 이 주소를 열었으면 알릴 곳이 없다.
  }
};
// 앱에 화면이 떴다고(ready) 알렸는지. 앱은 이 알림을 받기 전에는 버전·모드 같은 명령을 보내지 않고 버린다(데스크톱 review/mod.rs page)
let readySent = false;
// 실제로 고른 세션도 알린다(주소의 세션을 받지 못해 고르지 못했으면 null). 앱은 자기가 고른 세션과 다를 때만 세션을 다시 보낸다.
// first 는 이 화면을 읽은 뒤 처음 보내는 ready 인지다. 앱은 화면을 한 번 읽을 때마다 같은 세션을 한 번만 다시 보낸다
// (웹뷰가 스스로 다시 읽혀도 새 화면에는 다시 보내고, 같은 화면이 [다시 시도]로 ready 를 또 보내면 되풀이하지 않는다).
// 같은 화면이 ready 를 또 보낼 때는 주소의 세션을 다시 고르지 않고 지금 세션을 싣는다(앱이 다시 보낸 세션을 되돌리지 않게. openInitial)
const tellReady = (empty) => {
  const first = !readySent;
  readySent = true;
  tell({ type: 'ready', empty, session: S.session?.id ?? null, first });
};
// 앱이 볼 버전을 고르는지(끼워 넣기에서 ready 를 알린 뒤). 알리기 전(처음 열기에 실패함 등)에는 앱의 왼쪽 [버전]이 이 화면에 닿지 않으므로
// 브라우저처럼 받아 오기(10초)가 저절로 열고, 가운데 안내는 왼쪽 [버전] 대신 가운데 [다시 시도]를 가리킨다
const appPicks = () => EMBED && readySent;
const when = (iso) => new Date(iso).toLocaleString('ko-KR', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
const cls = (s) => String(s).replaceAll(' ', '-');
const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));

const DEVICES = { phone: { w: 390, h: 780, label: '휴대폰' }, pc: { w: 1280, h: 800, label: 'PC' } };
const STATUS_LABEL = { open: '진행 중', shared: '확정 · 공유됨', discarded: '폐기' };
const KINDS = ['의견', '합의', '결정 필요', '질문'];
const SPEAKERS = ['고객', '우리'];
const TYPE_LABEL = {
  element: '화면 항목',
  screen: '화면',
  step: '프로세스 단계',
  function: '기능',
  rule: '동작 조건',
  interface: '인터페이스',
  'api-field': 'API 항목',
  entity: '데이터 모델',
  service: '서비스',
  resource: '구성 요소',
  'flow-step': '호출 단계',
  requirement: '요구사항',
  section: '문서 항목',
  general: '전체',
};

const S = {
  versions: [],
  sessions: [],
  versionId: null,
  model: null,
  ix: null,
  session: null,
  mode: 'demo',
  view: 'external',
  screenId: null,
  docId: null, // 문서 보기에서 열어 둔 문서. null 이면 화면 시연을 보고 있다
  stepId: null, // 가운데에 펼친 화면 없는 프로세스 단계(시스템이 하는 처리)
  docs: [],
  width: 'phone',
  widthByApp: {},
  scale: 1,
  target: null,
  draft: { kind: '의견', speaker: '고객', internal: false, text: '' },
  editing: null,
  scope: 'screen',
  focusId: null,
  rightTab: 'comments',
  flow: { log: [], current: null, timer: null },
  // 접속한 사람: 이 PC의 담당자(owner) 또는 Tailscale로 들어온 구성원(member). 팀 모드가 아니면 늘 owner
  viewer: { role: 'owner', name: null, login: null },
  // 검토 기록(버전·세션 목록)을 읽지 못한 까닭. 다시 읽거나 버전을 열면 지운다
  loadError: null,
  // 볼 버전은 있는데 열지 못한 까닭(아직 연 버전이 없을 때). 가운데·인스펙터 안내와 알림이 함께 쓰고, 버전을 열면 지운다
  openError: null,
};
const isOwner = () => S.viewer.role === 'owner';
// 구성원은 자기가 단 코멘트만 고치고 지운다(서버도 같은 규칙으로 막는다)
const canEdit = (c) => isOwner() || (c.author?.login != null && c.author.login === S.viewer.login);
// 내부용 보기 권한이 있는지(회의용으로 고정되지 않은 사람: 개발자·관리자). 고객에게는 없다.
// 내부 메모 체크와 발언자 고르기는 이 사람에게만 보인다(서버도 고객의 내부 메모는 받지 않고, 발언자는 늘 '고객'으로 적는다)
const canInternal = () => !S.meeting;
// 새 코멘트의 발언자 기본값(core::review::default_speaker 와 같은 기준)
const defaultSpeaker = () => (canInternal() ? '우리' : '고객');
// 코멘트를 달 권한. 예전 서버는 알려 주지 않으므로 그때는 있다고 본다
const canComment = () => S.viewer.canComment !== false;
const isWorkVersion = () => Boolean(S.versions.find((v) => v.id === S.versionId)?.work);
// 고른 세션이 지금 보는 버전의 세션이 아닌지. 버전을 바꿔도 세션은 닫지 않고 읽기 전용으로 둔다
// (작업본을 보며 확정한 코멘트를 읽고 계약을 고칠 수 있게. 데스크톱 앱도 같다). 코멘트를 달려면 세션의 기준 버전으로 돌아간다
const sessionElsewhere = () => Boolean(S.session) && S.session.versionId !== S.versionId;
// 알림·안내에 쓰는 버전 이름: 작업본은 '작업본', 고정 버전은 'v0.2 버전'
const versionName = (id) => (id === 'work' ? '작업본' : `${id} 버전`);
// 코멘트를 달 수 없을 때 무엇을 하면 되는지. 세션 상태와 권한에 맞춰 그 사람이 할 수 있는 일만 안내한다(데스크톱 앱도 같은 문구를 쓴다)
const ASK_OWNER = '담당자에게 새 세션을 요청하세요';
// 버전·세션 고르기 칸이 있는 곳: 브라우저에서는 위쪽 막대, 데스크톱 앱(끼워 넣기)에서는 위쪽 막대를 감추고 앱의 왼쪽 패널에서 고른다
// (앱의 review/mod.rs PICKERS_AT 과 같은 낱말. 가운데 영역의 시스템 단계·알림에 보이는 안내가 앱 패널의 안내와 어긋나지 않게)
const PICKERS_AT = EMBED ? '왼쪽' : '위의';
// 볼 버전을 열지 못했을 때의 안내 [제목, 까닭, 할 일]. 가운데·인스펙터의 빈 상태 안내(emptyNotice)와 알림(openFailed)이 이 글을 함께 쓴다.
// 앱 안에서 아직 ready 를 알리지 않았으면 앱의 왼쪽 [버전]이 닿지 않으므로 고를 곳 대신 가운데 [다시 시도]를 가리킨다
const openFailNotice = (reason) => ['설계 버전을 열지 못했습니다', reason, EMBED && !readySent ? '[다시 시도]를 누르십시오' : `${PICKERS_AT} [버전]에서 고르십시오`];
// 볼 버전은 있는데 아직 연 버전이 없어 할 수 없는 일(what: '코멘트를 달', '세션을 시작할')의 까닭. 버전을 만들라고 하지 않고 가운데 안내와 같은 까닭을 알린다
const notOpenedHint = (what) => (S.openError ? `설계 버전을 열지 못해 ${what} 수 없습니다. ${S.openError}` : `${PICKERS_AT} [버전]에서 볼 버전을 먼저 고르십시오.`);
const commentHint = () => {
  // 검토 기록을 읽지 못했다(권한·버전을 아직 모름): 버전을 만들라고 하지 않고 가운데 안내와 같은 까닭을 알린다
  if (S.loadError) return `설계 검토를 열 수 없어 코멘트를 달 수 없습니다. ${S.loadError}`;
  if (!canComment()) return '관리자에게 코멘트 권한을 요청하세요.';
  if (!S.versions.length) return canInternal() ? '코멘트를 남기려면 설계 버전을 먼저 만드세요.' : '설계가 공유되면 코멘트를 남길 수 있습니다.';
  // 볼 버전은 있는데 아직 열지 못했다(원본을 받지 못함 등): 세션을 고르라고 하지 않고 가운데 안내와 같은 까닭을 알린다
  if (!S.versionId) return notOpenedHint('코멘트를 달');
  const status = S.session?.status;
  if (status === 'shared' || status === 'discarded') {
    const base = sessionElsewhere() ? `(기준 ${S.session.versionId})` : '';
    const what = status === 'shared' ? `확정해 공유한 세션${base}입니다` : `폐기한 세션${base}입니다`;
    // 작업본으로는 세션을 열 수 없다(작업본을 보며 확정 세션을 읽는 중이면 고정 버전부터 고르라고 알린다)
    const next = isWorkVersion() ? `${PICKERS_AT} [버전]에서 고정된 버전을 고른 뒤 [새 세션]을 여세요` : '[새 세션]을 여세요';
    return isOwner() ? `${what}. 읽기 전용입니다. ${next}.` : `${what}. 읽기 전용입니다. ${ASK_OWNER}.`;
  }
  if (sessionElsewhere()) return `지금 보는 ${versionName(S.versionId)}에서는 코멘트를 읽기만 할 수 있습니다. ${S.session.versionId} 버전으로 돌아가세요.`;
  if (isWorkVersion()) return `작업본에서는 세션을 열 수 없습니다. ${PICKERS_AT} [버전]에서 고정된 버전을 고르세요.`;
  if (S.sessions.some((x) => x.versionId === S.versionId && x.status === 'open')) return `${PICKERS_AT} [피드백 세션]에서 진행 중인 세션을 고르세요.`;
  return isOwner() ? '코멘트를 남기려면 [새 세션]을 여세요.' : `진행 중인 세션이 없습니다. ${ASK_OWNER}.`;
};
// 처리 결과의 작업 요약. 회의용 보기에서 내부 메모의 처리 결과가 섞여 있으면 보이는 코멘트의 것으로 다시 센다
// (서버가 고객에게 보내는 요약 review.rs 의 plan_of 와 같은 꼴: '코멘트 2건 처리(반영 1 · 보류 1)')
const RESPONSE_STATUSES = ['반영', '보류', '범위 검토'];
const responsePlan = (s) => {
  const r = s?.responses;
  if (!r) return '';
  const items = r.items ?? {};
  const internalIds = new Set((s.comments ?? []).filter((c) => c.internal).map((c) => c.id));
  if (S.view === 'internal' || !Object.keys(items).some((id) => internalIds.has(id))) return r.plan || '';
  const shown = Object.entries(items).filter(([id]) => !internalIds.has(id)).map(([, v]) => v);
  if (!shown.length) return '';
  const parts = RESPONSE_STATUSES.map((st) => [st, shown.filter((v) => v.status === st).length]).filter(([, n]) => n).map(([st, n]) => `${st} ${n}`);
  return parts.length ? `코멘트 ${shown.length}건 처리(${parts.join(' · ')})` : `코멘트 ${shown.length}건 처리`;
};
const prefs = (() => {
  try {
    return JSON.parse(localStorage.getItem('rv-prefs')) ?? {};
  } catch {
    return {};
  }
})();
// 진행 중인 처음 열기(openInitial) 수. 처음 열기가 세션을 고르기 전에 다른 받기(보기 단추 등)가 같은 버전을 먼저 그려도
// 저장해 둔 세션을 지우지 않는다(처음 열기가 이어서 그 세션을 고르고, 끝나면 고른 대로 저장한다)
let initialOpens = 0;
const savePrefs = () => {
  if (EMBED) return; // 앱이 고른 것을 따른다
  try {
    const sessionId = S.session?.id ?? (initialOpens ? (prefs.sessionId ?? null) : null);
    localStorage.setItem('rv-prefs', JSON.stringify({ versionId: S.versionId, sessionId, owner: prefs.owner ?? '' }));
  } catch {
    // 저장이 막혀도 동작에는 지장이 없다.
  }
};

let toastTimer = null;
// 긴 안내(확인할 일이 있는 알림)는 ms 를 늘려 읽을 틈을 준다
const toast = (text, ms = 2600) => {
  const el = $('toast');
  el.textContent = text;
  el.hidden = false;
  tell({ type: 'toast', text });
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (el.hidden = true), ms);
};
const guard = (fn) => async (...args) => {
  try {
    await fn(...args);
  } catch (err) {
    toast(err.message);
  }
};
const confirmBox = ({ title, text, ok = '확인', input = null }) =>
  new Promise((done) => {
    const dlg = $('dlg-confirm');
    $('cf-title').textContent = title;
    $('cf-text').textContent = text;
    $('cf-ok').textContent = ok;
    $('cf-input-wrap').hidden = !input;
    $('cf-input-label').textContent = input ?? '';
    $('cf-input').value = '';
    const onSubmit = () => finish({ ok: true, value: $('cf-input').value });
    const onClose = () => finish({ ok: false });
    const finish = (result) => {
      $('form-confirm').removeEventListener('submit', onSubmit);
      dlg.removeEventListener('close', onClose);
      if (dlg.open) dlg.close();
      done(result);
    };
    $('form-confirm').addEventListener('submit', onSubmit);
    dlg.addEventListener('close', onClose);
    dlg.showModal();
  });

// ---- 설계 원본 색인 ------------------------------------------------------
const buildIndex = (m) => {
  const ix = { screens: new Map(), elements: new Map(), functions: new Map(), rules: new Map(), interfaces: new Map(), actions: new Map(), nodes: new Map(), steps: new Map(), requirements: new Map() };
  for (const s of m.screens) {
    ix.screens.set(s.id, s);
    for (const e of s.elements) ix.elements.set(e.id, { ...e, screen: s.id });
  }
  for (const f of m.functions) ix.functions.set(f.id, f);
  for (const r of m.rules) ix.rules.set(r.id, r);
  for (const i of m.interfaces) ix.interfaces.set(i.id, i);
  for (const a of m.actions) ix.actions.set(a.id, a);
  for (const r of m.requirements) ix.requirements.set(r.id, r);
  for (const r of m.resources) ix.nodes.set(r.id, { ...r, type: 'resource' });
  for (const s of m.services) ix.nodes.set(`svc:${s.id}`, { id: `svc:${s.id}`, label: s.id, sub: s.label, desc: s.desc, type: 'service' });
  for (const p of m.processes) for (const st of p.steps) ix.steps.set(st.id, { ...st, process: p });
  return ix;
};
// 코멘트를 달 수 있는 세션인지: 진행 중이고, 지금 보는 버전의 세션이다(다른 버전의 세션은 읽기 전용)
const isOpen = () => S.session?.status === 'open' && S.session.versionId === S.versionId;
// 보이는 코멘트. 내부용 보기에서는 모두(내부 메모·공유 제외에는 표시를 붙인다), 회의용 보기와 고객에게는
// 내부 메모와 공유에서 뺀 코멘트(include=false)를 빼고 보인다. 목록·건수·핀·인스펙터가 모두 이 목록을 쓴다
const comments = () => (S.session?.comments ?? []).filter((c) => S.view === 'internal' || (!c.internal && c.include !== false));
const countFor = (test) => comments().filter(test).length;

// ---- 화면(iframe) --------------------------------------------------------
const frame = $('screen');
let lint;
const frameDoc = () => {
  try {
    return frame.contentDocument;
  } catch {
    return null;
  }
};
const currentState = () => frameDoc()?.querySelector('.state[data-state]:not([hidden])')?.dataset.state ?? '';
const findVisible = (rid) => [...(frameDoc()?.querySelectorAll(`[data-rid="${rid}"]`) ?? [])].find((el) => el.getClientRects().length > 0);
const screen = () => S.ix?.screens.get(S.screenId);

// 화면을 보일 폭. 고른 폭은 앱별로 기억하고, 그 앱에 없는 폭이면 첫 폭을 쓴다
const widthFor = (sc) => {
  const widths = S.model.apps.find((a) => a.id === sc.app).widths;
  return widths.includes(S.widthByApp[sc.app]) ? S.widthByApp[sc.app] : widths[0];
};
// 셸이 스스로 다시 읽는 중인 화면(reloadScreen). 새 문서를 다 읽을 때까지 그 문서가 보내는 동작은 사람이 한 것이 아니라 화면이 열리며 저절로 낸 것이므로
// 호출 흐름과 앱에 알리지 않는다. path: 새 문서의 주소, seen: 사람이 보던 문서(거기서 누른 동작은 알린다), old: 곧 바뀔 문서(이 문서를 다 읽은 것으로는 끝나지 않는다)
let reread = null;
const go = (screenId, state) => {
  const sc = S.ix.screens.get(screenId);
  if (!sc) return;
  reread = null; // 사람이 연 화면이 열리며 내는 동작은 알린다
  lint?.close();
  if (S.docId || S.stepId) {
    S.docId = null;
    S.stepId = null;
    showStage();
    renderNav();
  }
  S.screenId = screenId;
  S.width = widthFor(sc);
  frame.src = `${BASE}/v/${S.versionId}/${sc.file}${state ? `#${state}` : ''}`; // 상태를 지정하면 첫 상태라도 주소에 적는다(화면이 진행 상황에 맞춰 바꾸지 않게)
  renderStageBar();
  fit();
};
const setState = (state) => {
  lint?.close();
  const win = frame.contentWindow;
  if (win) win.location.hash = state === screen()?.states[0].id ? '' : `#${state}`;
};
// 보던 화면의 HTML 을 새로 읽는다(보던 상태는 그대로). 주소의 # 뒤만 바꿔서는 문서를 다시 읽지 않으므로, 지금 문서가 그 화면이면 상태를 주소에 적고 직접 다시 읽는다.
// 문서나 시스템 단계를 보는 중이면 가려진 화면만 다시 읽는다(화면으로 돌아갈 때 옛 HTML 이 보이지 않게)
const reloadScreen = () => {
  const sc = screen() ?? S.model.screens[0];
  if (!sc) return;
  const covered = Boolean(S.docId || S.stepId);
  const path = new URL(`${BASE}/v/${S.versionId}/${sc.file}`, location.href).pathname;
  const doc = frameDoc();
  const state = sc.states.find((st) => st.id === currentState())?.id ?? '';
  if (doc?.location.pathname === path) {
    lint?.close();
    if (!covered) {
      S.width = widthFor(sc);
      renderStageBar();
      fit();
    }
    // 아직 읽는 중인 문서의 상태는 화면이 정한 것이 아니므로 주소에 적힌 상태를 둔다. 그 문서를 사람이 열었으면 열리며 내는 동작도 아직이므로 새 문서의 것을 알린다
    const loading = doc.readyState === 'loading';
    if (!loading) doc.location.hash = state;
    if (!loading || reread) reread = { path, old: doc, seen: loading ? reread.seen : doc };
    doc.location.reload();
  } else if (!covered) {
    // 다른 화면으로 옮기는 중이면 가려던 주소로 다시 간다. 그 밖(파일 이름이 바뀜 등)에는 그 화면을 연다
    if (new URL(frame.src || 'about:blank').pathname === path) frame.src += '';
    else {
      go(sc.id, sc.id === S.screenId ? state : '');
      reread = { path, old: doc, seen: doc };
    }
  }
};
const fit = () => {
  const d = DEVICES[S.width];
  const area = $('stage-area');
  const inBackend = S.mode === 'backend';
  const phone = S.width === 'phone';
  const areaW = area.clientWidth;
  // API 패널을 넓혀 무대가 접혔으면 다시 펼 때 맞춘다
  if (inBackend && areaW < 60) return;
  const pad = lint?.active() ? (phone ? 40 : 24) : phone ? 64 : 40;
  // 무대가 좁으면(앱 기본 창) 옆 여백을 기기 테두리와 강조 테두리만큼만 남긴다
  const availW = inBackend && areaW < 400 ? areaW - (phone ? 34 : 16) : Math.max(200, areaW - pad);
  // 화면 진입 단추와 강조한 API 의 설명 줄이 시연 화면의 마지막 줄을 가리지 않도록 기기 아래에 자리를 남긴다.
  const below = inBackend ? backend?.roomBelow(areaW, $('stage-split').clientWidth) ?? 0 : 0;
  const availH = Math.max(120, area.clientHeight - pad - below);
  let height = d.h;
  if (lint?.active()) {
    // 검사 목록을 펼칠 때 원래의 기기 뷰포트를 유지한다. 표시 배율만 줄여 반응형 분기를 바꾸지 않는다.
    height = lint.height();
    S.scale = Math.min(1, availW / d.w, availH / height);
  } else if (phone) S.scale = Math.min(1, availW / d.w, availH / d.h);
  else {
    // 무대가 위쪽 띠로 줄어든 백엔드 모드에서는 PC 폭의 가장 낮은 높이도 다 들어오게 줄인다(강조한 곳이 무대 밖이면 카드에 마우스를 올린 채로는 굴려 볼 수 없다)
    S.scale = Math.min(1, availW / d.w, inBackend ? availH / 600 : 1);
    height = Math.max(600, Math.round(availH / S.scale)); // PC 폭은 세로를 남는 높이에 맞춘다
  }
  const fr = $('frame');
  fr.classList.toggle('phone', phone);
  fr.style.width = `${d.w}px`;
  fr.style.height = `${height}px`;
  fr.style.transform = `scale(${S.scale})`;
  $('frame-box').style.width = `${d.w * S.scale}px`;
  $('frame-box').style.height = `${height * S.scale}px`;
  lastPins = '';
  // 움직임을 줄인 환경에서는 크기가 한 번에 바뀐다. 0.25초마다 맞추는 것을 기다리지 않고 다음 프레임에 X-Ray 상자를 함께 옮긴다
  if (inBackend) requestAnimationFrame(() => backend?.tickLayout());
};

const targetOfElement = (rid) => {
  const e = S.ix.elements.get(rid);
  return { type: 'element', id: rid, label: e?.label ?? '', screen: S.screenId, state: currentState() };
};
const targetOfScreen = () => ({ type: 'screen', id: S.screenId, label: screen()?.title ?? '', screen: S.screenId, state: currentState() });

const showHover = (rid) => {
  const box = $('hover-box');
  const el = rid && findVisible(rid);
  if (!el) return (box.hidden = true);
  const r = el.getBoundingClientRect();
  box.hidden = false;
  Object.assign(box.style, { left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
  box.classList.toggle('flip', r.top < 30 / S.scale);
  const label = $('hover-label');
  label.textContent = `${rid} ${S.ix.elements.get(rid)?.label ?? ''}`;
  label.style.transform = `scale(${1 / S.scale})`;
};
const onFrameMove = (e) => {
  if (S.mode !== 'comment') return;
  showHover(e.target.closest?.('[data-rid]')?.dataset.rid ?? null);
};
let backend = null;

const blockInComment = (e) => {
  if (S.mode === 'backend') {
    if (e.type === 'click') backend?.handleFrameClick(e);
    else if (e.target.closest?.('[data-rid]')) {
      e.preventDefault();
      e.stopPropagation();
    }
    return;
  }
  if (S.mode !== 'comment') return;
  e.preventDefault();
  e.stopPropagation();
  if (e.type !== 'click') return;
  const rid = e.target.closest?.('[data-rid]')?.dataset.rid;
  setTarget(rid ? targetOfElement(rid) : targetOfScreen());
};
const onKey = (e) => {
  if (e.key === 'Escape' && lint?.active()) return lint.close();
  const typing = e.target.closest?.('input, textarea, select, [contenteditable]');
  if (EMBED) {
    if (!typing && !e.metaKey && !e.ctrlKey && !e.altKey && ['1', '2', '3', 'b', 'B', '[', ']', 'Escape'].includes(e.key)) tell({ type: 'key', key: e.key });
    return;
  }
  if (e.key === 'Escape' && S.target && !document.querySelector('dialog[open]')) return setTarget(null);
  if (typing || e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === '1') setMode('demo');
  if (e.key === '2') setMode('comment');
  if (e.key === '3') setMode('backend');
  if (e.key === 'b' || e.key === 'B') setMode(S.mode === 'backend' ? 'demo' : 'backend');
  if (e.key === '[') $('toggle-left').click();
  if (e.key === ']') $('toggle-right').click();
};
frame.addEventListener('load', () => {
  lint?.close();
  const doc = frameDoc();
  // 셸이 다시 읽은 화면을 다 읽었다. 읽는 사이 보낸 동작이 이 뒤에 올 수 있으므로 한 차례 뒤부터 다시 알린다
  const done = reread;
  if (done && doc !== done.old)
    setTimeout(() => {
      if (reread === done) reread = null;
    });
  if (!doc?.body) return;
  S.screenId = doc.body.dataset.screen ?? S.screenId;
  for (const type of ['click', 'mousedown', 'pointerdown']) doc.addEventListener(type, blockInComment, true);
  doc.addEventListener('mousemove', onFrameMove);
  doc.addEventListener('mouseleave', () => showHover(null));
  doc.addEventListener('keydown', onKey);
  const style = doc.createElement('style');
  style.textContent = 'html.rv-comment, html.rv-comment * { cursor: crosshair !important; }';
  doc.head.append(style);
  doc.documentElement.classList.toggle('rv-comment', S.mode === 'comment');
  showHover(null);
  backend?.onFrameLoaded();
  renderStageBar();
  renderNav();
  renderComments();
  renderItems();
});

// ---- 코멘트 핀 -----------------------------------------------------------
let lastPins = '';
const layoutPins = () => {
  lint?.sync();
  const doc = frameDoc();
  if (!doc?.body) return;
  const fr = $('frame');
  const groups = new Map();
  for (const c of comments()) {
    if (c.target.type !== 'element' || c.target.screen !== S.screenId) continue;
    if (!groups.has(c.target.id)) groups.set(c.target.id, 0);
    groups.set(c.target.id, groups.get(c.target.id) + 1);
  }
  const wanted = [];
  for (const [rid, count] of groups) {
    const el = findVisible(rid);
    if (!el) continue;
    const r = el.getBoundingClientRect();
    if (r.bottom < 0 || r.top > fr.clientHeight) continue;
    wanted.push({ rid, count, x: Math.round(clamp(r.right - 4, 16, fr.clientWidth - 16)), y: Math.round(clamp(r.top + 2, 16, fr.clientHeight - 16)) });
  }
  const sig = JSON.stringify([wanted, S.focusId, S.scale]);
  if (sig !== lastPins) {
    lastPins = sig;
    $('pins').replaceChildren(
      ...wanted.map((p) =>
        h('button', { type: 'button', class: `pin${S.focusId === p.rid ? ' is-selected' : ''}`, style: `left:${p.x}px;top:${p.y}px;transform:scale(${1 / S.scale})`, title: `${p.rid} 코멘트 ${p.count}건`, onclick: () => focusTarget(targetOfElement(p.rid)) }, String(p.count)),
      ),
    );
  }
  const st = currentState();
  if ($('sel-state').value !== st && st) $('sel-state').value = st;
  backend?.tickLayout();
};
setInterval(layoutPins, 250);

// ---- 모드, 대상 선택 ------------------------------------------------------
// quiet: 앱에 알리지 않는다(앱의 모드 명령을 세션보다 먼저 적용할 때. 세션을 받은 뒤 한 번 알린다)
const setMode = (mode, quiet = false) => {
  if (mode === 'comment' && (!isOpen() || !canComment())) {
    toast(commentHint(), 5000);
    mode = 'demo';
  }
  const prev = S.mode;
  S.mode = mode;
  lint?.sync();
  $('mode-demo').setAttribute('aria-pressed', String(mode === 'demo'));
  $('mode-comment').setAttribute('aria-pressed', String(mode === 'comment'));
  $('mode-backend')?.setAttribute('aria-pressed', String(mode === 'backend'));
  $('body').classList.toggle('is-comment', mode === 'comment');
  $('body').classList.toggle('is-backend', mode === 'backend');
  frameDoc()?.documentElement.classList.toggle('rv-comment', mode === 'comment');
  $('mode-hint').textContent =
    mode !== 'comment' ? '' : S.stepId ? '코멘트를 남길 단계를 선택하세요' : S.docId ? '표의 행이나 문단을 선택하세요' : '요소를 선택하거나 빈 곳을 눌러 화면 전체에 코멘트를 남기세요';
  // 안내문은 좁은 폭에서 말줄임으로 줄어드므로 전체 글을 툴팁으로 둔다(백엔드 모드에서는 인스펙터가 고쳐 쓴다)
  $('mode-hint').title = $('mode-hint').textContent;
  if (mode !== 'comment') showHover(null);
  backend?.onModeChanged(prev, mode);
  if (!quiet) tell({ type: 'mode', mode });
};
// 고치던 코멘트에 저장하지 않은 수정이 있는지(글·종류·발언자·내부 메모 표시)
const editChanged = () => {
  if (!S.editing) return false;
  const c = S.session?.comments.find((x) => x.id === S.editing);
  if (!c) return Boolean(S.draft.text.trim());
  return S.draft.text !== c.text || S.draft.kind !== c.kind || S.draft.speaker !== c.speaker || Boolean(S.draft.internal) !== Boolean(c.internal);
};
// 미리 채울 글을 쓰던 글에 넣는다(데스크톱 앱의 next_draft 와 같은 규칙).
// 쓰던 글이 없으면 넣고, 있으면 줄을 바꿔 뒤에 붙인다(말없이 버리지 않는다). 이미 들어 있으면 그대로 둔다. 종류는 글을 넣거나 붙였을 때만 바꾼다
const mergeDraft = (current, text) => {
  const cur = current.trim();
  if (!text) return { text: current, changed: false, appended: false };
  if (!cur) return { text, changed: true, appended: false };
  if (cur.includes(text.trim())) return { text: current, changed: false, appended: false };
  return { text: `${cur}\n${text}`, changed: true, appended: true };
};
// preset 은 미리 채울 글과 종류({ text, kind })다. 없어도 된다(백엔드 인스펙터의 '코멘트로 기록' 등이 준다)
const setTarget = async (target, preset) => {
  if (target && (!isOpen() || !canComment())) return toast(commentHint(), 5000);
  const text = target && typeof preset?.text === 'string' && preset.text.trim() ? preset.text : '';
  const kind = target && KINDS.includes(preset?.kind) ? preset.kind : '';
  if (EMBED) {
    // 코멘트는 앱의 오른쪽 패널에서 쓴다. 여기서는 고른 대상(과 미리 채울 글)을 알리고 강조만 한다.
    // 화면이 채운 글(실호출 결과, 빠른 문구)은 우리 쪽이 본 것이므로 발언자를 '우리'로 알린다(내부용 보기 권한이 있을 때)
    S.focusId = target?.id ?? null;
    tell(text || kind ? { type: 'target', target, draft: { text, kind, ...(canInternal() ? { speaker: '우리' } : {}) } } : { type: 'target', target });
    return renderComments();
  }
  // 고치던 코멘트에 저장하지 않은 수정이 있으면 다른 대상을 고르기 전에 묻는다(표의 행 한 번 누름으로 사라지지 않게). 취소는 묻지 않는다
  if (target && editChanged()) {
    const answer = await confirmBox({ title: '고치던 코멘트', text: `${S.editing} 코멘트를 고치던 글을 버리고 다른 대상을 고릅니다.`, ok: '버리고 고르기' });
    if (!answer.ok) return;
  }
  // 고치던 코멘트에서 다른 대상으로 옮기거나 취소하면 그 글은 버린다(새 코멘트로 넘어가지 않게)
  if (S.editing) S.draft = { kind: '의견', speaker: defaultSpeaker(), internal: false, text: '' };
  S.target = target;
  S.editing = null;
  S.focusId = target?.id ?? null;
  const merged = mergeDraft(S.draft.text, text);
  if (merged.changed) {
    S.draft.text = merged.text;
    if (kind) S.draft.kind = kind;
    // 화면이 채운 글(실호출 결과 등)은 우리 쪽이 본 것이다. 고객의 말로 남지 않게 발언자를 '우리'로 둔다(바꿀 수는 있음)
    if (canInternal()) S.draft.speaker = '우리';
  }
  if (target) {
    setRightTab('comments');
  }
  renderComposer();
  renderComments();
  if (target) $('composer').querySelector('textarea')?.focus();
  if (merged.appended) toast('쓰던 글 뒤에 미리 채운 글을 붙였습니다');
};
const API_TARGETS = ['interface', 'api-field', 'entity'];
const focusTarget = (t) => {
  tell({ type: 'focus', target: t });
  S.focusId = t.id;
  setRightTab('comments');
  // API·필드·데이터 모델 대상은 백엔드 API 모드일 때만 인스펙터에서 보인다. 다른 모드에서는 모드를 바꾸지 않고 아래의 예전 길(문서·화면)로 간다
  if (API_TARGETS.includes(t.type) && S.mode === 'backend') {
    if (t.screen && t.screen !== S.screenId) go(t.screen, t.state);
    else if (t.state && t.state !== currentState()) setState(t.state);
    if (!t.screen) S.scope = 'all';
    backend?.onFocusTarget(t);
    renderComments();
    document.querySelector(`#comment-list [data-target="${CSS.escape(t.id)}"]`)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    return;
  }
  if (t.type === 'step' && S.ix.steps.get(t.id) && !S.ix.steps.get(t.id).screen) {
    openStep(t.id);
    document.querySelector(`#comment-list [data-target="${CSS.escape(t.id)}"]`)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    return;
  }
  // API 항목(IF-…:response.x)은 문서에서 그 인터페이스의 행으로 간다
  const docTarget = t.type === 'api-field' ? { ...t, type: 'interface', id: t.id.split(':')[0] } : t;
  // 화면에 묶이지 않은 대상(요구사항·기능·동작 조건·인터페이스)과, 문서를 보던 중에 고른 대상은 문서에서 보여 준다.
  const inOpenDoc = Boolean(S.docId) && currentDoc().sections.some((s) => s.rows.some((r) => r.target.id === docTarget.id));
  // 글 문서의 항목은 번호 앞머리(D01-…)로 문서를 찾는다.
  const proseDoc = t.type === 'section' ? S.docs.find((d) => d.prose && t.id.startsWith(`${d.proseId ?? d.id}-`))?.id : null;
  const docId = inOpenDoc ? S.docId : (proseDoc ?? (!t.screen || S.docId ? DOC_OF_TARGET[docTarget.type] : null));
  if (docId) {
    openDoc(docId, docTarget.id);
    document.querySelector(`#comment-list [data-target="${CSS.escape(t.id)}"]`)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    return;
  }
  // 화면에도 문서에도 묶이지 않은 데이터 모델 코멘트는 볼 곳을 알린다
  if (t.type === 'entity' && !t.screen) toast('데이터 모델은 백엔드 API 모드(3)의 [데이터]에서 볼 수 있습니다');
  if (t.screen && t.screen !== S.screenId) go(t.screen, t.state);
  else if (t.state && t.state !== currentState()) setState(t.state);
  if (t.type === 'element') setTimeout(() => showHover(t.id), 350);
  setTimeout(() => S.mode !== 'comment' && showHover(null), 1800);
  if (!t.screen) S.scope = 'all';
  renderComments();
  document.querySelector(`#comment-list [data-target="${CSS.escape(t.id)}"]`)?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
};
// target 은 값이거나, 누르는 시점의 화면 상태를 읽어야 할 때는 함수다.
// 열린 세션이 없거나 코멘트를 달 권한이 없으면 단추를 두지 않는다(눌러도 할 수 없는 일을 보이지 않게. 무엇을 하면 되는지는 코멘트 칸이 알린다)
const commentButton = (target, label = '코멘트') =>
  isOpen() && canComment() ? h('button', { type: 'button', class: 'tb mini', title: '이 항목에 코멘트', onclick: (e) => (e.stopPropagation(), setTarget(typeof target === 'function' ? target() : target)) }, label) : null;

// ---- 왼쪽: 프로세스, 화면 --------------------------------------------------
const renderNav = () => {
  if (!S.model) return;
  $('nav-process').replaceChildren(
    ...S.model.processes.flatMap((p) => [
      h('div', { class: 'nav-group' }, `${p.id} ${p.name}`),
      ...p.steps.map((st) => {
        const n = countFor((c) => c.target.id === st.id || (st.screen && c.target.screen === st.screen));
        // 화면이 없는 단계(시스템이 하는 처리)는 누르면 가운데에 그 처리의 설명과 호출 흐름을 보인다
        const current = st.screen ? !S.stepId && st.screen === S.screenId : S.stepId === st.id;
        return h(
          'button',
          { type: 'button', class: `nav-item${st.screen ? '' : ' is-system'}${current ? ' is-current' : ''}`, onclick: st.screen ? () => go(st.screen) : () => openStep(st.id) },
          h('span', { class: `actor ${st.actor}` }, st.actor),
          h('span', {}, h('span', { class: 't' }, st.text, st.branch ? h('span', { class: 'branch' }, ` · ${st.branch}`) : null), h('span', { class: 's' }, `${st.id}${st.screen ? ` · ${st.screen}` : ''}`)),
          h('span', { class: 'row' }, n ? h('span', { class: 'count' }, String(n)) : null, isOpen() && canComment() ? h('span', { role: 'button', tabIndex: 0, class: 'tb mini', title: '이 단계에 코멘트', onclick: (e) => (e.stopPropagation(), setTarget({ type: 'step', id: st.id, label: st.text, screen: st.screen ?? '', state: '' })) }, '＋') : null),
        );
      }),
    ]),
  );
  $('nav-screens').replaceChildren(
    ...S.model.apps.flatMap((app) => [
      h('div', { class: 'nav-group' }, `${app.label} 화면`),
      ...S.model.screens
        .filter((sc) => sc.app === app.id)
        .map((sc) => {
          const n = countFor((c) => c.target.screen === sc.id);
          return h('button', { type: 'button', class: `nav-item${sc.id === S.screenId ? ' is-current' : ''}`, onclick: () => go(sc.id) }, h('span', {}), h('span', {}, h('span', { class: 't' }, sc.title), h('span', { class: 's' }, sc.id)), n ? h('span', { class: 'count' }, String(n)) : h('span', {}));
        }),
      ...(S.model.planned ?? [])
        .filter((sc) => sc.app === app.id)
        .map((sc) => {
          const n = countFor((c) => c.target.id === sc.id);
          const target = { type: 'screen', id: sc.id, label: sc.title, context: `화면 목록 · ${sc.status}`, screen: '', state: '' };
          return h(
            'div',
            { class: 'nav-item is-static is-planned', title: sc.status === '보류' ? `${sc.desc}\n협의 필요: ${sc.ask ?? ''}` : sc.desc },
            h('span', {}),
            h('span', {}, h('span', { class: 't' }, sc.title), h('span', { class: 's' }, sc.id), h('span', { class: 's plan-desc' }, sc.desc)),
            h('span', { class: 'row' }, n ? h('span', { class: 'count' }, String(n)) : null, h('span', { class: `plan-tag ${sc.status === '보류' ? 'is-hold' : ''}` }, sc.status), isOpen() && canComment() ? h('span', { role: 'button', tabIndex: 0, class: 'tb mini', title: '이 화면에 코멘트', onclick: () => setTarget(target) }, '＋') : null),
          );
        }),
    ]),
  );
  $('nav-docs').replaceChildren(
    h('div', { class: 'nav-group' }, '설계 문서'),
    ...S.docs.map((doc) => {
      const ids = new Set(doc.sections.flatMap((s) => s.rows.map((r) => r.target.id)));
      const n = countFor((c) => ids.has(c.target.id));
      const size = doc.prose ? `${doc.sections.filter((s) => s.number !== '0').length}절` : `${doc.sections.reduce((sum, s) => sum + s.rows.length, 0)}항목`;
      return h('button', { type: 'button', class: `nav-item${doc.id === S.docId ? ' is-current' : ''}`, onclick: () => openDoc(doc.id) }, h('span', { class: 'doc-no' }, doc.no), h('span', {}, h('span', { class: 't' }, doc.title), h('span', { class: 's' }, size)), h('span', { class: 'row' }, n ? h('span', { class: 'count' }, String(n)) : null));
    }),
    h('div', { class: 'nav-summary' }, '표의 행과 문단마다 코멘트를 달 수 있음. 02~05, 08의 목록 표는 설계 원본에서 뽑은 것. 11은 문서들의 연결을 모은 표'),
  );
  const built = S.model.screens.length;
  const planned = (S.model.planned ?? []).filter((sc) => sc.status === '예정').length;
  const hold = (S.model.planned ?? []).filter((sc) => sc.status === '보류').length;
  $('nav-screens').prepend(h('div', { class: 'nav-summary' }, `화면 ${built + planned}개 중 ${built}개 작성${hold ? ` · 보류 ${hold}개` : ''}`));
};

// ---- 가운데: 문서 보기 ----------------------------------------------------
// 설계 원본에서 뽑은 문서(요구사항·기능·프로세스·화면·인터페이스)는 표로, 글로 쓴 문서(개요·아키텍처 등)는 글 그대로 보인다.
// 표의 행, 문단, 목록 항목, 그림, 절 제목마다 코멘트를 달 수 있다.
const currentDoc = () => S.docs.find((d) => d.id === S.docId);
const showStage = () => {
  const doc = Boolean(S.docId || S.stepId);
  $('doc-area').hidden = !doc;
  $('stage-area').hidden = doc;
  $('width-seg').hidden = doc;
  $('sel-state').parentElement.hidden = doc;
  $('body').classList.toggle('is-doc', doc);
  if (!doc) fit();
};
const openDoc = (docId, focusId) => {
  if (!S.docs.some((d) => d.id === docId)) return;
  S.stepId = null;
  S.docId = docId;
  S.scope = 'all'; // 문서의 코멘트는 화면에 묶이지 않으므로 전체 범위로 본다
  if (focusId) S.focusId = focusId;
  showStage();
  showHover(null);
  renderNav();
  renderStageBar();
  renderDoc();
  renderComments();
  backend?.onModelOrScreenChanged(false);
  if (focusId) $('doc').querySelector(`[data-target="${CSS.escape(focusId)}"]`)?.scrollIntoView({ block: 'center' });
  else $('doc-area').scrollTop = 0;
};
// ---- 가운데: 시스템 단계 --------------------------------------------------
// 화면이 없는 프로세스 단계(메일 발송, 주기 실행, 외부에서 오는 결과 반영)를 누르면 그 처리가 무엇인지 보인다.
// 원본의 단계에 적은 actions(그 처리가 들어 있는 호출 흐름)를 그대로 펼치고, 화면 버튼 안에서 일어나는 처리면 그 버튼으로 가는 길을 준다.
const callersOf = (actionId) =>
  S.model.screens.flatMap((sc) => sc.elements.filter((e) => e.action === actionId).map((e) => ({ screen: sc, element: e })));
const openStep = (stepId) => {
  if (!S.ix.steps.get(stepId)) return;
  S.docId = null;
  S.stepId = stepId;
  S.scope = 'all'; // 화면에 묶이지 않은 단계이므로 전체 코멘트에서 이 단계의 것을 강조한다
  S.focusId = stepId;
  showStage();
  showHover(null);
  renderNav();
  renderStageBar();
  renderStep();
  renderComments();
  backend?.onModelOrScreenChanged(false);
  $('doc-area').scrollTop = 0;
};
const renderStep = () => {
  const st = S.ix.steps.get(S.stepId);
  if (!st) return;
  const target = { type: 'step', id: st.id, label: st.text, screen: '', state: '' };
  const n = countFor((c) => c.target.id === st.id);
  const fnRows = (st.functions ?? []).map((id) => S.ix.functions.get(id)).filter(Boolean);
  const acts = (st.actions ?? []).map((id) => S.ix.actions.get(id)).filter(Boolean);
  // 처리 흐름이 없는 단계(화면 안에서 하는 처리)는 그 기능을 보이는 화면 항목으로 안내한다
  const shown = acts.length ? [] : [...S.ix.elements.values()].filter((e) => (st.functions ?? []).includes(e.function));
  const openScreen = (screenId, label) => h('button', { type: 'button', class: 'tb mini', onclick: () => go(screenId) }, label);
  $('doc').classList.remove('is-prose');
  const parts = [
    h('h1', {}, `${st.id} ${st.text}`),
    h('p', { class: 'doc-intro' }, `${st.process.id} ${st.process.name} · ${st.actor}${st.branch ? ` · ${st.branch}` : ''} · 화면이 없는 단계`),
    h(
      'div',
      { class: 'row' },
      commentButton(target, '이 단계에 코멘트') ?? h('span', { class: 'meta' }, commentHint()),
      n ? h('button', { type: 'button', class: 'count', title: '이 단계의 코멘트 보기', onclick: () => focusTarget(target) }, String(n)) : null,
    ),
    h('h2', {}, '관련 기능'),
    h(
      'ul',
      {},
      fnRows.map((f) =>
        h('li', {}, h('span', { class: 'mono' }, f.id), ` ${f.name}`, (f.requirements ?? []).length ? h('div', { class: 'meta' }, f.requirements.map((r) => `${r} ${S.ix.requirements.get(r)?.text ?? ''}`).join(' · ')) : null),
      ),
    ),
    acts.length ? h('h2', {}, '처리 흐름') : null,
    ...acts.map((a) => {
      const callers = callersOf(a.id);
      return h(
        'section',
        { class: 'step-flow' },
        h(
          'p',
          { class: 'doc-note' },
          a.system
            ? `일어나는 때: ${a.trigger}`
            : ['화면에서 이 버튼을 누를 때 함께 일어남: ', ...callers.map((c) => h('span', {}, `${c.screen.id} ${c.screen.title} > ${c.element.label} `, openScreen(c.screen.id, '화면 열기'), ' '))],
        ),
        actionCard(a),
        h('div', { class: 'row' }, h('button', { type: 'button', class: 'tb mini', onclick: () => (setRightTab('flow'), showAction(a, true), tell({ type: 'action', id: a.id, screen: null, picked: true })) }, '호출 흐름 그림으로 보기')),
      );
    }),
    shown.length ? h('h2', {}, '화면에서 보는 곳') : null,
    shown.length
      ? h(
          'ul',
          {},
          shown.map((e) => h('li', {}, h('span', { class: 'mono' }, e.id), ` ${S.ix.screens.get(e.screen)?.title ?? ''} > ${e.label} `, openScreen(e.screen, '화면 열기'))),
        )
      : null,
  ];
  $('doc').replaceChildren(...parts.filter(Boolean));
  // 가운데의 처리 흐름은 움직이지 않는 설명이므로 모든 단계를 밝게 보인다(오른쪽 호출 흐름은 차례로 밝아짐)
  for (const row of $('doc').querySelectorAll('.steps .step')) row.classList.add('shown');
};

// 글 안의 굵게·코드 표시를 요소로 바꾼다. 글자는 텍스트로만 넣는다.
const inline = (text) => inlineTokens(text).map((tk) => (tk.t === 'b' ? h('strong', {}, tk.v) : tk.t === 'code' ? h('code', {}, tk.v) : tk.v));
const unitActions = (target, open) => {
  const n = countFor((c) => c.target.id === target.id);
  return h('span', { class: 'prose-act' }, n ? h('button', { type: 'button', class: 'count', title: '이 항목의 코멘트 보기', onclick: (e) => (e.stopPropagation(), focusTarget(target)) }, String(n)) : null, open ? commentButton(target) : null);
};
const unit = (tag, target, cls, open, ...children) =>
  h(tag, { 'data-target': target.id, class: `prose-unit ${cls}${S.focusId === target.id ? ' is-selected' : ''}`, onclick: (e) => S.mode === 'comment' && (e.stopPropagation(), setTarget(target)) }, h('span', { class: 'prose-body' }, ...children), unitActions(target, open));
const proseBlock = (block, open) => {
  // 내부 메모 블록(:::internal)은 내부용 보기에서만 그린다(서버가 회의용 글 문서에서 빼지만, 늦게 온 내부용 응답 등으로 남아도 회의 화면에 두지 않게)
  if (block.kind === 'internal') return S.view === 'internal' ? h('div', { class: 'inner prose-internal' }, block.text) : null;
  if (block.kind === 'p') return unit('div', block.target, 'prose-p', open, inline(block.text));
  if (block.kind === 'figure') return unit('figure', block.target, 'prose-figure', open, h('img', { src: `${BASE}/v/${S.versionId}/assets/${block.src}`, alt: block.alt }), h('figcaption', {}, block.alt));
  if (block.kind === 'list') return h(block.ordered ? 'ol' : 'ul', { class: 'prose-list' }, ...block.items.map((item) => unit('li', item.target, `prose-item${item.depth ? ' is-sub' : ''}`, open, inline(item.text))));
  return h(
    'table',
    { class: 'doc-table' },
    h('thead', {}, h('tr', {}, ...block.columns.map((c) => h('th', { scope: 'col' }, c)), h('th', { scope: 'col', class: 'doc-act' }, '코멘트'))),
    h(
      'tbody',
      {},
      ...block.rows.map((row) =>
        h(
          'tr',
          { 'data-target': row.target.id, class: S.focusId === row.target.id ? 'is-selected' : '', onclick: () => S.mode === 'comment' && setTarget(row.target) },
          // 원본에서 뽑은 표는 글자를 그대로 넣는다(번호는 한 덩어리로). 내부용 보기에서는 둘째 칸 아래에 내부 메모를 붙인다.
          ...row.cells.map((text, i) =>
            block.generated
              ? h('td', { class: i === 0 && !block.plain ? 'mono' : '' }, withIds(text), i === 1 && S.view === 'internal' && row.internal ? h('div', { class: 'inner' }, row.internal) : null)
              : h('td', { class: text.length <= 8 ? 'nw' : '' }, inline(text)),
          ),
          h('td', { class: 'doc-act' }, unitActions(row.target, open)),
        ),
      ),
    ),
  );
};
const renderProse = (doc, open) => [
  h('h1', {}, `${doc.no} ${doc.title}`),
  ...doc.sections.flatMap((section) => [
    section.number === '0' ? null : unit(section.level === 2 ? 'h2' : 'h3', section.target, 'prose-heading', open, section.title, section.screen ? h('button', { type: 'button', class: 'tb mini', onclick: (e) => (e.stopPropagation(), go(section.screen)) }, '화면 열기') : null),
    ...section.blocks.map((block) => proseBlock(block, open)),
  ]),
];
// 표 안의 번호(RQ-BK-01 등)는 줄 중간에서 끊기지 않게 한 덩어리로 넣는다. 글자는 그대로 두고 감싸기만 한다.
const ID_IN_TEXT = /\b(?:RQ|FN|RL|PR|IF|UI|ACT|ENT)-[A-Z]{2}-\d{2,3}(?:-\d{2})?\b/g;
const withIds = (value) => {
  const text = String(value ?? '');
  const parts = [];
  let last = 0;
  for (const m of text.matchAll(ID_IN_TEXT)) {
    if (m.index > last) parts.push(text.slice(last, m.index));
    parts.push(h('span', { class: 'nb' }, m[0]));
    last = m.index + m[0].length;
  }
  if (last < text.length) parts.push(text.slice(last));
  return parts;
};
const renderDoc = () => {
  const doc = currentDoc();
  if (!doc) return;
  const open = isOpen();
  const keep = $('doc-area').scrollTop;
  $('doc').classList.toggle('is-prose', Boolean(doc.prose));
  if (doc.prose) {
    $('doc').replaceChildren(...renderProse(doc, open).filter(Boolean));
    $('doc-area').scrollTop = keep;
    return;
  }
  $('doc').replaceChildren(
    ...[
      h('h1', {}, `${doc.no} ${doc.title}`),
      h('p', { class: 'doc-intro' }, doc.intro),
      ...doc.sections.flatMap((section) => [
        h('h2', { id: `doc-${section.id}` }, section.title, section.screen ? h('button', { type: 'button', class: 'tb mini', onclick: () => go(section.screen) }, '화면 열기') : null),
        section.note ? h('p', { class: 'doc-note' }, section.note) : null,
        h(
          'table',
          { class: 'doc-table' },
          h('thead', {}, h('tr', {}, ...section.columns.map((c) => h('th', { scope: 'col' }, c)), h('th', { scope: 'col', class: 'doc-act' }, '코멘트'))),
          h(
            'tbody',
            {},
            ...section.rows.map((row) => {
              const n = countFor((c) => c.target.id === row.target.id);
              return h(
                'tr',
                { 'data-target': row.target.id, class: S.focusId === row.target.id ? 'is-selected' : '', onclick: () => S.mode === 'comment' && setTarget(row.target) },
                ...row.cells.map((text, i) => h('td', { class: i === 0 && !section.plain ? 'mono' : '' }, withIds(text), i === 1 && S.view === 'internal' && row.internal ? h('div', { class: 'inner' }, row.internal) : null)),
                h('td', { class: 'doc-act' }, n ? h('button', { type: 'button', class: 'count', title: '이 항목의 코멘트 보기', onclick: (e) => (e.stopPropagation(), focusTarget(row.target)) }, String(n)) : null, open ? commentButton(row.target) : null),
              );
            }),
          ),
        ),
      ]),
    ].filter(Boolean),
  );
  $('doc-area').scrollTop = keep;
};

// 무대 막대의 제목. 좁은 폭에서는 안내문 다음으로 말줄임으로 줄어드므로 전체 이름은 툴팁으로 보인다
const setStageTitle = (text) => {
  $('screen-title').textContent = text;
  $('screen-title').title = text;
};
const renderStageBar = () => {
  lint?.sync();
  if (S.stepId) {
    const st = S.ix.steps.get(S.stepId);
    $('screen-id').textContent = '시스템 단계';
    setStageTitle(st ? `${st.id} ${st.text}` : '');
    return;
  }
  if (S.docId) {
    $('screen-id').textContent = '문서';
    setStageTitle(currentDoc() ? `${currentDoc().no} ${currentDoc().title}` : '');
    return;
  }
  const sc = screen();
  if (!sc) return;
  $('screen-id').textContent = sc.id;
  setStageTitle(sc.title);
  const widths = S.model.apps.find((a) => a.id === sc.app).widths;
  $('width-seg').hidden = widths.length < 2;
  $('sel-state').parentElement.hidden = sc.states.length < 2;
  $('width-seg').replaceChildren(...widths.map((w) => h('button', { type: 'button', 'aria-pressed': String(S.width === w), onclick: () => ((S.width = w), (S.widthByApp[sc.app] = w), renderStageBar(), fit()) }, DEVICES[w].label)));
  $('sel-state').replaceChildren(...sc.states.map((st) => h('option', { value: st.id }, st.label)));
  $('sel-state').value = currentState() || sc.states[0].id;
};

// ---- 오른쪽: 코멘트 -------------------------------------------------------
const setRightTab = (tab) => {
  showPanel('right', true);
  S.rightTab = tab;
  for (const b of document.querySelectorAll('[data-right]')) b.setAttribute('aria-pressed', String(b.dataset.right === tab));
  for (const name of ['comments', 'flow', 'items']) $(`pane-${name}`).hidden = name !== tab;
};
const targetLine = (t, clickable) =>
  h(clickable ? 'button' : 'span', { type: clickable ? 'button' : null, class: 'target', onclick: clickable ? () => focusTarget(t) : null }, h('span', { class: 'mono' }, t.id), h('span', {}, [TYPE_LABEL[t.type], t.label, t.state && t.type !== 'step' ? `상태 ${screenStateLabel(t)}` : ''].filter(Boolean).join(' · ')));
const screenStateLabel = (t) => S.ix.screens.get(t.screen)?.states.find((s) => s.id === t.state)?.label ?? t.state;
const picker = (label, options, value, onPick) =>
  h('label', { class: 'comment-choice' }, label,
    h('select', { value, onchange: (e) => onPick(e.target.value) }, options.map((o) => h('option', { value: o }, o))),
  );

const renderComposer = () => {
  const host = $('composer');
  if (!isOpen() || !canComment()) {
    // 코멘트를 달 수 없을 때: 세션 상태와 권한에 맞춰 무엇을 하면 되는지 알린다. [새 세션]은 세션을 열 수 있는 사람에게만 둔다
    // 회의용 보기·고객에게도 보이므로 계약을 고칠 수 있다는 말과 도구 이름을 쓰지 않는다
    const hint = commentHint();
    const canStart = isOwner() && canComment() && S.versions.length > 0 && !isWorkVersion();
    // 다른 버전의 세션을 읽기 전용으로 보는 중이면 그 세션의 기준 버전으로 돌아가는 길을 둔다(목록에 그 버전이 있을 때)
    const back =
      sessionElsewhere() && S.versions.some((v) => v.id === S.session.versionId)
        ? h(
            'button',
            { type: 'button', class: 'tb mini', 'data-fk': 'session-back', onclick: guard(() => selectSession(S.session.id)) },
            S.session.status === 'open' ? `${S.session.versionId} 버전으로 돌아가 코멘트 달기` : `${S.session.versionId} 버전으로 돌아가기`,
          )
        : null;
    return host.replaceChildren(
      h(
        'div',
        { class: 'card empty' },
        hint,
        canStart || back ? h('div', { class: 'row' }, back, canStart ? h('button', { type: 'button', class: 'tb primary', onclick: openNewSession }, '새 세션') : null) : null,
      ),
    );
  }
  if (!S.target)
    return host.replaceChildren(
      h(
        'div',
        { class: 'card empty' },
        S.mode === 'backend'
          ? 'API, 필드 또는 테이블에서 코멘트 아이콘을 누르세요.'
          : '코멘트 모드에서 의견을 남길 요소를 선택하세요.',
        h(
          'div',
          { class: 'row' },
          h('button', { type: 'button', class: 'tb mini', onclick: () => setTarget(targetOfScreen()) }, '화면 전체'),
          h('button', { type: 'button', class: 'tb mini', onclick: () => setTarget({ type: 'general', id: 'GENERAL', label: '화면에 속하지 않는 의견', screen: '', state: '' }) }, '전체 의견'),
        ),
      ),
    );

  const d = S.draft;
  const el = S.target.type === 'element' ? S.ix.elements.get(S.target.id) : null;
  const isApiTarget = API_TARGETS.includes(S.target.type) || S.mode === 'backend';
  const text = h('textarea', {
    'aria-label': '코멘트 내용',
    placeholder: isApiTarget
      ? 'API 변경 사항을 적으세요. 실제 개인정보는 적지 않습니다.'
      : '의견이나 합의 내용을 적으세요. 실제 개인정보는 적지 않습니다.',
    value: d.text,
    oninput: (e) => (d.text = e.target.value),
    onkeydown: (e) => (e.metaKey || e.ctrlKey) && e.key === 'Enter' && submit(),
  });
  const submit = guard(async () => {
    if (!d.text.trim()) return toast('내용을 적어 주십시오');
    // 내부용 보기 권한이 없는 사람(고객)은 발언자를 고르지 않고 내부 메모로 쓰지 않는다(서버도 그렇게 적는다)
    const body = canInternal() ? { kind: d.kind, speaker: d.speaker, internal: Boolean(d.internal), text: d.text } : { kind: d.kind, speaker: '고객', text: d.text };
    if (S.editing) await api('PATCH', `/api/sessions/${S.session.id}/comments/${S.editing}`, body);
    else await api('POST', `/api/sessions/${S.session.id}/comments`, { ...body, target: S.target });
    Object.assign(d, { text: '', kind: '의견', internal: false });
    const keep = S.target.id;
    S.target = null;
    S.editing = null;
    // 다시 받는 사이 다른 세션을 골랐으면 그 세션을 두고 단 코멘트의 대상을 강조하지 않는다
    if (!(await reloadSession())) return;
    S.focusId = keep;
    renderComments();
  });
  host.replaceChildren(
    h(
      'div',
      { class: 'card composer' },
      h('div', { class: 'row' }, h('strong', {}, S.editing ? `${S.editing} 수정` : '새 코멘트'), targetLine(S.target, false)),
      el ? h('p', { class: 'note' }, el.desc) : S.target.context ? h('p', { class: 'note' }, S.target.context) : null,
      h(
        'div',
        { class: 'row' },
        picker('종류', KINDS, d.kind, (v) => (d.kind = v)),
        canInternal() ? picker('발언자', SPEAKERS, d.speaker, (v) => (d.speaker = v)) : null,
      ),
      isApiTarget
        ? h(
            'select',
            {
              'aria-label': '코멘트 예시 삽입',
              'data-fk': 'comment-preset',
              onchange: (e) => {
                const pr = API_COMMENT_PRESETS[e.target.value];
                if (!pr) return;
                d.kind = pr.kind;
                d.text = d.text.trim() ? `${d.text.trim()}\n${pr.text}` : pr.text;
                // 빠른 문구를 고객의 발언으로 기록하지 않는다.
                if (canInternal()) d.speaker = '우리';
                renderComposer();
                $('composer').querySelector('textarea')?.focus();
              },
            },
            h('option', { value: '', disabled: true, selected: true }, '코멘트 예시 삽입…'),
            API_COMMENT_PRESETS.map((pr, i) => h('option', { value: String(i) }, pr.label)),
          )
        : null,
      text,
      h(
        'div',
        { class: 'row' },
        // 내부 메모 체크는 내부용 보기 권한이 있는 사람에게만 그린다(고객이 체크해도 서버는 받지 않는다)
        canInternal() ? h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: d.internal, onchange: (e) => (d.internal = e.target.checked) }), '내부 메모 · 회의용에서 숨김') : null,
        h('span', { class: 'spacer' }),
        h('button', { type: 'button', class: 'tb', onclick: () => setTarget(null) }, '취소'),
        h('button', { type: 'button', class: 'tb primary', title: '⌘ 또는 Ctrl + Enter', onclick: submit }, S.editing ? '저장' : '등록'),
      ),
    ),
  );
};

const renderComments = () => {
  const all = comments();
  $('n-comments').textContent = all.length ? String(all.length) : '';
  for (const b of document.querySelectorAll('[data-scope]')) b.setAttribute('aria-pressed', String(b.dataset.scope === S.scope));
  const list = S.scope === 'screen' ? all.filter((c) => c.target.screen === S.screenId) : all;
  const responses = S.session?.responses?.items ?? {};
  $('comment-list').replaceChildren(
    ...(list.length
      ? list.map((c) => {
          const reply = responses[c.id];
          return h(
            'article',
            { class: `card${S.focusId === c.target.id ? ' is-selected' : ''}`, 'data-target': c.target.id },
            h('div', { class: 'row' }, h('span', { class: 'mono' }, c.id), h('span', { class: `chip ${cls(c.kind)}` }, c.kind), h('span', { class: 'chip' }, c.speaker), c.author?.name ? h('span', { class: 'meta' }, c.author.name) : null, c.internal ? h('span', { class: 'chip 내부' }, '내부') : null, c.include === false ? h('span', { class: 'chip', title: '확정해 공유할 때 빠지고, 회의용 보기와 고객 화면에 나오지 않습니다' }, '공유 제외') : null, h('span', { class: 'spacer' }), h('span', { class: 'meta' }, when(c.updatedAt ?? c.createdAt))),
            targetLine(c.target, true),
            h('p', { class: 'text' }, c.text),
            reply
              ? h(
                  'div',
                  { class: 'reply' },
                  h(
                    'div',
                    { class: 'row' },
                    h('span', { class: `chip ${cls(reply.status)}` }, reply.status),
                    reply.version ? h('span', { class: 'meta' }, `반영 버전 ${reply.version}`) : null,
                    // 내부 메모의 처리 결과는 고객에게 보내지 않는다(서버가 뺀다)
                    c.internal ? h('span', { class: 'chip 내부', title: '내부 메모의 처리 결과는 회의용 보기와 고객 화면에 나오지 않습니다' }, '내부(고객에게 안 보임)') : null,
                  ),
                  reply.note ? h('p', { class: 'text' }, reply.note) : null,
                )
              : null,
            isOpen() && canEdit(c)
              ? h(
                  'div',
                  { class: 'row' },
                  h('button', { type: 'button', class: 'tb mini', onclick: () => editComment(c) }, '수정'),
                  h('button', { type: 'button', class: 'tb mini danger', onclick: guard(() => deleteComment(c)) }, '삭제'),
                )
              : null,
          );
        })
      : [h('div', { class: 'card empty' }, S.session ? (S.scope === 'screen' ? '이 화면에는 아직 코멘트가 없습니다.' : '아직 코멘트가 없습니다.') : '세션을 선택하면 코멘트가 보입니다.')]),
  );
  if (S.docId) renderDoc();
  if (S.stepId) renderStep();
  backend?.onCommentsChanged();
};
// 코멘트 지우기. 되돌릴 수 없으므로 한 번 더 묻는다(코멘트 목록과 검토 · 확정 표가 함께 쓴다). 지운 것은 서버가 세션 기록에 남긴다.
// 지우고 다시 받은 세션을 반영했으면 true(다시 받는 사이 다른 세션을 골랐으면 false 라 검토 · 확정 표를 다시 그리지 않는다)
const deleteComment = async (c) => {
  const answer = await confirmBox({ title: '코멘트 삭제', text: `${c.id} 코멘트를 지웁니다. 되돌릴 수 없습니다. 세션 기록에 지운 사람과 글 앞부분이 남습니다.`, ok: '삭제' });
  if (!answer.ok) return false;
  await api('DELETE', `/api/sessions/${S.session.id}/comments/${c.id}`);
  return reloadSession();
};
const editComment = (c) => {
  S.target = c.target;
  S.editing = c.id;
  S.draft = { kind: c.kind, speaker: c.speaker, internal: Boolean(c.internal), text: c.text };
  renderComposer();
  $('composer').querySelector('textarea')?.focus();
};

// ---- 오른쪽: 호출 흐름 -----------------------------------------------------
const DIAGRAM = [
  ['사용자', ['browser']],
  ['진입', ['cdn', 'cognito', 'apigw']],
  ['전달', ['alb']],
  ['서비스 (ECS Fargate)', ['svc:directory', 'svc:visit', 'svc:clinical', 'svc:payments']],
  [null, ['svc:payment-webhook', 'svc:account-admin', 'svc:audit', 'svc:pdf-worker']],
  ['데이터 · 연계', ['rds', 's3', 'ses', 'chime']],
  [null, ['sqs', 'events', 'pg']],
];
// 구성도의 줄. 위에 정해 둔 배치가 이 원본의 구성 요소를 다 담으면 그대로 쓰고, 아니면 원본에서 줄을 만든다:
// 구성 요소의 묶음(group)과 서비스를, 호출 흐름에서 처음 나오는 차례가 이른 것부터 놓는다(어느 흐름에도 나오지 않는 묶음은 뒤에 원본의 차례대로).
const diagramRows = () => {
  const fixed = DIAGRAM.map(([label, ids]) => [label, ids.filter((id) => S.ix.nodes.has(id))]).filter(([, ids]) => ids.length);
  const placed = new Set(fixed.flatMap(([, ids]) => ids));
  if ([...S.ix.nodes.keys()].every((id) => placed.has(id))) return fixed;
  const rows = [];
  for (const r of S.model.resources) {
    const row = rows.find(([group]) => group === (r.group ?? ''));
    if (row) row[1].push(r.id);
    else rows.push([r.group ?? '', [r.id]]);
  }
  if (S.model.services.length) rows.push(['서비스', S.model.services.map((sv) => `svc:${sv.id}`)]);
  const position = (ids) => {
    const firsts = S.model.actions.map((a) => a.steps.findIndex((st) => ids.includes(st.node) || (st.with ?? []).some((w) => ids.includes(w)))).filter((i) => i >= 0);
    return firsts.length ? firsts.reduce((sum, i) => sum + i, 0) / firsts.length : Infinity;
  };
  return rows
    .map((row, i) => [position(row[1]), i, row])
    .sort((x, y) => x[0] - y[0] || x[1] - y[1])
    .map(([, , row]) => row);
};
const renderDiagram = () => {
  $('diagram').replaceChildren(
    h(
      'div',
      { class: 'diagram' },
      diagramRows().flatMap(([label, ids]) => [
        label ? h('div', { class: 'd-label' }, label) : null,
        h(
          'div',
          { class: 'd-row' },
          ids.map((id) => {
            const n = S.ix.nodes.get(id);
            return h('button', { type: 'button', class: 'd-node', 'data-node': id, title: `${n.desc ?? n.sub ?? ''}${isOpen() ? ' (누르면 코멘트)' : ''}`, onclick: () => setTarget({ type: n.type, id, label: `${n.label} ${n.sub ?? ''}`.trim(), screen: '', state: '' }) }, n.label, n.sub ? h('small', {}, n.sub) : null);
          }),
        ),
      ]),
    ),
  );
};
const actionCard = (a) => {
  const fn = S.ix.functions.get(a.function);
  const itf = S.ix.interfaces.get(a.interface);
  const chips = (ids) => (ids ?? []).map((id) => h('span', { class: `chip ${cls(S.ix.rules.get(id)?.status ?? '')}`, title: S.ix.rules.get(id)?.text ?? '' }, id));
  // 기존 코드의 대응(기존 API 와 소스 위치)은 내부용 보기에서만 보인다(회의용 보기와 고객 화면에는 칩을 두지 않는다. 서버도 위치를 보내지 않는다).
  // 리빌드 초안은 위치를 asIs.internal(file·line·handler)에, 예전 원본은 asIs.file(그보다 앞은 source)에 둔다(asIsSummary)
  const asIsText = S.view === 'internal' ? asIsSummary(itf?.asIs) || null : null;
  return h(
    'div',
    { class: 'card' },
    h('div', { class: 'row' }, h('strong', {}, a.label), h('span', { class: 'meta' }, a.trigger), h('span', { class: 'spacer' }), h('button', { type: 'button', class: 'tb mini', onclick: () => showAction(a, true) }, '다시 재생')),
    h('dl', { class: 'kv' }, a.access ? h('dt', {}, '권한') : null, a.access ? h('dd', {}, a.access) : null, h('dt', {}, '기능'), h('dd', { class: 'row' }, h('span', { class: 'mono' }, fn.id), fn.name, commentButton({ type: 'function', id: fn.id, label: fn.name, screen: '', state: '' })), itf ? h('dt', {}, '인터페이스') : null, itf ? h('dd', { class: 'row' }, h('span', { class: 'mono' }, itf.id), itf.name, commentButton({ type: 'interface', id: itf.id, label: `${itf.method} ${itf.path}`, screen: '', state: '' })) : null),
    itf ? h('div', { class: 'api' }, h('b', {}, itf.method), ` ${itf.path}`) : h('div', { class: 'api' }, '화면이 부르지 않는 처리(시스템)'),
    asIsText ? h('div', { class: 'row', 'data-fk': 'flow-as-is' }, h('span', { class: 'chip as-is' }, 'AS-IS'), h('span', { class: 'meta' }, asIsText)) : null,
    h(
      'ol',
      { class: 'steps' },
      a.steps.map((st, i) => {
        const node = S.ix.nodes.get(st.node);
        const inner = S.view === 'internal' && st.internal ? h('div', { class: 'inner' }, [st.internal.data ? `데이터: ${Array.isArray(st.internal.data) ? st.internal.data.join(', ') : st.internal.data}` : null, st.internal.audit ? `감사 기록: ${st.internal.audit}` : null, st.internal.note].filter(Boolean).map((line) => h('div', {}, line))) : null;
        return h(
          'li',
          { class: 'step', 'data-step': String(i) },
          h('span', { class: 'n' }, String(i + 1)),
          h('div', {}, h('div', { class: 'where' }, `${node.type === 'service' ? `${node.label} · ${node.sub}` : node.label}${st.with ? ` + ${st.with.map((w) => S.ix.nodes.get(w).label).join(', ')}` : ''}${st.after ? ' (응답 후 처리)' : ''}`), h('div', { class: 'what' }, st.text), st.rules ? h('div', { class: 'row' }, chips(st.rules)) : null, inner),
          commentButton({ type: 'flow-step', id: `${a.id}#${i + 1}`, label: `${a.label} ${i + 1}단계 ${node.label}`, context: st.text, screen: '', state: '' }),
        );
      }),
    ),
    h('p', { class: 'note' }, `결과: ${a.result}`),
  );
};
const markFlow = (a, upto) => {
  for (const n of document.querySelectorAll('.d-node')) {
    n.classList.remove('on', 'done');
    n.querySelector('i')?.remove();
  }
  a.steps.forEach((st, i) => {
    const row = document.querySelector(`#flow-current [data-step="${i}"]`);
    row?.classList.toggle('shown', i <= upto);
    row?.classList.toggle('on', i === upto);
    if (i > upto) return;
    for (const id of [st.node, ...(st.with ?? [])]) {
      const n = document.querySelector(`.d-node[data-node="${id}"]`);
      if (!n) continue;
      n.classList.add(i === upto ? 'on' : 'done');
      if (!n.querySelector('i')) n.append(h('i', {}, String(i + 1)));
    }
  });
};
const showAction = (a, animate) => {
  clearInterval(S.flow.timer);
  S.flow.current = a;
  $('flow-current').replaceChildren(actionCard(a));
  if (!animate) return markFlow(a, a.steps.length);
  let i = 0;
  markFlow(a, 0);
  S.flow.timer = setInterval(() => {
    i += 1;
    markFlow(a, i);
    if (i >= a.steps.length) clearInterval(S.flow.timer);
  }, 480);
};
const renderFlowLog = () => {
  $('flow-log').replaceChildren(
    ...[
      S.flow.log.length > 1 ? h('div', { class: 'sec' }, '앞선 동작') : null,
      ...S.flow.log.slice(1, 12).map((entry) => h('button', { type: 'button', class: 'item', onclick: () => showAction(entry.action, false) }, h('span', {}, h('span', { class: 'mono' }, `${entry.screen} `), entry.action.label), h('span', { class: 'meta' }, entry.at))),
    ].filter(Boolean),
  );
};
const playAction = (id, screenId) => {
  const a = S.ix?.actions.get(id);
  if (!a) return;
  S.flow.log.unshift({ action: a, screen: screenId ?? S.screenId, at: new Date().toLocaleTimeString('ko-KR', { hour: '2-digit', minute: '2-digit', second: '2-digit' }) });
  if ($('follow-flow').checked && S.mode === 'demo' && !S.target) setRightTab('flow');
  showAction(a, true);
  renderFlowLog();
  tell({ type: 'action', id, screen: screenId ?? S.screenId });
};
window.addEventListener('message', (e) => {
  if (e.origin !== location.origin || !['isos-demo', 'feedev-demo'].includes(e.data?.source) || e.data.type !== 'action') return;
  // 셸이 다시 읽은 화면이 열리며 저절로 낸 동작
  const doc = frameDoc();
  if (reread && doc !== reread.seen && doc?.location.pathname === reread.path) return;
  playAction(String(e.data.id), typeof e.data.screen === 'string' ? e.data.screen : null);
});

// ---- 오른쪽: 화면 항목 -----------------------------------------------------
const renderItems = () => {
  const sc = screen();
  if (!sc) return;
  const ruleIds = [...new Set(sc.elements.flatMap((e) => e.rules ?? []))];
  const fnIds = [...new Set(sc.elements.map((e) => e.function).filter(Boolean))];
  const reqIds = [...new Set(fnIds.flatMap((id) => S.ix.functions.get(id)?.requirements ?? []))];
  // 이 화면에 대응하는 기존 화면의 소스 경로. 리빌드 초안은 internal.asIsSource 에, 예전 원본은 맨 위 asIsSource 에 둔다.
  // 내부용 보기에서만 그린다(회의용 보기·고객 화면에는 칩이 없고, 서버도 경로를 보내지 않는다)
  const asIsSource = S.view === 'internal' ? String(sc.internal?.asIsSource || sc.asIsSource || '').trim() : '';
  const ruleRow = (id) => {
    const r = S.ix.rules.get(id);
    return h('div', { class: 'rule' }, h('span', { class: `chip ${cls(r.status)}`, title: r.status === '기본안' ? `협의 필요: ${r.ask ?? ''}` : '' }, r.status), h('span', {}, h('span', { class: 'mono' }, `${r.id} `), h('strong', {}, r.name), h('div', {}, r.text)), commentButton({ type: 'rule', id: r.id, label: r.name, context: r.text, screen: S.screenId, state: '' }));
  };
  $('items').replaceChildren(
    ...[
      h(
        'div',
        { class: 'card' },
        h('div', { class: 'row' }, h('span', { class: 'mono' }, sc.id), h('strong', {}, sc.title), h('span', { class: 'spacer' }), commentButton(targetOfScreen)),
        h('p', { class: 'note' }, sc.desc),
        asIsSource ? h('div', { class: 'row', 'data-fk': 'screen-as-is' }, h('span', { class: 'chip as-is' }, 'AS-IS'), h('span', { class: 'meta' }, asIsSource)) : null,
        h('div', { class: 'row' }, sc.states.map((st) => h('button', { type: 'button', class: 'tb mini', onclick: () => setState(st.id) }, st.label))),
      ),
      h('div', { class: 'sec' }, '화면 항목'),
      ...sc.elements.map((e) =>
        h(
          'div',
          { class: 'item', onmouseenter: () => showHover(e.id), onmouseleave: () => S.mode !== 'comment' && showHover(null) },
          h('div', {}, h('div', { class: 'row' }, h('span', { class: 'mono' }, e.id), h('strong', {}, e.label), h('span', { class: 'chip' }, e.type)), h('div', { class: 'desc' }, e.desc), S.view === 'internal' && e.internal?.note ? h('div', { class: 'inner' }, e.internal.note) : null, h('div', { class: 'row' }, e.function ? h('span', { class: 'chip', title: S.ix.functions.get(e.function)?.name }, e.function) : null, e.action ? h('button', { type: 'button', class: 'tb mini', onclick: () => (setRightTab('flow'), playAction(e.action, S.screenId)) }, `▶ ${e.action}`) : null, (e.rules ?? []).map((id) => h('span', { class: `chip ${cls(S.ix.rules.get(id).status)}`, title: S.ix.rules.get(id).text }, id)))),
          commentButton(() => targetOfElement(e.id)),
        ),
      ),
      ruleIds.length ? h('div', { class: 'sec' }, '동작 조건') : null,
      ruleIds.length ? h('div', { class: 'card' }, ruleIds.map(ruleRow)) : null,
      reqIds.length ? h('div', { class: 'sec' }, '관련 요구사항') : null,
      // 코멘트 대상 이름은 요구사항 글의 앞부분(이모지를 반으로 자르면 서버가 그 요청을 읽지 못한다: clipUnits)
      reqIds.length ? h('div', { class: 'card' }, reqIds.map((id) => h('div', { class: 'rule' }, h('span', { class: 'mono' }, id), h('span', {}, S.ix.requirements.get(id).text), commentButton({ type: 'requirement', id, label: clipUnits(S.ix.requirements.get(id).text, 40), screen: '', state: '' })))) : null,
    ].filter(Boolean),
  );
};

// ---- 버전, 세션 ----------------------------------------------------------
const renderSelectors = () => {
  $('sel-version').replaceChildren(...S.versions.map((v) => h('option', { value: v.id }, `${v.id} · ${v.title}${v.basedOn ? ` (기준 ${v.basedOn})` : ''}`)));
  $('sel-version').value = S.versionId;
  // 세션은 버전에 묶이므로 고른 버전의 세션만 보인다. 회의 세션(담당자가 연 세션)에는 표시를 붙인다
  const ofVersion = S.sessions.filter((s) => s.versionId === S.versionId);
  // 다른 버전의 세션을 읽기 전용으로 보는 중이면 그 세션도 목록 맨 위에 두어, 지금 어느 세션의 코멘트를 보는지 보이게 한다
  const kept = sessionElsewhere() ? S.session : null;
  $('sel-session').replaceChildren(
    h('option', { value: '' }, ofVersion.length ? `세션 고르기 (이 버전 ${ofVersion.length}개)` : '이 버전의 세션 없음'),
    kept ? h('option', { value: kept.id }, `${kept.id} · ${kept.title} · 기준 ${kept.versionId} · 읽기 전용`) : null,
    ...ofVersion.map((s) => h('option', { value: s.id }, `${s.id === S.meetingSession ? '● 회의 세션 · ' : ''}${s.id} · ${s.title} · ${STATUS_LABEL[s.status]}`)),
  );
  $('sel-session').value = S.session?.id ?? '';
  $('btn-meeting').hidden = !isOwner() || !isOpen() || S.session?.id === S.meetingSession;
  const pill = $('session-status');
  pill.hidden = !S.session;
  if (S.session) {
    pill.className = `pill ${S.session.status}`;
    // 건수는 지금 보기에서 보이는 코멘트로 센다(회의용 보기에서는 내부 메모·공유 제외를 빼고)
    pill.textContent = `${STATUS_LABEL[S.session.status]} · 코멘트 ${comments().length}${kept ? ` · 기준 ${kept.versionId} · 읽기 전용` : ''}`;
  }
  $('btn-review').disabled = !S.session;
  $('btn-review').hidden = !isOwner() || !S.session;
  $('btn-new-session').classList.toggle('primary', !S.session && S.versions.some((v) => !v.work));
  $('btn-new-session').hidden = !isOwner();
  // 고정된 버전이 없으면 세션을 열 수 없다(작업본으로는 열지 않는다)
  $('btn-new-session').disabled = !S.versions.some((v) => !v.work);
  $('sel-session').disabled = !kept && !ofVersion.length;
  $('viewer').hidden = isOwner();
  $('viewer').textContent = S.viewer.name ?? '';
};
// 오른쪽 호출 흐름 카드의 [코멘트] 단추는 세션이 열려 있을 때만 있다. 세션이 열리거나 닫히면 카드를 다시 그린다
let flowOpen = null;
const refreshFlowCard = () => {
  const open = isOpen() && canComment();
  if (open === flowOpen) return;
  flowOpen = open;
  if (!S.flow.current) return;
  clearInterval(S.flow.timer);
  showAction(S.flow.current, false);
};
const renderAll = () => {
  renderSelectors();
  renderNav();
  renderStageBar();
  renderComposer();
  renderComments();
  renderItems();
  renderDoc();
  refreshFlowCard();
  lastPins = '';
};
// 받는 원본의 차례 번호와 지금 그린 원본의 버전·보기. 버전·보기를 빨리 바꿔 받기가 겹치면 마지막에 시작한 것만 그린다
let modelSeq = 0;
const shownModel = { versionId: null, view: null };
// 가장 새로 시작한 받기(약속). 앞질린 받기가 그 받기가 끝나기를 기다릴 때 쓴다(modelSettled)
let modelLoading = null;
// 원본과 글 문서를 다 받은 뒤에 바꾼다(하나라도 받지 못하면 보던 원본을 그대로 두어 selectVersion 이 보던 버전으로 되돌릴 수 있게).
// 두 요청은 시작할 때의 버전·보기로 보내고, 그사이 더 새 받기가 시작되었으면 받은 것을 버리고 false 를 돌려준다
// (늦게 온 내부용 원본·글 문서가 회의용 보기를 덮지 않게, 버전 A 의 원본이 버전 B 로 남지 않게). 그렸으면 true
const loadModel = () => (modelLoading = fetchModel());
const fetchModel = async () => {
  const seq = ++modelSeq;
  const versionId = S.versionId;
  const view = S.view;
  let model;
  let prose;
  try {
    model = await api('GET', `/api/versions/${versionId}/model?view=${view}`);
    // 설계 문서 10종: 원본에서 뽑는 문서와 글로 쓴 문서를 번호 순으로 함께 둔다.
    prose = await api('GET', `/api/versions/${versionId}/prose?view=${view}`);
  } catch (err) {
    // 더 새 받기가 그리므로 앞 받기의 실패는 알리지 않는다
    if (seq !== modelSeq) return false;
    throw err;
  }
  if (seq !== modelSeq || versionId !== S.versionId || view !== S.view) return false;
  shownModel.versionId = versionId;
  shownModel.view = view;
  S.model = model;
  S.ix = buildIndex(S.model);
  const proseDocs = prose.map((p) => parseProse(p.text, { no: p.no }));
  // 11 요구사항 추적표는 위 문서들의 연결을 다시 모은 표다. 글 문서가 있는 버전에서만 보인다.
  // 원본에서 뽑는 문서에 같은 번호의 글이 있으면 한 문서로 합쳐 보인다(글의 '@표' 자리에 뽑은 표가 들어간다).
  S.docs = [...composeDocs(buildDocs(S.model), proseDocs), ...(proseDocs.length ? [buildTrace(S.model, proseDocs)] : [])].sort((a, b) => a.no.localeCompare(b.no));
  if (S.docId && !S.docs.some((d) => d.id === S.docId)) S.docId = null; // 이 버전에 없는 문서를 보고 있었으면 화면 시연으로 돌아간다
  if (S.stepId && (!S.ix.steps.get(S.stepId) || S.ix.steps.get(S.stepId).screen)) S.stepId = null; // 이 버전에 없는 단계도 같다
  showStage();
  $('project').textContent = S.model.meta.project;
  $('project').title = [S.model.meta.project, S.model.meta.scope].filter(Boolean).join(' · ');
  renderDiagram();
  if (S.flow.current) showAction(S.ix.actions.get(S.flow.current.id) ?? S.flow.current, false);
  // 문서 목록은 여기서 만든 것이 기준이다. 앱은 이 목록으로 왼쪽의 문서 탭을 그린다(문서마다 코멘트를 달 수 있는 대상의 번호까지)
  tell({
    type: 'docs',
    version: S.versionId,
    view: S.view,
    docs: S.docs.map((d) => ({
      id: d.id,
      no: d.no,
      title: d.title,
      size: d.prose ? `${d.sections.filter((sec) => sec.number !== '0').length}절` : `${d.sections.reduce((sum, sec) => sum + sec.rows.length, 0)}항목`,
      targets: [...new Set(d.sections.flatMap((sec) => sec.rows.map((r) => r.target.id)))],
    })),
  });
  return true;
};
// 앞질린 받기가 끝난 뒤, 그보다 새 받기가 모두 끝나기를 기다린다(그 받기의 실패는 그 받기를 시작한 쪽이 알린다)
const modelSettled = async () => {
  for (let seen = null; seen !== modelLoading; ) {
    seen = modelLoading;
    await seen.catch(() => {});
  }
};
const selectVersion = async (id, keepScreen = true) => {
  // 원본을 받지 못하면(없는 버전 등) 그린 원본의 버전으로 되돌리고 고르기 칸도 맞춘다. 그대로 두면 고르기 칸은 보던 버전인데
  // 버전 번호만 없는 버전에 남아, 인스펙터가 없는 버전의 번들을 기다리며 '불러오는 중'에 갇힌다
  S.versionId = id;
  let fresh;
  try {
    fresh = await loadModel();
  } catch (err) {
    backToShown();
    throw err;
  }
  // 받는 사이 다른 버전·보기로 다시 받기 시작했으면 그쪽이 그린다(버전을 바꾼 뒤 처리도 그쪽이 한다: setView).
  // 그렸는지를 돌려준다(앞지른 받기 때문에 그리지 못했으면 '…을 열었습니다'를 알리지 않게)
  if (!fresh) return false;
  afterVersionLoaded(keepScreen);
  return true;
};
// 버전을 바꿔 원본을 받은 뒤의 처리: 화면을 그 버전 것으로 띄우고 모두 다시 그린다
const afterVersionLoaded = (keepScreen) => {
  // 고른 세션은 닫지 않는다. 다른 버전의 세션이면 읽기 전용으로 남아(isOpen 이 거짓) 작업본을 보면서도 확정한 코멘트를 읽을 수 있다.
  // 코멘트를 달려면 세션을 다시 고르거나 [그 버전으로 돌아가기]를 누른다(selectSession 이 세션의 기준 버전으로 옮긴다)
  S.target = null;
  // 버전을 열었으니 앞서 읽거나 열지 못한 까닭은 지운다(코멘트 안내·빈 상태 안내가 풀린 까닭을 말하지 않게)
  S.loadError = null;
  S.openError = null;
  // 화면을 아직 하나도 그리지 않은 원본이면 문서만 볼 수 있다
  const first = keepScreen && S.ix.screens.has(S.screenId) ? S.screenId : S.model.screens[0]?.id;
  if (first) go(first);
  else S.screenId = null;
  if (!isOpen() && S.mode === 'comment') setMode('demo');
  backend?.onModelOrScreenChanged(true);
  renderAll();
  renderEmpty();
  if ($('dlg-review').open) renderReview();
  savePrefs();
};
// 아직 연 버전이 없을 때의 안내 { title, lines, failed }. 가운데 안내와 백엔드 API 인스펙터가 함께 쓴다(한 화면의 두 안내가 어긋나지 않게).
// 검토 기록을 읽지 못했으면 서버가 알려 준 까닭을, 볼 버전은 있는데 열지 못했으면 알림(openFailed)과 같은 글로 그 까닭과 고를 곳을,
// 버전이 없으면 내부용 보기 권한이 있는 사람에게는 버전을 만드는 곳을, 고객에게는 담당자가 공유하면 볼 수 있다고 알린다.
// failed(읽거나 열지 못함)면 인스펙터가 [다시 시도]를 둔다(앱 안에서 ready 를 알리기 전에는 가운데 카드에도 둔다: renderEmpty).
// 브라우저와 ready 를 알리기 전의 앱 안에서는 받아 오기(10초)가 저절로 다시 열고, 알린 뒤의 앱 안에서는 앱이 고른다
const emptyNotice = () => {
  const auto = (text) => (appPicks() ? [] : [text]);
  if (S.loadError) return { title: '설계 검토를 열 수 없습니다', lines: [S.loadError, ...auto('문제가 풀리면 이 화면이 저절로 다시 엽니다.')], failed: true };
  if (S.versions.length) {
    if (!S.openError) return { title: '볼 설계 버전을 고르십시오', lines: [`${PICKERS_AT} [버전]에서 볼 버전을 고르면 화면과 문서를 볼 수 있습니다.`], failed: false };
    const [title, reason, pick] = openFailNotice(S.openError);
    return { title, lines: [reason, `${pick}.`, ...auto('문제가 풀리면 이 화면이 저절로 다시 엽니다.')], failed: true };
  }
  if (!canInternal())
    return { title: '아직 공유된 설계가 없습니다', lines: ['담당자가 설계 버전을 공유하면 이 화면에서 화면과 문서를 보고 의견을 남길 수 있습니다.', ...auto('공유되면 이 화면이 저절로 엽니다.')], failed: false };
  return {
    title: '아직 설계 버전이 없습니다',
    lines: [
      `검토는 고정된 설계 버전으로 합니다. ${EMBED ? '' : '데스크톱 앱의 '}[설계 작업]에서 작업본을 검사하고 버전을 만드십시오.`,
      '기존 코드에서 시작하는 프로젝트라면 [분석 · 설계]에서 초안과 첫 버전(v0.1)을 만들 수 있습니다.',
      ...auto('버전이 생기면 이 화면이 저절로 엽니다.'),
    ],
    failed: false,
  };
};
// [다시 시도]로 다시 여는 중인 약속(retryOpen). 가운데 단추는 받는 동안 막는다
let reopening = null;
// 아직 연 버전이 없을 때(버전이 없음, 검토 기록을 읽지 못함, 버전을 열지 못함) 가운데에 두는 안내. 사라지는 알림 대신 그대로 남아
// 무엇이 없는지와 누가 무엇을 하면 되는지 알린다. 고객에게는 '아직 공유된 설계가 없습니다'를 보인다.
// 상태가 바뀔 때마다 다시 그려 앞서 보이던 안내(이미 풀린 읽기 실패 등)를 남기지 않고, 백엔드 API 인스펙터의 빈 상태도 같은 글로 맞춘다
const renderEmpty = () => {
  lint?.sync();
  const empty = !S.versionId;
  $('empty-stage').hidden = !empty;
  $('body').classList.toggle('is-empty', empty);
  if (!empty) return;
  $('stage-area').hidden = true;
  $('doc-area').hidden = true;
  // 볼 화면이 없으니 화면 폭·상태 고르기도 감춘다(버전을 열면 showStage 가 되돌린다)
  $('width-seg').hidden = true;
  $('sel-state').parentElement.hidden = true;
  const { title, lines, failed } = emptyNotice();
  // 앱 안에서 아직 ready 를 알리지 않았으면 앱의 명령(왼쪽 [버전]·모드)이 닿지 않으므로 가운데에 [다시 시도]를 둔다(열면 ready 를 알린다)
  const retry =
    failed && EMBED && !readySent
      ? h('div', { class: 'row' }, h('button', { type: 'button', class: 'tb primary', 'data-fk': 'empty-retry', disabled: Boolean(reopening), onclick: () => retryOpen() }, reopening ? '다시 받는 중…' : '다시 시도'))
      : null;
  $('empty-stage').replaceChildren(h('div', { class: 'empty-card', role: 'status' }, h('h2', {}, title), ...lines.map((t) => h('p', {}, t)), retry));
  $('screen-id').textContent = '';
  setStageTitle(title);
  $('composer').replaceChildren(h('div', { class: 'card empty' }, title));
  $('comment-list').replaceChildren();
  backend?.onEmptyShown();
};
const refreshState = async () => {
  const state = await api('GET', '/api/state');
  // 검토 기록을 읽었으니 읽기 실패는 풀렸다(처음 띄울 때·[다시 시도]·받아 오기 모두 여기서 지운다)
  S.loadError = null;
  S.versions = state.versions;
  S.sessions = state.sessions;
  // 볼 버전이 없어졌으면 열지 못한 까닭도 지운다(다시 생긴 버전을 열지 못하면 처음 실패로 알리게)
  if (!S.versions.length) S.openError = null;
  // 회의용으로 띄운 서버: 보기 전환을 숨기고 회의용 보기로 고정한다(서버도 내부용 내용을 내보내지 않는다).
  const wasMeeting = S.meeting;
  S.meeting = Boolean(state.meeting);
  $('view-internal').parentElement.hidden = S.meeting;
  if (S.meeting) S.view = 'external';
  S.viewer = state.viewer ?? { role: 'owner', name: null, login: null };
  S.meetingSession = state.meetingSession ?? null;
  // 발언자 기본값은 내부용 보기 권한으로 정한다: 있으면 '우리'(개발자·관리자, 고를 수 있음), 없으면 늘 '고객'(고르는 칸도 없다).
  // 처음 받았을 때와 권한이 바뀌었을 때만 맞춘다(쓰던 글이 있으면 고른 것을 그대로 둔다)
  if (S.meeting) {
    S.draft.speaker = '고객';
    S.draft.internal = false;
  } else if (wasMeeting !== S.meeting && !S.draft.text) S.draft.speaker = defaultSpeaker();
};
// 여럿이 함께 코멘트를 다는 동안 다른 사람의 코멘트를 10초마다 받아 온다. 바뀐 것이 있을 때만 목록을 다시 그린다(작성 중인 글은 그대로).
const signature = (s) => (s ? `${s.status}|${s.comments.map((c) => `${c.id}:${c.updatedAt ?? ''}`).join(',')}` : '');
// 버전 목록이 바뀌었는지 보는 표시(작업본 보이기를 켜고 끄면 '작업본'이 생기거나 빠진다)
const versionsSignature = () => JSON.stringify(S.versions.map((v) => [v.id, v.title, v.basedOn ?? null, Boolean(v.work)]));
// 볼 버전을 열지 못했을 때(처음 열기·받아 오기·[다시 시도]·[버전] 고르기). 아직 연 버전이 없으면 그 까닭을 남겨(S.openError) 가운데·인스펙터의
// 빈 상태 안내를 바꾸고(앞서 보이던 읽기 실패·버전 없음 안내를 남기지 않게) 같은 글로 알린다. quiet 는 받아 오기: 10초마다 다시 열므로
// 같은 까닭으로 또 열지 못하면 다시 알리지 않는다. 버전은 열었는데 세션을 고르지 못했으면 버전을 열지 못했다고 하지 않고 그 까닭만 알린다
const openFailed = (err, { quiet = false } = {}) => {
  if (S.versionId) return toast(err.message, 6000);
  const again = err.message === S.openError;
  S.openError = err.message;
  renderEmpty();
  if (quiet && again) return;
  const [title, reason, pick] = openFailNotice(err.message);
  toast(`${title}: ${reason}. ${pick}`, 6000);
};
// 사람이 버전을 고른 횟수([버전], 앱의 버전 명령, 백엔드 인스펙터의 [작업본 편집] 같은 작업본 열기). 세션을 받는 사이 버전을 골랐으면
// 세션 고르기는 그 세션의 버전으로 옮기지 않는다(selectSession)
let versionPicks = 0;
// 사람이 고른 버전으로 옮긴다(고른 횟수로 센다). 받지 못하면 selectVersion 이 보던 버전으로 되돌리고 예외를 올린다(까닭은 부른 쪽이 알린다)
const selectPickedVersion = (id) => {
  versionPicks += 1;
  return selectVersion(id);
};
// 위의 [버전](앱 안에서는 앱의 왼쪽 [버전])에서 고른 버전을 연다. 아직 연 버전이 없을 때 열지 못하면 가운데·인스펙터 안내와 알림을 그 까닭으로 맞춘다.
// 보던 버전이 있으면 selectVersion 이 그 버전으로 되돌리므로 까닭만 알린다(guard)
const pickVersion = async (id) => {
  try {
    await selectPickedVersion(id);
  } catch (err) {
    if (S.versionId) throw err;
    openFailed(err);
  }
};
const pollReview = async () => {
  try {
    const before = S.meetingSession;
    const versionsBefore = versionsSignature();
    // 볼 버전이 없다고 안내하던 중이었는지. 검토 기록을 읽지 못했거나 있던 버전을 열지 못한 때와 나눈다(버전이 새로 생겼을 때만 '생겨'라고 알린다)
    const hadNone = !S.loadError && !S.versions.length;
    await refreshState();
    if (!S.versionId) {
      // 아직 연 버전이 없다(버전이 없었거나, 검토 기록을 읽지 못했거나, 버전을 열지 못했다): 볼 버전이 있으면 처음 열 때와 같은 규칙(마지막 고정 버전,
      // 없으면 작업본)으로 연다. 열지 못하면 openFailed 가 가운데·인스펙터 안내를 그 까닭으로 바꾼다(같은 까닭이면 알리지는 않는다).
      // 백엔드 인스펙터는 따로 고르지 않는다(인스펙터의 [다시 시도]도 openReview 로 같은 규칙을 따른다).
      // 앱 안(끼워 넣기)에서는 ready 를 알린 뒤에는 앱이 고른다. 그 전(처음 열기에 실패함 등)에는 앱의 명령이 닿지 않으므로 브라우저처럼 연다(열면 openInitial 이 ready 를 알린다).
      // 열지 않으면 빈 상태 안내를 지금 상태·권한에 맞춰 다시 그린다(이미 풀린 읽기 실패 안내를 남기지 않게)
      if (S.versions.length && !appPicks()) {
        try {
          if (await openInitial()) toast(hadNone ? `${canInternal() ? '설계 버전이' : '공유된 설계가'} 생겨 ${versionName(S.versionId)}을 엽니다` : `${versionName(S.versionId)}을 다시 열었습니다`, 6000);
        } catch (err) {
          openFailed(err, { quiet: true });
        }
      } else {
        renderSelectors();
        renderEmpty();
      }
      // 아직 연 버전이 없으면 인스펙터의 빈 상태 안내를 맞춘다(열었으면 selectVersion 이 이미 번들을 받는다)
      if (!S.versionId) backend?.onVersionsPolled(true);
      return;
    }
    // 버전 목록이 바뀌면 고르기 칸을 다시 그린다. 백엔드 번들은 목록이 바뀌었거나 번들의 작업본 여부가 목록과 어긋나면 다시 받는다
    // (작업본 여부·근거 단추가 새 설정을 따르게)
    const versionsChanged = versionsSignature() !== versionsBefore;
    // 보던 버전이 목록에서 빠졌으면(작업본 보이기가 꺼짐) 마지막 고정 버전으로 옮기고 알린다(처음 열 때 고르는 버전과 같다).
    // 그대로 두면 고르기 칸이 빈 칸이 되고, 없는 버전의 원본·번들을 다시 받다 404 가 되풀이된다. 앱 안(끼워 넣기)에서는 버전을 앱이 고른다
    // 옮길 고정 버전이 없으면 보던 내용을 두고 볼 수 없게 되었다고만 알린다(번들은 한 번 받아 보고 까닭을 인스펙터에 남긴다)
    const fixedVersions = S.versions.filter((v) => !v.work);
    const gone = versionsChanged && !EMBED && S.versionId && !S.versions.some((v) => v.id === S.versionId) ? S.versionId : null;
    if (gone && fixedVersions.length) {
      const next = fixedVersions.at(-1).id;
      // 받아 둔 백엔드 번들은 작업본이 보이던 때의 것이다. 백엔드 모드가 아니면 받은 표시를 지워 들어올 때 새로 받게 한다(백엔드 모드면 옮기며 받는다)
      backend?.forgetBundle();
      await selectVersion(next);
      toast(gone === 'work' ? `작업본을 볼 수 없게 되어 ${next} 버전을 엽니다` : `${gone} 버전을 볼 수 없게 되어 ${next} 버전을 엽니다`, 6000);
    } else {
      if (gone) toast(`${gone === 'work' ? '작업본을' : `${gone} 버전을`} 볼 수 없게 되었습니다. 볼 수 있는 다른 버전이 없습니다`, 6000);
      if (versionsChanged) renderSelectors();
      backend?.onVersionsPolled(versionsChanged);
    }
    if (S.meetingSession !== before) {
      if (!EMBED && S.meetingSession && !isOwner() && S.session?.id !== S.meetingSession && !S.target && !S.draft.text) {
        // 받는 사이 사람이 다른 세션을 골랐으면 그 세션을 두고 바꿨다고 알리지 않는다
        if (await selectSession(S.meetingSession)) toast('담당자가 연 회의 세션으로 바꿨습니다');
        return;
      }
      renderSelectors();
    }
  } catch {
    // 잠깐 끊겨도 다음 차례에 다시 받는다
  }
  const seen = S.session;
  if (!seen) return;
  try {
    const fresh = await api('GET', `/api/sessions/${seen.id}`);
    // 받는 사이 다른 세션을 골랐거나 이 세션을 다시 받았으면(코멘트 등록 등) 늦게 온 응답으로 덮지 않는다
    if (S.session !== seen || signature(fresh) === signature(seen)) return;
    const statusChanged = fresh.status !== seen.status;
    S.session = fresh;
    // 다른 사람이 세션을 확정·폐기했으면 코멘트 칸과 [코멘트] 단추도 맞춘다(쓰던 칸에 계속 쓰다 409 를 받지 않게)
    if (statusChanged) {
      if (!isOpen() && S.mode === 'comment') setMode('demo');
      return renderAll();
    }
    renderSelectors();
    renderComments();
  } catch {
    // 잠깐 끊겨도 다음 차례에 다시 받는다
  }
};
setInterval(() => {
  if (!document.hidden) void pollReview();
}, 10_000);
// 세션 고르기의 차례 번호. 고르기가 겹치면(처음 열기·받아 오기의 회의 세션·앱의 명령·사람의 고르기) 마지막에 시작한 것만 반영한다
let sessionSeq = 0;
// 마지막으로 세션을 바꾼 고르기의 차례 번호와, 가장 나중에 시작해 아직 끝나지 않은 고르기(약속). 다시 받기가 나중의 고르기를 기다릴 때 쓴다
let sessionSetSeq = 0;
let sessionPicking = null;
// 검토 기록과 고른 세션을 다시 받는다(코멘트 등록·고치기·삭제, 검토 · 확정 표의 고치기·확정·공유 취소·폐기 뒤, 앱의 refresh 명령). 반영했으면 true.
// 받는 사이 세션 고르기가 새로 시작되었으면 그 고르기가 끝나기를 기다린다. 그 고르기가 세션을 바꿨거나, 먼저 시작한 고르기가 그사이 끝나 다른 세션이
// 골라졌으면 false: 늦게 온 옛 세션으로 고른 세션을 덮지 않고 화면도 바꾸지 않으며, 받지 못했어도 알리지 않는다(고른 세션이 반영한다).
// 나중의 고르기가 실패해 세션이 그대로면 받은 세션을 반영한다(등록·삭제한 코멘트가 다음 받아 오기를 기다리지 않고 보이게). 받지 못했으면 알린다
const reloadSession = async () => {
  const seq = sessionSeq;
  // 다시 받는 세션(검토 기록을 받기 전에는 정하지 않는다)
  let id;
  let fresh = null;
  let failure = null;
  try {
    await refreshState();
    id = S.session?.id ?? null;
    if (id) fresh = await api('GET', `/api/sessions/${id}`);
  } catch (err) {
    failure = err;
  }
  while (sessionPicking && seq !== sessionSeq && sessionSetSeq <= seq) await sessionPicking.catch(() => {});
  if (sessionSetSeq > seq || (id !== undefined && (S.session?.id ?? null) !== id)) return false;
  if (failure) throw failure;
  if (fresh) S.session = fresh;
  renderAll();
  return true;
};
// 세션 고르기가 실패했을 때 지금 세션으로 세션 칸·코멘트 목록·코멘트 칸·모드를 맞춘다(칸만 고르려던 세션을 가리킨 채 남거나, 코멘트가 칸과 다른 세션으로 가지 않게)
const showSession = () => {
  if (!isOpen() && S.mode === 'comment') setMode('demo');
  renderAll();
};
// 세션을 고르고 그 세션의 기준 버전으로 옮긴다. 반영했으면 true.
// 세션을 받는 사이 더 나중의 고르기가 시작되었으면 false: 세션·대상·화면·저장값을 바꾸지 않고 그 실패도 알리지 않는다(나중의 고르기가 반영한다).
// 세션의 버전으로 옮기는 사이 더 나중의 고르기가 시작되어도 false 이다. 이미 시작한 버전 받기는 멈추지 않아 받으면 그 버전으로 옮긴다(나중의 고르기가
// 세션을 뺐어도). 받지 못했으면 그 받기를 이어받을 더 새 받기가 없을 때만 까닭을 알린다(세션을 뺀 뒤라도 실패를 묻어 두지 않게).
// 고르지 못해 예외로 끝나면(앞질리지 않음) 지금 세션으로 화면을 맞춘 뒤 예외를 올린다(showSession). 세션을 받지 못했을 때 다른 고르기가 시작한
// 버전 받기가 아직 끝나지 않았으면 세션 칸·목록은 곧바로 맞추고, 모드·코멘트 칸은 그 받기가 끝난 뒤의 버전으로 맞춘 뒤 알린다(그사이 앞질리면 false).
// 세션을 받는 사이 [버전]에서 버전을 골랐으면 고른 버전을 두고 세션은 읽기 전용으로 둔다.
// 그 버전을 아직 받는 중이면 받기가 끝난 뒤의 버전으로 모드·화면·저장값을 정한다(받지 못해 보던 버전으로 되돌아가면 그 버전으로).
// 세션의 버전으로 옮기는 사이 [버전]에서 다른 버전을 골랐을 때도 같다
const selectSession = (id) => {
  const pick = pickSession(id);
  sessionPicking = pick;
  const done = () => {
    if (sessionPicking === pick) sessionPicking = null;
  };
  pick.then(done, done);
  return pick;
};
const pickSession = async (id) => {
  const seq = ++sessionSeq;
  const picks = versionPicks;
  const stale = () => seq !== sessionSeq;
  let session = null;
  try {
    if (id) session = await api('GET', `/api/sessions/${id}`);
  } catch (err) {
    if (stale()) return false;
    // 다른 고르기([버전]·앱의 버전 명령 등)가 시작한 버전 받기가 아직 끝나지 않았으면 세션 칸·목록만 곧바로 지금 세션으로 맞추고,
    // 모드·코멘트 칸은 그 받기가 끝난 뒤의 버전으로 맞춘다(받는 중인 버전으로 정하면, 받지 못해 보던 버전으로 되돌아가도 시연 모드와 '읽기만' 안내가 남는다)
    if (S.versionId !== shownModel.versionId) {
      renderSelectors();
      renderComments();
      await modelSettled();
      if (stale()) return false;
    }
    showSession();
    throw err;
  }
  if (stale()) return false;
  S.session = session;
  sessionSetSeq = seq;
  S.target = null;
  S.focusId = null;
  // 그 버전을 아직 받는 중이면(앞선 고르기·[버전]이 시작한 받기) 이 고르기가 다시 받는다(그 받기가 실패해도 세션이 다른 버전에 남지 않게)
  if (session && picks === versionPicks && (session.versionId !== S.versionId || session.versionId !== shownModel.versionId)) {
    const load = selectVersion(session.versionId);
    // 이 고르기가 시작한 받기의 차례 번호(selectVersion 은 곧바로 받기를 시작한다)
    const loadSeq = modelSeq;
    let drawn;
    try {
      drawn = await load;
    } catch (err) {
      if (!stale()) showSession();
      else if (loadSeq !== modelSeq) return false;
      throw err;
    }
    if (stale()) return false;
    // 옮기는 사이 다른 받기([버전]에서 고른 버전 등)가 앞질렀으면 그 받기가 끝나기를 기다린다. 받는 중인 버전을 저장하거나 코멘트 칸에 남기지 않고,
    // 받지 못해 보던 버전으로 되돌아가면 그 버전으로 정한다(받지 못한 까닭은 그 고르기가 알린다)
    if (!drawn) {
      await modelSettled();
      if (stale()) return false;
    }
  } else if (picks !== versionPicks && S.versionId !== shownModel.versionId) {
    // 세션을 받는 사이 [버전]에서 고른 버전을 아직 받는 중이다. 그 버전으로 코멘트 모드를 풀거나 저장하지 않고 받기가 끝나기를 기다린다
    // (받지 못한 까닭은 그 고르기가 알린다)
    await modelSettled();
    if (stale()) return false;
  }
  if (!isOpen() && S.mode === 'comment') setMode('demo');
  renderAll();
  savePrefs();
  return true;
};
const syncViewButtons = () => {
  $('view-external').setAttribute('aria-pressed', String(S.view === 'external'));
  $('view-internal').setAttribute('aria-pressed', String(S.view === 'internal'));
};
// 가장 새 받기가 실패했을 때: 지금 그린 원본의 버전·보기로 되돌리고 고르기 칸·보기 단추를 맞춘다.
// 버전을 바꾸던 받기를 앞지른 보기 받기(또는 그 반대)가 실패해도 버전 번호·보기만 바뀐 채 앞 원본이 남지 않게
// (고르기 칸·앱에 알리는 버전과 그린 원본이 어긋나거나, 인스펙터가 그리지 않은 버전의 번들을 받지 않게).
// 아직 그린 원본이 없으면 연 버전이 없는 것으로 둔다. 앞지른 받기(받아 오기의 처음 열기 등)의 버전 번호를 남기면 열지 못한 안내 대신
// 까닭만 알리고, 받아 오기가 열린 줄 알고 다시 열지 않는다
const backToShown = () => {
  S.versionId = shownModel.versionId;
  if (shownModel.view) S.view = shownModel.view;
  syncViewButtons();
  renderSelectors();
  // 받는 동안 인스펙터를 다시 그렸으면(받아 오기 등) '불러오는 중'에 남지 않게 되돌린 버전·보기로 다시 그린다(그 번들은 이미 받아 두었다)
  backend?.onModelOrScreenChanged(false);
};
const setView = async (view) => {
  // 지금 그린 원본의 버전. 버전을 바꾸던 중에 보기를 바꿨으면(앱이 버전·보기 명령을 잇달아 보냄) 버전을 바꾼 뒤 처리도 여기서 한다
  const versionBefore = shownModel.versionId;
  S.view = view;
  syncViewButtons();
  let fresh;
  try {
    fresh = await loadModel();
  } catch (err) {
    // 받지 못했으면 그린 원본의 보기(와, 버전을 바꾸던 중이었으면 그 버전)로 되돌린다(보기 단추는 회의용인데 내부용 원본이 남아 그려지지 않게)
    backToShown();
    throw err;
  }
  // 받는 사이 다른 버전·보기로 다시 받기 시작했으면 그쪽이 그린다
  if (!fresh) return;
  if (versionBefore !== S.versionId) return afterVersionLoaded(true);
  backend?.onModelOrScreenChanged(true);
  renderAll();
  if ($('dlg-review').open) renderReview();
};

const openNewSession = () => {
  const v = S.versions.find((x) => x.id === S.versionId);
  // 볼 버전은 있는데 아직 열지 못했으면 버전을 만들라고 하지 않고 가운데 안내와 같은 까닭을 알린다
  if (!v) return toast(S.versions.length ? notOpenedHint('세션을 시작할') : '세션을 열 설계 버전이 없습니다. 버전을 먼저 만드십시오', 6000);
  if (v.work) return toast('작업본으로는 세션을 시작할 수 없습니다. 버전을 고르십시오');
  $('ns-version').value = `${v.id} · ${v.title}`;
  const d = new Date();
  $('ns-date').value = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
  $('ns-owner').value = prefs.owner ?? '';
  $('ns-error').hidden = true;
  $('dlg-session').showModal();
  $('ns-title').focus();
};
$('form-session').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    const s = await api('POST', '/api/sessions', { versionId: S.versionId, title: $('ns-title').value, date: $('ns-date').value, attendees: $('ns-attendees').value, owner: $('ns-owner').value });
    prefs.owner = $('ns-owner').value;
    $('dlg-session').close();
    $('ns-title').value = '';
    $('ns-attendees').value = '';
    await refreshState();
    // 세션을 시작하면 곧바로 코멘트를 달 수 있게 코멘트 모드로 둔다. 백엔드 API 모드에서는 인스펙터를 닫지 않는다(데스크톱 앱과 같음).
    // 받는 사이 다른 세션을 골랐으면 그 세션을 두고 모드는 바꾸지 않는다
    if ((await selectSession(s.id)) && S.mode !== 'backend') setMode('comment');
    toast(`${s.id} 세션을 시작했습니다. 구성원 화면도 이 세션으로 열립니다`);
  } catch (err) {
    $('ns-error').textContent = err.message;
    $('ns-error').hidden = false;
  }
});

// ---- 검토 · 확정 ----------------------------------------------------------
// 검토 · 확정 표의 고치기·확정·공유 취소·폐기 뒤에도 다시 받는 사이 다른 세션을 골랐으면 표와 모드를 그 결과로 바꾸지 않는다(reloadSession)
const patchComment = guard(async (c, body) => {
  await api('PATCH', `/api/sessions/${S.session.id}/comments/${c.id}`, body);
  if (await reloadSession()) renderReview();
});
const renderReview = () => {
  const s = S.session;
  if (!s) return;
  const open = s.status === 'open';
  $('rv-title').textContent = `${s.id} · ${s.title}`;
  $('rv-meta').textContent = `기준 버전 ${s.versionId} · 회의 일자 ${s.date} · 참석 ${s.attendees || '(적지 않음)'} · 검토·확정 담당 ${s.owner}`;
  const included = s.comments.filter((c) => c.include !== false).length;
  // 회의용 보기의 표에는 내부 메모와 공유에서 뺀 코멘트가 없다(코멘트 목록과 같은 기준). 숨긴 건수는 위의 띠와 아래 줄에 알린다
  const rows = s.comments.filter((c) => S.view === 'internal' || (!c.internal && c.include !== false));
  const hiddenInternal = S.view === 'internal' ? 0 : s.comments.filter((c) => c.internal).length;
  const hiddenExcluded = S.view === 'internal' ? 0 : s.comments.filter((c) => !c.internal && c.include === false).length;
  const hiddenParts = [hiddenInternal ? `내부 메모 ${hiddenInternal}건` : '', hiddenExcluded ? `공유에서 뺀 코멘트 ${hiddenExcluded}건` : ''].filter(Boolean);
  $('rv-count').textContent =
    S.view === 'internal'
      ? `코멘트 ${s.comments.length}건 · 공유 대상 ${included}건 · 제외 ${s.comments.length - included}건`
      : `코멘트 ${rows.length}건${hiddenParts.length ? ` · 회의용 보기에서 숨김 ${hiddenInternal + hiddenExcluded}건` : ''}`;
  $('rv-share').hidden = !open || S.meeting;
  $('rv-share').disabled = !included;
  $('rv-unshare').hidden = s.status !== 'shared' || Boolean(s.responses) || S.meeting;
  $('rv-discard').hidden = s.status === 'discarded' || S.meeting;
  // 작업 요약은 회의용 보기에서 내부 메모의 처리 결과를 뺀 건수로 보인다(responsePlan)
  const banner = s.status === 'shared' ? h('div', { class: 'banner' }, `${when(s.sharedAt)}에 확정해 공유한 세션입니다. 공유한 내용은 고칠 수 없습니다.`, s.responses ? h('div', {}, `반영 작업: ${responsePlan(s) || '진행 중'}${s.responses.resultVersion ? ` · 결과 버전 ${s.responses.resultVersion}` : ''}`) : h('div', {}, '반영 작업을 시작하기 전이라면 [공유 취소]로 되돌릴 수 있습니다.')) : s.status === 'discarded' ? h('div', { class: 'banner warn' }, `폐기한 세션입니다.${s.discardReason ? ` 사유: ${s.discardReason}` : ''}`) : h('div', { class: 'banner' }, '회의에서 적은 코멘트를 검토합니다. 내용을 고치거나 공유에서 제외한 뒤 [피드백 확정 및 공유]를 누르면 이 버전 기준의 확정본이 전달됩니다. 그 전에는 전달되지 않습니다.');
  const select = (options, value, onChange) => h('select', { disabled: !open, onchange: (e) => onChange(e.target.value) }, options.map((o) => h('option', { value: o, selected: o === value }, o)));
  const hiddenText = hiddenParts.join('과 ');
  $('rv-body').replaceChildren(
    ...[
      S.meeting ? h('div', { class: 'banner warn' }, `회의용으로 띄운 서버입니다. 검토와 확정은 회의가 끝난 뒤 다시 띄워서 하십시오.${s.hiddenInternal ? ` 내부 메모 ${s.hiddenInternal}건은 지금 보이지 않습니다.` : ''}`) : null,
      banner,
      // 확정 전이면 숨긴 코멘트도 함께 검토하라고(공유에서 뺀 것을 다시 넣으려면 내부용 보기에서), 이미 확정·폐기했으면 숨겼다는 사실만 알린다
      hiddenText
        ? h(
            'div',
            { class: 'banner warn', 'data-fk': 'rv-hidden' },
            open ? `${hiddenText}은 회의용 보기에서 숨겼습니다. 확정 전에 내부용 보기로 바꿔 함께 검토하십시오.` : `${hiddenText}은 회의용 보기에서 숨겼습니다.`,
          )
        : null,
      rows.length
        ? h(
            'table',
            { class: 'rv-table' },
            h('thead', {}, h('tr', {}, ['공유', '번호', '대상', '종류', '발언', '내용', ''].map((t) => h('th', {}, t)))),
            h(
              'tbody',
              {},
              rows.map((c) =>
                h(
                  'tr',
                  { class: c.include === false ? 'is-excluded' : '' },
                  h('td', {}, h('input', { type: 'checkbox', checked: c.include !== false, disabled: !open, 'aria-label': `${c.id} 공유에 포함`, onchange: (e) => patchComment(c, { include: e.target.checked }) })),
                  h(
                    'td',
                    {},
                    h('span', { class: 'mono' }, c.id),
                    c.author?.name ? h('div', { class: 'meta' }, c.author.name) : null,
                    c.internal ? h('div', {}, h('span', { class: 'chip 내부' }, '내부')) : null,
                    // 공유에서 뺀 코멘트는 내부용 보기에서만 보이며 확정본·지시문·근거에 들어가지 않는다
                    c.include === false ? h('div', {}, h('span', { class: 'chip', title: '확정해 공유할 때 빠지고, 회의용 보기와 고객 화면에 나오지 않습니다' }, '공유 제외')) : null,
                  ),
                  h('td', { style: 'min-width:200px' }, targetLine(c.target, false)),
                  h('td', {}, select(KINDS, c.kind, (v) => patchComment(c, { kind: v }))),
                  h('td', {}, select(SPEAKERS, c.speaker, (v) => patchComment(c, { speaker: v }))),
                  h('td', { style: 'width:42%' }, open ? h('textarea', { value: c.text, onchange: (e) => (e.target.value.trim() ? patchComment(c, { text: e.target.value }) : (e.target.value = c.text)) }) : h('p', { class: 'text' }, c.text)),
                  // 지우기 전에 한 번 더 묻는다(코멘트 목록의 [삭제]와 같음). 되돌릴 수 없고, 지운 것은 세션 기록에 남는다
                  h('td', {}, open ? h('button', { type: 'button', class: 'tb mini danger', onclick: guard(async () => (await deleteComment(c)) && renderReview()) }, '삭제') : null),
                ),
              ),
            ),
          )
        : // 숨긴 코멘트만 있으면 코멘트가 없다고 하지 않는다(숨긴 까닭과 건수는 위의 띠가 알린다)
          h('div', { class: 'card empty', 'data-fk': 'rv-empty' }, hiddenText ? '회의용 보기에 보일 코멘트가 없습니다.' : '이 세션에는 코멘트가 없습니다.'),
    ].filter(Boolean),
  );
};
$('btn-review').addEventListener('click', () => {
  if (!S.session) return;
  renderReview();
  $('dlg-review').showModal();
});
$('rv-share').addEventListener(
  'click',
  guard(async () => {
    const s = S.session;
    const included = s.comments.filter((c) => c.include !== false).length;
    const answer = await confirmBox({ title: '피드백 확정 및 공유', text: `기준 버전 ${s.versionId} · 코멘트 ${s.comments.length}건 중 ${included}건을 확정해 공유합니다. 공유한 뒤에는 이 세션의 코멘트를 고칠 수 없습니다.`, ok: '확정 및 공유' });
    if (!answer.ok) return;
    await api('POST', `/api/sessions/${s.id}/share`);
    // 확정한 세션에는 코멘트를 달 수 없으므로 코멘트 모드만 시연으로 돌린다(백엔드 API 모드는 그대로). 확정은 했으므로 알림은 늘 띄운다
    if (await reloadSession()) {
      if (S.mode === 'comment') setMode('demo');
      renderReview();
    }
    toast('피드백을 확정해 공유했습니다');
  }),
);
$('rv-unshare').addEventListener(
  'click',
  guard(async () => {
    const answer = await confirmBox({ title: '공유 취소', text: '공유를 취소하고 세션을 다시 엽니다. 코멘트를 고친 뒤 다시 확정할 수 있습니다.', ok: '공유 취소' });
    if (!answer.ok) return;
    await api('POST', `/api/sessions/${S.session.id}/unshare`);
    if (await reloadSession()) renderReview();
  }),
);
$('rv-discard').addEventListener(
  'click',
  guard(async () => {
    const answer = await confirmBox({ title: '세션 폐기', text: '이 세션의 피드백을 없던 것으로 합니다. 코멘트 기록은 남지만 반영 대상에서 빠집니다. 되돌릴 수 없습니다.', ok: '세션 폐기', input: '사유' });
    if (!answer.ok) return;
    await api('POST', `/api/sessions/${S.session.id}/discard`, { reason: answer.value });
    if (await reloadSession()) {
      if (S.mode === 'comment') setMode('demo');
      renderReview();
    }
  }),
);

// ---- 이벤트 연결, 시작 ------------------------------------------------------
for (const dlg of document.querySelectorAll('dialog')) dlg.addEventListener('click', (e) => e.target.closest('[data-close]') && dlg.close());
$('sel-version').addEventListener('change', guard((e) => pickVersion(e.target.value)));
$('sel-session').addEventListener('change', guard((e) => selectSession(e.target.value)));
$('btn-new-session').addEventListener('click', openNewSession);
// 담당자: 고른 세션을 회의 세션으로(구성원 화면이 10초 안에 이 세션으로 바뀐다)
$('btn-meeting').addEventListener(
  'click',
  guard(async () => {
    await api('POST', '/api/meeting-session', { sessionId: S.session.id });
    await refreshState();
    renderSelectors();
    toast(`${S.session.id}을 회의 세션으로 정했습니다. 구성원 화면도 이 세션으로 바뀝니다`);
  }),
);
$('mode-demo').addEventListener('click', () => setMode('demo'));
$('mode-comment').addEventListener('click', () => setMode('comment'));
$('mode-backend')?.addEventListener('click', () => setMode('backend'));
$('view-external').addEventListener('click', guard(() => setView('external')));
$('view-internal').addEventListener('click', guard(() => setView('internal')));
$('sel-state').addEventListener('change', (e) => setState(e.target.value));
const compactLayout = matchMedia('(max-width: 980px)');
const showPanel = (side, open) => {
  if (EMBED) return;
  if (open && compactLayout.matches) showPanel(side === 'left' ? 'right' : 'left', false);
  $('body').classList.toggle(`no-${side}`, !open);
  $(`toggle-${side}`).setAttribute('aria-expanded', String(open));
  document.querySelector(`.${side}`).inert = !open;
};
const syncPanels = () => {
  for (const side of ['left', 'right']) showPanel(side, !compactLayout.matches);
};
syncPanels();
compactLayout.addEventListener('change', syncPanels);
for (const side of ['left', 'right']) {
  $(`toggle-${side}`).addEventListener('click', () => {
    if (side === 'right' && lint?.active()) {
      lint.close();
      return showPanel('right', true);
    }
    showPanel(side, $('body').classList.contains(`no-${side}`));
  });
}
document.querySelector('.left-scroll').addEventListener('click', (event) => {
  if (compactLayout.matches && event.target.closest('button.nav-item')) showPanel('left', false);
});
$('btn-reset-demo').addEventListener('click', () => {
  try {
    for (const key of Object.keys(sessionStorage)) if (/^(isos|feedev)-demo/.test(key)) sessionStorage.removeItem(key);
  } catch {
    // 저장소를 못 쓰는 환경이면 화면만 처음으로 돌린다.
  }
  S.flow.log = [];
  renderFlowLog();
  // 버전이 없어 원본을 받지 않았으면 돌릴 화면이 없다
  if (S.model?.screens[0]) go(S.model.screens[0].id);
  toast('시연 데이터를 처음 상태로 돌렸습니다');
});
for (const b of document.querySelectorAll('[data-left]'))
  b.addEventListener('click', () => {
    for (const x of document.querySelectorAll('[data-left]')) x.setAttribute('aria-pressed', String(x === b));
    $('nav-process').hidden = b.dataset.left !== 'process';
    $('nav-screens').hidden = b.dataset.left !== 'screens';
    $('nav-docs').hidden = b.dataset.left !== 'docs';
  });
for (const b of document.querySelectorAll('[data-right]')) b.addEventListener('click', () => setRightTab(b.dataset.right));
for (const b of document.querySelectorAll('[data-scope]')) b.addEventListener('click', () => ((S.scope = b.dataset.scope), renderComments()));
document.addEventListener('keydown', onKey);
lint = createDesignLint({
  $, h, S, frame, frameDoc, currentState, screen, canInternal, fit, toast, base: BASE,
  panel: (active, restore) => {
    if (EMBED) tell({ type: 'lint', active });
    else if (active || (restore && !compactLayout.matches)) showPanel('right', !active);
  },
});
new ResizeObserver(fit).observe($('stage-area'));

// [다시 시도](인스펙터, 앱 안의 가운데 카드): 처음 띄울 때와 같이 검토 기록을 다시 받아 볼 버전을 연다(openReview).
// 다시 여는 동안 또 누르면 그 열기를 기다린다(두 단추나 두 번 누름이 겹쳐 두 번 열지 않게). 끝나면 가운데 안내를 지금 상태로 다시 그린다
const retryOpen = () => {
  if (!reopening) {
    reopening = openReview(true).finally(() => {
      reopening = null;
      renderEmpty();
    });
    renderEmpty();
  }
  return reopening;
};

// ---- 데스크톱 앱이 시키는 일 --------------------------------------------------
// 앱이 window.__feedev.cmd({ type, … }) 로 부른다. 받은 번호는 여기서 원본과 맞춰 본 뒤에 쓴다(없는 화면·문서·단계는 아무 일도 하지 않는다).
backend = createBackendController({
  $,
  h,
  icon,
  api,
  S,
  toast,
  guard,
  isOpen: () => isOpen() && canComment(),
  comments,
  countFor,
  frameDoc,
  findVisible,
  currentState,
  setState,
  go,
  setTarget,
  focusTarget,
  playAction,
  fit,
  setMode,
  // 인스펙터의 작업본 열기는 사람이 버전을 고른 것으로 센다(세션을 받는 사이 눌러도 세션 고르기가 그 세션의 버전으로 되돌리지 않게)
  selectPickedVersion,
  confirmBox,
  EMBED,
  tell,
  emptyNotice,
  // 읽거나 열지 못했을 때 인스펙터의 [다시 시도]: 처음 띄울 때와 같이 검토 기록을 다시 받아 볼 버전을 연다(가운데 [다시 시도]와 같은 열기를 쓴다)
  retryOpen,
  reloadModelAndRender: async () => {
    await refreshState();
    const versionBefore = shownModel.versionId;
    // 받는 사이 다른 버전·보기로 다시 받기 시작했으면 그쪽이 그린다. 이 받기가 버전을 바꾼 받기를 앞질렀으면 버전을 바꾼 뒤 처리도 한다.
    // 받지 못했으면 그린 원본의 버전·보기로 되돌린다(앞지른 버전 바꾸기가 버전 번호만 남기지 않게)
    let fresh;
    try {
      fresh = await loadModel();
    } catch (err) {
      backToShown();
      throw err;
    }
    if (!fresh) return;
    if (versionBefore !== S.versionId) return afterVersionLoaded(true);
    renderAll();
  },
});

if (EMBED) {
  // 앱이 보낸 세션 고르기 중 받는 중인 것(약속)과 앱의 모드 명령 수. 세션을 받는 사이 온 코멘트 모드 명령은 앱의 마지막 세션 고르기가 끝난 뒤에 적용한다
  // (ready 뒤 앱이 세션을 다시 보내고 곧바로 코멘트 모드를 보내도 세션이 없다는 안내를 띄우고 시연으로 바꾸지 않게).
  // 그사이 더 나중의 모드 명령이 오면 적용하지 않는다(나중 것이 정한다). 시연·백엔드는 세션이 없어도 되므로 곧바로 바꾼다
  // (받는 사이 사람이 누른 화면과 앱이 이어 보낸 린트·대상 명령을 앱에서 고른 모드로 받게). 앱에는 세션을 받은 뒤 마지막 모드만 알린다
  let appSessionPick = null;
  let appModeCmds = 0;
  let modeBefore = null; // 앱이 보낸 세션을 받기 시작할 때의 모드
  const commands = {
    lint: () => lint.start(),
    'lint-close': () => lint.close(),
    theme: (c) => applyTheme(c.dark),
    // 아직 연 버전이 없을 때 열지 못하면 가운데·인스펙터 안내와 알림을 그 까닭으로 맞춘다(위의 [버전]으로 고를 때와 같다)
    version: (c) => S.versions.some((v) => v.id === c.id) && pickVersion(c.id),
    session: (c) => {
      if (!appSessionPick) modeBefore = S.mode;
      const pick = selectSession(c.id || null);
      appSessionPick = pick;
      return pick.finally(() => {
        if (appSessionPick === pick) appSessionPick = null;
      });
    },
    view: (c) => ['external', 'internal'].includes(c.view) && !(S.meeting && c.view === 'internal') && setView(c.view),
    mode: async (c) => {
      if (!['demo', 'comment', 'backend'].includes(c.mode)) return;
      const n = ++appModeCmds;
      if (!appSessionPick) return setMode(c.mode);
      // 코멘트 모드도 받기 전부터 그 모드였으면 곧바로 되돌린다(그사이 시연·백엔드를 눌렀다가 돌아옴)
      if (c.mode !== 'comment' || (modeBefore === 'comment' && isOpen() && canComment())) setMode(c.mode, true);
      // 그사이 앱이 세션을 또 보내면 그 고르기까지 기다린다(앱의 모드는 나중에 고른 세션을 두고 정해져 있다)
      while (appSessionPick) {
        await appSessionPick.catch(() => {});
        if (n !== appModeCmds) return;
      }
      // 마지막에 고른 세션에서 코멘트를 달 수 없으면(앱이 세션을 뺌, 닫힌 세션을 고름, 세션을 받지 못함) 안내를 띄우지 않고 지금 모드를 앱에 알려 맞춘다
      // (앱은 알린 모드를 따르고 명령을 다시 보내지 않는다. 세션을 받지 못한 까닭은 그 고르기가 알린다). 시연·백엔드는 이미 바꿨으므로 알리기만 한다
      if (c.mode === 'comment' && isOpen() && canComment()) return setMode('comment');
      tell({ type: 'mode', mode: S.mode });
    },
    screen: (c) => go(String(c.id), c.state ? String(c.state) : undefined),
    state: (c) => screen()?.states.some((st) => st.id === c.state) && setState(c.state),
    doc: (c) => openDoc(String(c.id), c.focus ? String(c.focus) : undefined),
    step: (c) => openStep(String(c.id)),
    width: (c) => {
      const sc = screen();
      if (!sc || !S.model.apps.find((a) => a.id === sc.app)?.widths.includes(c.width)) return;
      S.width = c.width;
      S.widthByApp[sc.app] = c.width;
      renderStageBar();
      fit();
    },
    hover: (c) => showHover(c.id ? String(c.id) : null),
    // 앱의 코멘트 목록에서 대상을 눌렀을 때: 그 대상이 있는 화면·문서·단계로 간다.
    // 앱의 확정 세션 코멘트 카드 [근거로 계약 편집]은 같은 명령에 근거(target.basis: 세션·코멘트 번호와 보일 글)를 붙여 보낸다
    // (앱은 작업본으로 옮기고 백엔드 모드로 바꾼 뒤 보낸다). 근거는 백엔드 모드의 인스펙터(backend-mode.js onFocusTarget)가 받아
    // 작업본 계약 편집의 근거로 잡는다. 모드 명령이 늦거나 빠졌어도 근거를 버리지 않게, 근거가 붙은 API 대상이면 백엔드 모드로 바꿔 받는다
    focus: (c) => {
      if (!c.target || typeof c.target.id !== 'string') return;
      if (c.target.basis && API_TARGETS.includes(c.target.type) && S.mode !== 'backend') setMode('backend');
      focusTarget(c.target);
    },
    // 앱이 코멘트 쓰기를 닫았을 때 강조를 지운다(id 를 주면 그 대상을 강조한다)
    select: (c) => ((S.focusId = c.id ? String(c.id) : null), renderComments()),
    // 앱에서 코멘트나 세션이 바뀌었을 때 다시 받는다
    refresh: () => reloadSession(),
    // 작업 탭에서 돌아오면 새 버전과 코멘트를 즉시 확인한다. 고정 버전은 보던 화면을 그대로 둔다.
    resume: async () => {
      // 작업본을 그려 둔 채 다른 버전을 받는 중이어도 센다(그 버전을 받지 못하면 작업본으로 되돌아온다)
      const wasWork = S.versionId === 'work' || shownModel.versionId === 'work';
      await pollReview();
      if (!wasWork) return;
      if (S.versionId !== 'work') await modelSettled();
      if (S.versionId !== 'work' || !S.versions.some((v) => v.work)) return;
      backend?.forgetBundle();
      // 받는 사이 앱의 버전·보기 명령이 앞질렀으면 그 받기가 끝나기를 기다린다. 다른 버전으로 옮겼으면 그쪽이 그린 대로 두고,
      // 그 받기가 실패해 작업본의 옛 원본이 그대로면 다시 받는다
      const old = S.model;
      do {
        await setView(S.view);
        await modelSettled();
        // 받는 사이 백엔드 모드를 떠났으면 받아 둔 번들은 옛 것이다
        backend?.forgetBundle();
        if (S.versionId !== 'work') return;
      } while (S.model === old);
      // 작업본 HTML도 새로 읽는다
      reloadScreen();
    },
    reset: () => $('btn-reset-demo').click(),
  };
  window.__feedev = { cmd: (c) => guard(async () => commands[c?.type]?.(c))() };
  // 지금 무엇을 보고 있는지 바뀔 때마다 알린다(화면 안의 버튼으로 다른 화면이나 상태로 간 것도 여기서 잡힌다)
  let lastView = '';
  setInterval(() => {
    if (!S.model) return;
    const shown = !(S.docId || S.stepId);
    const view = { type: 'view', version: S.versionId, session: S.session?.id ?? null, screen: S.screenId, state: shown ? currentState() : '', doc: S.docId, step: S.stepId, width: S.width, mode: S.mode, view: S.view };
    const sig = JSON.stringify(view);
    if (sig === lastView) return;
    lastView = sig;
    tell(view);
  }, 200);
}

// 처음 열 버전과 세션을 고른다. 볼 버전이 없으면 빈 상태 안내를 두고 기다린다(10초마다 다시 본다).
// 이 열기가 그 버전을 그렸을 때만 true(열었다는 알림에 쓴다). 브라우저에서 앞지른 받기(보기 단추 등)가 같은 버전을 그렸으면 그쪽이 열었으므로
// 열었다고 알리지 않고 세션 고르기만 이어 간다. 아무것도 그리지 못했거나 다른 버전을 그렸으면 세션을 고르지 않는다
const openInitial = async () => {
  if (!S.versions.length) {
    renderSelectors();
    // 앱에 먼저 알린다(알린 뒤에는 앱이 고르므로 빈 상태 안내에 '저절로' 줄을 두지 않는다)
    tellReady(true);
    renderEmpty();
    return false;
  }
  const fixed = S.versions.filter((v) => !v.work);
  // 끼워 넣었을 때는 앱이 주소에 적어 준 버전·세션·보기로 연다
  const wanted = EMBED ? QUERY.get('v') : prefs.versionId;
  if (EMBED && QUERY.get('view') === 'internal' && !S.meeting) S.view = 'internal';
  const versionId = S.versions.some((v) => v.id === wanted) ? wanted : (fixed.at(-1) ?? S.versions.at(-1)).id;
  initialOpens += 1;
  // 처음 열기를 시작할 때의 세션 고르기 차례 번호. 앞질린 뒤 그사이 세션을 고른 적이 있으면(골랐다가 뺀 것도) 그 고르기를 둔다
  const seq = sessionSeq;
  let drawn;
  let picked = false;
  try {
    drawn = await selectVersion(versionId, false);
    if (!drawn) {
      // 앱 안에서 앞지른 받기는 다른 처음 열기(받아 오기·[다시 시도])나 ready 뒤 앱의 명령이라 세션 고르기·ready 는 그쪽이 한다
      if (EMBED) return false;
      // 앞지른 받기가 아직 받는 중이면 끝나기를 기다린다. 같은 버전을 그렸고 그사이 고른 세션이 없을 때만 세션 고르기를 이어 간다.
      // 그사이 고른 세션이 있으면 저장 세션·회의 세션을 고르지 않고 저장값만 고른 대로 맞춘다(뺀 세션을 열기 동안 남겨 둔 저장 세션으로 되살리지 않게)
      await modelSettled();
      if (shownModel.versionId !== versionId) return false;
      picked = Boolean(S.session) || seq !== sessionSeq;
    }
    if (EMBED) {
      try {
        // 이 화면이 ready 를 이미 알렸거나(그 뒤로는 앱이 세션을 고른다) 이 열기가 시작된 뒤 세션을 고른 적이 있으면(겹친 다른 처음 열기·앱의 명령)
        // 주소의 세션을 다시 고르지 않고 지금 세션을 알린다(받아 오기와 [다시 시도]의 열기가 겹쳐도 앱이 바꾼 세션을 주소의 옛 세션으로 되돌리지 않게)
        if (!readySent && seq === sessionSeq && QUERY.get('s') && S.sessions.some((s) => s.id === QUERY.get('s'))) await selectSession(QUERY.get('s'));
      } finally {
        // 처음 열기에 실패한 뒤 [다시 시도]·받아 오기로 열었을 때도 여기서 알린다. 앱은 이 알림을 받고서야 명령을 보내며, 그사이 앱에서 바꾼 버전·세션·보기·모드를 맞춘다.
        // 버전은 열었으므로 세션을 고르지 못해도(세션 받기 실패, 다른 버전의 세션이라 그 원본을 받지 못함) 알린다. 까닭은 예외로 올려 알린다
        tellReady(false);
      }
      return true;
    }
    if (!picked) {
      if (S.meetingSession) await selectSession(S.meetingSession);
      else if (prefs.sessionId && S.sessions.some((s) => s.id === prefs.sessionId && s.versionId === S.versionId)) await selectSession(prefs.sessionId);
    }
  } finally {
    initialOpens -= 1;
  }
  // 열기 동안 덮지 않고 둔 세션 저장값을 고른 대로 맞춘다
  savePrefs();
  return drawn;
};
// 검토 기록(버전·세션 목록)을 받아 처음 열 버전을 연다. 처음 띄울 때와 [다시 시도](retryOpen. retry: 연 버전을 알린다)가 쓴다
const openReview = async (retry = false) => {
  try {
    await refreshState();
  } catch (err) {
    // 검토 기록을 읽지 못했다(설계 원본을 아직 받지 못함 등): 서버가 알려 준 까닭과 할 일을 가운데와 인스펙터에 남긴다.
    // 앞서 받은 버전 목록과 열지 못한 까닭은 지운다(읽지 못한 동안 위의 [버전]에 옛 목록을 두지 않고, 다시 열지 못하면 처음 실패로 알리게)
    S.loadError = err.message;
    S.openError = null;
    S.versions = [];
    S.sessions = [];
    renderSelectors();
    renderEmpty();
    toast(err.message, 6000);
  }
  if (!S.loadError) {
    try {
      if ((await openInitial()) && retry) toast(`${versionName(S.versionId)}을 열었습니다`);
    } catch (err) {
      openFailed(err);
    }
  }
  // 아직 연 버전이 없으면 인스펙터의 빈 상태 안내를 맞춘다(열었으면 selectVersion 이 이미 번들을 받는다)
  if (!S.versionId) backend?.onVersionsPolled(true);
};
openReview();
