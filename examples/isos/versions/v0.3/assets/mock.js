// 시연용 예시 데이터와 화면 사이 상태.
// 실제 저장이나 통신은 하지 않는다. 이름과 값은 모두 예시다.
window.Demo = (() => {
  const KEY = 'isos-demo-2';
  const NOW = '2026-12-01T10:12';
  const WEEKDAYS = ['일', '월', '화', '수', '목', '금', '토'];

  // image: 기관을 등록할 때 올린 이미지(없을 수 있음). site: 공식 사이트 주소(없을 수 있음).
  // 세 기관으로 '둘 다 있음', '이미지만', '사이트만'을 모두 보인다. 주소는 열리지 않는 예시 주소다.
  const institutions = [
    { id: 'i1', name: '예시 서울내과의원', region: '서울 중구', departments: ['d1', 'd2'], image: '../assets/inst-1.svg', site: 'https://seoul-naegwa.example' },
    { id: 'i2', name: '예시 한강가정의학과의원', region: '서울 용산구', departments: ['d2'], image: '../assets/inst-2.svg', site: null },
    { id: 'i3', name: '예시 국제클리닉', region: '서울 강남구', departments: ['d1', 'd2', 'd3'], image: null, site: 'https://intl-clinic.example' },
  ];
  const departments = {
    d1: { id: 'd1', name: '내과', desc: '감기, 고혈압·당뇨 같은 만성질환' },
    d2: { id: 'd2', name: '가정의학과', desc: '가벼운 증상, 건강 상담' },
    d3: { id: 'd3', name: '피부과', desc: '피부 발진, 가려움' },
  };
  const doctors = [
    { id: 'p1', name: '박시험', institutionId: 'i1', departmentId: 'd1', intro: '고혈압·당뇨 진료' },
    { id: 'p2', name: '한예시', institutionId: 'i1', departmentId: 'd1', intro: '호흡기 진료' },
    { id: 'p3', name: '윤가상', institutionId: 'i1', departmentId: 'd2', intro: '건강 상담' },
    { id: 'p4', name: '이시험', institutionId: 'i2', departmentId: 'd2', intro: '가정의학 진료' },
    { id: 'p5', name: '서모의', institutionId: 'i3', departmentId: 'd1', intro: '만성질환 진료' },
    { id: 'p6', name: '문예시', institutionId: 'i3', departmentId: 'd2', intro: '건강 상담' },
    { id: 'p7', name: '강가상', institutionId: 'i3', departmentId: 'd3', intro: '피부 질환 진료' },
  ];
  const me = { name: '김예시', age: 34, sex: '여' };
  const rules = { maxOptions: 3, minDays: 1, maxDays: 30, slotMinutes: 30, visitMinutes: 15, respondHours: 48, cancelHours: 3, joinMinutes: 10, chatBytes: 1800, retry: 5, files: { total: 10, patient: 8, staff: 2, maxMB: 20, types: 'JPG, PNG, WebP, PDF' } };
  const STATUS = {
    requested: { label: '확정 대기', badge: 'warn' },
    confirmed: { label: '확정', badge: 'good' },
    rejected: { label: '거절', badge: 'danger' },
    expired: { label: '만료', badge: '' },
    cancelled: { label: '취소', badge: '' },
  };
  // 시연 속 의료진에게 이미 확정된 진료(겹침 안내용)
  const busy = [{ date: '2026-12-03', time: '10:00', who: '송예시' }];

  // 오늘 진료(진료 당일 화면용). 시연 속 '지금'은 진료 시작 8분 전이라 진료실에 들어갈 수 있다.
  const VISIT_ID = 'R-1128-0020';
  const SAMPLE_FILES = {
    questionnaire: ['목 안쪽 사진.jpg', '복용 중인 약 사진.jpg', '체온계 사진.jpg'],
    patient: ['처방받은 약 사진.jpg', '지난 검사 결과.pdf', '피부 사진.jpg'],
    staff: ['복약 안내.pdf', '생활 안내.pdf'],
  };
  const visitSeed = () => ({
    questionnaire: { submitted: false, submittedAt: null, answers: { symptom: '', since: '', meds: '', allergy: '' } },
    files: [],
    chat: [],
    mode: 'video',
    staffJoined: false,
    started: false,
    ended: false,
    fileSeq: 1,
  });

  const seed = () => ({
    draft: { institutionId: null, departmentId: null, doctorId: null, options: [], memo: '' },
    seq: 31,
    openRequestId: null,
    visit: visitSeed(),
    requests: [
      { id: VISIT_ID, mine: true, patient: me, institutionId: 'i1', departmentId: 'd1', doctorId: 'p1', options: [{ date: '2026-12-01', time: '10:20' }, { date: '2026-12-02', time: '11:00' }], memo: '기침이 사흘째 계속됩니다.', status: 'confirmed', createdAt: '2026-11-28T14:10', respondBy: '2026-11-30T14:10', confirmed: { date: '2026-12-01', time: '10:20' } },
      { id: 'R-1124-0012', mine: true, patient: me, institutionId: 'i2', departmentId: 'd2', doctorId: 'p4', options: [{ date: '2026-12-02', time: '15:00' }, { date: '2026-12-03', time: '11:00' }], memo: '', status: 'cancelled', createdAt: '2026-11-24T09:40', respondBy: '2026-11-26T09:40' },
      { id: 'R-1120-0007', mine: true, patient: me, institutionId: 'i3', departmentId: 'd3', doctorId: 'p7', options: [{ date: '2026-11-24', time: '14:00' }], memo: '', status: 'rejected', createdAt: '2026-11-20T13:05', respondBy: '2026-11-22T13:05', rejectReason: '해당 일시 진료 불가' },
      { id: 'R-1110-0003', mine: true, patient: me, institutionId: 'i1', departmentId: 'd1', doctorId: 'p2', options: [{ date: '2026-11-13', time: '10:00' }, { date: '2026-11-14', time: '10:00' }], memo: '', status: 'expired', createdAt: '2026-11-10T18:30', respondBy: '2026-11-12T18:30' },
      { id: 'R-1130-0027', mine: false, patient: { name: '최가상', age: 41, sex: '남' }, institutionId: null, departmentId: null, doctorId: null, options: [{ date: '2026-12-03', time: '10:00' }, { date: '2026-12-03', time: '14:30' }, { date: '2026-12-04', time: '09:30' }], memo: '혈압약 처방 상담을 받고 싶습니다.', status: 'requested', createdAt: '2026-11-30T16:20', respondBy: '2026-12-02T16:20' },
      { id: 'R-1201-0029', mine: false, patient: { name: '정모의', age: 29, sex: '여' }, institutionId: null, departmentId: null, doctorId: null, options: [{ date: '2026-12-04', time: '11:00' }, { date: '2026-12-07', time: '15:00' }], memo: '', status: 'requested', createdAt: '2026-12-01T09:05', respondBy: '2026-12-03T09:05', isNew: true },
    ],
  });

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
  const save = () => {
    try {
      sessionStorage.setItem(KEY, JSON.stringify(state()));
    } catch {
      // 저장이 막힌 환경에서는 현재 화면 안에서만 유지한다.
    }
  };
  const reset = () => {
    cache = seed();
    save();
  };

  const pad = (n) => String(n).padStart(2, '0');
  const fmtDate = (date) => {
    const d = new Date(`${date}T00:00:00`);
    return `${d.getMonth() + 1}월 ${d.getDate()}일 (${WEEKDAYS[d.getDay()]})`;
  };
  const fmtTime = (time) => {
    const [h, m] = time.split(':').map(Number);
    return `${h < 12 ? '오전' : '오후'} ${h % 12 === 0 ? 12 : h % 12}:${pad(m)}`;
  };
  const fmtOption = (o) => `${fmtDate(o.date)} ${fmtTime(o.time)}`;
  const fmtStamp = (stamp) => {
    const [date, time] = stamp.split('T');
    return `${fmtDate(date)} ${fmtTime(time)}`;
  };
  const addDays = (date, n) => {
    const d = new Date(`${date}T00:00:00`);
    d.setDate(d.getDate() + n);
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  };
  const addHours = (stamp, n) => {
    const d = new Date(`${stamp}:00`);
    d.setHours(d.getHours() + n);
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  };
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

  const institution = (id) => institutions.find((i) => i.id === id);
  const doctor = (id) => doctors.find((d) => d.id === id);
  const doctorsOf = (institutionId, departmentId) => doctors.filter((d) => d.institutionId === institutionId && d.departmentId === departmentId);

  // 시연 속 의료진: 환자가 방금 신청한 의료진, 없으면 박시험
  const personaDoctor = () => {
    const mine = state().requests.filter((r) => r.mine && r.demo).at(-1);
    return doctor(mine?.doctorId ?? 'p1');
  };
  const describe = (r) => {
    const doc = r.doctorId ? doctor(r.doctorId) : personaDoctor();
    return { doctor: doc, institution: institution(doc.institutionId), department: departments[doc.departmentId] };
  };
  const boardRequests = () => {
    const persona = personaDoctor();
    return state()
      .requests.filter((r) => (r.doctorId ?? persona.id) === persona.id && (!r.mine || r.demo))
      .sort((a, b) => a.respondBy.localeCompare(b.respondBy));
  };
  const busyAt = (o) => {
    const persona = personaDoctor();
    const fixed = busy.find((b) => b.date === o.date && b.time === o.time);
    if (fixed) return fixed;
    const taken = state().requests.find((r) => r.status === 'confirmed' && (r.doctorId ?? persona.id) === persona.id && r.confirmed.date === o.date && r.confirmed.time === o.time);
    return taken ? { ...o, who: taken.patient.name } : null;
  };

  const submitRequest = () => {
    const s = state();
    const id = `R-1201-${pad(0)}${pad(s.seq++)}`;
    const request = { id, mine: true, demo: true, patient: me, institutionId: s.draft.institutionId, departmentId: s.draft.departmentId, doctorId: s.draft.doctorId, options: [...s.draft.options], memo: s.draft.memo, status: 'requested', createdAt: NOW, respondBy: addHours(NOW, rules.respondHours), isNew: true };
    s.requests.push(request);
    s.draft = seed().draft;
    save();
    return request;
  };
  const request = (id) => state().requests.find((r) => r.id === id);
  const confirm = (id, index) => {
    const r = request(id);
    r.status = 'confirmed';
    r.confirmed = r.options[index];
    r.isNew = false;
    save();
    return r;
  };
  const reject = (id, reason) => {
    const r = request(id);
    r.status = 'rejected';
    r.rejectReason = reason;
    r.isNew = false;
    save();
    return r;
  };
  const cancel = (id) => {
    const r = request(id);
    r.status = 'cancelled';
    save();
    return r;
  };

  // ---- 진료 당일: 문진, 파일, 채팅, 진료 상태 ----
  const visit = () => state().visit;
  const visitRequest = () => request(VISIT_ID);
  const visitDoctor = () => doctor(visitRequest().doctorId);
  const filesOf = (by) => visit().files.filter((f) => f.by === by);
  // 올릴 수 있는 남은 개수. 진료 1건의 전체 개수와 올리는 사람 몫을 함께 본다.
  const fileRoom = (by) => Math.max(0, Math.min(rules.files.total - visit().files.length, rules.files[by] - filesOf(by).length));
  const addFile = (by, source) => {
    if (fileRoom(by) < 1) return null;
    const v = visit();
    const pool = SAMPLE_FILES[source === 'questionnaire' ? 'questionnaire' : by];
    const name = pool[v.files.filter((f) => f.by === by && f.source === source).length % pool.length];
    const file = { id: `F-${pad(v.fileSeq++)}`, name, by, source, size: name.endsWith('.pdf') ? '0.4MB' : '2.1MB', at: chatClock() };
    v.files.push(file);
    save();
    return file;
  };
  const removeFile = (id) => {
    const v = visit();
    v.files = v.files.filter((f) => f.id !== id);
    save();
  };
  // 시연 속 시각: 메시지와 파일이 늘 때마다 1분씩 지난 것으로 보인다.
  const chatClock = () => {
    const v = visit();
    return `오전 10:${pad(21 + ((v.chat.length + v.files.length) % 30))}`;
  };
  const sendChat = (by, text) => {
    const message = { by, text, at: chatClock() };
    visit().chat.push(message);
    save();
    return message;
  };
  const submitQuestionnaire = (answers) => {
    visit().questionnaire = { submitted: true, submittedAt: '12월 1일 (화) 오전 10:05', answers };
    save();
  };
  const patchVisit = (patch) => {
    Object.assign(visit(), patch);
    save();
  };
  const bytes = (text) => new TextEncoder().encode(text).length;
  const fileKind = (name) => name.split('.').pop().toUpperCase();

  // 의료진 화면의 왼쪽 메뉴와 위쪽 띠(진료 당일 화면부터 이 함수로 채운다).
  const mountStaffShell = (active) => {
    const doc = visitDoctor();
    const side = document.querySelector('.sidebar');
    const top = document.querySelector('.topbar');
    const items = [['board', 'md-110.html', '▦', '예약 현황판'], ['records', '#', '☰', '환자 기록']];
    if (side)
      side.innerHTML = `<div class="brand"><span class="brand-mark" aria-hidden="true">✚</span><div class="brand-text"><strong>비대면진료</strong><small>의료진</small></div></div><div class="nav-heading">진료</div><nav class="side-nav" aria-label="의료진 메뉴">${items
        .map(([key, href, icon, label]) => `<a href="${href}"${key === active ? ' aria-current="page"' : ''}><span class="nav-icon" aria-hidden="true">${icon}</span>${label}</a>`)
        .join('')}</nav><div class="sidebar-foot"><strong>${esc(institution(doc.institutionId).name)}</strong>예시 데이터</div>`;
    if (top)
      top.innerHTML = `<div class="top-left"><span class="small muted">2026. 12. 01 (화) · 한국 시간</span></div><div class="top-right"><div class="user-chip"><span class="avatar" aria-hidden="true">${esc(doc.name[0])}</span><span><strong>${esc(doc.name)}</strong><small>의사 · ${esc(departments[doc.departmentId].name)}</small></span></div><button type="button" class="btn small">로그아웃</button></div>`;
  };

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
    if (window.parent !== window) window.parent.postMessage({ source: 'isos-demo', type: 'action', id: actionId, screen: document.body?.dataset.screen ?? null }, location.origin);
  };
  // 화면의 첫 상태가 기본 상태다(주소에 표시하지 않는다). 첫 상태가 '기본'이 아닌 화면도 있다(의료진 진료실은 '입장 전 점검').
  const show = (name) => {
    const first = document.querySelector('.state[data-state]')?.dataset.state;
    location.hash = name === first ? '' : `#${name}`;
  };

  // 화면을 열 때 진행 상황에 맞는 상태를 고른다. 주소로 상태를 지정해 열었으면 건드리지 않는다.
  const autoState = (pick) => {
    if (window.protoExplicitState) return;
    const name = pick();
    if (name) show(name);
  };

  // 환자 화면의 PC 폭 머리글(휴대폰 폭에서는 숨김)
  const mountPatientNav = (active) => {
    const host = document.querySelector('.phone');
    if (!host) return;
    const nav = document.createElement('header');
    nav.className = 'pc-nav';
    const items = [['홈', '#', 'home'], ['진료 예약', 'pt-210.html', 'book'], ['내 예약', 'pt-250.html', 'mine'], ['내 정보', '#', 'me']];
    nav.innerHTML = `<div class="pc-nav-in"><span class="brand-mark" aria-hidden="true">✚</span><strong class="pc-brand">비대면진료</strong><nav aria-label="주 메뉴">${items
      .map(([label, href, key]) => `<a href="${href}"${key === active ? ' aria-current="page"' : ''}>${label}</a>`)
      .join('')}</nav><span class="pc-user">${esc(me.name)} 님</span></div>`;
    host.prepend(nav);
  };

  return { NOW, me, rules, STATUS, institutions, departments, doctors, state, save, reset, fmtDate, fmtTime, fmtOption, fmtStamp, addDays, addHours, esc, institution, doctor, doctorsOf, personaDoctor, describe, boardRequests, busyAt, submitRequest, request, confirm, reject, cancel, emit, show, mountPatientNav, VISIT_ID, visit, visitRequest, visitDoctor, filesOf, fileRoom, addFile, removeFile, sendChat, submitQuestionnaire, patchVisit, bytes, fileKind, mountStaffShell, notice, autoState };
})();
