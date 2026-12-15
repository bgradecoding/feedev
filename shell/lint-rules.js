// 현재 상태의 렌더 결과만 읽는다. 시연 데이터·입력값을 보고서나 스타일에 복사하지 않는다.
// styles가 없으면 자동 수정할 근거가 부족한 항목이다. 적용과 되돌리기는 호출자가 맡는다.
const groups = { spacing: '여백과 간격', type: '글자와 줄 높이', color: '색상 대비', size: '조작 영역', component: '컴포넌트' };
const px = (n) => `${Number(n.toFixed(1))}px`;
const hasText = (el) => [...el.childNodes].some((node) => node.nodeType === 3 && node.nodeValue.trim());
const rgb = (value) => {
  // getComputedStyle의 sRGB만 다룬다. 알파 합성이나 광색역 변환을 추정하지 않는다.
  const match = /^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/.exec(value);
  if (!match) return null;
  if (match[4] === '0') return 'transparent';
  return match[4] && +match[4] !== 1 ? null : match.slice(1, 4).map(Number);
};

function solidBackground(el, styleOf) {
  let bg;
  for (let node = el; node; node = node.parentElement) {
    const s = styleOf(node);
    if (+s.opacity < 1 || s.filter !== 'none' || s.mixBlendMode !== 'normal') return null;
    if (bg) continue;
    if (s.backgroundImage !== 'none' || s.backgroundClip === 'text') return null;
    const color = rgb(s.backgroundColor);
    if (!color) return null;
    if (color !== 'transparent') bg = color;
  }
  return bg;
}

function luminance(color) {
  const [r, g, b] = color.map((byte) => {
    const c = byte / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return r * 0.2126 + g * 0.7152 + b * 0.0722;
}

function checkContrast(el, s, styleOf, add) {
  const fg = rgb(s.color);
  if (!Array.isArray(fg) || s.textShadow !== 'none' || (s.webkitTextFillColor && s.webkitTextFillColor !== s.color)) return;
  const bg = solidBackground(el, styleOf);
  if (!bg) return;
  const size = parseFloat(s.fontSize);
  const large = size >= 24 || (size >= 18.667 && +s.fontWeight >= 700);
  const minimum = large ? 3 : 4.5;
  const base = luminance(bg) + 0.05;
  const ratio = (color) => Math.max(base / (luminance(color) + 0.05), (luminance(color) + 0.05) / base);
  const current = ratio(fg);
  if (current >= minimum) return;

  // 글자와 바탕의 명암 순서를 유지할 수 있으면 유지한다. 불가능할 때만 방향을 뒤집는다.
  const dark = base / 0.05 >= minimum, light = 1.05 / base >= minimum;
  const end = dark && (!light || luminance(fg) + 0.05 <= base) ? 0 : 255;
  const mix = (amount) => fg.map((n) => Math.round(n + (end - n) * amount));
  let lo = 0, hi = 1;
  for (let i = 0; i < 10; i++) {
    const mid = (lo + hi) / 2;
    if (ratio(mix(mid)) >= minimum) hi = mid;
    else lo = mid;
  }
  const next = mix(hi);
  const hex = '#' + next.map((n) => n.toString(16).padStart(2, '0')).join('');
  const label = (n) => `${(Math.floor(n * 100) / 100).toFixed(2)}:1`;
  add('color', el.matches('button, .btn') ? '버튼 글자 대비' : '글자 대비', label(current), label(ratio(next)),
    `WCAG 1.4.3의 ${large ? '큰 글자' : '일반 글자'} 기준 ${minimum}:1에 맞춰 배경은 유지하고 글자색을 ${hex}로 바꿉니다.`, { color: hex });
}

function checkSpacing(el, s, rect, add) {
  if (!['grid', 'flex', 'block'].includes(s.display) || el.matches('button, a, [role="button"]')) return;
  const prev = el.previousElementSibling;
  if (prev?.matches('ul, ol, table, [role="list"]') && el.querySelector('button, a[href]') && s.marginTop === '0px') {
    const box = prev.getBoundingClientRect();
    if (box.height > 0 && Math.abs(box.bottom - rect.top) < 0.5 && box.left < rect.right && rect.left < box.right) {
      add('spacing', '목록 아래 여백', '0px', '8px', '목록과 다음 조작 영역이 맞닿아 있어 두 영역 사이를 8px 띄웁니다.', { 'margin-top': '8px' });
    }
  }
  // 좌우 또는 상하가 1~2px만 어긋난 경우, 이미 쓰인 4px 단위의 반대편에 맞춘다.
  for (const [a, b, title] of [['left', 'right', '좌우 여백'], ['top', 'bottom', '상하 여백']]) {
    const left = parseFloat(s.getPropertyValue('padding-' + a)), right = parseFloat(s.getPropertyValue('padding-' + b));
    if (![left, right].every((n) => Number.isInteger(n) && n >= 4 && n <= 32) || left === right || Math.abs(left - right) > 2) continue;
    if (left % 4 && right % 4) continue;
    const target = left % 4 ? right : left;
    add('spacing', title, `${left} / ${right}px`, px(target), '양쪽 안쪽 여백을 4px 단위로 설정된 쪽에 맞춥니다.',
      { ['padding-' + (left % 4 ? a : b)]: px(target) });
  }
  if (s.display === 'block' || el.childElementCount < 2) return;
  const gaps = {};
  for (const prop of ['row-gap', 'column-gap']) {
    const value = s.getPropertyValue(prop);
    if (!/^(?:1|2|3)px$/.test(value)) continue;
    // 다른 축 또는 숨겨진 자식 사이의 gap은 실제로 벌어진 틈이 아니다.
    let last;
    for (const child of el.children) {
      const box = child.getBoundingClientRect();
      if (box.width <= 1 || box.height <= 1) continue;
      const distance = last && (prop === 'row-gap' ? box.top - last.bottom : box.left - last.right);
      if (Math.abs(distance - parseFloat(value)) < 0.5) {
        gaps[prop] = '4px';
        break;
      }
      last = box;
    }
  }
  if (Object.keys(gaps).length) {
    const before = [...new Set(Object.keys(gaps).map((k) => s.getPropertyValue(k)))].join(' / ');
    add('spacing', '항목 간격', before, '4px', '레이아웃에서 항목이 붙어 보이지 않도록 4px 미만 간격을 넓힙니다.', gaps);
  }
}

function checkType(el, s, add) {
  const size = parseFloat(s.fontSize);
  if (size >= 8 && size < 12) {
    add('type', '작은 글자', px(size), '12px', '보조 글자도 읽을 수 있게 ADE 권장 하한인 12px로 키웁니다.', { 'font-size': '12px' });
  }
  const height = parseFloat(s.lineHeight);
  if (el.matches('p, li, dd, blockquote') && height > 0 && height < Math.max(size, 12) * 1.25) {
    add('type', '본문 줄 높이', px(height), '1.5배', '본문의 행간이 좁아 줄 높이를 글자 크기의 1.5배로 맞춥니다.', { 'line-height': '1.5' });
  }
}

function checkControl(el, s, rect, mobile, add) {
  const { width, height } = rect;
  const parent = el.parentElement;
  const single = parent.childElementCount === 1 && !hasText(parent);
  const standalone = single && !parent.matches('p, label, span, li, nav, td, th');
  const room = parent.getBoundingClientRect().width;
  // 본문 속 링크는 문장 흐름을 지킨다. 단독으로 놓인 작은 텍스트 동작만 외곽선 버튼으로 전환한다.
  if (standalone && hasText(el) && height < 44 && width + 26 <= room && el.matches('.link-btn, a[href], button') &&
      s.borderTopWidth === '0px' && s.boxShadow === 'none' && rgb(s.backgroundColor) === 'transparent' && s.backgroundImage === 'none') {
    add('component', '텍스트 동작', `높이 ${px(height)}`, '외곽선 버튼', '독립된 동작을 본문과 구분하고 터치 높이를 44px 이상 확보합니다. 연결과 클릭 동작은 유지합니다.', {
      display: 'inline-flex', 'box-sizing': 'border-box', 'align-items': 'center', 'justify-content': 'center',
      'min-height': '44px', 'min-width': '44px', 'padding-left': '12px', 'padding-right': '12px',
      border: '1px solid currentColor', 'border-radius': '8px', 'text-decoration': 'none',
    });
    return;
  }
  if (s.display === 'inline' || s.transform !== 'none') return;
  const minimum = mobile ? 44 : 24;
  if (Math.min(width, height) >= minimum) return;
  const styles = {};
  if (height < minimum) styles['min-height'] = px(minimum);
  if (width < minimum) styles['min-width'] = px(minimum);
  const safe = room >= minimum && (width >= minimum || standalone);
  add('size', mobile ? '터치 영역' : '클릭 영역', `${Math.floor(width)} × ${Math.floor(height)}px`, `${minimum}px 이상`,
    `${mobile ? '휴대폰' : 'PC'} 조작 영역의 짧은 변이 ${minimum}px 미만입니다. ${safe ? '누를 수 있는 영역을 넓힙니다.' : '인접 요소와 겹치지 않도록 배치를 확인하세요.'}`,
    safe ? styles : null);
}

export function scanScreen(doc) {
  if (!doc?.body || !doc.defaultView) return [];
  const styles = new Map();
  const styleOf = (el) => {
    if (!styles.has(el)) styles.set(el, doc.defaultView.getComputedStyle(el));
    return styles.get(el);
  };
  const results = Object.fromEntries(Object.keys(groups).map((key) => [key, []]));
  const mobile = doc.defaultView.innerWidth <= 600;
  for (const element of doc.body.querySelectorAll('*')) {
    if (element.closest('script, style, svg, [hidden], [inert], [aria-hidden="true"], :disabled, [aria-disabled="true"], .skip, .sr-only')) continue;
    if (element.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false) continue;
    const rect = element.getBoundingClientRect();
    if (rect.width <= 1 || rect.height <= 1) continue;
    const s = styleOf(element);
    if (s.visibility !== 'visible' || s.opacity === '0' || s.position === 'absolute' || s.position === 'fixed') continue;
    const add = (kind, title, before, after, reason, styles) => results[kind].push({ group: groups[kind], title, before, after, reason, kind, element, styles });
    checkSpacing(element, s, rect, add);
    if (hasText(element) && !element.matches('textarea, option, code, pre, sub, sup')) {
      checkType(element, s, add);
      checkContrast(element, s, styleOf, add);
    }
    if (element.matches('a[href], button, [role="button"], input:is([type="button"], [type="submit"]), select')) {
      if (element.querySelector('a[href], button, [role="button"]')) {
        add('component', '중첩된 조작', '동작 중첩', '동작 분리', '누를 수 있는 요소 안에 다른 동작이 있습니다. 클릭 대상과 키보드 초점을 분리하세요.', null);
      } else checkControl(element, s, rect, mobile, add);
    }
  }
  return Object.values(results).flat();
}
