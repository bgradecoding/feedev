// 시연용 예시 데이터와 화면 사이 상태.
// 실제 저장이나 통신은 하지 않는다. 이름과 값은 모두 예시다.
window.Demo = (() => {
  const KEY = 'isos-demo-2';
  const NOW = '2026-12-01T10:12';
  const WEEKDAYS = ['일', '월', '화', '수', '목', '금', '토'];

  // image: 기관을 등록할 때 올린 이미지(없을 수 있음). site: 공식 사이트 주소(없을 수 있음).
  // 세 기관으로 '둘 다 있음', '이미지만', '사이트만'을 모두 보인다. 주소는 열리지 않는 예시 주소다.
  const BASE_INSTITUTIONS = [
    { id: 'i1', name: '예시 서울내과의원', region: '서울 중구', departments: ['d1', 'd2'], image: '../assets/inst-1.svg', site: 'https://seoul-naegwa.example' },
    { id: 'i2', name: '예시 한강가정의학과의원', region: '서울 용산구', departments: ['d2'], image: '../assets/inst-2.svg', site: null },
    { id: 'i3', name: '예시 국제클리닉', region: '서울 강남구', departments: ['d1', 'd2', 'd3'], image: null, site: 'https://intl-clinic.example' },
  ];
  const departments = {
    d1: { id: 'd1', name: '내과', desc: '감기, 고혈압·당뇨 같은 만성질환' },
    d2: { id: 'd2', name: '가정의학과', desc: '가벼운 증상, 건강 상담' },
    d3: { id: 'd3', name: '피부과', desc: '피부 발진, 가려움' },
  };
  const BASE_DOCTORS = [
    { id: 'p1', name: '박시험', institutionId: 'i1', departmentId: 'd1', intro: '고혈압·당뇨 진료' },
    { id: 'p2', name: '한예시', institutionId: 'i1', departmentId: 'd1', intro: '호흡기 진료' },
    { id: 'p3', name: '윤가상', institutionId: 'i1', departmentId: 'd2', intro: '건강 상담' },
    { id: 'p4', name: '이시험', institutionId: 'i2', departmentId: 'd2', intro: '가정의학 진료' },
    { id: 'p5', name: '서모의', institutionId: 'i3', departmentId: 'd1', intro: '만성질환 진료' },
    { id: 'p6', name: '문예시', institutionId: 'i3', departmentId: 'd2', intro: '건강 상담' },
    { id: 'p7', name: '강가상', institutionId: 'i3', departmentId: 'd3', intro: '피부 질환 진료' },
  ];
  const me = { name: '김예시', age: 34, sex: '여' };
  const BASE_RULES = { maxOptions: 3, minDays: 1, maxDays: 30, slotMinutes: 30, dayStartHour: 9, dayEndHour: 18, visitMinutes: 15, respondHours: 48, cancelHours: 3, joinMinutes: 10, chatBytes: 1800, retry: 5, files: { total: 10, patient: 8, staff: 2, maxMB: 20, types: 'JPG, PNG, WebP, PDF' } };
  const STATUS = {
    requested: { label: '확정 대기', badge: 'warn' },
    confirmed: { label: '확정', badge: 'good' },
    rejected: { label: '거절', badge: 'danger' },
    expired: { label: '만료', badge: '' },
    missed: { label: '미진행', badge: '' },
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

  // 관리자 화면에서 바꾼 값. 환자·의료진 화면은 이 값을 반영해 읽는다(기관을 고치면 환자 화면의 기관 카드가 바뀐다).
  const adminSeed = () => ({
    instPatch: {}, // 기관별로 고친 값: 이름, 지역, 이미지, 사이트, 진료과목, 참여 상태
    instExtra: [], // 새로 등록한 기관
    doctorExtra: [], // 새로 등록한 의료진
    doctorPatch: {}, // 의료진 소속 변경
    userPatch: { p6: { mfa: false }, u4: { status: 'suspended' } }, // 계정 상태(사용, 정지), 추가 인증 등록 여부. 처음부터 처리할 일이 보이게 두 건을 둔다
    adminExtra: [], // 새로 추가한 관리자
    bookingRules: {}, // 기관별 예약 조건(없으면 기본값)
    ruleLog: [], // 예약 조건 변경 이력
    openInst: 'i1', // 관리자 화면에서 보고 있는 기관
    seq: 4,
  });
  const ADMIN_ME = { id: 'a1', name: '류가상', email: 'ryu@admin.example' };
  const BASE_ADMINS = [ADMIN_ME, { id: 'a2', name: '민시험', email: 'min@admin.example' }];
  const BASE_PATIENTS = [
    { id: 'u1', name: '김예시', email: 'kim@mail.example', joined: '2026-11-02', lastLogin: '2026-12-01 10:02' },
    { id: 'u2', name: '최가상', email: 'choi@mail.example', joined: '2026-11-10', lastLogin: '2026-11-30 16:18' },
    { id: 'u3', name: '정모의', email: 'jung@mail.example', joined: '2026-11-21', lastLogin: '2026-12-01 09:03' },
    { id: 'u4', name: '송예시', email: 'song@mail.example', joined: '2026-11-25', lastLogin: '2026-11-28 11:40' },
    { id: 'u5', name: '오시험', email: 'oh@mail.example', joined: '2026-11-27', lastLogin: '2026-12-01 09:55' },
  ];
  const RULE_FIELDS = [
    ['minDays', '최소 예약 기간', '일', 0, 7, '신청일로부터 며칠 뒤의 일시부터 신청할 수 있는지'],
    ['maxDays', '최대 예약 기간', '일', 1, 90, '신청일로부터 며칠 안의 일시까지 신청할 수 있는지'],
    ['maxOptions', '희망 일시 개수', '개', 1, 5, '환자가 한 번에 제시할 수 있는 희망 일시의 최대 개수'],
    ['visitMinutes', '진료 1건 길이', '분', 10, 60, '같은 시간대 겹침을 계산할 때 쓰는 진료 시간'],
    ['respondHours', '의료진 응답 기한', '시간', 1, 72, '이 시간 안에 확정이나 거절이 없으면 신청 만료'],
    ['cancelHours', '환자 취소 시한', '시간', 0, 48, '진료 시작 몇 시간 전까지 환자가 취소할 수 있는지'],
    ['dayStartHour', '희망 시각 시작', '시', 0, 23, '환자가 희망 시각으로 고를 수 있는 가장 이른 시각'],
    ['dayEndHour', '희망 시각 끝', '시', 1, 24, '이 시각 전까지 고를 수 있음. 18시이면 마지막 희망 시각은 17시 30분'],
  ];

  const seed = () => ({
    draft: { institutionId: null, departmentId: null, doctorId: null, options: [], memo: '' },
    seq: 31,
    openRequestId: null,
    visit: visitSeed(),
    admin: adminSeed(),
    after: { record: null, rx: null, bill: null, tick: 0 }, // 진료 뒤: 진료기록, 처방, 결제
    profile: { name: me.name, birth: '1992-03-15', sex: me.sex, phone: '010-0000-1234', email: 'kim@mail.example', joined: '2026-11-02' },
    requests: [
      { id: VISIT_ID, mine: true, patient: me, institutionId: 'i1', departmentId: 'd1', doctorId: 'p1', options: [{ date: '2026-12-01', time: '10:20' }, { date: '2026-12-02', time: '11:00' }], memo: '기침이 사흘째 계속됩니다.', status: 'confirmed', createdAt: '2026-11-28T14:10', respondBy: '2026-11-30T14:10', confirmed: { date: '2026-12-01', time: '10:20' } },
      { id: 'R-1124-0012', mine: true, patient: me, institutionId: 'i2', departmentId: 'd2', doctorId: 'p4', options: [{ date: '2026-12-02', time: '15:00' }, { date: '2026-12-03', time: '11:00' }], memo: '', status: 'cancelled', createdAt: '2026-11-24T09:40', respondBy: '2026-11-26T09:40' },
      { id: 'R-1120-0007', mine: true, patient: me, institutionId: 'i3', departmentId: 'd3', doctorId: 'p7', options: [{ date: '2026-11-24', time: '14:00' }], memo: '', status: 'rejected', createdAt: '2026-11-20T13:05', respondBy: '2026-11-22T13:05', rejectReason: '해당 일시 진료 불가' },
      { id: 'R-1101-0001', mine: true, patient: me, institutionId: 'i2', departmentId: 'd2', doctorId: 'p4', options: [{ date: '2026-11-03', time: '10:00' }], memo: '', status: 'missed', createdAt: '2026-11-01T09:00', respondBy: '2026-11-03T09:00', confirmed: { date: '2026-11-03', time: '10:00' } },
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

  // 기관: 기본 예시 + 새로 등록한 기관에 관리자가 고친 값을 덮어쓴다. 참여 상태가 없으면 '참여 중'.
  const allInstitutions = () => [...BASE_INSTITUTIONS, ...state().admin.instExtra].map((i) => ({ status: 'active', ...i, ...(state().admin.instPatch[i.id] ?? {}) }));
  const institution = (id) => allInstitutions().find((i) => i.id === id);
  const allDoctors = () => [...BASE_DOCTORS, ...state().admin.doctorExtra].map((d) => ({ ...d, ...(state().admin.doctorPatch[d.id] ?? {}) }));
  const doctor = (id) => allDoctors().find((d) => d.id === id);
  const doctorsOf = (institutionId, departmentId) => allDoctors().filter((d) => d.institutionId === institutionId && d.departmentId === departmentId);
  // 예약 조건: 기관별로 바꾼 값이 있으면 그 값, 없으면 기본값.
  const rulesFor = (institutionId) => ({ ...BASE_RULES, ...(state().admin.bookingRules[institutionId] ?? {}) });

  // ---- 관리자 ----
  const patchInstitution = (id, patch) => {
    const a = state().admin;
    a.instPatch[id] = { ...(a.instPatch[id] ?? {}), ...patch };
    save();
  };
  const addInstitution = (name, region) => {
    const a = state().admin;
    const inst = { id: `i${a.seq++}`, name, region, departments: [], image: null, site: null, status: 'active' };
    a.instExtra.push(inst);
    save();
    return inst;
  };
  const addDoctor = (info) => {
    const a = state().admin;
    const doc = { id: `p${7 + a.seq++}`, intro: '', isNew: true, ...info };
    a.doctorExtra.push(doc);
    save();
    return doc;
  };
  const patchDoctor = (id, patch) => {
    const a = state().admin;
    a.doctorPatch[id] = { ...(a.doctorPatch[id] ?? {}), ...patch };
    save();
  };
  const userState = (id) => ({ status: 'active', mfa: true, ...(state().admin.userPatch[id] ?? {}) });
  const patchUser = (id, patch) => {
    const a = state().admin;
    a.userPatch[id] = { ...(a.userPatch[id] ?? {}), ...patch };
    save();
  };
  // 사용자 목록(구분별). 의료진은 등록된 의료진, 관리자는 기본 관리자 + 새로 추가한 관리자.
  const users = (kind) => {
    if (kind === 'patient') return BASE_PATIENTS.map((u) => ({ ...u, ...userState(u.id) }));
    if (kind === 'staff') return allDoctors().map((d) => ({ id: d.id, name: d.name, email: d.email ?? `${d.id}@clinic.example`, institutionId: d.institutionId, departmentId: d.departmentId, lastLogin: d.isNew ? '아직 로그인하지 않음' : '2026-12-01 09:40', ...userState(d.id), ...(d.isNew ? { mfa: false } : {}) }));
    return [...BASE_ADMINS, ...state().admin.adminExtra].map((u) => ({ lastLogin: u.isNew ? '아직 로그인하지 않음' : '2026-12-01 10:00', ...u, ...userState(u.id), ...(u.isNew ? { mfa: false } : {}) }));
  };
  const addAdmin = (name, email) => {
    const a = state().admin;
    const u = { id: `a${a.seq++}`, name, email, isNew: true };
    a.adminExtra.push(u);
    save();
    return u;
  };
  // 역할을 회수한 계정은 지우지 않고 회수 표시만 한다. 목록에서는 빼지만 이메일 중복 검사에는 계속 포함한다.
  const removeAdmin = (id) => {
    patchUser(id, { removed: true });
  };
  const saveRules = (institutionId, values) => {
    const a = state().admin;
    a.bookingRules[institutionId] = values;
    a.ruleLog.unshift({ institutionId, at: '12월 1일 (화) 오전 10:12', by: ADMIN_ME.name });
    save();
  };
  // 관리자 화면의 왼쪽 메뉴와 위쪽 띠.
  const mountAdminShell = (active) => {
    const side = document.querySelector('.sidebar');
    const top = document.querySelector('.topbar');
    const groups = [
      ['운영', [['tasks', 'ad-100.html', 'clipboard', '처리할 일'], ['institutions', 'ad-310.html', 'hospital', '참여 의료기관'], ['rules', 'ad-330.html', 'clock', '예약 조건']]],
      ['계정', [['users', 'ad-210.html', 'people', '사용자'], ['register', 'ad-220.html', 'person-plus', '의료진 등록'], ['roles', 'ad-410.html', 'shield', '역할·권한']]],
      ['기록', [['audit', 'ad-510.html', 'document', '감사 기록'], ['access', 'ad-520.html', 'login', '접속 기록']]],
    ];
    if (side)
      side.innerHTML = `<div class="brand"><span class="brand-mark" aria-hidden="true"><span class="ic ic-cross"></span></span><div class="brand-text"><strong>비대면진료</strong><small>관리자</small></div></div>${groups
        .map(([title, items]) => `<div class="nav-heading">${title}</div><nav class="side-nav" aria-label="${title} 메뉴">${items.map(([key, href, icon, label]) => `<a href="${href}"${key === active ? ' aria-current="page"' : ''}><span class="nav-icon" aria-hidden="true"><span class="ic ic-${icon}"></span></span>${label}</a>`).join('')}</nav>`)
        .join('')}<div class="sidebar-foot"><strong>전체 의료기관</strong>예시 데이터</div>`;
    if (top)
      top.innerHTML = `<div class="top-left"><span class="small muted">2026. 12. 01 (화) · 한국 시간</span></div><div class="top-right"><div class="user-chip"><span class="avatar amber" aria-hidden="true">${esc(ADMIN_ME.name[0])}</span><span><strong>${esc(ADMIN_ME.name)}</strong><small>관리자</small></span></div><a class="btn small" href="ad-010.html">로그아웃</a></div>`;
  };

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
  // 같은 의료진의 확정 진료와 시간대가 겹치는지 본다. 시작 시각이 같을 때만이 아니라 진료 1건 길이로 계산한 구간이 겹치면 겹친 것이다.
  const minutesOf = (o) => new Date(`${o.date}T${o.time}:00`).getTime() / 60000;
  // 진료 길이는 예약마다 접수할 때의 조건을 따른다. 뒤에 기관 조건을 바꿔도 이미 접수된 건의 길이는 그대로다.
  const visitMinutesOf = (r) => r?.rules?.visitMinutes ?? BASE_RULES.visitMinutes;
  // o 는 확정하려는 희망 일시, minutes 는 그 신청의 진료 길이. 두 진료의 구간(시작부터 길이만큼)이 겹치는지 본다.
  const busyAt = (o, minutes = BASE_RULES.visitMinutes) => {
    const persona = personaDoctor();
    const start = minutesOf(o);
    const clash = (x, length) => x.date === o.date && start < minutesOf(x) + length && minutesOf(x) < start + minutes;
    const fixed = busy.find((x) => clash(x, BASE_RULES.visitMinutes));
    if (fixed) return fixed;
    const taken = state().requests.find((r) => r.status === 'confirmed' && (r.doctorId ?? persona.id) === persona.id && clash(r.confirmed, visitMinutesOf(r)));
    return taken ? { ...taken.confirmed, who: taken.patient.name } : null;
  };
  // 신청을 받을 수 있는 기관과 의료진인지: 참여 중인 기관이고 계정이 정지되지 않은 의료진이어야 한다.
  // 진료과목을 함께 주면 그 과목이 지금도 그 기관의 진료과목이고 의료진이 그 과목 소속인지도 본다.
  const canApply = (institutionId, doctorId, departmentId) =>
    institution(institutionId)?.status === 'active' &&
    !!doctor(doctorId) &&
    userState(doctorId).status === 'active' &&
    (departmentId === undefined || (institution(institutionId).departments.includes(departmentId) && doctorsOf(institutionId, departmentId).some((d) => d.id === doctorId)));
  // 취소 시한은 그 예약을 접수할 때의 조건을 따른다(뒤에 기관 조건을 바꿔도 이미 접수된 건은 그대로다).
  const cancelHoursOf = (r) => r.rules?.cancelHours ?? BASE_RULES.cancelHours;

  // 희망 일시가 조건에 맞는지: 개수, 신청할 수 있는 날짜, 시각의 단위와 범위.
  const optionsFit = (options, rules) => {
    const today = NOW.slice(0, 10);
    const first = addDays(today, rules.minDays);
    const last = addDays(today, rules.maxDays);
    const minute = (time) => Number(time.slice(0, 2)) * 60 + Number(time.slice(3, 5));
    // 최소 예약 기간이 0일이어도 이미 지난 시각은 신청할 수 없다.
    return options.length >= 1 && options.length <= rules.maxOptions && options.every((o) => o.date >= first && o.date <= last && `${o.date}T${o.time}` > NOW && minute(o.time) % rules.slotMinutes === 0 && minute(o.time) >= rules.dayStartHour * 60 && minute(o.time) <= rules.dayEndHour * 60 - rules.slotMinutes);
  };
  const submitRequest = () => {
    const s = state();
    // 신청을 받는 쪽에서 다시 검사한다. 참여를 중지한 기관, 정지된 의료진, 그 사이 기관의 진료과목에서 빠진 과목으로는 신청이 접수되지 않는다.
    if (!canApply(s.draft.institutionId, s.draft.doctorId, s.draft.departmentId)) return null;
    const applied = rulesFor(s.draft.institutionId);
    // 희망 일시를 고르는 사이에 기관의 예약 조건이 바뀌었을 수 있다. 접수할 때의 조건에 맞지 않으면 접수하지 않는다.
    if (!optionsFit(s.draft.options, applied)) return null;
    const id = `R-1201-${pad(0)}${pad(s.seq++)}`;
    const request = { id, rules: { cancelHours: applied.cancelHours, respondHours: applied.respondHours, visitMinutes: applied.visitMinutes }, mine: true, demo: true, patient: me, institutionId: s.draft.institutionId, departmentId: s.draft.departmentId, doctorId: s.draft.doctorId, options: [...s.draft.options], memo: s.draft.memo, status: 'requested', createdAt: NOW, respondBy: addHours(NOW, rulesFor(s.draft.institutionId).respondHours), isNew: true };
    s.requests.push(request);
    s.draft = seed().draft;
    save();
    return request;
  };
  const request = (id) => state().requests.find((r) => r.id === id);
  // 확정과 거절은 확정을 기다리는 신청에만 한다. 이미 처리된 신청을 덮어쓰지 않는다.
  const confirm = (id, index) => {
    const r = request(id);
    const picked = r.options[index];
    // 응답 기한 안이라도 이미 지난 일시로는 확정하지 않는다.
    // 응답 기한이 지난 신청은 만료 처리가 아직 돌지 않았어도 확정하지 않는다(RL-BK-06).
    if (r.status !== 'requested' || (r.respondBy && r.respondBy <= NOW) || !picked || `${picked.date}T${picked.time}` <= NOW) return null;
    r.status = 'confirmed';
    r.confirmed = r.options[index];
    r.isNew = false;
    save();
    return r;
  };
  // 메모는 의료진만 본다. 환자 화면에는 사유 구분만 보인다.
  const reject = (id, reason, memo = '') => {
    const r = request(id);
    if (r.status !== 'requested' || (r.respondBy && r.respondBy <= NOW)) return null;
    r.status = 'rejected';
    r.rejectReason = reason;
    r.rejectMemo = memo;
    r.isNew = false;
    save();
    return r;
  };
  const cancel = (id, reason, memo = '') => {
    const r = request(id);
    // 진료가 시작됐거나 끝났거나 미진행으로 처리된 예약은 취소하지 않는다(07 5.2).
    if (r.status === 'missed' || (id === VISIT_ID && (visit().started || visit().ended))) return null;
    r.status = 'cancelled';
    if (reason !== undefined) r.cancelReason = reason;
    if (memo) r.cancelMemo = memo;
    save();
    return r;
  };

  // ---- 진료 당일: 문진, 파일, 채팅, 진료 상태 ----
  const visit = () => state().visit;
  const visitRequest = () => request(VISIT_ID);
  const visitDoctor = () => doctor(visitRequest().doctorId);
  const filesOf = (by) => visit().files.filter((f) => f.by === by);
  // 올릴 수 있는 남은 개수. 진료 1건의 전체 개수와 올리는 사람 몫을 함께 본다.
  const fileRoom = (by) => Math.max(0, Math.min(BASE_RULES.files.total - visit().files.length, BASE_RULES.files[by] - filesOf(by).length));
  // 진료가 끝난 뒤에는 올리지 않는다. 문진 첨부는 진료 시작 전까지만 받는다.
  const addFile = (by, source) => {
    if (fileRoom(by) < 1) return null;
    const v = visit();
    if (v.ended || (source === 'questionnaire' && v.started)) return null;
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
  // 메시지는 진료 중에만 받는다(RL-VS-15). 뒤로 가기로 지난 화면에 돌아와 보내도 거부한다.
  const sendChat = (by, text) => {
    if (!visit().started || visit().ended) return null;
    const message = { by, text, at: chatClock() };
    visit().chat.push(message);
    save();
    return message;
  };
  // 문진은 취소되지 않은 확정 예약의 진료 시작 전까지만 받는다.
  const submitQuestionnaire = (answers) => {
    if (visitRequest().status === 'cancelled' || visit().started) return false;
    visit().questionnaire = { submitted: true, submittedAt: '12월 1일 (화) 오전 10:05', answers };
    save();
    return true;
  };
  const patchVisit = (patch) => {
    Object.assign(visit(), patch);
    save();
  };
  const bytes = (text) => new TextEncoder().encode(text).length;
  const fileKind = (name) => name.split('.').pop().toUpperCase();

  // ---- 진료 뒤: 진료기록, 처방, 결제 ----
  const after = () => state().after;
  // 시연 속 시각: 기록할 일이 생길 때마다 2분씩 지난 것으로 보인다(진료 종료 오전 10:34 뒤).
  const afterClock = () => {
    const a = after();
    const m = 36 + 2 * a.tick++;
    // 진료기록·처방의 변경 이력과 출력 이력은 기록이라 'YYYY-MM-DD HH:mm'으로 적는다(화면 정의서 2.2)
    return `2026-12-01 ${pad(10 + Math.floor(m / 60))}:${pad(m % 60)}`;
  };
  // 처방의 이력에는 지난 처방(발행을 취소한 건)의 이력도 이어서 보인다.
  const logOf = (kind) => [...(after()[kind]?.log ?? []), ...(kind === 'rx' ? (after().rxPast ?? []).flatMap((r) => r.log) : [])];
  // 진료기록: 임시 저장 → 확정 → (사유를 적고) 수정 또는 삭제 표시. 고치기 전 내용은 이력에 남긴다.
  const saveRecord = (fields, what, reason) => {
    const a = after();
    const who = visitDoctor().name;
    const prev = a.record;
    // 할 수 있는 일은 기록의 지금 상태에 달려 있다. 임시 저장과 확정은 아직 확정하지 않은 기록에만, 수정과 삭제 표시는 확정한 기록에만 한다.
    // 확정한 기록을 다시 확정하거나 임시 저장해서 사유와 이전 내용 없이 덮어쓰는 길, 삭제 표시한 기록을 되살리는 길을 막는다.
    const allowedFrom = { '임시 저장': [undefined, 'draft'], 확정: [undefined, 'draft'], 수정: ['final'], '삭제 표시': ['final'] }[what];
    if (!allowedFrom.includes(prev?.status)) return prev;
    const status = what === '확정' ? 'final' : what === '삭제 표시' ? 'deleted' : what === '수정' ? 'final' : 'draft';
    a.record = { fields: what === '삭제 표시' ? prev.fields : fields, status, log: [{ at: afterClock(), who, what, reason: reason ?? '', before: what === '수정' ? prev.fields : null }, ...(prev?.log ?? [])] };
    save();
    return a.record;
  };
  // 저장하는 처방 항목은 복사해 둔다. 화면이 편집 중인 줄과 같은 객체를 쥐고 있으면, 취소한 처방을 다시 작성하면서 고친 내용이 지난 처방에도 들어간다.
  const copyItems = (items) => items.map((it) => ({ ...it }));
  // 저장한 처방 항목은 번호를 갖는다. 다음 저장에서 빠진 항목은 지우지 않고 삭제 표시를 해서 남긴다(07 3.6). 화면, 발행, 출력은 삭제 표시가 없는 항목만 쓴다.
  const activeItems = (rx) => (rx?.items ?? []).filter((it) => !it.removedAt);
  const mergeItems = (a, prevItems, nextItems, stamp) => {
    const next = copyItems(nextItems).map((it) => ({ ...it, id: it.id ?? `rxi-${(a.rxSeq = (a.rxSeq ?? 0) + 1)}` }));
    const kept = new Set(next.map((it) => it.id));
    const removed = (prevItems ?? []).filter((it) => it.removedAt || !kept.has(it.id)).map((it) => (it.removedAt ? it : { ...it, removedAt: stamp }));
    return [...next, ...removed];
  };
  const saveRx = (data, what, reason) => {
    const a = after();
    const prev = a.rx;
    // 발행한 처방은 고칠 수 없다. 바꾸려면 발행을 취소한 뒤 새로 작성한다.
    if (prev?.status === 'issued' && what !== '발행 취소') return prev;
    // 발행 취소는 발행한 처방에만 한다.
    if (what === '발행 취소' && prev?.status !== 'issued') return prev;
    const status = { '임시 저장': 'draft', 발행: 'issued', '발행 취소': 'cancelled' }[what];
    const entry = { at: afterClock(), who: visitDoctor().name, what, reason: reason ?? '' };
    if (prev?.status === 'cancelled' && what !== '발행 취소') {
      // 발행을 취소한 뒤 다시 작성하면 새 처방이다. 취소한 처방의 내용과 출력 이력은 지난 처방으로 남긴다.
      a.rxPast = [prev, ...(a.rxPast ?? [])];
      a.rx = { items: mergeItems(a, [], data?.items ?? [], entry.at), note: data?.note ?? '', status, prints: [], log: [entry] };
    } else {
      a.rx = { items: data?.items ? mergeItems(a, prev?.items, data.items, entry.at) : copyItems(prev.items), note: data?.note ?? prev.note, status, prints: prev?.prints ?? [], log: [entry, ...(prev?.log ?? [])] };
    }
    save();
    return a.rx;
  };
  const printRx = () => {
    const a = after();
    // 발행된 처방이 없는 채 화면의 상태만 지정해 연 경우에는 이력을 남기지 않는다.
    if (!a.rx) return;
    a.rx.prints.unshift({ at: afterClock(), who: visitDoctor().name });
    save();
  };
  const setBill = (patch) => {
    const a = after();
    a.bill = { ...(a.bill ?? {}), ...patch };
    save();
    return a.bill;
  };
  // 의료진의 결제 요청과 요청 취소. 결제 전인 요청만 취소하고, 새 요청은 요청이 없거나 취소된 뒤에만 만든다(RL-PY-04). 결제를 마친 건은 바꾸지 않는다.
  // 진료비는 진료가 끝난 뒤에만 요청한다(RL-PY-01). 탈퇴한 환자에게는 요청하지 않는다(RL-MB-19).
  const billBlocked = () => (!visit().ended ? 'not_ended' : state().profile.withdrawnAt ? 'withdrawn' : null);
  const requestBill = (amount, requestedAt) => {
    const b = after().bill;
    if (billBlocked() || (b && b.status !== 'cancelled')) return null;
    return setBill({ amount, status: 'requested', requestedAt, paidAt: null });
  };
  const withdrawMe = () => {
    state().profile.withdrawnAt = '12월 1일 (화) 오전 11:30';
    save();
  };
  const cancelBill = () => {
    const b = after().bill;
    if (b?.status !== 'requested') return null;
    return setBill({ status: 'cancelled' });
  };
  const won = (n) => `${Number(n).toLocaleString('ko-KR')}원`;
  // 지난 진료(예시). 오늘 진료는 끝난 뒤에 목록 맨 위에 더해진다.
  const PAST_VISITS = [{ id: 'V-1105', date: '2026-11-05', time: '14:00', institutionId: 'i2', doctorId: 'p4', mode: '화상', paid: 15000 }];
  const myVisits = () => {
    const v = visit();
    const r = visitRequest();
    const today = v.ended ? [{ id: r.id, date: r.confirmed.date, time: r.confirmed.time, institutionId: r.institutionId, doctorId: r.doctorId, mode: v.mode === 'audio' ? '음성' : '화상', bill: after().bill, today: true }] : [];
    return [...today, ...PAST_VISITS];
  };

  // 의료진 화면의 왼쪽 메뉴와 위쪽 띠(진료 당일 화면부터 이 함수로 채운다).
  const mountStaffShell = (active) => {
    const doc = visitDoctor();
    const side = document.querySelector('.sidebar');
    const top = document.querySelector('.topbar');
    const items = [['board', 'md-110.html', 'calendar', '예약 현황판'], ['records', 'md-310.html', 'document', '환자 기록']];
    if (side)
      side.innerHTML = `<div class="brand"><span class="brand-mark" aria-hidden="true"><span class="ic ic-cross"></span></span><div class="brand-text"><strong>비대면진료</strong><small>의료진</small></div></div><div class="nav-heading">진료</div><nav class="side-nav" aria-label="의료진 메뉴">${items
        .map(([key, href, icon, label]) => `<a href="${href}"${key === active ? ' aria-current="page"' : ''}><span class="nav-icon" aria-hidden="true"><span class="ic ic-${icon}"></span></span>${label}</a>`)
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
  // 고르는 방법은 기억해 둔다. 오류 상태에서 돌아갈 때(data-state-link="auto") 같은 판단을 다시 한다.
  let statePicker = null;
  const currentState = () => (statePicker ? statePicker() : null);
  const autoState = (pick) => {
    statePicker = pick;
    if (window.protoExplicitState) return;
    const name = pick();
    if (name) show(name);
  };

  // 환자 화면의 주 메뉴. PC 폭에서는 머리글, 휴대폰 폭에서는 머리글 아래 한 줄(손님 화면은 휴대폰 폭에서 숨김)
  const mountPatientNav = (active, guest = false) => {
    const host = document.querySelector('.phone');
    if (!host) return;
    const nav = document.createElement('header');
    nav.className = guest ? 'pc-nav guest' : 'pc-nav';
    const place = () => {
      const bar = host.querySelector(':scope > .appbar');
      if (bar) bar.after(nav);
      else host.prepend(nav);
    };
    if (guest) {
      nav.innerHTML = '<div class="pc-nav-in"><span class="brand-mark" aria-hidden="true"><span class="ic ic-cross"></span></span><strong class="pc-brand">비대면진료</strong><nav aria-label="주 메뉴"></nav><a class="btn small" href="pt-030.html">로그인</a></div>';
      place();
      return;
    }
    const items = [['홈', 'pt-100.html', 'home'], ['진료 예약', 'pt-210.html', 'book'], ['내 예약', 'pt-250.html', 'mine'], ['내 정보', 'pt-610.html', 'me']];
    nav.innerHTML = `<div class="pc-nav-in"><span class="brand-mark" aria-hidden="true"><span class="ic ic-cross"></span></span><strong class="pc-brand">비대면진료</strong><nav aria-label="주 메뉴">${items
      .map(([label, href, key]) => `<a href="${href}"${key === active ? ' aria-current="page"' : ''}>${label}</a>`)
      .join('')}</nav><span class="pc-user">${esc(me.name)} 님</span></div>`;
    place();
  };

  return {
    NOW, me, STATUS, departments,
    // 환자 화면의 기관 목록에는 참여 중인 기관만 나온다. 예약 조건은 지금 신청하려는 기관의 값이다.
    get institutions() { return allInstitutions().filter((i) => i.status === 'active'); },
    get doctors() { return allDoctors(); },
    get rules() { return rulesFor(state().draft.institutionId); },
    BASE_RULES, RULE_FIELDS, ADMIN_ME, allInstitutions, allDoctors, rulesFor, patchInstitution, addInstitution, addDoctor, patchDoctor, users, patchUser, addAdmin, removeAdmin, saveRules, mountAdminShell,
    state, save, reset, fmtDate, fmtTime, fmtOption, fmtStamp, addDays, addHours, esc, institution, doctor, doctorsOf, personaDoctor, describe, boardRequests, busyAt, visitMinutesOf, canApply, cancelHoursOf, submitRequest, request, confirm, reject, cancel, emit, show, mountPatientNav, VISIT_ID, visit, visitRequest, visitDoctor, filesOf, fileRoom, addFile, removeFile, sendChat, submitQuestionnaire, patchVisit, bytes, fileKind, mountStaffShell, notice, autoState, currentState,
    after, logOf, saveRecord, saveRx, activeItems, printRx, setBill, requestBill, cancelBill, billBlocked, withdrawMe, won, myVisits,
  };
})();
