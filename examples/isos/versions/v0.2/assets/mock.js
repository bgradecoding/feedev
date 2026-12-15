// 시연용 예시 데이터와 화면 사이 상태.
// 실제 저장이나 통신은 하지 않는다. 이름과 값은 모두 예시다.
window.Demo = (() => {
  const KEY = 'isos-demo-1';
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
  const rules = { maxOptions: 3, minDays: 1, maxDays: 30, slotMinutes: 30, visitMinutes: 15, respondHours: 48, cancelHours: 3 };
  const STATUS = {
    requested: { label: '확정 대기', badge: 'warn' },
    confirmed: { label: '확정', badge: 'good' },
    rejected: { label: '거절', badge: 'danger' },
    expired: { label: '만료', badge: '' },
    cancelled: { label: '취소', badge: '' },
  };
  // 시연 속 의료진에게 이미 확정된 진료(겹침 안내용)
  const busy = [{ date: '2026-12-03', time: '10:00', who: '송예시' }];

  const seed = () => ({
    draft: { institutionId: null, departmentId: null, doctorId: null, options: [], memo: '' },
    seq: 31,
    openRequestId: null,
    requests: [
      { id: 'R-1124-0012', mine: true, patient: me, institutionId: 'i2', departmentId: 'd2', doctorId: 'p4', options: [{ date: '2026-12-02', time: '15:00' }, { date: '2026-12-03', time: '11:00' }], memo: '', status: 'confirmed', createdAt: '2026-11-24T09:40', respondBy: '2026-11-26T09:40', confirmed: { date: '2026-12-02', time: '15:00' } },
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

  // 검토 화면(바깥 틀)에 '이 동작이 일어났다'고 알린다. 단독으로 열면 아무 일도 없다.
  const emit = (actionId) => {
    if (window.parent !== window) window.parent.postMessage({ source: 'isos-demo', type: 'action', id: actionId, screen: document.body?.dataset.screen ?? null }, location.origin);
  };
  const show = (name) => {
    location.hash = name === 'normal' ? '' : `#${name}`;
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

  return { NOW, me, rules, STATUS, institutions, departments, doctors, state, save, reset, fmtDate, fmtTime, fmtOption, fmtStamp, addDays, addHours, esc, institution, doctor, doctorsOf, personaDoctor, describe, boardRequests, busyAt, submitRequest, request, confirm, reject, cancel, emit, show, mountPatientNav };
})();
