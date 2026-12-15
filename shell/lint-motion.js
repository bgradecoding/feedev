// 그래픽은 시연 문서 밖에 둔다. 프레임이 축소되거나 내부 스크롤이 움직일 때 실제 위치를 다시 잰다.
export function createMotion({ h, host, frame }) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  const path = document.createElementNS(ns, 'path');
  svg.append(path);
  const highlight = h('div', { class: 'lint-mark' });
  const layer = h('div', { class: 'lint-overlay', 'aria-hidden': 'true', hidden: true }, svg, highlight);
  const beam = h('div', { class: 'lint-sweep', 'aria-hidden': 'true' });
  frame.parentElement.append(beam);
  host.append(layer);
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const animations = new Set();
  let fast = reduced.matches, target, tick, stopped = false;
  const move = async (element, frames, duration) => {
    if (stopped || fast || !element.animate) return;
    const a = element.animate(frames, { duration, easing: 'cubic-bezier(.32,0,.16,1)' });
    animations.add(a);
    try {
      await a.finished;
    } catch {
      // 빨리 보기·취소·화면 이동이 재생을 끝낸다.
    } finally {
      animations.delete(a);
    }
  };
  const skip = () => {
    fast = true;
    for (const a of animations) a.cancel();
  };
  reduced.addEventListener('change', skip);
  const position = () => {
    if (!target) return;
    const { element, row } = target;
    const origin = host.getBoundingClientRect();
    const f = frame.getBoundingClientRect(), r = element.getBoundingClientRect(), b = row.getBoundingClientRect();
    const sx = f.width / frame.clientWidth, sy = f.height / frame.clientHeight;
    const x = Math.max(f.left, f.left + r.left * sx), y = Math.max(f.top, f.top + r.top * sy);
    const right = Math.min(f.right, f.left + r.right * sx), bottom = Math.min(f.bottom, f.top + r.bottom * sy);
    layer.hidden = right <= x || bottom <= y || !element.isConnected;
    if (layer.hidden) return;
    Object.assign(highlight.style, {
      left: `${x - origin.left - 2}px`, top: `${y - origin.top - 2}px`,
      width: `${right - x + 4}px`, height: `${bottom - y + 4}px`,
    });
    const scroller = row.closest('.lint-rail');
    const bounds = (scroller.clientHeight ? scroller : scroller.parentElement).getBoundingClientRect();
    const by = b.top + b.height / 2;
    const below = b.top >= f.bottom, left = b.right <= f.left;
    const start = (below ? b.left + b.width / 2 : left ? b.right : b.left) - origin.left;
    const end = (below ? (x + right) / 2 : left ? x : right) - origin.left;
    const startY = (below ? b.top : by) - origin.top;
    const endY = (below ? bottom : (y + bottom) / 2) - origin.top;
    const mid = below ? (f.bottom - origin.top + 12) : (left ? f.left - 14 : f.right + 14) - origin.left;
    const elbow = below ? `V${mid} H${end}` : `H${mid} V${endY}`;
    const d = by < bounds.top || by > bounds.bottom ? '' : `M${start} ${startY} ${elbow} L${end} ${endY}`;
    if (d !== path.getAttribute('d')) path.setAttribute('d', d);
  };
  // 위치를 바꾸는 동안만 프레임마다 따라간다. 결과를 읽는 동안에는 스크롤·크기 변경에만 반응한다.
  const track = (until) => {
    if (stopped || !target) return;
    position();
    if (performance.now() < until) tick = requestAnimationFrame(() => track(until));
  };
  const observer = new ResizeObserver(position);
  observer.observe(frame);
  host.addEventListener('scroll', position, true);
  const doc = frame.contentDocument;
  doc.addEventListener('scroll', position, true);
  const focus = (item) => {
    target = item;
    layer.dataset.kind = item.kind;
    const behavior = fast ? 'instant' : 'smooth';
    item.row.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior });
    const rect = item.element.getBoundingClientRect();
    if (rect.top < 0 || rect.bottom > frame.clientHeight || rect.left < 0 || rect.right > frame.clientWidth) {
      item.element.scrollIntoView({ block: 'center', inline: 'nearest', behavior });
    }
    cancelAnimationFrame(tick);
    track(performance.now() + (fast ? 0 : 1550));
    move(path, [{ strokeDasharray: '0 2400' }, { strokeDasharray: '2400 0' }], 480);
    return move(highlight, [{ opacity: 0, transform: 'scale(1.08)' }, { opacity: 1, transform: 'scale(1)' }], 250);
  };
  const start = async () => {
    const box = frame.parentElement;
    await move(beam, [
      { transform: 'translateY(-100%)', opacity: 0 },
      { offset: 0.18, opacity: 1 },
      { offset: 0.83, opacity: 1 },
      { transform: `translateY(${box.offsetHeight}px)`, opacity: 0 },
    ], 910);
    beam.remove();
  };
  const change = async (item, apply) => {
    const el = item.element;
    if (item.kind === 'component') {
      // 선행 동작이 한 바퀴 돈 다음에만 교체한다. 원래 노드를 남겨 클릭과 포커스를 보존한다.
      const spin = [0, 90, 180, 270, 360].map((angle) => ({
        transform: `perspective(560px) rotateY(${angle}deg) scale(${angle === 0 || angle === 360 ? 1 : 0.9})`,
      }));
      const inline = getComputedStyle(el).display === 'inline';
      const original = el.style.getPropertyValue('display'), priority = el.style.getPropertyPriority('display');
      if (inline) el.style.setProperty('display', 'inline-block', 'important');
      try {
        await move(el, spin, 720);
      } finally {
        if (inline) el.style.setProperty('display', original, priority);
      }
    }
    if (stopped || !el.isConnected) return;
    const first = el.getBoundingClientRect();
    const next = el.nextElementSibling;
    const nextTop = next?.getBoundingClientRect().top;
    if (item.kind === 'color' && !fast) {
      // 실제 글자색을 보간해 읽던 글자와 배경이 중간에 사라지지 않게 한다.
      const transition = doc.createElement('style');
      transition.textContent = `${item.selector} { transition: color .42s ease !important; }`;
      doc.head.append(transition);
      try {
        void el.offsetWidth;
        apply();
        await move(highlight, [{ opacity: .45 }, { opacity: 1 }], 440);
      } finally {
        transition.remove();
      }
      return;
    }
    apply();
    if (fast) return;
    const last = el.getBoundingClientRect();
    const dx = first.left - last.left + (first.width - last.width) / 2;
    const dy = first.top - last.top + (first.height - last.height) / 2;
    if (next) {
      const offset = nextTop - next.getBoundingClientRect().top;
      if (offset) move(next, [{ translate: `0 ${offset}px` }, { translate: '0 0' }], 390);
    }
    const before = `translate(${dx}px, ${dy}px) scale(${first.width / (last.width || 1)}, ${first.height / (last.height || 1)})`;
    const frames = [{ transform: before, opacity: 0.72 }, { transform: 'none', opacity: 1 }];
    await move(el, frames, 420);
  };
  const finish = () => {
    target = null;
    cancelAnimationFrame(tick);
    tick = null;
    layer.hidden = true;
  };
  return { start, focus, change, skip, finish, get fast() { return fast; },
    destroy() {
      stopped = true;
      skip();
      finish();
      observer.disconnect();
      host.removeEventListener('scroll', position, true);
      doc.removeEventListener('scroll', position, true);
      reduced.removeEventListener('change', skip);
      layer.remove();
      beam.remove();
    },
  };
}
