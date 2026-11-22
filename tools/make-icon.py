#!/usr/bin/env python3
"""앱 아이콘(1024×1024 PNG)을 그린다. 바깥 도구 없이 파이썬만 쓴다.

모양: 둥근 네모 바탕 위에 말풍선(코멘트)과 글 세 줄. 쓰는 법: python3 tools/make-icon.py <나올 파일.png>
"""
import struct
import sys
import zlib

N = 1024
TOP, BOTTOM = (59, 108, 240), (30, 63, 176)  # 바탕의 위와 아래 색


def rounded_box(x, y, cx, cy, hw, hh, r):
    """둥근 네모까지의 거리(안쪽이 음수)"""
    qx, qy = abs(x - cx) - (hw - r), abs(y - cy) - (hh - r)
    outside = (max(qx, 0.0) ** 2 + max(qy, 0.0) ** 2) ** 0.5
    return outside + min(max(qx, qy), 0.0) - r


def triangle(x, y, a, b, c):
    """세모까지의 거리(안쪽이 음수). 꼭짓점은 화면에서 시계 방향(y가 아래로 커진다)"""
    inside, best = True, 1e9
    for (x1, y1), (x2, y2) in ((a, b), (b, c), (c, a)):
        ex, ey, px, py = x2 - x1, y2 - y1, x - x1, y - y1
        t = max(0.0, min(1.0, (px * ex + py * ey) / (ex * ex + ey * ey)))
        best = min(best, ((px - ex * t) ** 2 + (py - ey * t) ** 2) ** 0.5)
        if ex * py - ey * px < 0:
            inside = False
    return -best if inside else best


def cover(distance):
    """거리에서 덮는 정도(가장자리를 부드럽게)"""
    return max(0.0, min(1.0, 0.5 - distance))


def over(base, color, alpha):
    return tuple(base[i] + (color[i] - base[i]) * alpha for i in range(3))


rows = []
for y in range(N):
    row = bytearray([0])  # 줄마다 거르기 방식 0
    t = max(0.0, min(1.0, (y - 100) / 824))
    back = tuple(TOP[i] + (BOTTOM[i] - TOP[i]) * t for i in range(3))
    for x in range(N):
        px, py = x + 0.5, y + 0.5
        body = cover(rounded_box(px, py, 512, 512, 412, 412, 186))
        if body <= 0.0:
            row += b'\x00\x00\x00\x00'
            continue
        color = back
        # 말풍선과 그 꼬리
        bubble = min(rounded_box(px, py, 512, 468, 262, 190, 78), triangle(px, py, (340, 640), (470, 640), (340, 770)))
        color = over(color, (255, 255, 255), cover(bubble))
        # 글 세 줄(마지막 줄은 짧다)
        for cx, cy, hw in ((512, 388, 182), (512, 468, 182), (430, 548, 100)):
            color = over(color, back, cover(rounded_box(px, py, cx, cy, hw, 21, 21)))
        row += bytes((round(color[0]), round(color[1]), round(color[2]), round(255 * body)))
    rows.append(bytes(row))


def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data) & 0xFFFFFFFF)


png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', N, N, 8, 6, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(b''.join(rows), 9)) + chunk(b'IEND', b'')
open(sys.argv[1], 'wb').write(png)
