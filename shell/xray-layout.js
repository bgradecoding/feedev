// 백엔드 API 모드의 X-Ray 층(backend-mode.js layoutXray)이 쓰는 자리 셈. DOM 을 만지지 않는다(tests/xray-layout.test.mjs 가 그대로 부른다).
// 좌표는 시연 화면(iframe) 안의 px 이고 상자는 { x, y, w, h } 다. 꼬리 단추·꼬리표의 크기는 화면에서 늘 같은 크기로 보이게 배율로 나눈 값을 받는다

// ---- 설명 줄과 기기 아래 자리 --------------------------------------------------
// 설명 줄을 둘 곳. 무대 폭과 분할 폭으로만 정한다.
//   panel  API 카드 목록 바로 아래. 무대가 인스펙터(390px 이상)보다 좁으면 글이 예닐곱 줄로 꺾이고, 분할 폭 535px 이하(shell.css 의 @container 와 같은 폭)면
//          시연 화면이 위쪽 띠로 줄어 기기 아래에 둘 자리가 없다
//   below  기기 아래, 화면 진입 단추 밑
//   beside 기기 아래, 화면 진입 단추 옆(무대가 넓을 때)
export const explainPlace = (stageW, splitW) => (splitW <= 535 || stageW < 400 ? 'panel' : stageW < 640 ? 'below' : 'beside');
// 기기 아래에 남길 자리(px). 보통은 단추와 네 줄(옆이면 세 줄)이 드는 자리이고, 설명 줄이 더 높으면(explainH) 그만큼 늘린다
export const belowRoom = (place, explainH = 0) => (place === 'panel' ? 30 : place === 'below' ? Math.max(106, explainH + 32) : Math.max(78, explainH + 6));

// ---- 이름 ------------------------------------------------------------------
// 부르는 화면의 이름. 같은 이름이 또 있거나 지금 화면의 이름과 같으면 왼쪽 목록의 묶음 이름을 붙여 가른다(진료실(환자), 진료실(의료진))
export const callerNames = (callers, hereTitle = '') => {
  const count = new Map([[hereTitle, 1]]);
  for (const c of callers) count.set(c.title, (count.get(c.title) ?? 0) + 1);
  return callers.map((c) => ({ ...c, name: count.get(c.title) > 1 && c.app ? `${c.title}(${c.app})` : c.title }));
};

// 꼬리 단추에 적을 경로의 모양. 긴 것부터: 전체 경로, 끝의 두 마디('…/{신청}/confirm'), 끝 한 마디('…/confirm')
export const pathForms = (path) => {
  const text = String(path ?? '');
  const parts = text.split('/').filter(Boolean);
  return [text, ...[2, 1].filter((n) => parts.length > n).map((n) => `…/${parts.slice(-n).join('/')}`)];
};

// ---- 요소가 보이는 상태 ----------------------------------------------------------
// 지금 상태에서 보이지 않는 요소를 어느 상태로 안내할지. { state, sure } 또는 null
//   order   시연 화면에 있는 상태 번호(원본 순서, 지금 상태는 뺀다)
//   shown   그 구역이 나오기만 하면 보일 사본이 있는 상태      buried  사본은 있지만 구역 안에서 따로 감췄거나 비어 있는 상태(탭·옆 칸, 동작 뒤에 채우는 칸)
//   seen    마지막으로 보았을 때 보인 상태                missed  마지막으로 보았을 때 보이지 않은 상태(다시 안내하지 않는다)
//   absent  문서에 사본이 하나도 없음(상태를 바꿀 때 스크립트가 그려 넣는 요소)
// 여럿이면 실제로 보인 상태, 이름이 요소 이름에 든 상태('파일' → 파일 목록), 원본 순서로 고른다.
// 사본이 없는 요소는 그 상태로 가면 다시 그려질지 알 수 없으므로, 보인 적이 있고 이름도 맞는 상태만 그렇다고 적고 나머지는 짐작으로 안내한다(sure 거짓)
export const pickState = ({ order, shown, buried, seen, missed, absent = false, label = '', nameOf = (id) => id }) => {
  const named = (id) => {
    const name = String(nameOf(id) ?? '').trim();
    return name.length > 1 && label.includes(name);
  };
  const left = order.filter((id) => !missed.has(id));
  const able = left.filter((id) => shown.has(id) || (seen.has(id) && !buried.has(id)));
  const sure = able.find((id) => seen.has(id) && named(id)) ?? (absent ? null : able.find((id) => seen.has(id)) ?? able.find(named) ?? able[0]);
  if (sure) return { state: sure, sure: true };
  const guess = absent ? left.find(named) ?? able[0] : null;
  return guess ? { state: guess, sure: false } : null;
};

// ---- 꼬리표·꼬리 단추 자리 -------------------------------------------------------
const overlap = (a, b) => {
  const w = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
  const h = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
  // 맞닿거나 반 px 안쪽으로 스치는 것은 겹침으로 치지 않는다
  return w > 0.5 && h > 0.5 ? w * h : 0;
};
// 자리 하나가 상자들에 덮는 몫(자리 넓이에 대한 비율의 합)
const share = (r, list) => list.reduce((sum, b) => sum + overlap(r, b), 0) / (r.w * r.h);
// 자리 하나가 가리는 것의 몫(글 조각이나 영역마다 가린 비율의 합). 긴 단추가 글 한 줄을 가려도 단추 넓이로는 얼마 되지 않으므로 가려지는 쪽에서 센다
const hides = (r, list) => list.reduce((sum, b) => sum + overlap(r, b) / (b.w * b.h), 0);
const within = (n, lo, hi) => Math.max(lo, Math.min(n, Math.max(lo, hi)));

// 상자 바깥의 자리: 위 왼쪽, 위 오른쪽, 아래 왼쪽, 아래 오른쪽, 오른쪽 옆, 왼쪽 옆. 시연 화면 밖으로 나가면 안으로 당긴다(위아래 자리는 옆으로, 옆 자리는 위아래로만)
const around = (box, w, h, gap, view) => {
  const row = (x, y, side) => ({ x: within(x, 0, view.w - w), y, w, h, side, pull: Math.abs(within(x, 0, view.w - w) - x) });
  const col = (x, y, side) => ({ x, y: within(y, 0, view.h - h), w, h, side, pull: Math.abs(within(y, 0, view.h - h) - y) });
  return [
    row(box.x, box.y - gap - h, 'top-start'),
    row(box.x + box.w - w, box.y - gap - h, 'top-end'),
    row(box.x, box.y + box.h + gap, 'bottom-start'),
    row(box.x + box.w - w, box.y + box.h + gap, 'bottom-end'),
    col(box.x + box.w + gap, box.y, 'right'),
    col(box.x - gap - w, box.y, 'left'),
  ];
};
const inView = (r, view) => r.x >= -0.5 && r.y >= -0.5 && r.x + r.w <= view.w + 0.5 && r.y + r.h <= view.h + 0.5;

// 데이터·보내는 값 꼬리표의 자리. 강조한 영역(keep, 자기 상자까지)과 이미 놓은 꼬리표(taken)를 조금도 가리지 않는 바깥 자리만 쓰고, 그 가운데
// 시연 화면의 글(texts)을 가장 적게 가리는 자리를 고른다. 없으면 null(꼬리표를 달지 않는다. 색 테두리와 설명 줄이 알려 준다).
// 앞서 고른 쪽(last)이 아직 쓸 만하면 그대로 둔다(시연 화면을 굴릴 때 꼬리표가 이리저리 옮겨 다니지 않게)
export const placeTag = (box, { w, h, gap = 1, view, keep = [], taken = [], texts = [], last = '' }) => {
  let best = null;
  around(box, w, h, gap, view).forEach((spot, i) => {
    if (!inView(spot, view) || share(spot, keep) > 0 || share(spot, taken) > 0) return;
    const cost = i * 0.06 + hides(spot, texts) * 2 - (spot.side === last ? 0.5 : 0);
    if (!best || cost < best.cost) best = { ...spot, cost };
  });
  return best;
};

// 꼬리 단추를 둘 수 있는 자리와 글 모양(값이 싼 것부터). forms 는 [{ text, w, dear }] 로 긴 것부터 준다(dear 는 다른 수가 없을 때만 쓸 모양에 더하는 값).
//   must 가 참이면(강조한 API 의 것) 늘 자리를 준다: 강조한 영역(keep)과 꼬리표를 가리지 않는 바깥 자리, 없으면 가장 적게 가리는 자리(상자 안 왼쪽 위까지 견준다)
//   거짓이면(다른 API 의 것) 강조한 영역·꼬리표·다른 꼬리 단추와 조금이라도 겹치는 자리는 쓰지 않는다
// 상자에서 떨어지게 옆으로 당기는 것보다 경로 앞을 줄이는 쪽을 먼저 쓴다. crowd 는 이미 놓은 것과 겹쳤는지다
const pillSpots = (box, { forms, h, gap = 1, view, keep = [], taken = [], texts = [], must = true, last = '' }) => {
  const out = [];
  forms.forEach((form, fi) => {
    const w = Math.min(form.w, view.w);
    const spots = around(box, w, h, gap, view).slice(0, 4);
    if (must) spots.push({ x: within(box.x + gap * 2, 0, view.w - w), y: within(box.y + gap * 2, 0, view.h - h), w, h, side: 'inside', pull: 0 });
    spots.forEach((spot, i) => {
      if (!inView(spot, view)) return;
      const onKeep = hides(spot, spot.side === 'inside' ? [...keep, box] : keep);
      const onTaken = share(spot, taken);
      if (!must && (onKeep > 0 || onTaken > 0 || spot.pull > 1)) return;
      const cost =
        fi * 0.35 +
        (form.dear ?? 0) +
        (form.w > view.w ? 1 : 0) +
        i * 0.08 +
        (spot.pull > 1 ? 0.5 + spot.pull / view.w : 0) +
        Math.min(3, hides(spot, texts)) * 0.6 +
        (onKeep > 0 ? 1.5 + Math.min(1, onKeep) * 4 : 0) +
        (onTaken > 0 ? 6 + onTaken * 3 : 0) -
        (spot.side === last ? 0.3 : 0);
      out.push({ ...spot, form: fi, text: form.text, dear: Boolean(form.dear), crowd: onTaken > 0, cost });
    });
  });
  return out.sort((a, b) => a.cost - b.cost);
};
// 꼬리 단추 하나의 자리. 없으면 null
export const placePill = (box, opts) => pillSpots(box, opts)[0] ?? null;

// 단추마다 둘 수 있는 자리(menus)에서 하나씩 골라 서로 겹치지 않는 묶음 가운데 값의 합이 가장 싼 것. 없으면 null
const apart = (menus) => {
  let found = null;
  let steps = 0;
  const walk = (i, spots, cost) => {
    if (steps++ > 3000 || (found && cost >= found.cost)) return;
    if (i === menus.length) found = { spots, cost };
    else for (const s of menus[i]) if (!share(s, spots)) walk(i + 1, [...spots, s], cost + s.cost);
  };
  walk(0, [], 0);
  return found?.spots ?? null;
};

// 여러 요소의 꼬리 단추를 함께 놓는다. list 는 [{ box, forms, last }] 이고 같은 차례로 자리를 돌려준다.
// 겹치거나 자리를 못 얻은 것(bad)이 가장 적은 쪽을, 같으면 값이 싼 쪽을 쓴다
export const placePills = (list, opts) => {
  let best = { bad: Infinity, cost: Infinity, spots: [] };
  const offer = (bad, spots) => {
    const cost = spots.reduce((sum, s) => sum + (s?.cost ?? 0), 0);
    if (bad < best.bad || (bad === best.bad && cost < best.cost)) best = { bad, cost, spots };
  };
  // 차례로 놓는다. 앞의 것이 자리를 다 차지해 못 놓은 것이 생기면 그것을 먼저 놓아 본다. from 은 쓰지 않을 긴 글 모양의 수
  const inTurn = (from) => {
    let order = list.map((_, i) => i);
    for (let turn = 0; turn < 4 && best.bad; turn++) {
      const taken = [...(opts.taken ?? [])];
      const spots = [];
      const stuck = [];
      for (const i of order) {
        const { box, forms, last } = list[i];
        spots[i] = placePill(box, { ...opts, forms: forms.slice(Math.min(from, forms.length - 1)), taken, last });
        if (spots[i]) taken.push(spots[i]);
        if (!spots[i] || spots[i].crowd) stuck.push(i);
      }
      offer(stuck.length, spots);
      if (!stuck.length || stuck[0] === order[0]) break;
      order = [stuck[0], ...order.filter((i) => i !== stuck[0])];
    }
  };
  // 단추마다 둘 수 있는 자리를 모두 놓고 함께 견준다(시연 화면이 아주 작을 때). 둘 곳이 하나도 없는 단추는 뺀다
  const together = () => {
    const menus = list.map(({ box, forms, last }) => pillSpots(box, { ...opts, forms, last }).filter((s) => !s.crowd));
    const able = list.flatMap((_, i) => (menus[i].length ? [i] : []));
    const spots = apart(able.map((i) => menus[i]));
    if (spots) offer(list.length - able.length, list.map((_, i) => spots[able.indexOf(i)] ?? null));
  };
  inTurn(0);
  if (best.bad || best.spots.some((s) => s.dear)) together();
  const most = Math.max(1, ...list.map((one) => one.forms.length));
  for (let from = 1; from < most && best.bad; from++) inTurn(from);
  return best.spots;
};
