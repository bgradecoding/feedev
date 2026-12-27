"""백엔드 API 모드에서 API 카드에 마우스를 올리거나 키보드 초점을 두면, 시연 화면에 그 API 를 부르는 영역(호출)과
그 API 의 데이터가 보이는 영역(데이터), 기기 아래 설명 줄이 보이는지 실제 크롬(CDP)으로 확인한다.
꼬리 단추·꼬리표가 강조한 곳을 가리거나 잘리지 않는지, 상태·화면 안내가 맞는지, 좁은 창과 앱 안(embed)·어두운 테마에서도 읽히는지까지 본다.

쓰는 법: python3 tests/xray_hover_e2e.py http://127.0.0.1:4329
tests/run.sh 가 만든 ISOS 사본 프로젝트(isos)와 시험 계정(admin·dev 개발자·cust 고객)을 쓴다. 장면은 바꾸지 않는다(고르기·상태·화면 이동만).
리빌드 초안의 목록은 작은 예제 코드를 분석한 프로젝트(xray-shop)를 만들어 본다.
크롬이 없으면 3으로 끝난다(run.sh 가 건너뜀으로 센다).
"""
import base64
import hashlib
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from helpers import PASSWORDS, Client  # noqa: E402

BASE = (sys.argv[1] if len(sys.argv) > 1 else 'http://127.0.0.1:4329').rstrip('/')
c = Client(BASE)
check = c.check

# 고객 보기에 나오면 안 되는 내부 표기(요소·기능·동작·인터페이스·규칙 번호)와 도구 낱말
INTERNAL_ID = r'\b(UI|FN|ACT|IF|RL|PR)-[A-Z]{2,}-\d'


class Cdp:
    """외부 패키지 없는 CDP 클라이언트(웹소켓 한 줄기). backend_ade_e2e.py 의 것과 같은 방식"""

    def __init__(self, ws_url):
        parsed = urllib.parse.urlparse(ws_url)
        self.sock = socket.create_connection((parsed.hostname, parsed.port), timeout=60)
        key = base64.b64encode(os.urandom(16)).decode('ascii')
        self.sock.sendall((
            f'GET {parsed.path} HTTP/1.1\r\nHost: {parsed.netloc}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n'
            f'Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n'
        ).encode('ascii'))
        resp = b''
        while b'\r\n\r\n' not in resp:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError('CDP 웹소켓 핸드셰이크 실패')
            resp += chunk
        accept = base64.b64encode(hashlib.sha1((key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode('ascii')).digest())
        if accept not in resp:
            raise RuntimeError('CDP Sec-WebSocket-Accept 불일치')
        self.buf = resp.split(b'\r\n\r\n', 1)[1]
        self.seq = 0

    def _read(self, n):
        while len(self.buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError('CDP 소켓 종료')
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _frame(self):
        b1, b2 = self._read(2)
        opcode = b1 & 0x0F
        length = b2 & 0x7F
        if length == 126:
            length = struct.unpack('!H', self._read(2))[0]
        elif length == 127:
            length = struct.unpack('!Q', self._read(8))[0]
        mask = self._read(4) if b2 & 0x80 else b''
        payload = bytearray(self._read(length))
        if mask:
            for i in range(length):
                payload[i] ^= mask[i % 4]
        if opcode == 0x9:
            self._send(0xA, bytes(payload))
            return self._frame()
        return bytes(payload).decode('utf-8', errors='replace')

    def _send(self, opcode, data):
        mask = os.urandom(4)
        header = bytearray([0x80 | opcode])
        n = len(data)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack('!H', n))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack('!Q', n))
        header.extend(mask)
        self.sock.sendall(bytes(header) + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def send(self, method, params=None):
        self.seq += 1
        msg_id = self.seq
        self._send(0x1, json.dumps({'id': msg_id, 'method': method, 'params': params or {}}).encode('utf-8'))
        while True:
            raw = self._frame()
            if not raw:
                continue
            msg = json.loads(raw)
            if msg.get('id') == msg_id:
                if 'error' in msg:
                    raise RuntimeError(f'CDP 오류({method}): {msg["error"]}')
                return msg.get('result', {})

    def eval_js(self, expr):
        for attempt in range(8):
            try:
                res = self.send('Runtime.evaluate', {'expression': expr, 'awaitPromise': True, 'returnByValue': True})
                if 'exceptionDetails' in res:
                    raise RuntimeError(f'JS 실행 예외: {json.dumps(res["exceptionDetails"], ensure_ascii=False)[:800]}')
                return res.get('result', {}).get('value')
            except RuntimeError as err:
                if 'Execution context was destroyed' in str(err) and attempt < 7:
                    time.sleep(0.2)
                    continue
                raise

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


JS_HELPERS = r'''
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const $ = (id) => document.getElementById(id);
const until = async (fn, ms = 8000) => {
  const t0 = Date.now();
  while (Date.now() - t0 < ms) {
    try { const v = fn(); if (v) return v; } catch (e) {}
    await wait(60);
  }
  return null;
};
const insp = () => $('backend-inspector');
const fdoc = () => $('screen').contentDocument;
const layer = () => $('xray-layer');
const norm = (t) => String(t ?? '').replace(/ /g, ' ').replace(/\s+/g, ' ').trim();
const shownIf = () => insp().querySelector('.bx-body [data-fk="api-id"]')?.textContent || '';
const card = (iid) => insp().querySelector(`.bx-api-card[data-if="${iid}"]`);
const frameState = () => fdoc()?.querySelector('.state[data-state]:not([hidden])')?.dataset.state ?? '';
const openScreen = async (id) => {
  if (fdoc()?.body?.dataset.screen !== id) {
    document.querySelector('[data-left="screens"]')?.click();
    await wait(120);
    [...document.querySelectorAll('#nav-screens .nav-item')].find((b) => b.querySelector('.s')?.textContent === id)?.click();
    await until(() => fdoc()?.body?.dataset.screen === id && fdoc().readyState === 'complete', 10000);
  }
  await until(() => insp().querySelector('.bx-api-card'), 8000);
  await wait(500);
  return fdoc()?.body?.dataset.screen === id;
};
const setWidth = async (label) => {
  const b = [...($('width-seg')?.querySelectorAll('button') ?? [])].find((x) => x.textContent === label);
  if (b && b.getAttribute('aria-pressed') !== 'true') { b.click(); await wait(700); }
};
const setScope = async (scope) => {
  const b = insp().querySelector(`[data-fk="scope-${scope}"]`);
  if (b && b.getAttribute('aria-pressed') !== 'true') { b.click(); await wait(350); }
};
// X-Ray 층에 그려진 것: 강조 중인지, 호출 상자(진하게), 데이터·보내는 값 영역, 꼬리표, 화면 진입 테두리, 가림막, 설명 줄
const xr = () => {
  const L = layer();
  const ex = $('xray-explain');
  return {
    hidden: L.hidden,
    hovering: L.classList.contains('is-hovering'),
    explain: norm(ex?.innerText),
    explainTitle: ex?.title ?? '',
    calls: [...L.querySelectorAll('.xray-box.is-active')].map((b) => b.dataset.el),
    callTag: [...L.querySelectorAll('.xray-box.is-active .xray-tag.is-call')].map((t) => t.textContent),
    dim: L.querySelectorAll('.xray-box.is-dim').length,
    areas: [...L.querySelectorAll('.xray-area')].map((a) => `${a.dataset.el}:${a.dataset.role}:${a.dataset.basis}:${a.classList.contains('is-guess') ? 'dashed' : 'solid'}`),
    tags: [...L.querySelectorAll('.xray-tag')].map((t) => ({ text: t.textContent, title: t.title, hidden: t.getAttribute('aria-hidden') })),
    ring: Boolean(L.querySelector('.xray-ring')),
    ringTag: L.querySelector('.xray-ring-tag')?.textContent ?? '',
    scrim: Boolean(L.querySelector('.xray-scrim')),
    onload: L.querySelector('.xray-onload')?.className ?? '',
    // 설명 줄은 무대가 좁으면 API 카드 목록 아래에 있다. 단추는 어디에 있든 센다
    goStates: [...document.querySelectorAll('.xray-go[data-state]')].map((b) => b.dataset.state),
    goScreens: [...document.querySelectorAll('.xray-go[data-screen]')].map((b) => b.dataset.screen),
    errors: window.__e2eErrors ?? [],
  };
};
// 데이터 영역 상자가 시연 화면 안의 그 요소 자리(배율까지)에 맞게 놓였는지
const areaOnElement = (rid) => {
  const box = layer().querySelector(`.xray-area[data-el="${rid}"]`);
  if (!box) return false;
  const b = box.getBoundingClientRect();
  const f = $('screen').getBoundingClientRect();
  const scale = f.width / $('screen').clientWidth;
  return [...fdoc().querySelectorAll(`[data-rid="${rid}"]`)].some((el) => {
    const r = el.getBoundingClientRect();
    return Math.abs(f.left + r.left * scale - b.left) < 3 && Math.abs(f.top + r.top * scale - b.top) < 3
      && Math.abs(r.width * scale - b.width) < 3 && Math.abs(r.height * scale - b.height) < 3;
  });
};
// X-Ray 층과 설명 줄에서 사람에게 보이는 글, 그리고 툴팁·읽기 이름
const layerTexts = () => {
  const L = layer();
  const ex = $('xray-explain');
  const out = [L.innerText, ex?.innerText ?? ''];
  for (const el of [...L.querySelectorAll('*'), ...(ex ? [ex, ...ex.querySelectorAll('*')] : [])]) for (const a of ['title', 'aria-label']) { const v = el.getAttribute(a); if (v) out.push(v); }
  return out.map(norm);
};
// ---- 자리 재기(화면 px). 고친 코드의 셈을 빌리지 않고 그려진 것만 본다
const rect = (el) => { const r = el.getBoundingClientRect(); return { l: r.left, t: r.top, r: r.right, b: r.bottom }; };
const areaOf = (a) => Math.max(1, (a.r - a.l) * (a.b - a.t));
const meet = (a, b) => { const w = Math.min(a.r, b.r) - Math.max(a.l, b.l); const h = Math.min(a.b, b.b) - Math.max(a.t, b.t); return w > 1 && h > 1 ? w * h : 0; };
const inBox = (a, b, tol = 2) => a.l >= b.l - tol && a.t >= b.t - tol && a.r <= b.r + tol && a.b <= b.b + tol;
// 강조한 것을 읽는 데 걸리는 것: 시연 화면 밖으로 잘린 꼬리 단추·꼬리표, 다른 것에 덮인 호출 단추, 강조한 칸을 가린 꼬리표, 서로 겹친 꼬리표
const faults = () => {
  const L = layer();
  const frame = rect($('frame'));
  const out = [];
  const lit = [...L.querySelectorAll('.xray-box.is-active, .xray-area')].map((el) => ({ rid: el.dataset.el, at: rect(el) }));
  const marks = [
    ...[...L.querySelectorAll('.xray-pill')].map((el) => ({ el, rid: el.closest('.xray-box').dataset.el, own: el.closest('.xray-box').classList.contains('is-active'), what: '꼬리 단추' })),
    ...[...L.querySelectorAll('.xray-tag')].filter((el) => !el.closest('.xray-pill')).map((el) => ({ el, rid: el.closest('[data-el]')?.dataset.el ?? '?', what: '꼬리표' })),
  ].map((m) => ({ ...m, at: rect(m.el) }));
  for (const m of marks) {
    if (!inBox(m.at, frame)) out.push(`잘림: ${m.rid} ${m.what} ${Math.round((100 * meet(m.at, frame)) / areaOf(m.at))}%만 보임`);
    if (m.own) {
      const seen = [[0.1, 0.3], [0.5, 0.5], [0.9, 0.7]].filter(([x, y]) => m.el.contains(document.elementFromPoint(m.at.l + (m.at.r - m.at.l) * x, m.at.t + (m.at.b - m.at.t) * y)));
      if (seen.length < 3) out.push(`덮임: ${m.rid} 호출 단추`);
    }
    for (const b of lit) {
      const part = Math.round((100 * meet(m.at, b.at)) / areaOf(b.at));
      if (part > 3) out.push(`가림: ${m.rid} ${m.what} → ${b.rid} ${part}%`);
    }
  }
  marks.forEach((m, i) => marks.slice(i + 1).forEach((n) => { if (!m.el.contains(n.el) && meet(m.at, n.at) > 4) out.push(`겹침: ${m.rid} ${m.what} · ${n.rid} ${n.what}`); }));
  return out;
};
// 시연 화면 위쪽에 걸친 화면 진입 꼬리표가 가림막보다 위에 그려지는지. 둘 다 마우스를 받지 않으므로 잠깐 받게 해 놓고 맨 위에 있는 것을 본다
const ringOnTop = () => {
  const pair = [layer().querySelector('.xray-ring-tag'), layer().querySelector('.xray-scrim')];
  if (!pair[0] || !pair[1]) return null;
  pair.forEach((el) => { el.style.pointerEvents = 'auto'; });
  const t = rect(pair[0]);
  const top = [0.1, 0.5, 0.9].map((y) => document.elementFromPoint((t.l + t.r) / 2, t.t + (t.b - t.t) * y));
  pair.forEach((el) => { el.style.pointerEvents = ''; });
  return { onFrame: t.b > rect($('frame')).t, top: top.every((el) => el === pair[0]) };
};
// 강조 상자의 테두리가 요소 안쪽으로 들어온 두께(화면 px). 테두리는 상자나 그 ::before 의 border·outline 과 안쪽 그림자(inset)로 그린다
const litBoxes = () => [...layer().querySelectorAll('.xray-box.is-active, .xray-area')];
const inkInside = (box) => {
  const f = rect($('frame'));
  const scale = (f.r - f.l) / $('frame').offsetWidth;
  const own = getComputedStyle(box, '::before');
  const s = own.content !== 'none' ? own : getComputedStyle(box);
  const start = own.content !== 'none' ? parseFloat(own.top) : 0;
  const inset = /inset/.test(s.boxShadow) ? Math.max(...[...s.boxShadow.matchAll(/([\d.]+)px inset/g)].map((m) => parseFloat(m[1]))) : 0;
  const line = s.outlineStyle === 'none' ? 0 : -parseFloat(s.outlineOffset);
  return { rid: box.dataset.el, high: Math.round((rect(box).b - rect(box).t) * 10) / 10, inside: Math.round(Math.max(line, start + parseFloat(s.borderTopWidth) + inset) * scale * 10) / 10 };
};
// 강조 상자마다 그 자리에 그 요소가 정말 보이는지(시연 화면을 굴려 머리띠나 붙박이 단추 뒤로 간 요소에 상자가 남지 않는지). 어긋난 요소 번호를 준다
const strayBoxes = () => {
  const f = rect($('screen'));
  const scale = (f.r - f.l) / $('screen').clientWidth;
  return [...layer().querySelectorAll('.xray-box.is-active, .xray-area')].filter((box) => {
    const b = rect(box);
    const hits = [[0.5, 0.5], [0.12, 0.2], [0.88, 0.2], [0.12, 0.8], [0.88, 0.8]].filter(([x, y]) => {
      const hit = fdoc().elementFromPoint((b.l + (b.r - b.l) * x - f.l) / scale, (b.t + (b.b - b.t) * y - f.t) / scale);
      const el = hit?.closest(`[data-rid="${box.dataset.el}"]`);
      return Boolean(el) || [...(hit?.querySelectorAll('[data-rid]') ?? [])].some((x2) => x2.dataset.rid === box.dataset.el);
    });
    return hits.length < 4;
  }).map((box) => box.dataset.el);
};
// 설명 줄이 잘리지 않고 사람 눈에 다 보이는지(무대 안이든 API 패널 안이든)
const explainSeen = () => {
  const ex = $('xray-explain');
  if (!ex) return { ok: false, why: '설명 줄이 없음' };
  const e = rect(ex);
  const host = insp().contains(ex) ? insp() : $('stage-area');
  const room = { ...rect(host), r: rect(host).l + host.clientWidth };
  const onTop = [[0.1, 0.3], [0.5, 0.5], [0.9, 0.7]].every(([x, y]) => ex.contains(document.elementFromPoint(e.l + (e.r - e.l) * x, e.t + (e.b - e.t) * y)));
  const whole = ex.scrollHeight <= ex.clientHeight + 1 && ex.scrollWidth <= ex.clientWidth + 1;
  const ok = e.r - e.l > 80 && e.b - e.t > 12 && inBox(e, room, 1) && inBox(e, { l: 0, t: 0, r: innerWidth, b: innerHeight }, 1) && whole && onTop;
  return { ok, text: norm(ex.innerText), at: Object.values(e).map(Math.round), room: Object.values(room).map(Math.round), whole, onTop };
};
// 글자와 바탕의 대비(WCAG). 바탕은 조상까지 거슬러 반투명한 색을 겹쳐 셈한다
const rgba = (text) => { const v = (text.match(/[\d.]+/g) ?? [0, 0, 0, 0]).map(Number); return [v[0], v[1], v[2], v[3] ?? 1]; };
const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat(1);
const lum = (c) => { const [r, g, b] = c.map((v) => (v / 255 <= 0.03928 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const contrast = (el) => {
  const layers = [];
  for (let p = el; p; p = p.parentElement) { const bg = rgba(getComputedStyle(p).backgroundColor); if (bg[3] > 0) layers.push(bg); if (bg[3] === 1) break; }
  const back = layers.reverse().reduce((under, top) => over(top, under), [0, 0, 0, 1]);
  const [a, b] = [lum(over(rgba(getComputedStyle(el).color), back)), lum(back)].sort((x, y) => y - x);
  return (a + 0.05) / (b + 0.05);
};
// 강조와 설명에 쓰인 글(흐리게 둔 것은 뺀다)
const inkOf = () => [...document.querySelectorAll('#xray-explain .xr-api, #xray-explain .xr-line, #xray-explain .xr-note, #xray-explain .xr-where, .xray-go, #xray-layer .xray-tag, #xray-layer .xray-ring-tag, #xray-layer .xray-pill, #xray-layer .xray-onload')]
  .filter((el) => el.getClientRects().length && !el.closest('.is-dim'));
const dimTexts = () => inkOf().map((el) => [el.className, Math.round(contrast(el) * 10) / 10]).filter(([, v]) => v < 4.5);
// 설명 줄의 색 견본과 상자의 테두리 색
const legend = () => {
  const swatch = (role) => { const el = document.querySelector(`#xray-explain .xr-sw.is-${role}`); return el ? getComputedStyle(el).backgroundColor : ''; };
  const edge = (el) => { if (!el) return '없음'; const own = getComputedStyle(el, '::before'); const s = parseFloat(own.borderTopWidth) > 0 && own.content !== 'none' ? own : getComputedStyle(el); return s.outlineStyle === 'none' ? s.borderTopColor : s.outlineColor; };
  const roles = ['call', 'data', 'input'].map((role) => ({ role, swatch: swatch(role), edge: edge(layer().querySelector(role === 'call' ? '.xray-box.is-active' : `.xray-area.is-${role}`)) }));
  return { ok: new Set(roles.map((r) => r.swatch)).size === 3 && roles.every((r) => r.swatch && r.swatch === r.edge), roles };
};
const scrimShade = () => rgba(layer().querySelector('.xray-scrim > rect:last-of-type')?.getAttribute('fill') ?? 'rgba(0,0,0,0)')[3];
const roller = () => [...fdoc().querySelectorAll('body *'), fdoc().scrollingElement]
  .filter((el) => el.scrollHeight > el.clientHeight + 24 && el.clientHeight > 120 && (el === fdoc().scrollingElement || /auto|scroll/.test(fdoc().defaultView.getComputedStyle(el).overflowY)))
  .sort((a, b) => b.clientHeight - a.clientHeight)[0];
const setFrameState = async (id) => {
  const sel = $('sel-state');
  if (sel.value !== id || frameState() !== id) { sel.value = id; sel.dispatchEvent(new Event('change')); await until(() => frameState() === id, 5000); await wait(400); }
  return frameState();
};
'''


def page_js(cdp, body):
    return cdp.eval_js(f'(async () => {{ {JS_HELPERS}\n{body}\n}})()')


def center_of(cdp, js_expr):
    """요소를 보이는 자리로 굴리고, 자리가 멈추면 가운데 좌표를 준다. 요소가 없으면 None"""
    pos_js = f'(() => {{ const el = {js_expr}; if (!el) return null; const r = el.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()'
    cdp.eval_js(f'(() => {{ const el = {js_expr}; if (el) el.scrollIntoView({{ block: "nearest" }}); }})()')
    pos = cdp.eval_js(pos_js)
    for _ in range(25):
        if pos is None:
            return None
        time.sleep(0.1)
        nxt = cdp.eval_js(pos_js)
        if nxt and abs(nxt[0] - pos[0]) < 0.5 and abs(nxt[1] - pos[1]) < 0.5:
            return nxt
        pos = nxt
    return pos


def mouse_to(cdp, x, y):
    cdp.send('Input.dispatchMouseEvent', {'type': 'mouseMoved', 'x': x, 'y': y})
    time.sleep(0.45)


def hover(cdp, js_expr):
    """실제 마우스를 요소 가운데로 옮긴다. 옮긴 자리를 주고, 요소가 없으면 None"""
    pos = center_of(cdp, js_expr)
    if pos:
        mouse_to(cdp, pos[0], pos[1])
    return pos


def click_at(cdp, x, y):
    cdp.send('Input.dispatchMouseEvent', {'type': 'mouseMoved', 'x': x, 'y': y})
    cdp.send('Input.dispatchMouseEvent', {'type': 'mousePressed', 'x': x, 'y': y, 'button': 'left', 'clickCount': 1})
    cdp.send('Input.dispatchMouseEvent', {'type': 'mouseReleased', 'x': x, 'y': y, 'button': 'left', 'clickCount': 1})
    time.sleep(0.5)


def real_click(cdp, js_expr):
    pos = center_of(cdp, js_expr)
    if pos is None:
        return False
    click_at(cdp, pos[0], pos[1])
    return True


def press_key(cdp, key, code, vk, shift=False):
    mods = 8 if shift else 0
    cdp.send('Input.dispatchKeyEvent', {'type': 'rawKeyDown', 'key': key, 'code': code, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk, 'modifiers': mods})
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': key, 'code': code, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk, 'modifiers': mods})
    time.sleep(0.12)


def press_enter(cdp):
    """초점이 있는 단추를 Enter 로 누른다(글자가 든 Enter 여야 단추가 눌린다)"""
    key = {'key': 'Enter', 'code': 'Enter', 'windowsVirtualKeyCode': 13, 'nativeVirtualKeyCode': 13}
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'text': '\r', 'unmodifiedText': '\r', **key})
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', **key})
    time.sleep(0.2)


def type_keys(cdp, text):
    for ch in text:
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': ch, 'text': ch, 'unmodifiedText': ch})
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': ch})
        time.sleep(0.06)


def clear_typed(cdp):
    mod = 4 if sys.platform == 'darwin' else 2
    cdp.send('Input.dispatchKeyEvent', {'type': 'rawKeyDown', 'key': 'a', 'code': 'KeyA', 'windowsVirtualKeyCode': 65, 'modifiers': mod, 'commands': ['selectAll']})
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': 'a', 'code': 'KeyA', 'windowsVirtualKeyCode': 65, 'modifiers': mod})
    press_key(cdp, 'Backspace', 'Backspace', 8)


NEUTRAL = (6, 930)  # 화면 왼쪽 아래 구석(카드 밖)


def card(iid):
    return f"document.querySelector('#backend-inspector .bx-api-card[data-if=\"{iid}\"]')"


def pin(cdp, iid):
    """그 API 카드를 마우스로 눌러 고르고 마우스를 치운다"""
    ok = real_click(cdp, card(iid) + "?.querySelector('.bx-api-pick')")
    mouse_to(cdp, *NEUTRAL)
    return ok


def resize(cdp, width, height):
    cdp.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': height, 'deviceScaleFactor': 1, 'mobile': False})
    time.sleep(0.8)


def color_scheme(cdp, scheme):
    """시험하는 기기의 어두운 모드에 휘둘리지 않게 브라우저의 밝기 설정을 정한다"""
    cdp.send('Emulation.setEmulatedMedia', {'features': [{'name': 'prefers-color-scheme', 'value': scheme}]})


def app_cmd(cdp, **command):
    """데스크톱 앱이 하듯 웹에 명령을 보낸다(embed)"""
    cdp.eval_js(f'(async () => {{ await window.__feedev.cmd({json.dumps(command, ensure_ascii=False)}); return 1; }})()')


def open_embed(cdp, slug, version, theme):
    """데스크톱 앱 안처럼 연다(왼쪽·오른쪽 패널 없이 가운데만)"""
    open_as(cdp, 'dev', f'/p/{slug}/?embed=1&v={version}&view=internal&theme={theme}')
    app_cmd(cdp, type='mode', mode='backend')
    return page_js(cdp, "const ok = await until(() => insp().querySelector('.bx-api-pick'), 15000); await wait(600); return Boolean(ok);")


def app_screen(cdp, screen, width):
    app_cmd(cdp, type='screen', id=screen)
    ok = page_js(cdp, f"return Boolean(await until(() => fdoc()?.body?.dataset.screen === {json.dumps(screen)} && fdoc().readyState === 'complete', 8000));")
    app_cmd(cdp, type='width', width=width)
    time.sleep(0.9)
    return ok


def open_as(cdp, who, path):
    """로그인 표로 들어가 path 를 연다(같은 탭이라 앞의 로그인을 바꾼다). 뜬 뒤 오류 수집기를 단다"""
    ticket = c.call(who, 'POST', '/api/auth/ticket', {})[1]['ticket']
    cdp.send('Page.navigate', {'url': f'{BASE}/auth/ticket/{ticket}?next={urllib.parse.quote(path, safe="")}'})
    for _ in range(80):
        try:
            loc = cdp.eval_js('location.pathname + "|" + document.readyState') or ''
            if loc.startswith(path.split('?')[0]) and loc.endswith('|complete'):
                break
        except (RuntimeError, OSError):
            pass
        time.sleep(0.15)
    cdp.eval_js('''(async () => {
      window.__e2eErrors = [];
      window.addEventListener('error', (e) => window.__e2eErrors.push(String(e.message)));
      window.addEventListener('unhandledrejection', (e) => window.__e2eErrors.push(String(e.reason)));
      for (let i = 0; i < 80; i++) {
        const f = document.getElementById('screen');
        if (f && f.contentDocument && f.contentDocument.body && f.contentDocument.body.dataset.screen) break;
        await new Promise((r) => setTimeout(r, 100));
      }
      await new Promise((r) => setTimeout(r, 400));
    })()''')


def enter_backend(cdp, internal):
    """보기(내부용·회의용)를 맞추고 [백엔드 API] 모드로 들어간다"""
    return page_js(cdp, f'''
      const want = {json.dumps('view-internal' if internal else 'view-external')};
      const v = $(want);
      if (v && !v.disabled && v.getAttribute('aria-pressed') !== 'true') {{ v.click(); await wait(500); }}
      $('mode-backend').click();
      const ok = await until(() => insp().querySelector('.bx-api-pick'), 15000);
      await wait(600);
      return {{ ok: Boolean(ok), internal: $('view-internal')?.getAttribute('aria-pressed') ?? null }};
    ''')


def find_chrome():
    for p in [os.environ.get('CHROME_PATH', ''), '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
              '/Applications/Chromium.app/Contents/MacOS/Chromium', '/usr/bin/google-chrome', '/usr/bin/chromium']:
        if p and os.path.isfile(p):
            return p
    return None


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


for who in ('admin', 'dev', 'cust'):
    status, data = c.call(None, 'POST', '/api/auth/login', {'email': f'{who}@test.example', 'password': PASSWORDS[who], 'client': 'desktop'})
    if status != 200:
        print(f'실패 · 시험 계정 {who} 로그인 → {status}')
        sys.exit(1)
    c.tokens[who] = data['token']

SHOP = 'xray-shop'


def make_shop(folder):
    """작은 게시판 코드(Express·Next.js)를 분석해 리빌드 초안을 만들고 v0.1 로 발행한다. 화면에 들어올 때 스스로 조회하는 목록의 번호를 준다"""
    code = os.path.join(folder, 'code')
    design = os.path.join(folder, 'design')
    os.makedirs(design)
    for rel, text in {
        'package.json': json.dumps({'name': 'bulletin', 'dependencies': {'express': '^4.19.0', 'next': '^14.2.0', 'react': '^18.3.0'}}),
        'src/routes/posts.ts': """import express from 'express';
const router = express.Router();
router.get('/api/posts', listPosts);
router.post('/api/posts', createPost);
router.get('/api/posts/:id', getPost);
router.delete('/api/posts/:id', deletePost);
export default router;
""",
        'app/posts/page.tsx': 'export default function PostsPage() { return <main>Posts</main>; }\n',
        'app/posts/[id]/page.tsx': 'export default function PostDetailPage() { return <main>Post</main>; }\n',
        'prisma/schema.prisma': 'model Post {\n  id String @id\n  title String\n  body String\n  author String\n  createdAt DateTime\n}\n',
    }.items():
        path = os.path.join(code, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, 'w', encoding='utf-8') as f:
            f.write(text)

    def ask(who, method, path, want, body=None):
        got, data = c.call(who, method, path, body)
        if got != want:
            raise RuntimeError(f'{method} {path} → {got} {str(data)[:300]}')
        return data

    ask('admin', 'POST', '/api/projects', 201, {'slug': SHOP, 'name': '게시판 리빌드', 'rootPath': design, 'description': '리빌드 초안의 화면 연결'})
    ask('admin', 'POST', f'/api/projects/{SHOP}/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
    report = ask('admin', 'POST', f'/api/projects/{SHOP}/analysis', 201, {'localCodePaths': [code]})
    ask('dev', 'POST', f'/api/projects/{SHOP}/analysis/draft', 200, {'analysisId': report['id'], 'writeToFolder': True})
    ask('dev', 'POST', f'/api/projects/{SHOP}/design/versions', 201, {'id': 'v0.1', 'title': '게시판 1차 설계'})
    bundle = ask('dev', 'GET', f'/p/{SHOP}/api/versions/v0.1/backend?view=internal', 200)
    for one in bundle['screenBindings']:
        for area in one['dataElements']:
            if area['basis'] == 'caller' and area['interfaceId'] == one.get('onLoadInterface'):
                return {'screen': one['screenId'], 'iid': area['interfaceId'], 'rid': area['elementId'], 'label': area['elementLabel']}
    raise RuntimeError(f'초안에서 스스로 조회하는 목록을 찾지 못함: {json.dumps(bundle["screenBindings"], ensure_ascii=False)[:500]}')


chrome_bin = find_chrome()
if not chrome_bin:
    print('건너뜀 · 크롬을 찾지 못해 브라우저 시험을 돌리지 못함(CHROME_PATH 로 알려 주십시오)')
    sys.exit(3)

profile = tempfile.mkdtemp(prefix='xray-hover-chrome-')
work = tempfile.mkdtemp(prefix='xray-hover-shop-')
cdp_port = free_port()
chrome = subprocess.Popen([
    chrome_bin, '--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check',
    # 외부 주소로 나가지 않게: 없는 프록시로 보내고 이름 풀이를 막는다(루프백은 직접 붙는다)
    '--proxy-server=http://127.0.0.1:9', '--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1',
    '--disable-background-networking', '--disable-component-update', '--disable-sync', '--no-pings', '--disable-domain-reliability',
    '--window-size=1520,940', f'--user-data-dir={profile}', f'--remote-debugging-port={cdp_port}', 'about:blank',
], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
cdp = None
try:
    ws_url = None
    for _ in range(80):
        try:
            with urllib.request.urlopen(f'http://127.0.0.1:{cdp_port}/json', timeout=1) as r:
                tabs = json.loads(r.read().decode('utf-8'))
            tab = next((t for t in tabs if t.get('type') == 'page' and 'webSocketDebuggerUrl' in t), None)
            if tab:
                ws_url = tab['webSocketDebuggerUrl']
                break
        except OSError:
            pass
        time.sleep(0.15)
    check('크롬 CDP 연결', ws_url is not None, cdp_port)
    if not ws_url:
        c.finish('X-Ray 강조 E2E')
    cdp = Cdp(ws_url)
    cdp.send('Page.enable')
    cdp.send('Runtime.enable')
    # 창에 초점이 없어도 페이지가 초점을 가진 것처럼(키보드 초점 :focus-visible 이 사람이 칠 때와 같게)
    cdp.send('Emulation.setFocusEmulationEnabled', {'enabled': True})
    cdp.send('Emulation.setDeviceMetricsOverride', {'width': 1520, 'height': 940, 'deviceScaleFactor': 1, 'mobile': False})
    color_scheme(cdp, 'light')

    # ---- 설계 작업자(dev, 내부용 보기) -------------------------------------------------
    open_as(cdp, 'dev', '/p/isos/')
    entered = enter_backend(cdp, internal=True)
    check('개발자로 [백엔드 API] 모드에 들어가 API 카드가 보임', entered['ok'] and entered['internal'] == 'true', entered)

    # ① UI-PT-210: 화면 진입 API(GET /institutions) 카드에 마우스 → 화면 진입 단추·테두리 강조, 데이터 영역 상자, 설명 줄
    before = page_js(cdp, '''
      const ok = await openScreen('UI-PT-210');
      await setWidth('휴대폰');
      await setScope('screen');
      await wait(400);
      return { ok, selected: shownIf(), xr: xr() };
    ''')
    check('① 마우스를 올리기 전에는 가림막·강조 중 표시가 없음',
          before['ok'] and not before['xr']['hovering'] and not before['xr']['scrim'] and not before['xr']['ringTag'], before)
    pos = hover(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-01\"]')")
    hov = page_js(cdp, '''
      await wait(200);
      return { xr: xr(), fit: ['UI-PT-210-03', 'UI-PT-210-05', 'UI-PT-210-06'].filter(areaOnElement), faults: faults(), names: [...document.querySelectorAll('#xray-explain .xr-name')].map((n) => n.title) };
    ''')
    x1 = hov['xr']
    check('① GET /institutions 카드에 마우스를 올리면 화면 진입 단추와 시연 화면 테두리를 강조하고 "화면 진입 때 호출" 꼬리표를 닮',
          pos is not None and x1['hovering'] and 'is-active' in x1['onload'] and x1['ring'] and x1['ringTag'] == '화면 진입 때 호출', x1)
    data_210 = sorted(a.split(':')[0] for a in x1['areas'])
    check('① 기관 목록·기관 이미지·공식 사이트 링크에 데이터 상자(짐작이라 점선)를 그리고 요소 자리에 맞춤',
          data_210 == ['UI-PT-210-03', 'UI-PT-210-05', 'UI-PT-210-06']
          and all(a.endswith(':data:function:dashed') for a in x1['areas']) and len(hov['fit']) == 3, {'areas': x1['areas'], 'fit': hov['fit']})
    # 기관 이미지·공식 사이트 링크는 기관 목록 안에 있어 꼬리표를 달면 강조한 목록을 가린다. 목록에만 달고 안의 둘은 색 테두리와 설명 줄이 알린다
    check('① 데이터 상자에 "데이터" 꼬리표(읽기 프로그램에는 감춤)를 강조한 칸을 가리지 않게 달고 나머지 화면은 가림막으로 어둡게 함',
          1 <= len(x1['tags']) <= 3 and all(t['text'] == '데이터' and t['hidden'] == 'true' for t in x1['tags']) and x1['scrim'] and not hov['faults'],
          {'tags': x1['tags'], 'faults': hov['faults']})
    check('① 설명 줄: "GET /institutions · 호출: 화면 진입 · 데이터: 기관 목록, 기관 이미지, 공식 사이트 링크"와 점선 안내',
          x1['explain'].startswith('GET /institutions · 호출: 화면 진입 · 데이터: 기관 목록, 기관 이미지, 공식 사이트 링크')
          and '점선은 설계의 기능·결과 글로 짐작한 영역입니다' in x1['explain'], x1['explain'])
    check('① 설계 작업자의 툴팁에는 요소 번호와 짐작 근거(같은 기능 FN-…)를 적음',
          'UI-PT-210-03 기관 목록 · 같은 기능 FN-BK-01' in x1['explainTitle']
          and any('UI-PT-210-05' in t and '같은 기능 FN-BK-01' in t for t in hov['names']), {'title': x1['explainTitle'], 'names': hov['names']})
    mouse_to(cdp, *NEUTRAL)
    away = page_js(cdp, 'await wait(200); return { xr: xr(), selected: shownIf() };')
    xa = away['xr']
    check('① 마우스를 떼면 가림막·꼬리표·강조 중 표시가 사라지고 고른 API(같은 GET /institutions)의 상자와 설명으로 돌아감',
          not xa['hovering'] and not xa['scrim'] and not xa['ringTag'] and away['selected'] == 'IF-BK-01'
          and xa['explain'].startswith('GET /institutions') and len(xa['areas']) == 3, away)

    # ⑥ 카드를 새로 그려도(검색으로 목록이 바뀜) 마우스를 뗀 적 없는 옛 카드의 강조가 남지 않음
    prep6 = page_js(cdp, '''
      await setScope('all');
      await wait(300);
      return { selected: shownIf(), cards: insp().querySelectorAll('.bx-api-card').length };
    ''')
    pos6 = hover(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-04\"]')")
    h6 = page_js(cdp, 'await wait(150); return xr();')
    check('⑥ 전체 API 에서 고르지 않은 POST /appointment-requests 카드에 마우스를 올리면 그 API 를 강조함',
          pos6 is not None and prep6['selected'] == 'IF-BK-01' and h6['hovering'] and h6['explain'].startswith('POST /appointment-requests'), {'prep': prep6, 'xr': h6})
    # 마우스는 그 자리에 둔 채 검색 칸에 초점만 옮겨 실제 키로 친다. 어느 API 에도 없는 글자라 첫 글자부터 목록이 비고
    # 고른 API 도 그대로다(목록에 남은 첫 API 를 고르는 자동 고르기가 끼지 않게)
    page_js(cdp, "insp().querySelector('[data-fk=\"search\"]').focus(); return 1;")
    type_keys(cdp, '~~')
    g6 = page_js(cdp, "await wait(400); return { xr: xr(), cards: insp().querySelectorAll('.bx-api-card').length, empty: Boolean(insp().querySelector('[data-fk=\"no-api\"]')) };")
    check('⑥ 검색으로 카드가 모두 사라지면 옛 카드의 강조·가림막이 남지 않고 고른 API 의 설명으로 돌아감',
          g6['cards'] == 0 and not g6['xr']['hovering'] and not g6['xr']['scrim'] and g6['xr']['explain'].startswith('GET /institutions'), g6)
    clear_typed(cdp)
    r6 = page_js(cdp, f'''
      await wait(450);
      const under = document.elementFromPoint({pos6[0] if pos6 else 0}, {pos6[1] if pos6 else 0})?.closest('.bx-api-card[data-if]')?.dataset.if ?? null;
      return {{ under, xr: xr(), cards: insp().querySelectorAll('.bx-api-card').length, query: insp().querySelector('[data-fk="search"]').value }};
    ''')
    under, x6 = r6['under'], r6['xr']
    # 설계 작업자의 설명 줄 툴팁 첫 줄은 'METHOD 경로 (인터페이스 번호)'
    ok6 = r6['cards'] > 1 and r6['query'] == '' and (
        (x6['hovering'] and x6['explainTitle'].split('\n')[0].endswith(f'({under})')) if under else (not x6['hovering'] and not x6['scrim']))
    check('⑥ 검색어를 지워 목록이 돌아오면 지금 마우스 아래 카드만 강조함(없으면 강조 없음)', ok6, r6)

    # ③ 전체 API 범위에서 이 화면이 부르지 않는 API: '이 화면에서는 부르지 않습니다'와 부르는 화면, 고른 뒤 화면 단추로 이동
    pos3 = hover(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-04\"]')")
    h3 = page_js(cdp, 'await wait(150); return xr();')
    check('③ 이 화면이 부르지 않는 API 카드에 마우스 → "이 화면에서는 부르지 않습니다"와 부르는 화면 이름(신청 내용 확인)',
          pos3 is not None and h3['hovering'] and '이 화면에서는 부르지 않습니다' in h3['explain'] and '부르는 화면: 신청 내용 확인' in h3['explain']
          and not h3['areas'] and not h3['calls'] and 'is-dim' in h3['onload'] and not h3['goScreens'], h3)
    real_click(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-04\"] .bx-api-pick')")
    mouse_to(cdp, *NEUTRAL)
    p3 = page_js(cdp, 'await wait(200); return { selected: shownIf(), xr: xr() };')
    check('③ 그 API 를 고르면(마우스를 떼도) 부르는 화면 이름이 단추가 됨',
          p3['selected'] == 'IF-BK-04' and not p3['xr']['hovering'] and p3['xr']['goScreens'] == ['UI-PT-240'], p3)
    real_click(cdp, "document.querySelector('#xray-layer .xray-go[data-screen=\"UI-PT-240\"]')")
    g3 = page_js(cdp, "const ok = await until(() => fdoc()?.body?.dataset.screen === 'UI-PT-240' && fdoc().readyState === 'complete', 8000); await wait(500); return { ok: Boolean(ok), xr: xr() };")
    check('③ 화면 이름 단추를 누르면 그 화면(UI-PT-240)으로 감', g3['ok'], g3)

    # ② UI-PT-240: 신청 API(POST) 카드 → [신청하기] 호출 상자, 설명 줄에 '신청 접수 결과'와 그 상태 이름. 상태 단추로 바꾸면 데이터 상자
    page_js(cdp, "await openScreen('UI-PT-240'); await setScope('screen'); const sel = $('sel-state'); if (sel.value !== 'normal') { sel.value = 'normal'; sel.dispatchEvent(new Event('change')); await wait(600); } return 1;")
    pos2 = hover(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-04\"]')")
    h2 = page_js(cdp, 'await wait(150); return { xr: xr(), state: frameState() };')
    x2 = h2['xr']
    check('② POST /appointment-requests 카드 → 신청하기 버튼에 "호출" 꼬리표를 단 진한 호출 상자',
          pos2 is not None and h2['state'] == 'normal' and x2['hovering'] and x2['calls'] == ['UI-PT-240-04'] and x2['callTag'] == ['호출'] and x2['scrim'], x2)
    check('② 설명 줄에 호출 시점([신청하기] 누름)과 지금 보이지 않는 "신청 접수 결과"가 보이는 상태(신청 접수)를 적음',
          '호출: [신청하기] 누름' in x2['explain'] and '데이터: 신청 접수 결과 (신청 접수 상태에서 보임)' in x2['explain'] and not x2['areas'], x2['explain'])
    real_click(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-04\"] .bx-api-pick')")
    mouse_to(cdp, *NEUTRAL)
    p2 = page_js(cdp, 'await wait(200); return { selected: shownIf(), xr: xr() };')
    check('② API 를 고르면 상태 이름이 단추가 되고 가림막 없이 호출 상자만 남음',
          p2['selected'] == 'IF-BK-04' and p2['xr']['goStates'] == ['done'] and not p2['xr']['scrim'] and p2['xr']['calls'] == ['UI-PT-240-04'], p2)
    real_click(cdp, "document.querySelector('#xray-layer .xray-go[data-state=\"done\"]')")
    d2 = page_js(cdp, '''
      await until(() => frameState() === 'done', 6000);
      await until(() => layer().querySelector('.xray-area[data-el="UI-PT-240-05"]'), 4000);
      await wait(300);
      return { state: frameState(), sel: $('sel-state').value, xr: xr(), fit: areaOnElement('UI-PT-240-05') };
    ''')
    check('② 상태 단추를 누르면 신청 접수 상태로 바뀌고 신청 접수 결과에 데이터 상자(결과 글로 짐작, 점선)를 그림',
          d2['state'] == 'done' and d2['sel'] == 'done' and d2['xr']['areas'] == ['UI-PT-240-05:data:result:dashed'] and d2['fit']
          and '호출: [신청하기] 누름 (확인 상태에서 보임)' in d2['xr']['explain'], d2)
    page_js(cdp, "const sel = $('sel-state'); sel.value = 'normal'; sel.dispatchEvent(new Event('change')); await wait(500); return 1;")

    # ④ 키보드 초점: UI-MD-110 에서 고른 API(화면 진입)와 다른 카드에 Tab 으로 초점을 두면 같은 강조, 초점을 빼면 고른 API 로
    page_js(cdp, "await openScreen('UI-MD-110'); await setScope('screen'); await wait(300); return 1;")
    real_click(cdp, "document.querySelector('#backend-inspector .bx-api-card[data-if=\"IF-BK-07\"] .bx-api-pick')")
    real_click(cdp, "document.querySelector('#backend-inspector [data-fk=\"search\"]')")
    k4 = None
    for _ in range(12):
        press_key(cdp, 'Tab', 'Tab', 9)
        k4 = page_js(cdp, '''
          const a = document.activeElement;
          return { pick: a?.matches('.bx-api-pick') ? (a.closest('.bx-api-card')?.dataset.if ?? '?') : null, describedby: a?.getAttribute('aria-describedby') ?? null };
        ''')
        if k4.get('pick') == 'IF-BK-08':
            break
    f4 = page_js(cdp, "await wait(250); return { selected: shownIf(), xr: xr(), described: norm($(document.activeElement.getAttribute('aria-describedby') || 'none')?.innerText ?? '') };")
    x4 = f4['xr']
    check('④ Tab 으로 GET /staff/appointment-board/changes 카드에 초점을 두면 마우스와 같이 강조함(호출 상자·데이터 상자·가림막, 화면 진입 단추는 흐리게)',
          k4 and k4.get('pick') == 'IF-BK-08' and f4['selected'] == 'IF-BK-07' and x4['hovering'] and x4['calls'] == ['UI-MD-110-03']
          and 'UI-MD-110-02:data:result:dashed' in x4['areas'] and x4['scrim'] and 'is-dim' in x4['onload']
          and x4['explain'].startswith('GET /staff/appointment-board/changes · 호출: 30초 주기 또는 [지금 갱신]'), {'k4': k4, 'f4': f4})
    check('④ 카드 단추는 aria-describedby 로 설명 줄을 가리킴', k4 and k4.get('describedby') == 'xray-explain' and f4['described'] == x4['explain'], {'k4': k4, 'described': f4['described']})
    press_key(cdp, 'Tab', 'Tab', 9, shift=True)
    press_key(cdp, 'Tab', 'Tab', 9, shift=True)
    b4 = None
    for _ in range(6):
        b4 = page_js(cdp, "await wait(150); const a = document.activeElement; return { pick: a?.matches('.bx-api-pick') ? (a.closest('.bx-api-card')?.dataset.if ?? '?') : null, xr: xr() };")
        if b4.get('pick') is None:
            break
        press_key(cdp, 'Tab', 'Tab', 9, shift=True)
    check('④ 초점이 카드를 떠나면 고른 API(화면 진입 GET /staff/appointment-board)의 상자·설명으로 돌아감',
          b4 and b4.get('pick') is None and not b4['xr']['hovering'] and not b4['xr']['scrim'] and b4['xr']['explain'].startswith('GET /staff/appointment-board · 호출: 화면 진입')
          and 'is-active' in b4['xr']['onload'], b4)
    # 기존 동작: 꼬리 단추를 누르면 그 API 를 열고, 화면 진입 단추를 누르면 화면 진입 API 를 연다
    mouse_to(cdp, *NEUTRAL)
    real_click(cdp, "document.querySelector('#xray-layer .xray-box[data-el=\"UI-MD-110-03\"] .xray-pill')")
    pill = page_js(cdp, 'await wait(300); return shownIf();')
    real_click(cdp, "document.querySelector('#xray-layer .xray-onload')")
    onl = page_js(cdp, 'await wait(300); return shownIf();')
    check('꼬리 단추와 화면 진입 단추는 전처럼 그 API 를 엶', pill == 'IF-BK-08' and onl == 'IF-BK-07', {'pill': pill, 'onload': onl})

    # ⑦ 꼬리 단추: 고른(또는 마우스를 올린) API 의 것이 맨 위에 다 보이고, 시연 화면 밖으로 잘리지 않는다
    page_js(cdp, "await openScreen('UI-MD-120'); await setWidth('PC'); await setScope('screen'); return 1;")
    pin(cdp, 'IF-BK-10')
    a7 = page_js(cdp, "await wait(200); return { faults: faults(), pill: norm(layer().querySelector('.xray-box.is-active .xray-pill')?.innerText), xr: xr() };")
    check('⑦ 신청 상세(PC)에서 확정 API 를 고르면 [이 일시로 확정]의 꼬리 단추가 옆 [거절] 단추의 것에 덮이거나 잘리지 않음',
          a7['xr']['calls'] == ['UI-MD-120-03'] and not a7['faults'] and 'POST' in a7['pill'] and a7['pill'].endswith('/confirm'), a7)
    hover(cdp, card('IF-BK-10'))
    b7 = page_js(cdp, '''
      await wait(200);
      const other = [...layer().querySelectorAll('.xray-box:not(.is-active)')];
      return { faults: faults(), hovering: xr().hovering, boxes: other.length, pills: other.filter((b) => b.querySelector('.xray-pill')).length };
    ''')
    check('⑦ 마우스를 올려 강조하는 동안에는 다른 API 의 꼬리 단추를 숨기고 상자만 남김',
          b7['hovering'] and b7['boxes'] >= 1 and b7['pills'] == 0 and not b7['faults'], b7)
    mouse_to(cdp, *NEUTRAL)
    # 이 화면이 부르지 않는 API 를 고르면 강조할 것이 없으므로 예전처럼 꼬리 단추를 모두 보인다
    page_js(cdp, "await setScope('all'); return 1;")
    pin(cdp, 'IF-BK-01')
    c7 = page_js(cdp, "await wait(200); return { faults: faults(), pills: [...layer().querySelectorAll('.xray-pill')].map((b) => norm(b.innerText)), calls: xr().calls };")
    check('⑦ 강조한 것이 없으면 꼬리 단추를 모두 보이고 서로 겹치지 않음', len(c7['pills']) == 2 and not c7['calls'] and not c7['faults'], c7)
    page_js(cdp, "await setScope('screen'); return 1;")

    # ⑧ 꼬리표와 꼬리 단추가 강조한 칸을 가리지 않는다
    for screen, iid, what in (('UI-AD-320', 'IF-AD-09', '기관 정보 저장'), ('UI-AD-330', 'IF-AD-14', '예약 조건 저장'), ('UI-PT-210', 'IF-BK-01', '작게 보이는 기관 목록')):
        page_js(cdp, f"await openScreen({json.dumps(screen)}); await setWidth('PC'); return 1;")
        hover(cdp, card(iid))
        h8 = page_js(cdp, '''
          await wait(200);
          const tags = [...layer().querySelectorAll('.xray-tag')].filter((t) => !t.closest('.xray-pill'));
          const under = tags.map((t) => { const r = rect(t); return document.elementFromPoint((r.l + r.r) / 2, (r.t + r.b) / 2)?.id ?? ''; });
          return { faults: faults(), stray: strayBoxes(), areas: xr().areas, hovering: xr().hovering, tags: tags.length, under, ring: ringOnTop(), inked: litBoxes().map(inkInside) };
        ''')
        check(f'⑧ {screen}(PC) {what}: 꼬리표·꼬리 단추가 강조한 칸을 가리거나 잘리지 않음',
              h8['hovering'] and h8['areas'] and not h8['faults'] and not h8['stray'], h8)
        check(f'⑧ {screen}(PC) {what}: 꼬리표 자리를 눌러도 그 아래 시연 화면이 받음(누름을 가로채지 않음)',
              h8['tags'] >= 1 and all(u == 'screen' for u in h8['under']), h8)
        check(f'⑧ {screen}(PC) {what}: 강조 테두리를 칸 바깥에 둘러 여백 없는 글의 첫 글자를 덮지 않음',
              h8['inked'] and all(one['inside'] <= 0.5 for one in h8['inked']), h8['inked'])
        if iid == 'IF-BK-01':
            check(f'⑧ {screen}(PC) {what}: 시연 화면 위쪽에 걸친 "화면 진입 때 호출" 꼬리표가 가림막에 덮이지 않음',
                  h8['ring'] and h8['ring']['onFrame'] and h8['ring']['top'], h8['ring'])
        mouse_to(cdp, *NEUTRAL)

    # ⑨ 다른 상태에서 보이는 데이터: 안내한 상태로 가면 정말 보이고, 상태 단추가 두 상태를 끝없이 오가게 하지 않는다
    page_js(cdp, "await openScreen('UI-MD-110'); await setWidth('PC'); await setFrameState('loading'); return 1;")
    pin(cdp, 'IF-BK-07')
    a9 = page_js(cdp, "await wait(300); return { state: frameState(), xr: xr() };")
    check('⑨ 예약 현황판의 불러오는 중 상태: 다른 탭에 감춰진 오늘 진료 목록은 "지금은 보이지 않음", 신청 목록만 보이는 상태(기본)를 안내함',
          a9['state'] == 'loading' and '오늘 진료 목록 (지금은 보이지 않음)' in a9['xr']['explain'] and '신청 목록 (기본 상태에서 보임)' in a9['xr']['explain'] and a9['xr']['goStates'] == ['normal'], a9)
    real_click(cdp, "document.querySelector('.xray-go[data-state]')")
    mouse_to(cdp, *NEUTRAL)
    b9 = page_js(cdp, "await wait(900); return { state: frameState(), xr: xr(), stray: strayBoxes() };")
    check('⑨ 안내한 상태로 가면 그 요소가 정말 보임(데이터 상자가 생기고 상태 단추가 남지 않음)',
          b9['state'] == 'normal' and b9['xr']['areas'] and not b9['stray'] and not b9['xr']['goStates'], b9)
    # 진료실의 옆 칸(채팅·파일)은 마지막으로 연 쪽이 상태마다 다시 그려지지만 휴대폰 폭에서는 그 칸을 연 상태에서만 보인다
    for iid, side, rid in (('IF-VS-12', 'files', 'UI-PT-340-09'), ('IF-VS-11', 'chat', 'UI-PT-340-07')):
        page_js(cdp, f"await openScreen('UI-PT-340'); await setWidth('휴대폰'); await setScope('screen'); await setFrameState({json.dumps(side)}); await setFrameState('normal'); await wait(300); return 1;")
        pin(cdp, iid)
        walk = []
        for _ in range(6):
            now9 = page_js(cdp, "await wait(900); return { state: frameState(), go: xr().goStates, calls: xr().calls, explain: xr().explain };")
            walk.append(now9)
            if not now9['go']:
                break
            real_click(cdp, "document.querySelector('.xray-go[data-state]')")
            mouse_to(cdp, *NEUTRAL)
        states = [w['state'] for w in walk]
        check(f'⑨ 진료실(휴대폰) {iid}: 상태 단추를 따라가면 갔던 상태로 되돌아가지 않고 그 칸이 보이는 상태에서 끝남',
              len(states) == len(set(states)) and not walk[-1]['go'] and walk[-1]['state'] == side and rid in walk[-1]['calls'], walk)

    # ⑩ 부르는 화면의 이름이 겹치면 묶음 이름으로 가른다
    page_js(cdp, "await openScreen('UI-MD-110'); await setScope('all'); return 1;")
    pin(cdp, 'IF-VS-13')
    a10 = page_js(cdp, "await wait(200); return { explain: xr().explain, names: [...document.querySelectorAll('.xray-go[data-screen]')].map((b) => [b.dataset.screen, b.textContent]) };")
    check('⑩ 이름이 같은 화면은 묶음 이름을 붙여 가름(진료실(환자)·진료실(의료진))',
          a10['names'] == [['UI-PT-340', '진료실(환자)'], ['UI-MD-130', '예약 상세'], ['UI-MD-210', '진료실(의료진)']]
          and '부르는 화면: 진료실(환자), 예약 상세, 진료실(의료진)' in a10['explain'], a10)
    page_js(cdp, "await setScope('screen'); return 1;")

    # ⑪ 부르는 요소가 곧 데이터가 보이는 곳: 상자를 하나만 그리고 호출과 데이터 꼬리표를 함께 단다
    page_js(cdp, "await openScreen('UI-MD-110'); await setWidth('PC'); await setFrameState('normal'); return 1;")
    hover(cdp, card('IF-BK-08'))
    a11 = page_js(cdp, '''
      await wait(200);
      const box = layer().querySelector('.xray-box.is-active[data-el="UI-MD-110-03"]');
      return { faults: faults(), xr: xr(), chips: [...(box?.querySelectorAll('.xray-tag') ?? [])].map((t) => t.textContent), pill: box?.querySelector('.xray-pill')?.title ?? '', inked: litBoxes().map(inkInside) };
    ''')
    check('⑪ 스스로 조회하는 요소는 상자를 하나만 그리고 "호출"과 "데이터"를 함께 닮',
          a11['chips'] == ['호출', '데이터'] and not any(a.startswith('UI-MD-110-03:') for a in a11['xr']['areas']) and not a11['faults'], a11)
    check('⑪ 작게 보이는 요소(한 줄짜리 갱신 표시, 새 신청 배지)는 테두리를 바깥에 둘러 글을 덮지 않음',
          len(a11['inked']) >= 2 and all(one['high'] < 26 and one['inside'] <= 0.5 for one in a11['inked']), a11['inked'])
    check('⑪ 설명 줄은 "…(부르는 곳)"으로, 설계 작업자의 툴팁은 근거(스스로 조회함)로 알림',
          '(부르는 곳)' in a11['xr']['explain'] and '(부르는 곳) · 이 요소가 스스로 조회함(ACT-' in a11['xr']['explainTitle'] and '이 요소가 스스로 조회함(ACT-' in a11['pill'], a11)
    mouse_to(cdp, *NEUTRAL)

    # ⑫ 시연 화면을 굴려 머리띠나 붙박이 단추 뒤로 간 요소에는 상자를 그리지 않고, 어느 쪽으로 굴리면 보이는지 적는다
    for screen, top, iid in (('UI-PT-310', 231, 'IF-VS-03'), ('UI-PT-230', 298, 'IF-BK-03'), ('UI-PT-250', 420, 'IF-BK-06')):
        page_js(cdp, f"await openScreen({json.dumps(screen)}); await setWidth('휴대폰'); return 1;")
        hover(cdp, card(iid))
        h12 = page_js(cdp, f"const m = roller(); m.scrollTop = {top}; await wait(500); return {{ top: m.scrollTop, stray: strayBoxes(), xr: xr() }};")
        check(f'⑫ {screen} 을 {top}px 굴리면 가려진 요소에 강조 상자가 남지 않고 설명 줄이 굴릴 쪽을 알림',
              h12['top'] > 100 and h12['xr']['hovering'] and not h12['stray'] and '스크롤하면 보임)' in h12['xr']['explain'], h12)
        mouse_to(cdp, *NEUTRAL)

    # ⑬ 초점: 마우스로 고른 뒤 Shift 같은 키를 눌러도 강조가 다시 켜지지 않고, Enter 로 누른 단추의 초점이 문서 처음으로 튀지 않는다
    page_js(cdp, "await openScreen('UI-MD-110'); await setWidth('PC'); return 1;")
    pin(cdp, 'IF-BK-07')
    press_key(cdp, 'Shift', 'ShiftLeft', 16, shift=True)
    hover(cdp, "document.querySelector('#backend-inspector .bx-body')")
    mouse_to(cdp, *NEUTRAL)
    a13 = page_js(cdp, 'await wait(200); return xr();')
    check('⑬ 마우스로 고른 뒤 Shift 를 누르고 마우스를 떼도 가림막이 남지 않음', not a13['hovering'] and not a13['scrim'], a13)
    hover(cdp, card('IF-BK-08'))
    d13 = page_js(cdp, "await wait(200); return [...insp().querySelectorAll('.bx-api-pick[aria-describedby]')].map((b) => b.closest('.bx-api-card').dataset.if);")
    check('⑬ 설명 줄을 가리키는(aria-describedby) 카드는 지금 강조한 API 의 것 하나뿐', d13 == ['IF-BK-08'], d13)
    mouse_to(cdp, *NEUTRAL)
    page_js(cdp, "await openScreen('UI-PT-240'); await setWidth('휴대폰'); await setFrameState('normal'); return 1;")
    pin(cdp, 'IF-BK-04')
    page_js(cdp, "document.querySelector('.xray-go[data-state]').focus(); return 1;")
    press_enter(cdp)
    e13 = page_js(cdp, "await wait(900); const a = document.activeElement; return { state: frameState(), tag: a?.tagName, text: norm(a?.textContent), kept: Boolean(a?.closest('#xray-explain, .bx-api-card')) };")
    check('⑬ 설명 줄의 상태 단추를 Enter 로 누르면 상태가 바뀌고 초점은 설명 줄이나 그 API 카드에 남음', e13['state'] == 'done' and e13['tag'] == 'BUTTON' and e13['kept'], e13)

    # ⑭ 시연 화면 폭이 바뀌는 동안에도 상자가 요소를 따라간다(그려진 프레임마다 잰다)
    page_js(cdp, "await openScreen('UI-PT-250'); await setWidth('휴대폰'); return 1;")
    pin(cdp, 'IF-BK-06')
    a14 = page_js(cdp, '''
      const off = [];
      const t0 = performance.now();
      [...$('width-seg').querySelectorAll('button')].find((b) => b.textContent === 'PC').click();
      while (performance.now() - t0 < 900) {
        await new Promise((r) => requestAnimationFrame(() => setTimeout(r, 0)));
        const box = layer().querySelector('.xray-box.is-active');
        const el = box && [...fdoc().querySelectorAll(`[data-rid="${box.dataset.el}"]`)].find((x) => x.getClientRects().length);
        if (!el) continue;
        const f = rect($('frame'));
        const b = rect(box);
        const e = rect(el);
        const scale = (f.r - f.l) / $('frame').offsetWidth;
        off.push(Math.round(Math.max(Math.abs(b.l - f.l - e.l * scale), Math.abs(b.t - f.t - e.t * scale))));
      }
      return { frames: off.length, far: off.filter((v) => v > 4).length, most: Math.max(0, ...off) };
    ''')
    check('⑭ 휴대폰·PC 폭을 바꾸는 동안 상자가 요소 자리에서 벗어나지 않음', a14['frames'] >= 3 and a14['far'] == 0, a14)

    # ⑮ 창이 좁아도 설명 줄이 잘리거나 사라지지 않는다
    resize(cdp, 1280, 800)
    page_js(cdp, "await openScreen('UI-AD-330'); return 1;")
    hover(cdp, card('IF-AD-14'))
    a15 = page_js(cdp, 'await wait(300); return { seen: explainSeen(), faults: faults() };')
    check('⑮ 1280×800: 가장 긴 설명 줄(예약 조건 저장)도 잘리지 않고 다 보임', a15['seen']['ok'] and '보내는 값: 의료기관 선택' in a15['seen']['text'] and not a15['faults'], a15)
    mouse_to(cdp, 6, 790)
    resize(cdp, 1024, 768)
    page_js(cdp, "await openScreen('UI-PT-210'); await setWidth('휴대폰'); await setScope('all'); return 1;")
    hover(cdp, card('IF-BK-04'))
    b15 = page_js(cdp, 'await wait(300); return explainSeen();')
    check('⑮ 1024×768: 이 화면이 부르지 않는 API 카드에 마우스를 올려도 설명 줄(부르는 화면)이 보임', b15['ok'] and '이 화면에서는 부르지 않습니다' in b15['text'] and '신청 내용 확인' in b15['text'], b15)
    real_click(cdp, card('IF-BK-04') + "?.querySelector('.bx-api-pick')")
    mouse_to(cdp, 6, 760)
    real_click(cdp, "document.querySelector('.xray-go[data-screen=\"UI-PT-240\"]')")
    c15 = page_js(cdp, "const ok = await until(() => fdoc()?.body?.dataset.screen === 'UI-PT-240' && fdoc().readyState === 'complete', 6000); await wait(500); return { ok: Boolean(ok), seen: explainSeen() };")
    check('⑮ 1024×768: 부르는 화면 단추를 눌러 그 화면으로 갈 수 있음', c15['ok'] and c15['seen']['ok'], c15)
    page_js(cdp, "await setScope('screen'); return 1;")
    resize(cdp, 1520, 940)
    errs = page_js(cdp, 'return window.__e2eErrors ?? [];')
    check('개발자 화면에서 스크립트 오류가 없음', not errs, errs)

    # ⑯ 리빌드 초안: 화면에 들어올 때 스스로 조회하는 목록이 화면 진입 강조와 함께 데이터로도 보인다
    made = make_shop(work)
    open_as(cdp, 'dev', f'/p/{SHOP}/')
    entered16 = enter_backend(cdp, internal=True)
    page_js(cdp, f"await openScreen({json.dumps(made['screen'])}); await setWidth('휴대폰'); await setScope('screen'); return 1;")
    hover(cdp, card(made['iid']))
    a16 = page_js(cdp, '''
      await wait(200);
      const box = layer().querySelector('.xray-box.is-active');
      return { xr: xr(), faults: faults(), chips: [...(box?.querySelectorAll('.xray-tag') ?? [])].map((t) => t.textContent), boxes: layer().querySelectorAll('.xray-box.is-active, .xray-area').length };
    ''')
    check('⑯ 리빌드 초안의 목록: 화면 진입 강조와 함께 목록 상자 하나에 "호출"과 "데이터"를 닮',
          entered16['ok'] and a16['xr']['hovering'] and a16['xr']['ring'] and a16['xr']['calls'] == [made['rid']] and a16['chips'] == ['호출', '데이터'] and a16['boxes'] == 1 and not a16['faults'],
          {'made': made, 'got': a16})
    check('⑯ 설명 줄은 "데이터: …(부르는 곳)"으로 적고 짐작 안내(점선은 …)를 붙이지 않음',
          f"데이터: {made['label']}(부르는 곳)" in a16['xr']['explain'] and '점선은' not in a16['xr']['explain'], a16['xr'])
    errs = page_js(cdp, 'return window.__e2eErrors ?? [];')
    check('리빌드 초안 화면에서 스크립트 오류가 없음', not errs, errs)
    # 브라우저가 기억한 버전은 프로젝트를 가리지 않아, 두면 ISOS 도 방금 본 v0.1 로 열린다
    page_js(cdp, "localStorage.removeItem('rv-prefs'); return 1;")

    # ⑰ 어두운 테마와 밝은 테마 모두에서 강조 색과 글자가 읽힌다
    for scheme in ('light', 'dark'):
        color_scheme(cdp, scheme)
        open_as(cdp, 'dev', '/p/isos/')
        enter_backend(cdp, internal=True)
        page_js(cdp, "await openScreen('UI-AD-330'); await setScope('screen'); return 1;")
        hover(cdp, card('IF-AD-14'))
        a17 = page_js(cdp, 'await wait(500); return { theme: document.documentElement.dataset.theme, low: dimTexts(), same: legend(), scrim: scrimShade(), n: inkOf().length };')
        page_js(cdp, "await openScreen('UI-PT-240'); await setWidth('휴대폰'); await setFrameState('normal'); return 1;")
        pin(cdp, 'IF-BK-04')
        b17 = page_js(cdp, "await wait(500); return { low: dimTexts(), go: Boolean(document.querySelector('.xray-go')) };")
        name = '어두운' if scheme == 'dark' else '밝은'
        check(f'⑰ {name} 테마: 설명 줄·꼬리표·꼬리 단추·상태 단추의 글자 대비가 4.5:1 이상', a17['theme'] == scheme and a17['n'] >= 6 and not a17['low'] and b17['go'] and not b17['low'], {'a': a17, 'b': b17})
        check(f'⑰ {name} 테마: 호출·데이터·보내는 값의 색이 서로 다르고 설명 줄의 색 견본과 상자 색이 같으며, 가림막이 나머지를 어둡게 함', a17['same']['ok'] and a17['scrim'] >= 0.35, a17)

    # ⑱ 데스크톱 앱 안(embed, 어두운 테마): 가운데 폭이 좁아도 설명 줄이 보이고, 막대가 자리를 차지해도 시연 화면이 떨리지 않는다
    resize(cdp, 580, 790)
    opened18 = open_embed(cdp, 'isos', 'v0.25', 'dark')
    app_screen(cdp, 'UI-AD-330', 'pc')
    hover(cdp, card('IF-AD-14'))
    a18 = page_js(cdp, 'await wait(300); return { theme: document.documentElement.dataset.theme, seen: explainSeen(), faults: faults(), low: dimTexts() };')
    check('⑱ 앱 기본 창(가운데 580px): 긴 설명 줄이 잘리지 않고, 꼬리표가 강조한 칸을 가리지 않음',
          opened18 and a18['theme'] == 'dark' and a18['seen']['ok'] and not a18['faults'] and not a18['low'], a18)
    mouse_to(cdp, 6, 785)
    # 고른 API 의 요소가 지금 보이지 않으면 강조할 것이 없어 다른 API 의 꼬리 단추를 모두 보인다. 단추 하나가 시연 화면 폭의 절반을 넘는 크기다
    app_screen(cdp, 'UI-AD-510', 'pc')
    page_js(cdp, "await setFrameState('result'); return 1;")
    real_click(cdp, card('IF-AD-20') + "?.querySelector('.bx-api-pick')")
    mouse_to(cdp, 6, 785)
    d18 = page_js(cdp, "await wait(400); return { state: frameState(), calls: xr().calls, pills: [...layer().querySelectorAll('.xray-pill')].map((b) => norm(b.innerText)), faults: faults() };")
    check('⑱ 앱 기본 창에서 강조한 것이 없으면 꼬리 단추를 모두 보이고, 시연 화면이 작아도 서로 겹치지 않음',
          d18['state'] == 'result' and not d18['calls'] and len(d18['pills']) == 2 and all('/' in one for one in d18['pills']) and not d18['faults'], d18)
    resize(cdp, 520, 790)
    app_screen(cdp, 'UI-PT-240', 'phone')
    page_js(cdp, "await setFrameState('normal'); return 1;")
    real_click(cdp, card('IF-BK-04') + "?.querySelector('.bx-api-pick')")
    mouse_to(cdp, 6, 785)
    b18 = page_js(cdp, 'await wait(300); return { seen: explainSeen(), go: xr().goStates, calls: xr().calls };')
    real_click(cdp, "document.querySelector('.xray-go[data-state]')")
    c18 = page_js(cdp, "await wait(700); return { state: frameState(), areas: xr().areas };")
    check('⑱ 앱 창이 좁아도(가운데 520px) 설명 줄이 보이고 상태 단추를 누를 수 있음',
          b18['seen']['ok'] and b18['calls'] == ['UI-PT-240-04'] and b18['go'] == ['done'] and c18['state'] == 'done' and c18['areas'] == ['UI-PT-240-05:data:result:dashed'], {'b': b18, 'c': c18})
    # 자리를 차지하는 막대(Windows, 마우스를 꽂은 Mac)를 어느 기기에서나 같게 만든다
    page_js(cdp, "const st = document.createElement('style'); st.textContent = '::-webkit-scrollbar { width: 16px; height: 16px; } ::-webkit-scrollbar-thumb { background: #888; }'; document.head.append(st); return 1;")
    shaky = []
    for width, height in ((700, 790), (652, 790), (610, 790)):
        resize(cdp, width, height)
        app_screen(cdp, 'UI-AD-330', 'pc')
        for iid in ('IF-AD-14', 'IF-AD-13'):
            real_click(cdp, card(iid) + "?.querySelector('.bx-api-pick')")
            mouse_to(cdp, 6, height - 5)
            n18 = page_js(cdp, '''
              await wait(500);
              let n = 0;
              const seen = new MutationObserver((list) => (n += list.length));
              const before = $('frame').style.transform;
              seen.observe($('frame'), { attributes: true, attributeFilter: ['style'] });
              await wait(1000);
              seen.disconnect();
              const area = $('stage-area');
              return { changed: n && $('frame').style.transform !== before ? n : n > 3 ? n : 0, bar: area.offsetWidth - area.clientWidth };
            ''')
            shaky.append([width, iid, n18['changed'], n18['bar']])
    check('⑱ 자리를 차지하는 스크롤 막대에서도 시연 화면이 혼자 커졌다 작아졌다 하지 않음', not any(x[2] for x in shaky), shaky)
    errs = page_js(cdp, 'return window.__e2eErrors ?? [];')
    check('앱 안 화면에서 스크립트 오류가 없음', not errs, errs)
    resize(cdp, 1520, 940)
    color_scheme(cdp, 'light')

    # ⑤ 고객(cust): 설명 줄·꼬리표·툴팁에 요소·기능·동작·인터페이스 번호 같은 내부 표기가 없음
    open_as(cdp, 'cust', '/p/isos/')
    entered_c = enter_backend(cdp, internal=False)
    check('고객으로 [백엔드 API] 모드에 들어감', entered_c['ok'], entered_c)
    texts = []
    seen = []
    for screen, iid, scope in (('UI-PT-210', 'IF-BK-01', 'screen'), ('UI-PT-240', 'IF-BK-04', 'screen'), ('UI-PT-210', 'IF-BK-04', 'all')):
        page_js(cdp, f"await openScreen({json.dumps(screen)}); await setWidth('휴대폰'); await setScope({json.dumps(scope)}); return 1;")
        hover(cdp, f"document.querySelector('#backend-inspector .bx-api-card[data-if=\"{iid}\"]')")
        got = page_js(cdp, 'await wait(200); return { xr: xr(), texts: layerTexts() };')
        seen.append({'screen': screen, 'iid': iid, 'explain': got['xr']['explain'], 'hovering': got['xr']['hovering']})
        texts += got['texts'] + [got['xr']['explainTitle']] + [t['title'] for t in got['xr']['tags']]
        mouse_to(cdp, *NEUTRAL)
    # 고른 상태(단추가 있는 설명 줄)와 이름이 같은 화면
    pin(cdp, 'IF-VS-13')
    same5 = page_js(cdp, "await wait(200); return { explain: xr().explain, tips: [...document.querySelectorAll('.xray-go[data-screen]')].map((b) => b.title), texts: layerTexts() };")
    page_js(cdp, "await setScope('screen'); await openScreen('UI-MD-120'); await setWidth('PC'); return 1;")
    pin(cdp, 'IF-BK-10')
    pin5 = page_js(cdp, "await wait(200); return { faults: faults(), xr: xr(), texts: layerTexts() };")
    texts += same5['texts'] + pin5['texts'] + [pin5['xr']['explainTitle']]
    leaks = sorted({m.group(0) for t in texts for m in re.finditer(INTERNAL_ID, t)} | {w for w in ('onLoad', 'X-Ray', 'basis', 'explicit', 'caller') if any(w in t for t in texts)})
    check('⑤ 고객 보기에서도 마우스를 올리면 설명 줄이 보임(화면 진입·호출 버튼·부르지 않는 API)',
          all(s['hovering'] and s['explain'] for s in seen) and seen[0]['explain'].startswith('GET /institutions · 호출: 화면 진입 · 데이터: 기관 목록')
          and '이 화면에서는 부르지 않습니다' in seen[2]['explain'], seen)
    check('⑤ 고객 보기의 설명 줄·꼬리표·툴팁에 내부 번호(UI-·FN-·ACT-·IF-)와 도구 낱말이 없음', not leaks and len(texts) > 5, leaks)
    check('⑤ 고객 보기에서도 이름이 같은 화면을 묶음 이름으로 가르고 단추의 툴팁이 서로 다름',
          '진료실(환자), 예약 상세, 진료실(의료진)' in same5['explain'] and len(same5['tips']) == 3 and len(set(same5['tips'])) == 3, same5)
    check('⑤ 고객 보기에서도 고른 API 의 꼬리 단추가 덮이거나 잘리지 않음', pin5['xr']['calls'] == ['UI-MD-120-03'] and not pin5['faults'], pin5)
    errs = page_js(cdp, 'return window.__e2eErrors ?? [];')
    check('고객 화면에서 스크립트 오류가 없음', not errs, errs)
finally:
    if cdp:
        cdp.close()
    chrome.terminate()
    try:
        chrome.wait(timeout=10)
    except subprocess.TimeoutExpired:
        chrome.kill()
    shutil.rmtree(profile, ignore_errors=True)
    shutil.rmtree(work, ignore_errors=True)

c.finish('X-Ray 강조 E2E')
