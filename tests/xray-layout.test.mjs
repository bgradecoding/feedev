// node --test tests/xray-layout.test.mjs
// 백엔드 API 모드의 X-Ray 층이 쓰는 자리 셈(shell/xray-layout.js). DOM 이 없어도 돌아간다. 실제 화면은 tests/xray_hover_e2e.py 가 본다.
import { strict as assert } from 'node:assert';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const code = await readFile(new URL('../shell/xray-layout.js', import.meta.url), 'utf8');
const { explainPlace, belowRoom, callerNames, pathForms, pickState, placeTag, placePill, placePills } = await import(
  'data:text/javascript;base64,' + Buffer.from(code).toString('base64')
);

const hit = (a, b) => Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x) > 0.5 && Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y) > 0.5;
const inside = (r, view) => r.x >= -0.5 && r.y >= -0.5 && r.x + r.w <= view.w + 0.5 && r.y + r.h <= view.h + 0.5;
const PC = { w: 1280, h: 2240 };
const PHONE = { w: 390, h: 780 };

test('설명 줄은 무대가 좁으면 카드 목록 아래, 넓으면 화면 진입 단추 옆에 둔다', () => {
  assert.equal(explainPlace(441, 865), 'below');
  assert.equal(explainPlace(760, 1240), 'beside');
  // 앱 기본 창(가운데 580)과 1280×800
  assert.equal(explainPlace(190, 580), 'panel');
  assert.equal(explainPlace(301, 691), 'panel');
  // 시연 화면이 위쪽 띠로 줄어드는 폭(무대 폭은 넓어도)
  assert.equal(explainPlace(522, 522), 'panel');
});

test('기기 아래 자리는 설명 줄이 길수록 늘고 줄지 않는다', () => {
  for (const place of ['below', 'beside']) {
    assert.equal(belowRoom(place, 20), belowRoom(place));
    assert.ok(belowRoom(place, 160) >= 160);
  }
  // 카드 목록 아래에 두면 기기 아래에는 화면 진입 단추만 남는다
  assert.equal(belowRoom('panel', 160), belowRoom('panel'));
});

test('부르는 화면의 이름이 겹치거나 지금 화면과 같으면 묶음 이름을 붙인다', () => {
  const callers = [
    { id: 'UI-PT-340', title: '진료실', app: '환자' },
    { id: 'UI-MD-130', title: '예약 상세', app: '의료진' },
    { id: 'UI-MD-210', title: '진료실', app: '의료진' },
  ];
  assert.deepEqual(callerNames(callers).map((c) => c.name), ['진료실(환자)', '예약 상세', '진료실(의료진)']);
  assert.deepEqual(callerNames(callers.slice(1), '예약 상세').map((c) => c.name), ['예약 상세(의료진)', '진료실']);
  assert.deepEqual(callerNames([{ id: 'a', title: '홈', app: '' }, { id: 'b', title: '홈', app: '' }]).map((c) => c.name), ['홈', '홈']);
});

test('경로는 앞쪽부터 줄이고, 줄여도 짧아지지 않으면 그대로 둔다', () => {
  assert.deepEqual(pathForms('/staff/appointment-requests/{신청}/confirm'), ['/staff/appointment-requests/{신청}/confirm', '…/{신청}/confirm', '…/confirm']);
  assert.deepEqual(pathForms('/institutions'), ['/institutions']);
  assert.deepEqual(pathForms('/appointments/{예약}'), ['/appointments/{예약}', '…/{예약}']);
});

const sets = (over) => ({ order: ['loading', 'empty', 'done'], shown: new Set(), buried: new Set(), seen: new Set(), missed: new Set(), ...over });
test('상태 안내는 그 상태로 가면 보이는 요소에만 붙는다', () => {
  assert.deepEqual(pickState(sets({ shown: new Set(['done']) })), { state: 'done', sure: true });
  // 구역 안에서 따로 감춘 것(탭·옆 칸)은 상태를 바꿔도 보이지 않는다
  assert.equal(pickState(sets({ buried: new Set(['done']) })), null);
  // 가 보았더니 보이지 않던 상태로는 되돌려 보내지 않는다(두 상태를 오가기만 하던 단추)
  assert.equal(pickState(sets({ shown: new Set(['done']), missed: new Set(['done']) })), null);
  // 여럿이면 실제로 보인 상태를 먼저 고른다
  assert.deepEqual(pickState(sets({ shown: new Set(['empty', 'done']), seen: new Set(['done']) })), { state: 'done', sure: true });
  assert.equal(pickState(sets({})), null);
});
test('문서에 없는 요소(상태를 바꿀 때 그려 넣음)는 이름이 맞고 본 적이 있을 때만 그렇다고 적고, 아니면 짐작으로만 안내한다', () => {
  const nameOf = (id) => ({ loading: '불러오는 중', empty: '파일', done: '채팅' })[id];
  const absent = { absent: true, label: '파일 목록', nameOf };
  assert.deepEqual(pickState(sets(absent)), { state: 'empty', sure: false });
  assert.deepEqual(pickState(sets({ ...absent, seen: new Set(['empty']) })), { state: 'empty', sure: true });
  assert.equal(pickState(sets({ ...absent, missed: new Set(['empty']) })), null);
});

test('꼬리표는 강조한 영역과 다른 꼬리표를 가리지 않는 자리에만 단다', () => {
  // 의료기관 선택 바로 아래에 예약 조건 입력이 붙어 있는 화면(기관별 예약 조건)
  const top = { x: 300, y: 340, w: 470, h: 74 };
  const rest = { x: 300, y: 420, w: 470, h: 840 };
  const size = { w: 170, h: 54, gap: 6, view: PC };
  const taken = [];
  for (const box of [top, rest]) {
    const spot = placeTag(box, { ...size, keep: [top, rest], taken });
    assert.ok(spot && inside(spot, PC) && ![top, rest, ...taken].some((b) => hit(spot, b)), JSON.stringify(spot));
    taken.push(spot);
  }
  // 목록 안에 든 이미지처럼 바깥이 모두 강조한 영역이면 달지 않는다(색 테두리와 설명 줄이 맡는다)
  const list = { x: 280, y: 260, w: 720, h: 640 };
  assert.equal(placeTag({ x: 300, y: 280, w: 64, h: 64 }, { ...size, keep: [list, { x: 300, y: 280, w: 64, h: 64 }] }), null);
});

test('꼬리표는 시연 화면의 글을 덜 가리는 쪽에 달고, 쓸 만하면 앞서 고른 쪽을 지킨다', () => {
  const box = { x: 100, y: 200, w: 200, h: 100 };
  const size = { w: 60, h: 20, view: PHONE, keep: [box] };
  assert.equal(placeTag(box, size).side, 'top-start');
  const title = { x: 100, y: 182, w: 80, h: 16 };
  assert.equal(placeTag(box, { ...size, texts: [title] }).side, 'top-end');
  assert.equal(placeTag(box, { ...size, last: 'bottom-end' }).side, 'bottom-end');
});

const formsOf = (path, per = 7) => pathForms(path).map((text) => ({ text, w: 30 + text.length * per }));
test('강조한 API 의 꼬리 단추는 시연 화면 안에 들어오고, 자리가 모자라면 경로 앞을 줄인다', () => {
  // 가운데의 작은 단추: 왼쪽에 맞추든 오른쪽에 맞추든 전체 경로는 밖으로 나간다
  const box = { x: 180, y: 700, w: 50, h: 40 };
  const spot = placePill(box, { forms: formsOf('/staff/appointment-requests/{신청}/confirm'), h: 20, gap: 2, view: PHONE });
  assert.ok(inside(spot, PHONE));
  assert.ok(!hit(spot, box));
  assert.equal(spot.text, '…/{신청}/confirm');
  // 넓으면 전체 경로
  assert.equal(placePill({ x: 20, y: 300, w: 200, h: 40 }, { forms: formsOf('/institutions'), h: 20, gap: 2, view: PHONE }).text, '/institutions');
  // 바깥이 모두 강조한 영역이어도 자리는 준다(가장 적게 가리는 곳)
  const area = { x: 0, y: 0, w: 390, h: 780 };
  assert.ok(placePill({ x: 100, y: 300, w: 100, h: 40 }, { forms: formsOf('/a/b'), h: 20, gap: 2, view: PHONE, keep: [area] }));
});

test('다른 API 의 꼬리 단추는 강조한 영역이나 꼬리표에 닿으면 달지 않는다', () => {
  const box = { x: 100, y: 300, w: 60, h: 30 };
  const opts = { forms: formsOf('/a/b/c'), h: 20, gap: 2, view: PHONE, must: false };
  const free = placePill(box, opts);
  assert.ok(free && !hit(free, box));
  const wall = [{ x: 0, y: 270, w: 390, h: 28 }, { x: 0, y: 332, w: 390, h: 28 }];
  assert.equal(placePill(box, { ...opts, keep: wall }), null);
});

test('나란한 단추들의 꼬리 단추는 서로 겹치지 않는다', () => {
  // 신청 상세의 [이 일시로 확정]·[거절]·[메모]
  const boxes = [{ x: 820, y: 530, w: 120, h: 44 }, { x: 950, y: 530, w: 70, h: 44 }, { x: 1030, y: 530, w: 90, h: 44 }];
  const list = boxes.map((box, i) => ({ box, forms: formsOf(`/staff/appointment-requests/{신청}/${['confirm', 'reject', 'memo'][i]}`, 20) }));
  const spots = placePills(list, { h: 52, gap: 6, view: PC, keep: boxes });
  assert.equal(spots.length, 3);
  spots.forEach((s, i) => {
    assert.ok(inside(s, PC));
    assert.ok(!boxes.some((b) => hit(s, b)));
    assert.ok(!spots.some((o, j) => j !== i && hit(s, o)));
  });
});

test('시연 화면이 아주 작아도 자리를 함께 견줘 꼬리 단추끼리 겹치지 않게 한다', () => {
  // 화면에서 작은 단추 하나가 시연 화면 폭의 절반을 넘는 배율(k 는 배율의 거꾸로 값). 긴 것부터 메서드만 적은 모양까지 준다
  const small = (items, view, k, inks) => {
    const texts = inks.map(([x, y, w, h]) => ({ x, y, w, h }));
    const list = items.map(({ box, method, path }) => ({
      box,
      forms: [...pathForms(path).map((p) => `${method} ${p}`), method].map((text) => ({ text, w: (13 + text.length * 5.7) * k, dear: text === method ? 3 : 0 })),
    }));
    const spots = placePills(list, { h: 16 * k, gap: 2 * k, view, texts });
    spots.forEach((s, i) => {
      assert.ok(s && inside(s, view), JSON.stringify(s));
      assert.ok(!spots.some((o, j) => j !== i && hit(s, o)), JSON.stringify(spots));
    });
    return spots.filter((s) => s.text.includes('/')).length;
  };
  // 앱 기본 창의 감사 기록(조회 결과): 글을 피하느라 두 단추가 같은 줄로 몰리지 않게 위와 아래로 나누고, 경로도 남긴다
  const audit = small(
    [
      { box: { x: 300, y: 366, w: 58, h: 43 }, method: 'POST', path: '/admin/audit-events/search' },
      { box: { x: 1140, y: 474, w: 66, h: 34 }, method: 'POST', path: '/admin/audit-exports' },
    ],
    { w: 1280, h: 5297 },
    7.36,
    [[322, 224, 156, 45], [488, 224, 156, 45], [654, 227, 189, 42], [853, 227, 150, 42], [300, 293, 48, 16], [300, 317, 906, 43], [300, 471, 60, 20], [300, 496, 231, 15], [290, 540, 21, 15], [432, 540, 31, 15], [607, 540, 21, 15], [749, 540, 21, 15], [890, 540, 42, 15], [1098, 540, 21, 15]],
  );
  assert.equal(audit, 2);
  // 1024×768 의 처방 작성: 아래로는 놓을 수 없는 나란한 두 단추. 한쪽만 메서드로 줄인다
  const prescription = small(
    [
      { box: { x: 300, y: 549, w: 87, h: 43 }, method: 'PUT', path: '/staff/appointments/{예약}/prescription' },
      { box: { x: 396, y: 549, w: 58, h: 43 }, method: 'POST', path: '/staff/appointments/{예약}/prescription/issue' },
    ],
    { w: 1280, h: 600 },
    3.73,
    [[300, 417, 48, 16], [300, 441, 854, 96]],
  );
  assert.equal(prescription, 1);
});
