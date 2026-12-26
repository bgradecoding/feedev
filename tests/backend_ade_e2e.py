#!/usr/bin/env python3
"""백엔드 · API X-Ray 모드 Full-Stack ADE End-to-End 검증 스위트 (RealWorld Conduit 오픈소스 아키텍처 기반).

외부 네트워크·유료 패키지 없이 실제 오픈소스 규격(RealWorld "Conduit" REST API + SQLite 실서버 + PostgreSQL DDL + Headless Chrome CDP)으로
다음 전 구간을 지속 검증한다:
1. RealWorld Conduit 풀스택 코드베이스(Express/Prisma + Next.js App Router: Users/Profiles/Articles/Comments/Tags) 정적 역공학 분석
2. 11종 설계 문서·다중 화면·입출력 계약(contract)·엔티티 연결(entities) 초안 합성 → design/check 통과 → v0.1 발행
3. 백엔드 인스펙터 번들(/p/<slug>/api/versions/v0.1/backend) 조회 및 고객/개발자 권한·외부/내부 보기 보안 경계 검증
4. 실제 RealWorld Conduit 로컬 백엔드 서버(HTTP + SQLite) 기동 → ADE 실호출(/api/backend/simulate, mode=live) 왕복 및 미선언 필드(readingTimeMinutes) 실시간 Contract Drift 감지(목록 응답은 원소 키를 item.* 계약과 비교) + SSRF/자가호출 차단 검증
5. 인터페이스(interface) · API 필드(api-field) · DB 엔티티 컬럼(entity) 단위 핀포인트 코멘트 등록 → 세션 확정(data/inbox 마크다운 구조 검증)
6. 코멘트 근거(basis) 기반 작업본 계약 실시간 편집(PATCH /api/backend/contract, 원본 서식 보존) · 내부 표기 누출 422 원자적 롤백 방어 · PostgreSQL(psql) 실실행 검증 → v0.2 발행 → 실호출 Drift 0건 & 양방향 추적(trace) 통과
7. 새 프로젝트 템플릿(공지 목록) 프로젝트: Mock 계약 일치 · 한 줄 서식 보존 편집 · 최상위 새 필드 실호출 감지와 추정 타입 등록 · 기존 검사 오류는 두고 새 오류만 거부 · 실호출 허용 표시(liveAllowed)
   · 폼 밖의 키(pk)를 지키는 컬럼 편집 · JSON 이 아니거나 256KiB 에서 잘린 응답은 계약 필드를 비교하지 않음 · 도중에 끊긴 실호출과 막은 실호출도 감사 기록
8. 실제 Headless Chrome(CDP) 브라우저를 띄워 시연(1) → 매트릭스 백엔드 API(3) 전환 애니메이션·포스퍼 그린 테마·화면 X-Ray 배지·인스펙터 필드 코멘트 등록·시연 복귀까지 콘솔 오류 0건 검증 (스크린샷 저장 선택 지원).
9. 브라우저 인스펙터의 편집·코멘트 흐름: 펼침 목록 값, 검색 칸 초점, 다른 API 로 옮긴 뒤의 실행 결과·엔티티, 1-클릭 등록 본문, 삭제 확인, 키보드 카드 고르기,
   코멘트 근거(basis) 편집, 고치던 코멘트 보호, 미리 채운 글 붙이기, 모드를 바꾸지 않는 코멘트 따라가기, 끼워 넣기(앱) 알림, 고객 화면의 에이전트 탭 숨김
10. 인스펙터 회귀(실제 키·마우스): 숫자가 아닌 오류 상태, 같은 버전·보기의 번들 실패 알림, 검색으로 바뀐 API 의 고치던 글, 빈칸이 든 타입의 줄바꿈,
   글자 본문의 잘림 표시, 버전·보기를 바꿀 때 읽던 자리, 번들을 받는 동안 누른 화면 요소, 작업본 보이기가 꺼진 뒤의 받아 오기, 버전이 없는 프로젝트

크롬은 외부 주소로 나가지 않게 띄운다(없는 프록시와 이름 풀이 막기, 배경 통신 끄기). 이 컴퓨터(127.0.0.1)로만 붙는다.

쓰는 법:
  python3 tests/backend_ade_e2e.py http://127.0.0.1:4329 [--db <DB 이름>] [--shots-dir /path/to/dir]
  --db 를 주면 psql 로 감사 기록(audit_log)을 직접 세어 본다(실호출·막은 시도·도중에 끊긴 호출)
"""
import base64
import difflib
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

from fake_git_host import TOKENS, FakeHost
from helpers import Client

SERVER_URL = sys.argv[1]
SERVER_PORT = urllib.parse.urlparse(SERVER_URL).port
SHOTS_DIR = None
if '--shots-dir' in sys.argv:
    idx = sys.argv.index('--shots-dir')
    if idx + 1 < len(sys.argv):
        SHOTS_DIR = sys.argv[idx + 1]
        os.makedirs(SHOTS_DIR, exist_ok=True)
DB_NAME = None
if '--db' in sys.argv:
    idx = sys.argv.index('--db')
    if idx + 1 < len(sys.argv):
        DB_NAME = sys.argv[idx + 1]

c = Client(SERVER_URL)
c.login_all()
call, check, expect = c.call, c.check, c.expect

WORK = tempfile.mkdtemp(prefix='feedev-backend-ade-')
GIT_ENV = {
    'PATH': os.environ['PATH'],
    'HOME': WORK,
    'GIT_CONFIG_GLOBAL': '/dev/null',
    'GIT_CONFIG_NOSYSTEM': '1',
    'GIT_AUTHOR_NAME': 'conduit',
    'GIT_AUTHOR_EMAIL': 'conduit@test.example',
    'GIT_COMMITTER_NAME': 'conduit',
    'GIT_COMMITTER_EMAIL': 'conduit@test.example',
}


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def sql(query):
    """--db 로 받은 시험 DB 에 질의해 첫 칸을 글로 돌려준다(--db 가 없으면 None)"""
    if not DB_NAME:
        return None
    out = subprocess.run(['psql', '-At', '-d', DB_NAME, '-c', query], capture_output=True, text=True)
    return out.stdout.strip()


def live_audit(where=''):
    """design.backend_live_call 감사 기록 수(--db 가 없으면 None). where 는 detail 에 거는 조건(SQL)"""
    got = sql(f"select count(*) from audit_log where action = 'design.backend_live_call'{(' and ' + where) if where else ''}")
    return None if got is None else int(got or 0)


def wait_audit(where, at_least, seconds=8.0):
    """감사 기록이 at_least 건 이상이 될 때까지 기다린다(따로 도는 작업이 끝나기를 기다림)"""
    end = time.time() + seconds
    n = live_audit(where)
    while n is not None and n < at_least and time.time() < end:
        time.sleep(0.2)
        n = live_audit(where)
    return n


def post_and_drop(path, body, token, drop_after):
    """요청을 보내고 응답을 기다리지 않은 채 drop_after 초 뒤에 연결을 끊는다(브라우저 탭을 닫은 것과 같은 꼴)"""
    raw = json.dumps(body).encode()
    sock = socket.create_connection(('127.0.0.1', SERVER_PORT), timeout=10)
    head = (f'POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{SERVER_PORT}\r\nAuthorization: Bearer {token}\r\n'
            f'Content-Type: application/json\r\nContent-Length: {len(raw)}\r\nConnection: close\r\n\r\n')
    sock.sendall(head.encode() + raw)
    time.sleep(drop_after)
    sock.close()


def write_files(root, files_map):
    for rel, content in files_map.items():
        full = os.path.join(root, rel)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, 'w', encoding='utf-8') as f:
            f.write(content)


def git(*argv, cwd=None):
    return subprocess.run(['git', *argv], cwd=cwd, env=GIT_ENV, check=True, capture_output=True, text=True).stdout.strip()


def make_bare(host_dir, provider, repo_path, files_map):
    src = os.path.join(WORK, 'seed', repo_path.replace('/', '_'))
    os.makedirs(src, exist_ok=True)
    write_files(src, files_map)
    git('init', '-q', '-b', 'main', cwd=src)
    git('add', '-A', cwd=src)
    git('commit', '-q', '-m', 'seed', cwd=src)
    bare = os.path.join(host_dir, provider, repo_path + '.git')
    os.makedirs(os.path.dirname(bare), exist_ok=True)
    git('clone', '-q', '--bare', src, bare)


def read_text(path):
    with open(path, encoding='utf-8') as f:
        return f.read()


def write_text(path, text):
    with open(path, 'w', encoding='utf-8') as f:
        f.write(text)


def line_changes(before, after):
    """두 글을 difflib.ndiff 로 견준다. (지워진 줄, 더해진 줄)을 들여쓰기까지 그대로 돌려준다."""
    diff = list(difflib.ndiff(before.splitlines(), after.splitlines()))
    return [ln[2:] for ln in diff if ln.startswith('- ')], [ln[2:] for ln in diff if ln.startswith('+ ')]


def array_bounds(lines, opener):
    """opener(예: '"rules": [')로 끝나는 줄과 그 배열을 닫는 줄의 번호. 원소가 한 줄에 하나씩인 배열만 다룬다."""
    start = next(i for i, ln in enumerate(lines) if ln.rstrip().endswith(opener))
    end = next(i for i in range(start + 1, len(lines)) if lines[i].lstrip().startswith(']'))
    return start, end


def array_item_lines(text, opener):
    lines = text.split('\n')
    start, end = array_bounds(lines, opener)
    return lines[start + 1:end]


def insert_array_line(text, opener, item):
    """배열 끝에 원소 한 줄을 글로 끼워 넣는다. 앞 원소 줄에 쉼표를 붙이고 들여쓰기를 맞춘다(나머지 글은 그대로)."""
    lines = text.split('\n')
    _, end = array_bounds(lines, opener)
    last = lines[end - 1]
    lines[end - 1] = last + ','
    lines.insert(end, last[:len(last) - len(last.lstrip())] + item)
    return '\n'.join(lines)


def remove_array_line(text, item):
    """insert_array_line 으로 끼워 넣은 줄을 지우고 앞 원소 줄의 쉼표를 뗀다. 그 줄이 없으면 None."""
    lines = text.split('\n')
    idx = next((i for i, ln in enumerate(lines) if ln.strip() == item), None)
    if idx is None:
        return None
    del lines[idx]
    if lines[idx].lstrip().startswith(']') and lines[idx - 1].endswith(','):
        lines[idx - 1] = lines[idx - 1][:-1]
    return '\n'.join(lines)


# ==============================================================================
# 1. 실제 동작하는 RealWorld Conduit 오픈소스 규격 로컬 HTTP + SQLite 백엔드 서버
# ==============================================================================
class ConduitLiveBackend:
    def __init__(self, db_path):
        self.db_path = db_path
        self._init_db()
        self.port = free_port()
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', self.port), self._make_handler())
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def _conn(self):
        conn = sqlite3.connect(self.db_path)
        conn.row_factory = sqlite3.Row
        return conn

    def _init_db(self):
        with self._conn() as conn:
            conn.executescript('''
                CREATE TABLE users (
                    id TEXT PRIMARY KEY,
                    username TEXT UNIQUE NOT NULL,
                    email TEXT UNIQUE NOT NULL,
                    bio TEXT DEFAULT ''
                );
                CREATE TABLE articles (
                    id TEXT PRIMARY KEY,
                    slug TEXT UNIQUE NOT NULL,
                    title TEXT NOT NULL,
                    description TEXT NOT NULL,
                    body TEXT NOT NULL,
                    author TEXT NOT NULL,
                    favorites_count INTEGER NOT NULL DEFAULT 0,
                    reading_time_minutes INTEGER NOT NULL DEFAULT 3,
                    created_at TEXT NOT NULL
                );
                CREATE TABLE comments (
                    id TEXT PRIMARY KEY,
                    article_slug TEXT NOT NULL,
                    body TEXT NOT NULL,
                    author TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
            ''')
            conn.execute(
                "INSERT INTO users VALUES ('U-01', 'kim_demo', 'kim@demo.example', '풀스택 개발자 예시')"
            )
            conn.execute(
                "INSERT INTO articles VALUES ('AR-01', 'matrix-api-xray-guide', '매트릭스 API X-Ray 설계 가이드', '화면과 API를 하나로 연결하는 방법', '본문 예시입니다. 설계와 API 계약을 실시간 검증합니다.', 'kim_demo', 7, 4, '2026-11-28T09:00:00Z')"
            )
            conn.execute(
                "INSERT INTO comments VALUES ('CM-01', 'matrix-api-xray-guide', '응답 스키마 검증 흐름이 매우 직관적입니다.', 'kim_demo', '2026-11-28T09:10:00Z')"
            )

    def start(self):
        self.thread.start()
        return f'http://127.0.0.1:{self.port}'

    def stop(self):
        self.server.shutdown()
        self.server.server_close()

    def _make_handler(self):
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def _send(self, code, payload):
                raw = json.dumps(payload, ensure_ascii=False).encode('utf-8')
                self.send_response(code)
                self.send_header('Content-Type', 'application/json; charset=utf-8')
                self.send_header('X-Conduit-Engine', 'realworld-sqlite')
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _body(self):
                length = int(self.headers.get('Content-Length') or '0')
                if length <= 0:
                    return {}
                return json.loads(self.rfile.read(length).decode('utf-8'))

            def do_GET(self):
                parsed = urllib.parse.urlparse(self.path)
                path = parsed.path.rstrip('/') or '/'
                with outer._conn() as conn:
                    if path == '/api/articles':
                        rows = [dict(r) for r in conn.execute('SELECT * FROM articles ORDER BY created_at DESC').fetchall()]
                        return self._send(200, {
                            'articles': [
                                {
                                    'id': r['id'],
                                    'slug': r['slug'],
                                    'title': r['title'],
                                    'description': r['description'],
                                    'body': r['body'],
                                    'favoritesCount': r['favorites_count'],
                                    'readingTimeMinutes': r['reading_time_minutes'],
                                    'createdAt': r['created_at'],
                                }
                                for r in rows
                            ],
                            'articlesCount': len(rows),
                        })
                    m_art = re.match(r'^/api/articles/([^/]+)$', path)
                    if m_art:
                        slug = urllib.parse.unquote(m_art.group(1))
                        row = conn.execute('SELECT * FROM articles WHERE slug = ?', (slug,)).fetchone()
                        if not row:
                            row = conn.execute('SELECT * FROM articles LIMIT 1').fetchone()
                        return self._send(200, {
                            'article': {
                                'id': row['id'],
                                'slug': row['slug'],
                                'title': row['title'],
                                'description': row['description'],
                                'body': row['body'],
                                'favoritesCount': row['favorites_count'],
                                'readingTimeMinutes': row['reading_time_minutes'],
                                'createdAt': row['created_at'],
                            }
                        })
                    m_cmt = re.match(r'^/api/articles/([^/]+)/comments$', path)
                    if m_cmt:
                        slug = urllib.parse.unquote(m_cmt.group(1))
                        rows = [dict(r) for r in conn.execute('SELECT * FROM comments WHERE article_slug = ?', (slug,)).fetchall()]
                        return self._send(200, {'comments': rows, 'totalCount': len(rows)})
                    if path == '/api/tags':
                        return self._send(200, {'tags': ['architecture', 'api', 'design']})
                self._send(404, {'error': {'code': 'NOT_FOUND', 'message': path}})

            def do_POST(self):
                parsed = urllib.parse.urlparse(self.path)
                path = parsed.path.rstrip('/') or '/'
                body = self._body()
                payload = body.get('article') if isinstance(body.get('article'), dict) else body
                with outer._conn() as conn:
                    if path == '/api/articles':
                        title = str(payload.get('title') or '새 아티클 예시').strip()
                        if not title:
                            return self._send(400, {'error': {'code': 'INVALID_INPUT', 'message': 'title 필수'}})
                        slug = str(payload.get('slug') or f'post-{int(time.time() * 1000) % 100000}')
                        desc = str(payload.get('description') or '요약 예시')
                        content = str(payload.get('body') or '본문 예시')
                        words = max(1, len(content.split()))
                        read_min = max(1, (words + 199) // 200)
                        aid = f'AR-{int(time.time() * 1000) % 10000}'
                        conn.execute(
                            'INSERT OR REPLACE INTO articles VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
                            (aid, slug, title, desc, content, 'kim_demo', 0, read_min, '2026-11-28T10:00:00Z'),
                        )
                        return self._send(201, {
                            'article': {
                                'id': aid,
                                'slug': slug,
                                'title': title,
                                'description': desc,
                                'body': content,
                                'favoritesCount': 0,
                                'readingTimeMinutes': read_min,
                                'createdAt': '2026-11-28T10:00:00Z',
                            }
                        })
                    m_cmt = re.match(r'^/api/articles/([^/]+)/comments$', path)
                    if m_cmt:
                        slug = urllib.parse.unquote(m_cmt.group(1))
                        c_in = body.get('comment') if isinstance(body.get('comment'), dict) else body
                        txt = str(c_in.get('body') or '댓글 예시')
                        cid = f'CM-{int(time.time() * 1000) % 10000}'
                        conn.execute(
                            'INSERT INTO comments VALUES (?, ?, ?, ?, ?)',
                            (cid, slug, txt, 'kim_demo', '2026-11-28T10:05:00Z'),
                        )
                        return self._send(201, {
                            'comment': {
                                'id': cid,
                                'article_slug': slug,
                                'body': txt,
                                'author': 'kim_demo',
                                'created_at': '2026-11-28T10:05:00Z',
                            }
                        })
                    if path == '/api/users/login':
                        return self._send(200, {'user': {'id': 'U-01', 'email': 'kim@demo.example', 'username': 'kim_demo', 'token': 'jwt.demo.token'}})
                self._send(404, {'error': {'code': 'NOT_FOUND', 'message': path}})

        return Handler


# ==============================================================================
# 1-2. 새 프로젝트 템플릿의 IF-EX-01(GET /notices)을 받는 작은 로컬 백엔드
# ==============================================================================
class NoticeLiveBackend:
    """목록 원소 키(id·title 등)는 계약의 최상위 필드와 겹치지 않게 두고, 계약에 없는 최상위 필드(readingTime)를 하나 더 돌려준다."""

    BODY = {
        'items': [{
            'id': '00000000-0000-4000-8000-000000000001',
            'title': '정기 점검 안내',
            'body': '점검하는 동안에는 공지 목록을 볼 수 없습니다.',
            'published_at': '2026-11-28',
            'pinned': False,
        }],
        'totalCount': 1,
        'nextCursor': None,
        'pageSize': 3,
        'readingTime': 4,
    }

    def __init__(self):
        raw_ok = json.dumps(self.BODY, ensure_ascii=False).encode('utf-8')

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def do_GET(self):
                path = urllib.parse.urlparse(self.path).path.rstrip('/')
                code, raw = (200, raw_ok) if path == '/notices' else (404, b'{"error":{"code":"NOT_FOUND"}}')
                self.send_response(code)
                self.send_header('Content-Type', 'application/json; charset=utf-8')
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self):
        self.thread.start()
        return f'http://127.0.0.1:{self.port}'

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


# ==============================================================================
# 1-3. 어느 경로로 오든 한 가지로 답하는 작은 로컬 백엔드(느린 응답, 큰 응답, HTML 응답)
# ==============================================================================
class FixedBackend:
    """mode: slow(3초 뒤 JSON) · big(300KiB 넘는 JSON) · bightml(300KiB 넘는 text/html) · html(200 text/html) · wrong(계약과 다른 JSON 200)
    · nocontent(204, 본문 없음) · forbidden(403 text/plain) · notices(목록을 notices 로 맡긴 공지 목록) · envelope({success, response:{…}, error} 로 싼 공지 목록)
    · emoji·exact·over(text/plain 글자 본문: 이모지 9000자, 정확히 16384자, 16385자)
    · camel(표기만 다른 이름 total_count·next_cursor) · unauth(계약에 선언한 401) · redirect(302 → /login, 세션 쿠키) · created(201 로 온 공지 목록).
    받은 경로와 머리글을 모은다"""

    NOTICE = {'id': '00000000-0000-4000-8000-000000000001', 'title': '정기 점검 안내', 'body': '예시 본문', 'published_at': '2026-11-28', 'pinned': False}

    def __init__(self, mode):
        outer = self
        self.paths = []
        self.headers_seen = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def do_GET(self):
                outer.paths.append(self.path)
                outer.headers_seen.append({k.lower(): v for k, v in self.headers.items()})
                ctype = 'application/json'
                status = 200
                extra = []
                if mode == 'slow':
                    time.sleep(3)
                    raw = b'{"items":[],"totalCount":0}'
                elif mode == 'wrong':
                    raw = b'{"unexpected":true}'
                elif mode == 'big':
                    rows = [{'id': f'00000000-0000-4000-8000-{i:012d}', 'title': '예시 공지 ' + 'x' * 90} for i in range(3000)]
                    raw = json.dumps({'items': rows, 'nextCursor': None, 'totalCount': len(rows)}, ensure_ascii=False).encode('utf-8')
                elif mode == 'bightml':
                    ctype = 'text/html; charset=utf-8'
                    raw = ('<!doctype html><title>예시</title>' + '<p>예시 문단 abcdefghij</p>' * 12000).encode('utf-8')
                elif mode == 'nocontent':
                    status, raw = 204, b''
                elif mode == 'forbidden':
                    status, ctype, raw = 403, 'text/plain; charset=utf-8', b'forbidden'
                elif mode == 'notices':
                    raw = json.dumps({'notices': [FixedBackend.NOTICE], 'nextCursor': None, 'totalCount': 1}, ensure_ascii=False).encode('utf-8')
                elif mode == 'envelope':
                    raw = json.dumps({'success': True, 'response': {'items': [FixedBackend.NOTICE], 'nextCursor': None, 'totalCount': 1}, 'error': None}, ensure_ascii=False).encode('utf-8')
                elif mode == 'camel':
                    raw = json.dumps({'items': [FixedBackend.NOTICE], 'next_cursor': None, 'total_count': 1}, ensure_ascii=False).encode('utf-8')
                elif mode == 'unauth':
                    status, raw = 401, b'{"error":{"code":"AUTH_REQUIRED","message":"token"}}'
                elif mode == 'redirect':
                    status, raw = 302, b''
                    extra = [('Location', '/login'), ('Set-Cookie', 'JSESSIONID=secret-session-value; Path=/; HttpOnly')]
                elif mode == 'created':
                    status = 201
                    raw = json.dumps({'items': [FixedBackend.NOTICE], 'nextCursor': None, 'totalCount': 1}, ensure_ascii=False).encode('utf-8')
                elif mode in ('emoji', 'exact', 'over'):
                    # 글자 본문의 잘림 표시 재료: 이모지 9000자(UTF-16 으로는 18000 단위라 한도보다 길지만 글자는 한도보다 적어 잘리지 않음),
                    # 정확히 한도(16384자, 잘리지 않음), 한도보다 한 자 더(잘림)
                    ctype = 'text/plain; charset=utf-8'
                    raw = {'emoji': '😀' * 9000, 'exact': 'b' * (16 * 1024), 'over': 'b' * (16 * 1024 + 1)}[mode].encode('utf-8')
                else:
                    ctype = 'text/html; charset=utf-8'
                    raw = '<!doctype html><html><head><title>앱</title></head><body><div id="root"></div></body></html>'.encode('utf-8')
                try:
                    self.send_response(status)
                    for k, v in extra:
                        self.send_header(k, v)
                    if status != 204:
                        self.send_header('Content-Type', ctype)
                        self.send_header('Content-Length', str(len(raw)))
                    self.end_headers()
                    if raw:
                        self.wfile.write(raw)
                except (BrokenPipeError, ConnectionResetError):
                    pass

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self):
        self.thread.start()
        return f'http://127.0.0.1:{self.port}'

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


# ==============================================================================
# 1-4. 동작 비교(AS-IS ↔ TO-BE) 재료: Conduit 경로에 정해 둔 응답으로 답하는 두 서버
# ==============================================================================
class TwinBackend:
    """variant: asis(기존 시스템) · same(같은 응답. 시각과 견주지 않는 머리글만 다름) · diff(다른 응답: 제목 값, 빠진 칸·더한 칸,
    목록 건수 이름 표기, 관리자 목록 403). 받은 요청(메서드·경로·Authorization·Cookie·본문)을 모은다.
    글 번호(slug)로 고르는 특별한 응답: binary-file(파일 내려받기. 깨진 바이트 하나만 두 시스템이 다름), nul-text(글에 \\u0000 이 든 JSON),
    slow-one(asis 가 아니면 6초 뒤에 응답: 5초 시간 초과), missing-one(두 시스템 모두 404).
    쿼리 feedev_case=login 이 붙은 GET 은 경로와 상관없이 세션 로그인 레거시처럼 로그인 화면으로 보낸다(302. 두 시스템 모두, 이 컴퓨터 주소의 이름·포트만 다름)"""

    ARTICLE = {'id': 'AR-01', 'slug': 'matrix-api-xray-guide', 'title': '매트릭스 API 설계 가이드', 'description': '화면과 API 연결',
               'body': '본문 예시', 'favoritesCount': 7, 'createdAt': '2026-11-28T09:00:00Z'}

    def __init__(self, variant):
        outer = self
        self.variant = variant
        self.seen = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def _record(self, body):
                outer.seen.append({'method': self.command, 'path': self.path, 'auth': self.headers.get('Authorization'),
                                   'cookie': self.headers.get('Cookie'), 'key': self.headers.get('Idempotency-Key'), 'body': body})

            def _send(self, code, payload):
                self._send_raw(code, 'application/json; charset=utf-8', json.dumps(payload, ensure_ascii=False).encode('utf-8'))

            def _send_raw(self, code, ctype, raw):
                try:
                    self.send_response(code)
                    self.send_header('Content-Type', ctype)
                    # 견주지 않는 머리글(엔진 이름)은 두 시스템이 다르다
                    self.send_header('X-Engine', 'legacy-spring' if variant == 'asis' else 'node-nest')
                    self.send_header('Content-Length', str(len(raw)))
                    self.end_headers()
                    self.wfile.write(raw)
                except (BrokenPipeError, ConnectionResetError):
                    # 시간 초과로 FEEDEV 가 먼저 끊은 응답(slow-one)
                    pass

            def _article(self):
                art = dict(TwinBackend.ARTICLE)
                if variant != 'asis':
                    art['createdAt'] = '2026-12-01T10:00:00Z'
                if variant == 'diff':
                    art['title'] = '매트릭스 API 설계 안내서'
                    del art['favoritesCount']
                    art['tagList'] = ['api']
                return art

            def _redirect(self, location):
                self.send_response(302)
                self.send_header('Location', location)
                self.send_header('Content-Length', '0')
                self.end_headers()

            def do_GET(self):
                self._record(None)
                path = urllib.parse.urlparse(self.path).path.rstrip('/')
                if urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query).get('feedev_case') == ['login']:
                    host = '127.0.0.1' if variant == 'asis' else 'localhost'
                    return self._redirect(f'http://{host}:{self.server.server_address[1]}/login?next={urllib.parse.quote(path)}')
                if path == '/api/articles':
                    count_key = 'articles_count' if variant == 'diff' else 'articlesCount'
                    return self._send(200, {'articles': [self._article()], count_key: 1})
                if re.match(r'^/api/articles/[^/]+/comments$', path):
                    return self._send(200, {'comments': [{'id': 'CM-01', 'body': '좋은 글입니다', 'author': 'kim_demo'}], 'totalCount': 1})
                if path == '/api/articles/binary-file':
                    return self._send_raw(200, 'application/octet-stream', b'PK\x03\x04\x00\x00' + (b'\xff\xfe' if variant == 'asis' else b'\xfe\xff') + b'-export')
                if path == '/api/articles/nul-text':
                    return self._send_raw(200, 'application/json; charset=utf-8', b'{"article":{"slug":"nul-text","title":"a\\u0000b"}}')
                if path == '/api/articles/slow-one' and variant != 'asis':
                    time.sleep(6)
                if path == '/api/articles/missing-one':
                    return self._send(404, {'error': {'code': 'NOT_FOUND'}})
                if re.match(r'^/api/articles/[^/]+$', path):
                    return self._send(200, {'article': self._article()})
                if path == '/api/admin/articles':
                    return self._send(403, {'error': {'code': 'FORBIDDEN'}}) if variant == 'diff' else self._send(200, {'items': []})
                if path == '/api/tags':
                    return self._send(200, {'tags': ['api', 'design']})
                return self._send(404, {'error': {'code': 'NOT_FOUND'}})

            def do_POST(self):
                length = int(self.headers.get('Content-Length') or '0')
                raw = self.rfile.read(length) if length > 0 else b''
                body = json.loads(raw.decode('utf-8')) if raw else None
                self._record(body)
                path = urllib.parse.urlparse(self.path).path.rstrip('/')
                if path == '/api/users/login':
                    return self._send(200, {'user': {'username': 'kim_demo', 'token': 'jwt.demo.token'}})
                if path == '/api/articles':
                    return self._send(201, {'article': self._article()})
                return self._send(201, {'ok': True})

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def start(self):
        self.thread.start()
        return f'http://127.0.0.1:{self.port}'

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


# ==============================================================================
# 2. 외부 패키지 없는 순수 Python RFC-6455 Localhost CDP 클라이언트 (Chrome 제어)
# ==============================================================================
class MiniCdpClient:
    def __init__(self, ws_url):
        parsed = urllib.parse.urlparse(ws_url)
        # 페이지 안에서 여러 단계를 기다리는 평가가 있어 넉넉히 둔다
        self.sock = socket.create_connection((parsed.hostname, parsed.port), timeout=60)
        key = base64.b64encode(os.urandom(16)).decode('ascii')
        req = (
            f'GET {parsed.path} HTTP/1.1\r\n'
            f'Host: {parsed.netloc}\r\n'
            f'Upgrade: websocket\r\n'
            f'Connection: Upgrade\r\n'
            f'Sec-WebSocket-Key: {key}\r\n'
            f'Sec-WebSocket-Version: 13\r\n\r\n'
        )
        self.sock.sendall(req.encode('ascii'))
        resp = b''
        while b'\r\n\r\n' not in resp:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError('CDP WebSocket 핸드셰이크 실패')
            resp += chunk
        expect_accept = base64.b64encode(hashlib.sha1((key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode('ascii')).digest()).decode('ascii')
        if expect_accept.encode('ascii') not in resp:
            raise RuntimeError('CDP Sec-WebSocket-Accept 불일치')
        self.buf = resp.split(b'\r\n\r\n', 1)[1]
        self.seq = 0
        self.events = []

    def _read_exact(self, n):
        while len(self.buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError('CDP 소켓 종료')
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _recv_frame(self):
        b1, b2 = self._read_exact(2)
        opcode = b1 & 0x0F
        masked = (b2 & 0x80) != 0
        length = b2 & 0x7F
        if length == 126:
            length = struct.unpack('!H', self._read_exact(2))[0]
        elif length == 127:
            length = struct.unpack('!Q', self._read_exact(8))[0]
        mask_key = self._read_exact(4) if masked else b''
        payload = bytearray(self._read_exact(length))
        if masked:
            for i in range(length):
                payload[i] ^= mask_key[i % 4]
        if opcode == 0x9:  # ping -> pong
            self._send_raw(0xA, bytes(payload))
            return self._recv_frame()
        return bytes(payload).decode('utf-8', errors='replace')

    def _send_raw(self, opcode, data_bytes):
        mask = os.urandom(4)
        header = bytearray([0x80 | opcode])
        n = len(data_bytes)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack('!H', n))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack('!Q', n))
        header.extend(mask)
        masked = bytearray(n)
        for i in range(n):
            masked[i] = data_bytes[i] ^ mask[i % 4]
        self.sock.sendall(bytes(header) + bytes(masked))

    def send(self, method, params=None):
        self.seq += 1
        msg_id = self.seq
        payload = json.dumps({'id': msg_id, 'method': method, 'params': params or {}}).encode('utf-8')
        self._send_raw(0x1, payload)
        while True:
            raw = self._recv_frame()
            if not raw:
                continue
            msg = json.loads(raw)
            if msg.get('id') == msg_id:
                if 'error' in msg:
                    raise RuntimeError(f'CDP 오류({method}): {msg["error"]}')
                return msg.get('result', {})
            self.events.append(msg)

    def eval_js(self, expr):
        for attempt in range(8):
            try:
                res = self.send('Runtime.evaluate', {'expression': expr, 'awaitPromise': True, 'returnByValue': True})
                if 'exceptionDetails' in res:
                    raise RuntimeError(f'JS 실행 예외: {res["exceptionDetails"]}')
                return res.get('result', {}).get('value')
            except RuntimeError as err:
                if 'Execution context was destroyed' in str(err) and attempt < 7:
                    time.sleep(0.2)
                    continue
                raise

    def screenshot(self, path):
        res = self.send('Page.captureScreenshot', {'format': 'png'})
        with open(path, 'wb') as f:
            f.write(base64.b64decode(res['data']))

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass


# 페이지 안에서 쓰는 도우미(기다리기, 인스펙터 단추 찾기, PATCH 본문 모으기)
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
const insp = () => document.getElementById('backend-inspector');
const btnIn = (root, sub) => [...(root || document).querySelectorAll('button')].find((b) => b.textContent.includes(sub));
const tabBtn = (sub) => btnIn(insp().querySelector('.bx-tabs'), sub);
// 선택한 API의 본문에 표시된 인터페이스 번호
const shownIf = () => insp().querySelector('.bx-body [data-fk="api-id"]')?.textContent || '';
const hookPatches = () => {
  if (window.__patchHook) return;
  window.__patchHook = true;
  window.__patches = [];
  const orig = window.fetch.bind(window);
  window.fetch = (url, opts) => {
    if (opts && opts.method === 'PATCH') window.__patches.push({ url: String(url), body: JSON.parse(opts.body || '{}') });
    return orig(url, opts);
  };
};
const settle = async () => { await until(() => !insp().querySelector('button[disabled]'), 8000); await wait(250); };
const pickApi = async (iid) => {
  const scopeAll = btnIn(insp().querySelector('.bx-toolbar'), '전체 API');
  if (scopeAll && scopeAll.getAttribute('aria-pressed') !== 'true') { scopeAll.click(); await wait(120); }
  const pick = await until(() => insp().querySelector(`.bx-api-pick[data-fk="api-${iid}"]`));
  pick.click();
  await until(() => shownIf() === iid);
};
// 앱이 그 버전의 원본을 받아 화면을 다시 띄웠는지: 화면 주소가 그 버전(/v/<id>/)이고, 앞 화면 문서(before)가 아닌 새 문서가 다 읽혔다.
// 고르기 칸 값(시험이 넣거나 받아 오기가 다시 그림)과 남아 있는 앞 화면의 data-screen 은 원본을 받기 전에도 맞으므로 기다릴 조건이 되지 못한다
const versionShown = (id, before) => {
  const f = $('screen');
  const doc = f.contentDocument;
  return f.src.includes(`/v/${id}/`) && Boolean(doc) && doc !== before && doc.readyState === 'complete'
    && doc.location.pathname.includes(`/v/${id}/`) && Boolean(doc.body?.dataset.screen);
};
const untilVersion = (id, before, ms = 8000) => until(() => versionShown(id, before), ms);
const selectVersion = async (id) => {
  const before = $('screen').contentDocument;
  const sel = $('sel-version');
  sel.value = id;
  sel.dispatchEvent(new Event('change'));
  await untilVersion(id, before);
  await wait(500);
};
// 회의용 보기·고객에게 보이는 글: 인스펙터의 탭마다 글(응답 확인 탭은 한 번 실행한 결과까지), 화면 배지·안내문,
// 그리고 툴팁·자리글·읽기 이름(title·placeholder·aria-label: 인스펙터·화면 배지·무대 막대·[백엔드 API] 단추)
const shownTexts = async () => {
  const texts = [];
  const attrs = (root) => {
    if (!root) return;
    for (const el of [root, ...root.querySelectorAll('*')]) for (const a of ['title', 'placeholder', 'aria-label']) { const v = el.getAttribute && el.getAttribute(a); if (v) texts.push(`${a}=${v}`); }
  };
  for (const t of [...insp().querySelectorAll('.bx-tabs button')]) {
    t.click(); await wait(150);
    texts.push(insp().innerText); attrs(insp());
    const run = insp().querySelector('[data-fk="rn-run"]');
    if (t.getAttribute('data-fk') === 'tab-runner' && run) {
      run.click();
      await until(() => insp().querySelector('.bx-drift') || insp().querySelectorAll('pre.bx-code').length, 6000);
      await wait(250);
      texts.push(insp().innerText); attrs(insp());
    }
  }
  texts.push($('xray-layer').innerText, $('mode-hint').textContent);
  attrs($('xray-layer')); attrs(document.querySelector('.stage-bar')); attrs($('mode-backend'));
  return texts;
};
// 회의용 보기·고객 화면에 나오면 안 되는 내부 표기·도구 낱말(정규식). 'OK'·'EMPTY' 는 응답 상태 목록의 영어 이름, '(Rules)'·'Request' 는 영어 덧말
const MEETING_LEAKS = ['작업본 편집', '작업본\\(work\\)', '실호출', 'SYS://', 'X-Ray', 'XRAY', 'Mock', 'Drift', 'onLoad', 'FEEDEV', '에이전트', '계약 수정', '계약 편집',
  '매트릭스', '인스펙터', '\\bOK\\b', '\\bEMPTY\\b', '\\(Rules\\)', '추가하거나', 'Request', '설계 작업 권한'];
const leaksIn = (texts, extra = []) => [...MEETING_LEAKS, ...extra].filter((p) => texts.some((t) => new RegExp(p).test(t)));
'''


def page_js(cdp, body):
    """도우미를 붙인 비동기 함수 본문을 페이지에서 돌려 돌려준 값을 받는다"""
    return cdp.eval_js(f'(async () => {{ {JS_HELPERS}\n{body}\n}})()')


def type_keys(cdp, text):
    """초점이 있는 칸에 실제 키 입력(keydown·keyup)으로 글자를 친다. 글자가 칸을 벗어나면 문서의 단축키로 간다"""
    for ch in text:
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': ch, 'text': ch, 'unmodifiedText': ch})
        cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': ch})
        time.sleep(0.05)


def click_at(cdp, x, y):
    """그 자리를 실제 마우스로 누르고 뗀다(초점이 옮겨 가는 차례가 사람이 누를 때와 같다)"""
    cdp.send('Input.dispatchMouseEvent', {'type': 'mouseMoved', 'x': x, 'y': y})
    cdp.send('Input.dispatchMouseEvent', {'type': 'mousePressed', 'x': x, 'y': y, 'button': 'left', 'clickCount': 1})
    cdp.send('Input.dispatchMouseEvent', {'type': 'mouseReleased', 'x': x, 'y': y, 'button': 'left', 'clickCount': 1})


def press_enter(cdp):
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': 'Enter', 'code': 'Enter', 'windowsVirtualKeyCode': 13, 'nativeVirtualKeyCode': 13, 'text': '\r'})
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': 'Enter', 'code': 'Enter', 'windowsVirtualKeyCode': 13, 'nativeVirtualKeyCode': 13})


def center_of(cdp, js_expr):
    """요소를 가운데로 굴리고 자리가 멈출 때까지(표 맞추기·카드 움직임) 기다려 가운데 자리를 준다. 요소가 없으면 None"""
    pos_js = f'(() => {{ const el = {js_expr}; if (!el) return null; const r = el.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()'
    cdp.eval_js(f'(() => {{ const el = {js_expr}; if (el) el.scrollIntoView({{ block: "center" }}); }})()')
    pos = cdp.eval_js(pos_js)
    for _ in range(25):
        if pos is None:
            return None
        time.sleep(0.12)
        nxt = cdp.eval_js(pos_js)
        if nxt and abs(nxt[0] - pos[0]) < 0.5 and abs(nxt[1] - pos[1]) < 0.5:
            return nxt
        pos = nxt
    return pos


def real_click(cdp, js_expr):
    """요소의 가운데를 실제 마우스로 누른다(자리가 멈춘 뒤). 요소가 없으면 False"""
    pos = center_of(cdp, js_expr)
    if pos is None:
        return False
    click_at(cdp, pos[0], pos[1])
    return True


def press_key(cdp, key, code, vk):
    """글자가 아닌 키(Backspace·End 등)를 실제 키 입력으로 누른다"""
    cdp.send('Input.dispatchKeyEvent', {'type': 'rawKeyDown', 'key': key, 'code': code, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk})
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': key, 'code': code, 'windowsVirtualKeyCode': vk, 'nativeVirtualKeyCode': vk})


def clear_typed(cdp):
    """초점이 있는 칸의 글을 실제 키로 지운다(모두 고르기 → Backspace)"""
    mod = 4 if sys.platform == 'darwin' else 2
    cdp.send('Input.dispatchKeyEvent', {'type': 'rawKeyDown', 'key': 'a', 'code': 'KeyA', 'windowsVirtualKeyCode': 65, 'modifiers': mod, 'commands': ['selectAll']})
    cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': 'a', 'code': 'KeyA', 'windowsVirtualKeyCode': 65, 'modifiers': mod})
    press_key(cdp, 'Backspace', 'Backspace', 8)
    time.sleep(0.05)


def wheel_at(cdp, x, y, dy, times=1):
    """그 자리에서 실제 마우스 휠을 굴린다"""
    for _ in range(times):
        cdp.send('Input.dispatchMouseEvent', {'type': 'mouseWheel', 'x': x, 'y': y, 'deltaX': 0, 'deltaY': dy})
        time.sleep(0.12)


def open_as(cdp, who, path):
    """로그인 표로 들어가 path 를 연다(같은 탭이라 앞의 로그인을 바꾼다). 뜬 뒤 오류 수집기를 단다"""
    ticket = c.call(who, 'POST', '/api/auth/ticket', {})[1]['ticket']
    cdp.send('Page.navigate', {'url': f'{SERVER_URL}/auth/ticket/{ticket}?next={urllib.parse.quote(path, safe="")}'})
    for _ in range(80):
        try:
            loc = cdp.eval_js('location.pathname + "|" + document.readyState') or ''
            if loc.startswith(path.split('?')[0]) and loc.endswith('|complete'):
                break
        except Exception:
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


def find_chrome():
    candidates = [
        os.environ.get('CHROME_PATH', ''),
        '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
        '/Applications/Chromium.app/Contents/MacOS/Chromium',
        '/usr/bin/google-chrome',
        '/usr/bin/chromium',
    ]
    for p in candidates:
        if p and os.path.isfile(p):
            return p
    return None


chrome_bin = None
conduit_srv = None
notice_srv = None
extra_srvs = []
html_srv = None
big_srv = None
slow_srv = None
wrong_srv = None
fake_git = None
chrome_proc = None

try:
    # ==========================================================================
    # Phase A. 오픈소스 RealWorld Conduit 풀스택 저장소 구성 및 정적 역공학 분석
    # ==========================================================================
    conduit_src = os.path.join(WORK, 'realworld-conduit-oss')
    write_files(conduit_src, {
        'package.json': json.dumps({
            'name': 'realworld-conduit-fullstack',
            'license': 'MIT',
            'dependencies': {
                'express': '^4.21.0',
                'next': '^15.0.0',
                'react': '^19.0.0',
                '@prisma/client': '^5.20.0',
                'jsonwebtoken': '^9.0.2',
            },
        }),
        'prisma/schema.prisma': '''model Article {
  id String @id
  slug String @unique
  title String
  description String
  body String
  favoritesCount Int
  createdAt DateTime
}

model Comment {
  id String @id
  articleSlug String
  body String
  author String
  createdAt DateTime
}

model User {
  id String @id
  email String @unique
  username String @unique
  bio String
}
''',
        'src/routes/articles.ts': '''import express from 'express';
const router = express.Router();
router.get('/api/articles', listArticles);
router.post('/api/articles', createArticle);
router.get('/api/articles/:slug', getArticle);
router.post('/api/articles/:slug/comments', addComment);
router.get('/api/articles/:slug/comments', listComments);
router.post('/api/users/login', loginUser);
router.get('/api/admin/articles', moderateArticles);
export default router;
''',
        'app/articles/page.tsx': 'export default function ArticlesFeedPage() { return <main>Conduit Global Feed</main>; }\n',
        'app/articles/[slug]/page.tsx': 'export default function ArticleDetailPage() { return <main>Article Detail</main>; }\n',
        'app/admin/moderation/page.tsx': 'export default function AdminModerationPage() { return <main>Admin Moderation</main>; }\n',
    })

    proj_dir = os.path.join(WORK, 'conduit-ade-design')
    os.makedirs(proj_dir, exist_ok=True)
    expect('RealWorld Conduit ADE 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {
        'slug': 'conduit-ade',
        'name': 'Conduit 아티클 허브',
        'rootPath': proj_dir,
        'description': 'RealWorld Conduit 오픈소스 규격 기반 풀스택 ADE 검증',
    })
    expect('개발자 멤버 등록', 'admin', 'POST', '/api/projects/conduit-ade/members', 200, {
        'email': 'dev@test.example', 'roleId': 'developer',
    })
    expect('고객 멤버 등록', 'admin', 'POST', '/api/projects/conduit-ade/members', 200, {
        'email': 'cust@test.example', 'roleId': 'customer',
    })

    rep = expect('RealWorld Conduit 코드베이스 역공학 분석', 'admin', 'POST', '/api/projects/conduit-ade/analysis', 201, {
        'localCodePaths': [conduit_src],
    })
    check('Conduit 엔드포인트 7개 이상 및 Article/Comment/User 엔티티 3종 추출',
          len(rep['asIs']['endpoints']) >= 7 and len(rep['asIs']['entities']) == 3,
          (len(rep['asIs']['endpoints']), [e['table'] for e in rep['asIs']['entities']]))

    draft = expect('Conduit 11종 문서 + API 계약(contract) 초안 합성', 'dev', 'POST', '/api/projects/conduit-ade/analysis/draft', 200, {
        'analysisId': rep['id'],
        'writeToFolder': True,
    })
    chk0 = expect('합성된 Conduit SSOT 정합성 검사 통과', 'dev', 'POST', '/api/projects/conduit-ade/design/check', 200, {})
    check('초안 정합성 오류 0건', chk0['passed'] is True and chk0['errors'] == [], chk0)

    expect('v0.1 버전 발행', 'dev', 'POST', '/api/projects/conduit-ade/design/versions', 201, {
        'id': 'v0.1', 'title': 'Conduit 풀스택 1차 설계',
    })

    # ==========================================================================
    # Phase B. 백엔드 인스펙터 번들 & 역할별 보안 경계 검증
    # ==========================================================================
    b_dev = expect('개발자 내부용 백엔드 번들 조회', 'dev', 'GET', '/p/conduit-ade/api/versions/v0.1/backend?view=internal', 200)
    check('백엔드 번들에 OpenAPI 3.1, PostgreSQL DDL, 화면↔API 바인딩, 예시 페이로드 포함',
          b_dev['openapiJson']['openapi'] == '3.1.0'
          and 'CREATE TABLE IF NOT EXISTS' in b_dev['ddlSql']
          and b_dev['canEditWork'] is True
          and len(b_dev['screenBindings']) >= 2
          and any(len(sb['interfaces']) >= 1 and len(sb['elements']) >= 1 for sb in b_dev['screenBindings'])
          and len(b_dev['samples']) >= 7,
          {'screens': len(b_dev['screenBindings']), 'samples': len(b_dev['samples'])})

    b_cust = expect('고객 회의용 백엔드 번들 조회', 'cust', 'GET', '/p/conduit-ade/api/versions/v0.1/backend?view=external', 200)
    check('고객 보기에서는 내부 DDL 비노출 및 작업본 편집 권한 차단(canEditWork=False)',
          b_cust['ddlSql'] == '' and b_cust['canEditWork'] is False,
          b_cust)
    expect('고객은 작업본(work) 백엔드 번들 접근 차단(404)', 'cust', 'GET', '/p/conduit-ade/api/versions/work/backend', 404)
    expect('고객은 API 계약 수정 차단(403)', 'cust', 'PATCH', '/p/conduit-ade/api/backend/contract', 403, {
        'op': 'upsert_field', 'interfaceId': 'IF-AN-01', 'section': 'response', 'payload': {'name': 'x', 'type': 'string'},
    })

    # ==========================================================================
    # Phase C. 실제 RealWorld Conduit 서버 기동 + 실호출 & Contract Drift 감지
    # ==========================================================================
    conduit_srv = ConduitLiveBackend(os.path.join(WORK, 'conduit.sqlite'))
    live_base = conduit_srv.start()

    model_v1 = expect('v0.1 모델 조회', 'dev', 'GET', '/p/conduit-ade/api/versions/v0.1/model?view=internal', 200)
    get_art_if = next(
        (i for i in model_v1['interfaces'] if i['method'] == 'GET' and ('{slug}' in i['path'] or ':slug' in i['path']) and not i['path'].endswith('/comments')),
        next(i for i in model_v1['interfaces'] if i['method'] == 'GET' and '/articles' in i['path']),
    )
    post_art_if = next(i for i in model_v1['interfaces'] if i['method'] == 'POST' and i['path'].rstrip('/') == '/api/articles')
    art_ent = next(e for e in model_v1['entities'] if 'article' in e['table'].lower() or 'article' in e['name'].lower())

    # 보안 경계: 고객 live 호출 403, 외부 도메인 SSRF 400, FEEDEV 자신 포트 호출 400
    rejected_0 = live_audit("detail->>'rejected' = 'true'")
    expect('고객은 로컬 백엔드 실호출 차단(403)', 'cust', 'POST', '/p/conduit-ade/api/backend/simulate', 403, {
        'version': 'v0.1', 'interfaceId': get_art_if['id'], 'mode': 'live', 'baseUrl': live_base,
    })
    expect('외부 주소 SSRF 실호출 차단(400)', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 400, {
        'version': 'v0.1', 'interfaceId': get_art_if['id'], 'mode': 'live', 'baseUrl': 'https://api.realworld.io',
    })
    expect('FEEDEV 자기 자신 포트로의 루프 호출 차단(400)', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 400, {
        'version': 'v0.1', 'interfaceId': get_art_if['id'], 'mode': 'live', 'baseUrl': SERVER_URL,
    })
    # 프록시 뒤(다른 컴퓨터에서 온 요청): 루프백에 떠 있어도 프록시 머리글이 있으면 실호출을 막고, 번들도 막혔다고 알린다
    live_art = {'version': 'v0.1', 'view': 'internal', 'interfaceId': get_art_if['id'], 'mode': 'live', 'baseUrl': live_base, 'pathParams': {'slug': 'matrix-api-xray-guide'}}
    proxied_live = expect('프록시 머리글(X-Forwarded-For)이 붙은 실호출은 공유 서버로 보고 403', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 403, live_art,
                          headers={'X-Forwarded-For': '203.0.113.7'})
    expect('프록시 머리글(Via)만 붙은 실호출도 403', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 403, live_art, headers={'Via': '1.1 proxy'})
    b_proxy = expect('프록시 머리글이 붙은 요청의 백엔드 번들', 'dev', 'GET', '/p/conduit-ade/api/versions/v0.1/backend?view=internal', 200,
                     headers={'X-Forwarded-For': '203.0.113.7'})
    check('프록시 뒤에서 받은 번들은 실호출이 막혔다고 까닭과 함께 알림(liveAllowed=false)',
          b_proxy.get('liveAllowed') is False and str(b_proxy.get('liveBlockedReason') or '').strip() != '',
          {k: b_proxy.get(k, '(없음)') for k in ('liveAllowed', 'liveBlockedReason')})
    # 막은 까닭은 사실대로: 서버 설정 탓이 아니라 요청에 붙은 프록시 머리글 때문이라고, 그 머리글 이름과 프록시 없이 여는 주소를 알린다(번들·403 오류 같은 글)
    proxy_reason = str(b_proxy.get('liveBlockedReason') or '')
    check('프록시 머리글로 막은 까닭은 그 머리글 이름(X-Forwarded-For)과 프록시 없이 여는 주소(http://127.0.0.1:<포트>)를 말하고, 실호출 403 오류도 같은 머리글을 말함',
          'X-Forwarded-For' in proxy_reason and f'http://127.0.0.1:{SERVER_PORT}' in proxy_reason and '다른 컴퓨터에서도 접속되도록 떠 있어' not in proxy_reason
          and 'X-Forwarded-For' in str((proxied_live or {}).get('error', '') if isinstance(proxied_live, dict) else proxied_live),
          {'bundle': proxy_reason, 'simulate': proxied_live})
    # 서버가 실제로 듣는 포트: Host 머리글을 다른 포트로 줘도 서버 자신의 포트로는 보내지 않는다
    expect('Host 를 다른 포트로 바꿔도 서버가 듣는 포트로의 실호출은 400', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 400,
           {**live_art, 'baseUrl': SERVER_URL}, headers={'Host': 'localhost:1'})
    if DB_NAME:
        rejected_1 = wait_audit("detail->>'rejected' = 'true'", rejected_0 + 6)
        check('막은 실호출 시도 6건(고객 권한·외부 주소·자기 포트·프록시 머리글 2·다른 Host)이 모두 감사 기록에 남음(rejected · 까닭)',
              rejected_1 == rejected_0 + 6
              and live_audit("detail->>'rejected' = 'true' and coalesce(detail->>'reason', '') <> ''") == rejected_1,
              (rejected_0, rejected_1))

    # Mock 시뮬레이션 확인
    sim_mock = expect('계약 Mock 시뮬레이션(200 OK)', 'cust', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {
        'version': 'v0.1', 'interfaceId': get_art_if['id'], 'mode': 'mock', 'scenario': 'ok',
    })
    check('Mock 시뮬레이션 응답 및 호출 단계(traceSteps) 반환',
          sim_mock['mode'] == 'mock' and sim_mock['status'] == 200 and len(sim_mock['traceSteps']) >= 3,
          sim_mock)

    # 실제 RealWorld Conduit 서버에 POST /api/articles 생성 후 GET 실호출 검증!
    sim_post = expect('실제 Conduit 서버에 POST /api/articles 생성 실호출', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {
        'version': 'v0.1',
        'view': 'internal',
        'interfaceId': post_art_if['id'],
        'mode': 'live',
        'baseUrl': live_base,
        'headers': {'authorization': 'Token demo-jwt'},
        'body': {
            'slug': 'ade-e2e-verified',
            'title': 'ADE 백엔드 모드 실호출 검증 아티클',
            'description': '실제 SQLite 에 저장됨',
            'body': '실제 오픈소스 Conduit 규격 서버와 왕복 통신하여 검증합니다.',
        },
    })
    check('실서버 POST 201 응답 및 SQLite 저장 확인',
          sim_post['mode'] == 'live'
          and sim_post['status'] == 201
          and sim_post['responseBody']['article']['slug'] == 'ade-e2e-verified',
          sim_post)
    if DB_NAME:
        post_url = f"{live_base}/api/articles"
        check('보낸 실호출은 시도(attempt)와 결과(result · 상태 201)가 감사 기록에 남음',
              wait_audit(f"detail->>'phase' = 'result' and detail->>'url' = '{post_url}' and detail->>'status' = '201'", 1) >= 1
              and live_audit(f"detail->>'phase' = 'attempt' and detail->>'url' = '{post_url}'") >= 1,
              post_url)

    sim_get_before = expect('실제 Conduit 서버 GET 아티클 조회 및 미선언 필드(readingTimeMinutes) Drift 감지', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {
        'version': 'v0.1',
        'view': 'internal',
        'interfaceId': get_art_if['id'],
        'mode': 'live',
        'baseUrl': live_base,
        'pathParams': {'slug': 'ade-e2e-verified'},
    })
    drift_before = sim_get_before['contractCheck']
    check('실서버 응답에서 설계 계약에 아직 없는 readingTimeMinutes 필드를 정확히 감지함',
          drift_before['checked'] is True and 'readingTimeMinutes' in drift_before['undeclaredFields'],
          drift_before)

    # 목록 응답(GET /api/articles): 원소 키는 item.* 계약과, 최상위 키는 최상위 계약과 견주어야 한다
    list_art_if = next((i for i in model_v1['interfaces'] if i['method'] == 'GET' and i['path'] == '/api/articles'), None)
    check('초안에 목록 인터페이스 GET /api/articles 가 있음', list_art_if is not None,
          [(i['method'], i['path']) for i in model_v1['interfaces']])
    if list_art_if:
        sim_list = expect('실제 Conduit 서버 GET /api/articles 목록 실호출', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {
            'version': 'v0.1',
            'view': 'internal',
            'interfaceId': list_art_if['id'],
            'mode': 'live',
            'baseUrl': live_base,
        })
        list_drift = sim_list.get('contractCheck') or {}
        list_undeclared = list_drift.get('undeclaredFields') or []
        item_fields = [f.get('name', '') for f in (list_art_if.get('contract') or {}).get('response', []) if f.get('name', '').startswith('item.')]
        if item_fields:
            check('목록 원소의 미선언 필드는 item.* 이름으로만 나오고 item.readingTimeMinutes 를 integer 로 추정함',
                  'item.readingTimeMinutes' in list_undeclared
                  and all(n.startswith('item.') for n in list_undeclared)
                  and (list_drift.get('undeclaredTypes') or {}).get('item.readingTimeMinutes') == 'integer',
                  list_drift)
        else:
            element_keys = {'id', 'slug', 'title', 'description', 'body', 'favoritesCount', 'readingTimeMinutes', 'createdAt'}
            check('item.* 계약이 없는 목록 응답에서는 원소 키(slug 등)를 최상위 미선언 필드로 섞지 않음',
                  not element_keys & set(list_undeclared),
                  list_drift)

    # ==========================================================================
    # Phase C2. 동작 비교(UX-27): 같은 요청을 AS-IS(기존)·TO-BE(새) 두 루프백 서버에 나란히 보내 응답끼리 견주기 ·
    #           뺄 칸 · 오류 · 모든 API(쓰기 요청은 켰을 때만) · 저장 · 요약(이름 대조 이관률과 따로) · 관문
    # ==========================================================================
    twin_asis, twin_same, twin_diff = TwinBackend('asis'), TwinBackend('same'), TwinBackend('diff')
    extra_srvs.extend([twin_asis, twin_same, twin_diff])
    asis_base, same_base, diff_base = twin_asis.start(), twin_same.start(), twin_diff.start()
    prefixed = expect('기본 경로가 있는 쓰기 요청을 중복 방지 키와 함께 실호출', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {
        **live_art, 'interfaceId': post_art_if['id'], 'baseUrl': asis_base + '/gateway/v1/', 'pathParams': {},
        'headers': {'Idempotency-Key': 'one-request', 'Cookie': 'not-sent'}, 'body': {'title': '등록'},
    })
    check('기본 경로와 API 경로를 한 번씩 붙이고 단건 쓰기에만 키 전달', bool(twin_asis.seen)
          and twin_asis.seen[-1]['path'] == '/gateway/v1/api/articles' and twin_asis.seen[-1]['key'] == 'one-request'
          and twin_asis.seen[-1]['cookie'] is None and prefixed.get('droppedHeaders') == ['cookie'], twin_asis.seen[-1:])
    CMP = '/p/conduit-ade/api/backend/equivalence'
    v1_ids = [i['id'] for i in model_v1['interfaces']]
    v1_writes = [i['id'] for i in model_v1['interfaces'] if i['method'].upper() in ('POST', 'PUT', 'PATCH', 'DELETE')]
    cmp_one = {'version': 'v0.1', 'view': 'internal', 'interfaceId': get_art_if['id'], 'asIsUrl': asis_base, 'pathParams': {'slug': 'matrix-api-xray-guide'},
               'headers': {'authorization': 'Token twin-demo', 'cookie': 'JSESSIONID=never-sent'}}
    compare_audit = lambda where='': (lambda got: None if got is None else int(got or 0))(
        sql(f"select count(*) from audit_log where action = 'design.backend_compare'{(' and ' + where) if where else ''}"))
    cmp_attempts_0 = compare_audit("detail->>'phase' = 'attempt'")

    eq_same = expect('동작 비교: 같은 응답을 주는 새 시스템과 나란히 비교', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': same_base})
    r_same = (eq_same.get('results') or [{}])[0] if isinstance(eq_same, dict) else {}
    check('같은 요청을 두 서버에 똑같이 보냄(메서드·경로·Authorization) · 쿠키는 넘기지 않고 버렸다고 알림',
          bool(twin_asis.seen) and twin_asis.seen[-1] == twin_same.seen[-1] and twin_asis.seen[-1]['auth'] == 'Token twin-demo'
          and twin_asis.seen[-1]['cookie'] is None and twin_asis.seen[-1]['path'] == '/api/articles/matrix-api-xray-guide'
          and 'cookie' in (eq_same.get('droppedHeaders') or []),
          {'asis': twin_asis.seen[-1:], 'same': twin_same.seen[-1:], 'dropped': eq_same.get('droppedHeaders')})
    check('시각(createdAt)만 다른 응답은 같음 · 값을 견주지 않은 칸으로 알리고 다른 점 요약은 빈 글 · 두 응답 본문과 보낸 머리글 이름(값 없이)을 돌려줌',
          r_same.get('verdict') == 'same' and 'article.createdAt' in (r_same.get('ignored') or []) and r_same.get('diffSummary') == ''
          and (((r_same.get('asIs') or {}).get('body') or {}).get('article') or {}).get('createdAt') == '2026-11-28T09:00:00Z'
          and (((r_same.get('toBe') or {}).get('body') or {}).get('article') or {}).get('createdAt') == '2026-12-01T10:00:00Z'
          and (r_same.get('request') or {}).get('headers') == ['authorization'] and 'twin-demo' not in json.dumps(r_same.get('request'))
          and 'createdAt' in (eq_same.get('ignoreFields') or []),
          r_same)

    eq_diff = expect('동작 비교: 다른 응답을 주는 새 시스템과 나란히 비교', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': diff_base})
    r_diff = (eq_diff.get('results') or [{}])[0] if isinstance(eq_diff, dict) else {}
    diff_kinds = {(d.get('kind'), d.get('path')) for d in r_diff.get('differences') or []}
    check('다른 응답은 다름 · 값(article.title)·새 시스템에 없는 칸(favoritesCount)·새 시스템에만 있는 칸(tagList)을 자리와 함께 알리고, 요약 줄에는 값을 넣지 않음',
          r_diff.get('verdict') == 'different'
          and {('value', 'article.title'), ('missing', 'article.favoritesCount'), ('extra', 'article.tagList')} <= diff_kinds
          and 'article.title' in r_diff.get('diffSummary', '') and '설계 가이드' not in r_diff.get('diffSummary', '') and '안내서' not in r_diff.get('diffSummary', ''),
          r_diff)
    eq_ign = expect('뺄 칸을 바꿔 견줌(title 값은 견주지 않고 시각은 견줌)', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': diff_base, 'ignoreFields': ['title']})
    r_ign = (eq_ign.get('results') or [{}])[0] if isinstance(eq_ign, dict) else {}
    ign_kinds = {(d.get('kind'), d.get('path')) for d in r_ign.get('differences') or []}
    check('뺄 칸을 바꾸면 그 칸(title)의 값은 견주지 않고 기본 칸(createdAt)은 다시 견주며, 있는지의 차이는 그대로 셈',
          ('value', 'article.title') not in ign_kinds and 'article.title' in (r_ign.get('ignored') or []) and ('value', 'article.createdAt') in ign_kinds
          and ('missing', 'article.favoritesCount') in ign_kinds and r_ign.get('ignoreFields') == ['title'],
          r_ign)

    # 글이 아닌 응답과 느린 응답(2차 점검): 파일 내려받기·NUL 이 든 글도 저장이 실패하지 않고(PostgreSQL 은 NUL 을 받지 못한다),
    # 파일은 바이트끼리 견주며, 5초 안에 응답하지 않은 쪽은 연결 실패가 아니라 시간 초과로 알린다
    first_result = lambda got: ((got.get('results') or [{}])[0] if isinstance(got, dict) else {})
    r_bin = first_result(expect('파일 내려받기(이진) 응답도 나란히 비교해 저장(200)', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': same_base, 'pathParams': {'slug': 'binary-file'}}))
    check('이진 응답은 바이트끼리 견주고(깨진 바이트 하나만 달라도 다름) 화면에는 글 대신 크기만 보임',
          r_bin.get('verdict') == 'different' and '본문 다름: 이진 ' in r_bin.get('diffSummary', '')
          and str((r_bin.get('asIs') or {}).get('text') or '').startswith('(이진 본문 ') and (r_bin.get('asIs') or {}).get('body') is None,
          r_bin)
    r_nul = first_result(expect('글에 NUL(\\u0000)이 든 JSON 응답도 나란히 비교해 저장(200)', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': same_base, 'pathParams': {'slug': 'nul-text'}}))
    check('NUL 이 든 같은 응답은 같음', r_nul.get('verdict') == 'same', r_nul)
    r_slow = first_result(expect('새 시스템이 5초 안에 응답하지 않아도 비교 요청은 200', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': same_base, 'pathParams': {'slug': 'slow-one'}}))
    check("5초 안에 응답하지 않은 쪽은 '응답 시간 초과'로 알리고(연결 실패 아님) 다시 견주거나 조회 범위를 줄이라고 안내",
          r_slow.get('verdict') == 'error' and r_slow.get('diffSummary') == 'TO-BE 응답 시간 초과'
          and any('5초까지 기다립니다' in n for n in r_slow.get('notes') or []) and not any('떠 있는지' in n for n in r_slow.get('notes') or [])
          and (r_slow.get('asIs') or {}).get('status') == 200,
          r_slow)

    # 모든 API: 계약의 예시 요청을 쓰고, 쓰기 요청(POST 등)은 켰을 때만 보낸다
    seen_a, seen_s = len(twin_asis.seen), len(twin_same.seen)
    eq_all = expect('이 버전의 모든 API 를 계약의 예시 요청으로 비교(쓰기 요청은 보내지 않음)', 'dev', 'POST', CMP, 200,
                    {'version': 'v0.1', 'view': 'internal', 'all': True, 'asIsUrl': asis_base, 'toBeUrl': same_base, 'headers': {'authorization': 'Token twin-demo'}})
    res_all = (eq_all.get('results') or []) if isinstance(eq_all, dict) else []
    got_a, got_s = twin_asis.seen[seen_a:], twin_same.seen[seen_s:]
    check('모든 API 비교는 설계의 API 마다 결과를 내고, 쓰기 요청은 보내지 않고 건너뛰었다고 알림(두 서버 모두 쓰기 요청을 받지 않음)',
          [x.get('interfaceId') for x in res_all] == v1_ids and bool(v1_writes)
          and all(x.get('verdict') == 'skipped' and '쓰기 요청' in x.get('diffSummary', '') for x in res_all if x.get('interfaceId') in v1_writes)
          and all(x.get('verdict') == 'same' for x in res_all if x.get('interfaceId') not in v1_writes)
          and len(got_a) == len(got_s) == len(v1_ids) - len(v1_writes) and all(x['method'] == 'GET' for x in got_a + got_s) and got_a == got_s,
          {'results': [(x.get('interfaceId'), x.get('verdict')) for x in res_all], 'writes': v1_writes, 'sent': len(got_a)})
    sum_all = eq_all.get('summary') or {} if isinstance(eq_all, dict) else {}
    check('모든 API 비교 뒤 요약: 전체는 그 버전 설계의 API 수, API 마다 가장 최근 결과로 셈(건너뛴 쓰기 요청은 아직 견주지 않은 API)',
          sum_all.get('version') == 'v0.1' and sum_all.get('total') == len(v1_ids) and sum_all.get('same') == len(v1_ids) - len(v1_writes)
          and sum_all.get('different') == 0 and sum_all.get('errors') == 0,
          sum_all)
    seen_a, seen_s = len(twin_asis.seen), len(twin_same.seen)
    eq_w = expect('쓰기 요청도 보내기를 켜면 POST 도 두 서버에 보냄', 'dev', 'POST', CMP, 200,
                  {'version': 'v0.1', 'view': 'internal', 'all': True, 'includeWrites': True, 'asIsUrl': asis_base, 'toBeUrl': same_base,
                   'headers': {'Idempotency-Key': 'never-reuse'}})
    posts_a = [x for x in twin_asis.seen[seen_a:] if x['method'] != 'GET']
    posts_s = [x for x in twin_same.seen[seen_s:] if x['method'] != 'GET']
    check('여러 API 에 한 중복 방지 키를 재사용하지 않음', eq_w.get('droppedHeaders') == ['idempotency-key']
          and all(x['key'] is None for x in posts_a + posts_s), eq_w.get('droppedHeaders'))
    check('쓰기 요청도 보내기를 켜면 쓰기 API 도 계약의 예시 요청(본문 포함)으로 두 서버에 같게 보내 견줌',
          len(posts_a) == len(v1_writes) and posts_a == posts_s and any(x['body'] for x in posts_a)
          and all(x.get('verdict') == 'same' for x in (eq_w.get('results') or [])),
          {'posts': posts_a, 'results': [(x.get('interfaceId'), x.get('verdict'), x.get('diffSummary')) for x in (eq_w.get('results') or [])]})

    # 비밀값(2차 점검): 견주기는 실제 값으로 하되, 돌려주는 결과와 저장한 결과에는 로그인 응답의 토큰·보낸 본문의 비밀번호류 값을 남기지 않는다
    def secret_values(v, inside=False):
        if isinstance(v, dict):
            return [x for k, c in v.items() for x in secret_values(c, inside or any(p in re.sub(r'[^0-9a-z]', '', k.lower()) for p in ('password', 'token', 'secret')))]
        if isinstance(v, list):
            return [x for c in v for x in secret_values(c, inside)]
        return [str(v)] if inside and isinstance(v, str) and len(v) >= 6 else []
    w_text = json.dumps(eq_w, ensure_ascii=False)
    login_sent = any(urllib.parse.urlparse(x['path']).path.rstrip('/') == '/api/users/login' for x in posts_a)
    sent_secrets = [v for x in posts_a for v in secret_values(x['body'])]
    stored_text = sql("select coalesce(string_agg(e.detail::text, ' '), '') from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade'") or ''
    check('비밀번호·토큰류 칸은 견주되, 돌려준 결과와 저장한 결과에는 값을 남기지 않고 가렸다고 적음(로그인 응답의 토큰, 보낸 본문의 비밀번호)',
          login_sent and 'jwt.demo.token' not in w_text and 'jwt.demo.token' not in stored_text and '(비밀값 · 저장하지 않음)' in w_text
          and all(v not in w_text and v not in stored_text for v in sent_secrets),
          {'login': login_sent, 'secrets': sent_secrets, 'masked': '(비밀값 · 저장하지 않음)' in w_text, 'token': 'jwt.demo.token' in w_text})

    saved = expect('저장된 동작 비교 결과(v0.1, API 마다 가장 최근)', 'dev', 'GET', f'{CMP}?version=v0.1&view=internal', 200)
    saved_by = {r.get('interfaceId'): r for r in (saved.get('results') or [])} if isinstance(saved, dict) else {}
    saved_art = saved_by.get(get_art_if['id']) or {}
    check('저장된 결과는 다시 들어와도 보임: API 마다 가장 최근 결과(두 주소·두 응답·차이 목록·누가·언제), 설계 차례로',
          list(saved_by) == v1_ids and saved_art.get('verdict') == 'same' and saved_art.get('asIsUrl') == asis_base and saved_art.get('toBeUrl') == same_base
          and (((saved_art.get('asIs') or {}).get('body') or {}).get('article') or {}).get('slug') == 'matrix-api-xray-guide'
          and saved_art.get('checkedBy') == '시험 개발자' and bool(saved_art.get('checkedAt')),
          {k: saved_art.get(k) for k in ('verdict', 'asIsUrl', 'toBeUrl', 'checkedBy', 'checkedAt')})

    # 요약에는 다름·오류가 따로 세진다: 목록 API 는 다른 새 시스템(건수 이름 표기), 관리자 목록은 상태가 다름, 글 API 는 새 시스템이 떠 있지 않음
    list_if = next((i for i in model_v1['interfaces'] if i['method'] == 'GET' and i['path'].rstrip('/') == '/api/articles'), None)
    admin_if = next((i for i in model_v1['interfaces'] if i['method'] == 'GET' and i['path'].rstrip('/') == '/api/admin/articles'), None)
    check('동작 비교 재료: v0.1 에 목록·관리자 목록 API 가 있음', list_if is not None and admin_if is not None, v1_ids)
    if list_if and admin_if:
        eq_list = expect('목록 API 를 다른 새 시스템과 비교', 'dev', 'POST', CMP, 200, {**cmp_one, 'interfaceId': list_if['id'], 'pathParams': {}, 'toBeUrl': diff_base})
        r_list = (eq_list.get('results') or [{}])[0] if isinstance(eq_list, dict) else {}
        name_pair = next((d for d in r_list.get('differences') or [] if d.get('kind') == 'name'), {})
        check('표기만 다른 칸 이름(articlesCount ↔ articles_count)은 이름 다름으로 짝지어 알리고(없는 칸·더한 칸으로 따로 세지 않음), 목록 원소의 차이는 articles[0].title 자리로',
              r_list.get('verdict') == 'different' and name_pair.get('path') == 'articlesCount' and name_pair.get('toBe') == 'articles_count'
              and not any(d.get('kind') == 'extra' and d.get('path') == 'articles_count' for d in r_list.get('differences') or [])
              and any(d.get('kind') == 'value' and d.get('path') == 'articles[0].title' for d in r_list.get('differences') or [])
              and 'articles[].title' in r_list.get('diffSummary', ''),
              r_list)
        eq_admin = expect('관리자 목록 API 를 다른 새 시스템과 비교', 'dev', 'POST', CMP, 200, {**cmp_one, 'interfaceId': admin_if['id'], 'pathParams': {}, 'toBeUrl': diff_base})
        r_admin = (eq_admin.get('results') or [{}])[0] if isinstance(eq_admin, dict) else {}
        check('상태가 다르면(200 ↔ 403) 다름으로 알리고 요약 줄 맨 앞에 상태를 적음',
              r_admin.get('verdict') == 'different' and r_admin.get('diffSummary', '').startswith('상태 200 ↔ 403')
              and (r_admin.get('asIs') or {}).get('status') == 200 and (r_admin.get('toBe') or {}).get('status') == 403,
              r_admin)
    # 성공 경로 미확인(F-2): 세션 로그인 레거시처럼 두 시스템이 똑같이 로그인 화면으로 보낸 302 와 두 시스템의 같은 오류(404)는 같음이지만,
    # 업무 응답을 견준 것이 아니므로 요약 줄이 '성공 경로 미확인'으로 시작한다(데스크톱 카드·웹이 같음과 나눠 세고 통과율에 넣지 않는다)
    r_login = first_result(expect('두 시스템이 모두 로그인 화면으로 보내는(302) 요청을 나란히 비교', 'dev', 'POST', CMP, 200,
                                  {**cmp_one, 'toBeUrl': same_base, 'queryParams': {'feedev_case': 'login'}}))
    check("두 시스템이 똑같이 로그인으로 보낸 302 는 같음이되 요약 줄이 '성공 경로 미확인(HTTP 302 · 로그인 페이지로 보냄 …)'이고, 이 컴퓨터 주소·쿼리는 싣지 않으며, 메모로 Authorization 으로 다시 견주라고 알림",
          r_login.get('verdict') == 'same' and r_login.get('diffSummary', '').startswith('성공 경로 미확인(HTTP 302 · 로그인 페이지로 보냄 · 인증 필요(Location: /login))')
          and '127.0.0.1' not in r_login.get('diffSummary', '') and 'next=' not in r_login.get('diffSummary', '')
          and any('성공 경로를 확인한 것은 아닙니다' in n and 'Authorization' in n for n in r_login.get('notes') or []),
          r_login)
    r_404 = first_result(expect('두 시스템이 모두 404 를 주는 요청을 나란히 비교', 'dev', 'POST', CMP, 200, {**cmp_one, 'toBeUrl': same_base, 'pathParams': {'slug': 'missing-one'}}))
    check("두 시스템의 같은 오류(404)도 같음이되 요약 줄이 '성공 경로 미확인(HTTP 404 · …)'",
          r_404.get('verdict') == 'same' and r_404.get('diffSummary', '').startswith('성공 경로 미확인(HTTP 404'), r_404)
    # 쿼리로 받는 비밀값(server-sec-4): 레거시가 토큰을 쿼리로 받으면(?access_token=…) 보낼 때는 실제 값을 보내되, 돌려주고 저장하는 보낸 주소와
    # 연결 실패 글(reqwest 의 ' for url (…)')에는 값을 남기지 않는다
    SECRET_Q = 'SEKRIT-TOKEN-123'
    idle_port = free_port()
    seen_secret_a = len(twin_asis.seen)
    eq_err = expect('새 시스템이 떠 있지 않아도 비교 요청은 200 · 결과는 오류로 저장', 'dev', 'POST', CMP, 200,
                    {**cmp_one, 'toBeUrl': f'http://127.0.0.1:{idle_port}', 'queryParams': {'access_token': SECRET_Q}})
    r_err = (eq_err.get('results') or [{}])[0] if isinstance(eq_err, dict) else {}
    check('한쪽이 응답하지 않으면 오류 · 까닭(TO-BE 연결 실패)과 두 주소를 확인하라는 안내',
          r_err.get('verdict') == 'error' and r_err.get('diffSummary') == 'TO-BE 연결 실패' and bool((r_err.get('toBe') or {}).get('error'))
          and (r_err.get('asIs') or {}).get('status') == 200 and any('주소·포트' in n for n in r_err.get('notes') or []),
          r_err)
    sent_secret = [x['path'] for x in twin_asis.seen[seen_secret_a:]]
    check('쿼리로 보낸 비밀값(access_token)은 실제 값으로 보내되, 돌려준 보낸 주소(url·request.url)·실패 글(toBe.error·메모)에는 남기지 않고 가렸다고 적음',
          any(p.endswith(f'access_token={SECRET_Q}') for p in sent_secret) and SECRET_Q not in json.dumps(eq_err, ensure_ascii=False)
          and r_err.get('url', '').endswith('access_token=(비밀값 · 저장하지 않음)') and (r_err.get('request') or {}).get('url') == r_err.get('url')
          and 'for url' not in str((r_err.get('toBe') or {}).get('error')),
          {'sent': sent_secret, 'url': r_err.get('url'), 'error': (r_err.get('toBe') or {}).get('error')})
    # 한 API 실호출의 감사 기록도 보낸 주소의 비밀값을 가린다(응답은 보낸 사람에게만 실제 주소로 간다)
    live_secret = expect('쿼리에 토큰을 넣은 실호출(감사 기록 시험)', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {**live_art, 'queryParams': {'access_token': SECRET_Q}})
    # 응답의 보여 주는 경로(shownPath)는 [결과 복사](코멘트·이슈에 붙여 넣는 글)가 쓴다: 비밀값을 가리고 이 컴퓨터 주소가 없다. 보낸 주소(url)에는 실제 값
    mock_secret = expect('쿼리에 토큰을 넣은 계약 예시 실행', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {**live_art, 'mode': 'mock', 'queryParams': {'access_token': SECRET_Q}})
    shown_paths = [str((x or {}).get('shownPath', '')) if isinstance(x, dict) else '' for x in (live_secret, mock_secret)]
    check("실호출·계약 예시 실행의 응답은 [결과 복사]용 보낸 경로(shownPath)를 함께 주고, 그 경로는 쿼리의 비밀값을 가리며 이 컴퓨터 주소가 없음(보낸 주소 url 에는 실제 값)",
          all(p.endswith('access_token=(비밀값 · 저장하지 않음)') and SECRET_Q not in p and '127.0.0.1' not in p and p.startswith('/') for p in shown_paths)
          and isinstance(live_secret, dict) and str(live_secret.get('url', '')).endswith(f'access_token={SECRET_Q}'),
          {'shown': shown_paths, 'url': (live_secret or {}).get('url') if isinstance(live_secret, dict) else live_secret})
    eq_sum = expect('동작 비교 요약(개요·구현 화면이 부름)', 'dev', 'GET', '/api/projects/conduit-ade/equivalence', 200)
    sum_items = {it.get('interfaceId'): it for it in (eq_sum.get('items') or [])} if isinstance(eq_sum, dict) else {}
    item_keys = {'interfaceId', 'method', 'path', 'verdict', 'asIsStatus', 'toBeStatus', 'diffSummary', 'checkedAt'}
    check('요약은 가장 최근 버전·API 마다 가장 최근 결과로 같음·다름·오류를 따로 세고(전체는 설계의 API 수), 주소·응답 본문은 싣지 않음',
          eq_sum.get('version') == 'v0.1' and eq_sum.get('total') == len(v1_ids) and eq_sum.get('different') == 2 and eq_sum.get('errors') == 1
          and eq_sum.get('same') == len(v1_ids) - 3 and sum_items.get(get_art_if['id'], {}).get('verdict') == 'error'
          and sum_items.get((list_if or {}).get('id'), {}).get('verdict') == 'different' and bool(sum_items.get((list_if or {}).get('id'), {}).get('diffSummary'))
          and all(set(it) == item_keys for it in sum_items.values()) and '127.0.0.1' not in json.dumps(eq_sum) and '설계 가이드' not in json.dumps(eq_sum, ensure_ascii=False)
          and bool(eq_sum.get('lastCheckedAt')),
          eq_sum)

    # 관문: 실호출과 같다(설계 작업 권한, 루프백 주소만, 서버 자신의 포트·같은 주소는 막음, 프록시 뒤면 막음). 회의용 보기에서는 하지 않는다
    cmp_rejected_0 = compare_audit("detail->>'rejected' = 'true'")
    expect('고객은 동작 비교를 할 수 없음(403)', 'cust', 'POST', CMP, 403, {**cmp_one, 'toBeUrl': same_base})
    expect('고객은 동작 비교 요약을 볼 수 없음(403)', 'cust', 'GET', '/api/projects/conduit-ade/equivalence', 403)
    expect('고객은 저장된 비교 결과를 볼 수 없음(403)', 'cust', 'GET', f'{CMP}?version=v0.1&view=external', 403)
    expect('회의용 보기에서는 저장된 비교 결과(주소·본문)를 주지 않음(400)', 'dev', 'GET', f'{CMP}?version=v0.1&view=external', 400)
    expect('회의용 보기에서는 동작 비교를 하지 않음(400)', 'dev', 'POST', CMP, 400, {**cmp_one, 'view': 'external', 'toBeUrl': same_base})
    expect('외부 주소로는 동작 비교를 보내지 않음(400)', 'dev', 'POST', CMP, 400, {**cmp_one, 'toBeUrl': 'https://api.realworld.io'})
    expect('FEEDEV 자신의 포트로는 동작 비교를 보내지 않음(400)', 'dev', 'POST', CMP, 400, {**cmp_one, 'toBeUrl': SERVER_URL})
    same_addr = expect('AS-IS·TO-BE 주소가 같으면 400', 'dev', 'POST', CMP, 400, {**cmp_one, 'toBeUrl': asis_base.replace('127.0.0.1', 'localhost')})
    check('같은 주소를 막은 까닭은 새 시스템 주소를 따로 적으라고 알림', 'TO-BE' in str((same_addr or {}).get('error', '')), same_addr)
    expect('프록시 머리글이 붙은 동작 비교는 403', 'dev', 'POST', CMP, 403, {**cmp_one, 'toBeUrl': same_base}, headers={'X-Forwarded-For': '203.0.113.7'})
    expect('프록시 머리글이 붙으면 저장된 결과도 주지 않음(403)', 'dev', 'GET', f'{CMP}?version=v0.1&view=internal', 403, headers={'X-Forwarded-For': '203.0.113.7'})
    if DB_NAME:
        # 한 API 비교 9건(같음·다름·뺄 칸·오류·이진·NUL·느림·로그인 302·같은 404)과 모든 API 비교 2건, 그리고 목록·관리자 목록 2건
        sent_compares = 11 + (2 if list_if and admin_if else 0)
        check('보낸 동작 비교는 시도·결과(같음·다름·오류 건수)가 감사 기록에 남고, 막은 시도 5건(고객·외부 주소·자기 포트·같은 주소·프록시)도 까닭과 함께 남음',
              compare_audit("detail->>'phase' = 'attempt'") == cmp_attempts_0 + sent_compares
              and compare_audit("detail->>'phase' = 'result' and detail ? 'same' and detail ? 'errors'") >= sent_compares
              and compare_audit("detail->>'rejected' = 'true'") == cmp_rejected_0 + 5
              and compare_audit("detail->>'rejected' = 'true' and coalesce(detail->>'reason', '') <> ''") == compare_audit("detail->>'rejected' = 'true'"),
              {'attempts': (cmp_attempts_0, compare_audit("detail->>'phase' = 'attempt'")), 'rejected': (cmp_rejected_0, compare_audit("detail->>'rejected' = 'true'"))})
        check('동작 비교 결과는 표(equivalence_checks)에 저장되고 버전·API 마다 최근 5건만 남음',
              int(sql(f"select count(*) from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade' and e.interface_id = '{get_art_if['id']}' and e.version = 'v0.1'") or 0) == 5,
              sql(f"select count(*) from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade' and e.interface_id = '{get_art_if['id']}'"))
        check('쿼리로 보낸 비밀값은 저장한 동작 비교 결과(equivalence_checks.detail·요약 줄)와 감사 기록(동작 비교·실호출)에 남지 않음',
              sql(f"select count(*) from equivalence_checks where detail::text like '%{SECRET_Q}%' or diff_summary like '%{SECRET_Q}%'") == '0'
              and sql(f"select count(*) from audit_log where detail::text like '%{SECRET_Q}%'") == '0'
              and int(sql("select count(*) from audit_log where action = 'design.backend_live_call' and detail->>'url' like '%access_token=(비밀값%'") or 0) >= 1,
              {'stored': sql(f"select count(*) from equivalence_checks where detail::text like '%{SECRET_Q}%'"), 'audit': sql(f"select count(*) from audit_log where detail::text like '%{SECRET_Q}%'")})
    saved_secret = expect('저장된 비교 결과 다시 받기(비밀값 확인)', 'dev', 'GET', f'{CMP}?version=v0.1&view=internal', 200)
    check('저장된 비교 결과를 다시 받아도 쿼리로 보낸 비밀값이 없음', SECRET_Q not in json.dumps(saved_secret, ensure_ascii=False), 'SECRET in saved results')

    # 비교 기록 지우기(F-3, K5): 저장된 결과를 받는 길과 같은 관문·권한(설계 작업 권한·실호출 관문·내부용 보기). 한 API 의 기록만, 또는 그 버전 모두를 지우고
    # 지운 수를 {'deleted': n} 으로 돌려준다. 여기서는 한 API 를 지우고 다시 견준다(뒤 화면 시험의 요약이 모든 API 를 센다). 버전 모두 지우기는 화면 시험이 [비교 기록 지우기]로 한다
    busy_ids = {get_art_if['id'], (list_if or {}).get('id'), (admin_if or {}).get('id')}
    del_if = next((i for i in model_v1['interfaces'] if i['method'].upper() == 'GET' and i['id'] not in busy_ids and i['id'] in saved_by), None)
    check('비교 기록 지우기 재료: v0.1 에 저장된 결과가 있는 다른 GET API 가 있음', del_if is not None, v1_ids)
    if del_if:
        DEL_ONE = f"{CMP}?version=v0.1&view=internal&interface={urllib.parse.quote(del_if['id'])}"
        expect('고객은 비교 기록을 지울 수 없음(403)', 'cust', 'DELETE', DEL_ONE, 403)
        expect('회의용 보기에서는 비교 기록을 지우지 않음(400)', 'dev', 'DELETE', DEL_ONE.replace('view=internal', 'view=external'), 400)
        expect('프록시 머리글이 붙으면 비교 기록을 지우지 않음(403)', 'dev', 'DELETE', DEL_ONE, 403, headers={'X-Forwarded-For': '203.0.113.7'})
        expect('지울 버전을 적지 않으면 지우지 않음(400)', 'dev', 'DELETE', f'{CMP}?view=internal', 400)
        rows_before = int(sql(f"select count(*) from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade' and e.version = 'v0.1' and e.interface_id = '{del_if['id']}'") or 0) if DB_NAME else None
        others_before = sql(f"select count(*) from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade' and e.interface_id <> '{del_if['id']}'") if DB_NAME else None
        gone = expect(f"한 API({del_if['method']} {del_if['path']})의 비교 기록 지우기", 'dev', 'DELETE', DEL_ONE, 200)
        after_del = expect('지운 뒤 저장된 결과', 'dev', 'GET', f'{CMP}?version=v0.1&view=internal', 200)
        after_ids = [r.get('interfaceId') for r in (after_del or {}).get('results') or []] if isinstance(after_del, dict) else []
        after_items = [it.get('interfaceId') for it in ((after_del or {}).get('summary') or {}).get('items') or []] if isinstance(after_del, dict) else []
        check("한 API 의 기록만 지우고 지운 수를 {'deleted': n} 으로 돌려줌: 그 API 는 저장된 결과·요약에서 빠지고(전체 API 수는 그대로) 다른 API 의 기록은 그대로",
              isinstance(gone, dict) and set(gone) == {'deleted'} and gone['deleted'] >= 1 and (rows_before is None or gone['deleted'] == rows_before)
              and del_if['id'] not in after_ids and del_if['id'] not in after_items and get_art_if['id'] in after_ids
              and ((after_del or {}).get('summary') or {}).get('total') == len(v1_ids)
              and (others_before is None or sql(f"select count(*) from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade' and e.interface_id <> '{del_if['id']}'") == others_before),
              {'deleted': gone, 'rows': rows_before, 'ids': after_ids})
        again = expect('이미 지운 기록을 다시 지우면 0건(200)', 'dev', 'DELETE', DEL_ONE, 200)
        check('다시 지우면 지운 수 0', isinstance(again, dict) and again.get('deleted') == 0, again)
        if DB_NAME:
            check('비교 기록을 지운 일이 감사 기록에 남음(버전·API·지운 수)',
                  compare_audit(f"detail->>'phase' = 'delete' and detail->>'version' = 'v0.1' and detail->>'interface' = '{del_if['id']}'") == 2
                  and compare_audit(f"detail->>'phase' = 'delete' and detail->>'interface' = '{del_if['id']}' and (detail->>'deleted')::int = {rows_before}") == 1,
                  compare_audit("detail->>'phase' = 'delete'"))
        # 지운 API 를 다시 견주면 다시 저장된다(뒤 시험의 요약이 모든 API 를 센다)
        redo = first_result(expect('지운 API 를 다시 나란히 비교', 'dev', 'POST', CMP, 200, {**cmp_one, 'interfaceId': del_if['id'], 'pathParams': {}, 'toBeUrl': same_base}))
        check('지운 API 를 다시 견주면 그 결과가 다시 저장됨', redo.get('verdict') in ('same', 'different', 'error'), redo)

    # ==========================================================================
    # Phase D. API · 필드 · 엔티티 코멘트 → 계약 편집 → PostgreSQL 실행 → v0.2 검증
    # ==========================================================================
    sess = expect('v0.1 백엔드 API 검토 세션 생성', 'admin', 'POST', '/p/conduit-ade/api/sessions', 201, {
        'versionId': 'v0.1',
        'title': '백엔드 API 스키마 협의 1차',
        'date': '2026-11-28',
        'attendees': '프론트엔드팀, 백엔드팀, 고객 PM',
        'owner': '시험 관리자',
    })
    sid = sess['id']
    target_screen_id = model_v1['screens'][0]['id']

    c_if = expect('인터페이스(interface) 코멘트 등록', 'cust', 'POST', f'/p/conduit-ade/api/sessions/{sid}/comments', 201, {
        'target': {
            'type': 'interface',
            'id': get_art_if['id'],
            'label': f"{get_art_if['method']} {get_art_if['path']}",
            'context': f'화면 {target_screen_id}',
            'screen': target_screen_id,
            'state': 'normal',
        },
        'kind': '합의',
        'speaker': '고객',
        'text': '아티클 조회 응답에 예상 읽기 시간(readingTimeMinutes) 숫자를 함께 내려주기로 합의함',
    })
    c_field = expect('API 필드(api-field) 단위 핀포인트 코멘트 등록', 'dev', 'POST', f'/p/conduit-ade/api/sessions/{sid}/comments', 201, {
        'target': {
            'type': 'api-field',
            'id': f"{get_art_if['id']}:response.readingTimeMinutes",
            'label': f"{get_art_if['method']} {get_art_if['path']} · response.readingTimeMinutes",
            'context': '타입 integer · 분 단위 읽기 시간',
            'screen': target_screen_id,
            'state': 'normal',
        },
        'kind': '합의',
        'speaker': '우리',
        'text': '200단어당 1분 기준으로 최소 1 이상의 정수로 응답 스키마에 명시함',
    })
    c_ent = expect('데이터 모델 컬럼(entity) 내부 코멘트 등록', 'dev', 'POST', f'/p/conduit-ade/api/sessions/{sid}/comments', 201, {
        'target': {
            'type': 'entity',
            'id': f"{art_ent['id']}.reading_time_minutes",
            'label': f"{art_ent['table']}.reading_time_minutes",
            'context': '컬럼 타입 integer',
            'screen': target_screen_id,
            'state': '',
        },
        'kind': '의견',
        'speaker': '우리',
        'internal': True,
        'text': 'articles 테이블에 reading_time_minutes 정수 컬럼을 추가해 조회 시 재계산 비용 제거',
    })

    expect('세션 확정 및 공유', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{sid}/share', 200, {})
    inbox_list = expect('확정된 피드백 인박스 조회', 'dev', 'GET', '/api/projects/conduit-ade/inbox', 200)
    inbox_md = next(item['markdown'] for item in inbox_list if item['sessionId'] == sid)
    check('인박스 마크다운에 인터페이스 · API 항목 · 데이터 모델 구분이 구조화되어 기록됨',
          '인터페이스' in inbox_md and 'API 항목' in inbox_md and '데이터 모델' in inbox_md and 'readingTimeMinutes' in inbox_md,
          inbox_md)

    # 내부 표기 누출 시 422 차단 + 원자적 복원 검증
    expect('내부 금지 표기(Claude) 포함 계약 편집은 422로 차단되고 원본이 보존됨', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 422, {
        'op': 'upsert_field',
        'interfaceId': get_art_if['id'],
        'section': 'response',
        'payload': {'name': 'badField', 'type': 'string', 'required': False, 'desc': 'Claude 가 임의로 넣은 설명'},
    })
    chk_after_reject = expect('차단 직후 작업본 정합성이 그대로 유지됨', 'dev', 'POST', '/api/projects/conduit-ade/design/check', 200, {})
    check('원자적 롤백 후 정합성 100% 유지', chk_after_reject['passed'] is True, chk_after_reject)

    # 서식 보존: 아래 두 번의 계약 편집(응답 필드 · 컬럼) 전후로 원본 글을 견준다
    conduit_model_path = os.path.join(proj_dir, 'design', 'model.json')
    conduit_text_before = read_text(conduit_model_path)

    # 정상 계약 편집: 코멘트 근거(basis)와 함께 readingTimeMinutes 응답 필드(단건 + 목록 item.) 및 DB 컬럼 반영!
    patched_f = expect('코멘트 근거(basis)로 readingTimeMinutes 응답 필드를 작업본 계약에 반영', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 200, {
        'op': 'upsert_field',
        'interfaceId': get_art_if['id'],
        'section': 'response',
        'payload': {
            'name': 'item.readingTimeMinutes' if 'items' in [f['name'] for f in get_art_if.get('contract', {}).get('response', [])] else 'readingTimeMinutes',
            'type': 'integer',
            'required': True,
            'desc': '예상 읽기 소요 시간(분)',
        },
        # 근거의 이름(label)은 서버가 세션 기록으로 만든다. 보낸 글(코멘트 본문 등)은 쓰지 않는다
        'basis': {'session': sid, 'comment': c_field['id'], 'label': '클라이언트가 보낸 이름(쓰이지 않아야 함)'},
    })
    check('응답 필드 반영 후 정합성 통과 및 OpenAPI 3.1 즉시 갱신',
          patched_f['passed'] is True and 'readingTimeMinutes' in json.dumps(patched_f['openapiJson']),
          patched_f['action'])
    work_iface = next(i for i in json.loads(read_text(os.path.join(proj_dir, 'design', 'model.json')))['interfaces'] if i['id'] == get_art_if['id'])
    check('근거(basis)는 세션 기록으로 서버가 정함: 이름은 <세션 이름>(<일자>) 발언자 의견',
          work_iface.get('basis') == {'session': sid, 'comment': c_field['id'], 'label': '백엔드 API 스키마 협의 1차(2026-11-28) 우리 의견'},
          work_iface.get('basis'))
    expect('내부 메모 코멘트를 근거로 한 계약 편집은 400(근거는 회의용 보기·고객 원본에 나옴)', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 400, {
        'op': 'upsert_column', 'entityId': art_ent['id'],
        'payload': {'name': 'reading_time_minutes', 'type': 'integer', 'nullable': False, 'desc': '예상 읽기 소요 시간(분)'},
        'basis': {'session': sid, 'comment': c_ent['id']},
    })
    expect('세션 기록에 없는 근거는 400', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 400, {
        'op': 'upsert_column', 'entityId': art_ent['id'],
        'payload': {'name': 'reading_time_minutes', 'type': 'integer', 'nullable': False, 'desc': '예상 읽기 소요 시간(분)'},
        'basis': {'session': 'S-29991231-99', 'comment': 'C-999'},
    })
    # 근거는 확정본에서만(UX-17): 확정 전(진행 중) 세션의 코멘트와 공유에서 뺀 코멘트는 400. 처리 결과 쓰기와 같은 규칙
    neg_sess = expect('근거 규칙 시험용 세션 생성(v0.1)', 'admin', 'POST', '/p/conduit-ade/api/sessions', 201, {
        'versionId': 'v0.1', 'title': '근거 규칙 확인', 'date': '2026-11-28', 'owner': '시험 관리자',
    })
    neg_target = {'type': 'interface', 'id': get_art_if['id'], 'label': f"{get_art_if['method']} {get_art_if['path']}", 'screen': '', 'state': ''}
    neg_keep = expect('확정 전 세션에 코멘트 등록', 'cust', 'POST', f"/p/conduit-ade/api/sessions/{neg_sess['id']}/comments", 201,
                      {'target': neg_target, 'kind': '의견', 'speaker': '고객', 'text': '응답에 작성자 이름도 넣어 주세요'})
    neg_drop = expect('공유에서 뺄 코멘트 등록', 'cust', 'POST', f"/p/conduit-ade/api/sessions/{neg_sess['id']}/comments", 201,
                      {'target': neg_target, 'kind': '의견', 'speaker': '고객', 'text': '검토 후 철회'})
    neg_body = lambda cid: {
        'op': 'upsert_field', 'interfaceId': get_art_if['id'], 'section': 'response',
        'payload': {'name': 'basisRuleProbe', 'type': 'string', 'required': False, 'desc': '근거 규칙 확인용(반영되면 안 됨)'},
        'basis': {'session': neg_sess['id'], 'comment': cid},
    }
    r_open = expect('확정 전 세션의 코멘트를 근거로 한 계약 편집은 400', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 400, neg_body(neg_keep['id']))
    expect('공유에서 뺄 코멘트를 공유 제외로 바꿈', 'admin', 'PATCH', f"/p/conduit-ade/api/sessions/{neg_sess['id']}/comments/{neg_drop['id']}", 200, {'include': False})
    expect('근거 규칙 시험용 세션 확정', 'admin', 'POST', f"/p/conduit-ade/api/sessions/{neg_sess['id']}/share", 200, {})
    r_excl = expect('공유에서 뺀 코멘트를 근거로 한 계약 편집은 400', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 400, neg_body(neg_drop['id']))
    check("근거 거부 까닭: 확정 전 세션은 '확정 전'과 확정한 뒤 다시 고르라는 안내, 공유에서 뺀 코멘트는 그 번호를 말하고, 작업본에는 아무것도 들어가지 않음",
          '확정 전' in str(r_open) and '확정한 뒤' in str(r_open) and f"공유에서 뺀 코멘트({neg_drop['id']})" in str(r_excl)
          and 'basisRuleProbe' not in read_text(os.path.join(proj_dir, 'design', 'model.json')),
          {'open': r_open, 'excluded': r_excl})

    patched_col = expect('articles 엔티티에 reading_time_minutes 컬럼 반영', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 200, {
        'op': 'upsert_column',
        'entityId': art_ent['id'],
        'payload': {
            'name': 'reading_time_minutes',
            'type': 'integer',
            'nullable': False,
            'desc': '예상 읽기 소요 시간(분)',
        },
        # 내부 메모(c_ent)가 아닌, 같은 내용을 고객이 말한 코멘트를 근거로 둔다
        'basis': {'session': sid, 'comment': c_if['id']},
    })
    check('엔티티 컬럼 반영 후 생성된 DDL 에 reading_time_minutes integer NOT NULL 포함',
          'reading_time_minutes integer NOT NULL' in patched_col['ddlSql'],
          patched_col['ddlSql'])

    conduit_text_after = read_text(conduit_model_path)
    removed_c, added_c = line_changes(conduit_text_before, conduit_text_after)
    # 분석 초안은 원본을 여러 줄 서식(키마다 한 줄)으로 쓴다. 새 값을 형제 원소처럼 여러 줄로 넣어도 서식 보존이므로,
    # 그렇게 넣었을 때의 줄 수(바뀐 값을 같은 서식으로 다시 쓴 글과의 차이)가 20줄을 넘으면 그만큼까지는 허용한다
    changed_limit = 20
    if json.dumps(json.loads(conduit_text_before), ensure_ascii=False, indent=2) + '\n' == conduit_text_before:
        same_style = json.dumps(json.loads(conduit_text_after), ensure_ascii=False, indent=2) + '\n'
        changed_limit = max(changed_limit, sum(map(len, line_changes(conduit_text_before, same_style))))
    check(f'응답 필드 · 컬럼 편집 두 번이 원본의 바뀐 자리만 고침(바뀐 줄 {len(removed_c) + len(added_c)}줄, 한도 {changed_limit}줄) · formatPreserved',
          patched_f.get('formatPreserved') is True
          and patched_col.get('formatPreserved') is True
          and len(removed_c) + len(added_c) <= changed_limit,
          {'formatPreserved': (patched_f.get('formatPreserved'), patched_col.get('formatPreserved')), 'removed': removed_c[:6], 'added': added_c[:6]})

    # 생성된 DDL + seed.sql 을 실제 로컬 PostgreSQL(psql)에 실행해 무결성 확인!
    devenv_work = expect('작업본 개발환경(seed.sql) 조회', 'dev', 'GET', '/api/projects/conduit-ade/versions/work/devenv', 200)
    seed_sql = next(f['content'] for f in devenv_work['files'] if f['path'].endswith('seed.sql'))
    ddl_file = os.path.join(WORK, 'conduit_v2.sql')
    seed_file = os.path.join(WORK, 'conduit_seed.sql')
    open(ddl_file, 'w', encoding='utf-8').write(patched_col['ddlSql'])
    open(seed_file, 'w', encoding='utf-8').write(seed_sql)
    pg_db = f'feedev_conduit_pg_{os.getpid()}'
    try:
        subprocess.run(['dropdb', '--if-exists', pg_db], stderr=subprocess.DEVNULL)
        subprocess.run(['createdb', pg_db], check=True, capture_output=True)
        r_ddl = subprocess.run(['psql', '-d', pg_db, '-v', 'ON_ERROR_STOP=1', '-f', ddl_file], capture_output=True, text=True)
        check('편집된 백엔드 계약의 schema.sql 실제 PostgreSQL 실행 통과', r_ddl.returncode == 0, r_ddl.stderr)
        r_seed = subprocess.run(['psql', '-d', pg_db, '-v', 'ON_ERROR_STOP=1', '-f', seed_file], capture_output=True, text=True)
        check('편집된 백엔드 계약의 seed.sql 실제 PostgreSQL 실행 통과', r_seed.returncode == 0, r_seed.stderr)
    finally:
        subprocess.run(['dropdb', '--if-exists', pg_db], stderr=subprocess.DEVNULL)

    # v0.2 스냅샷 발행 + 코멘트 처리 결과 기록 + 실호출 재검증(Drift 0건!)
    expect('계약 수정본으로 v0.2 발행', 'dev', 'POST', '/api/projects/conduit-ade/design/versions', 201, {
        'id': 'v0.2',
        'title': '아티클 읽기 시간 API·컬럼 반영',
        'basedOn': 'v0.1',
        'sessions': [sid],
    })
    expect('코멘트별 처리 결과 기록', 'dev', 'PUT', f'/api/projects/conduit-ade/responses/{sid}', 200, {
        'plan': '아티클 API 응답 및 테이블에 예상 읽기 시간 반영',
        'resultVersion': 'v0.2',
        'items': {
            c_if['id']: {'status': '반영', 'version': 'v0.2', 'note': '아티클 조회 응답 계약에 읽기 시간 항목을 추가함', 'refs': [get_art_if['id']]},
            c_field['id']: {'status': '반영', 'version': 'v0.2', 'note': '정수형 필수 응답 필드로 명시함', 'refs': [get_art_if['id']]},
            c_ent['id']: {'status': '반영', 'version': 'v0.2', 'note': '테이블 컬럼에 읽기 시간 정수를 추가함', 'refs': [art_ent['id']]},
        },
    })

    cust_v2 = json.dumps(expect('고객 회의용 v0.2 모델 조회', 'cust', 'GET', '/p/conduit-ade/api/versions/v0.2/model?view=external', 200), ensure_ascii=False)
    check('고객 원본(v0.2)에는 내부 메모 코멘트의 글이 없고, 근거 이름은 세션 기록으로 만든 것',
          '재계산 비용 제거' not in cust_v2 and '클라이언트가 보낸 이름' not in cust_v2 and '백엔드 API 스키마 협의 1차(2026-11-28) 발주처 의견' in cust_v2,
          cust_v2[:400])

    diff_v1_v2 = expect('v0.1 → v0.2 시맨틱 Diff & 백엔드 태스크 DAG 확인', 'dev', 'GET', '/api/projects/conduit-ade/design/diff?from=v0.1&to=v0.2', 200)
    check('시맨틱 Diff 가 수정된 interface 와 entity 를 정확히 포착하고 DB+백엔드 태스크를 생성함',
          diff_v1_v2['diff']['modified'] >= 2
          and any(t['layer'] == 'db' for t in diff_v1_v2['tasks'])
          and any(t['layer'] == 'backend' for t in diff_v1_v2['tasks']),
          diff_v1_v2)

    sim_get_after = expect('v0.2 계약 기준 실서버 재호출 검증', 'dev', 'POST', '/p/conduit-ade/api/backend/simulate', 200, {
        'version': 'v0.2',
        'view': 'internal',
        'interfaceId': get_art_if['id'],
        'mode': 'live',
        'baseUrl': live_base,
        'pathParams': {'slug': 'ade-e2e-verified'},
    })
    drift_after = sim_get_after['contractCheck']
    check('계약 업데이트 후 실서버 응답과 100% 일치하며 readingTimeMinutes 미선언 경고가 해소됨',
          drift_after['passed'] is True and 'readingTimeMinutes' not in drift_after['undeclaredFields'],
          drift_after)

    # 양방향 추적(trace): Git 코드 저장소 연결 후 v0.2 요구사항·API·테스트 검증률 확인
    fake_git = FakeHost(os.path.join(WORK, 'hosts'))
    git_base = fake_git.start()
    all_req_ids = [r['id'] for r in model_v1['requirements']]
    all_if_routes = '\n'.join(
        f"// @feedev {i['id']} {i['function']}\nrouter.{i['method'].lower()}('{i['path']}', handler_{idx});"
        for idx, i in enumerate(model_v1['interfaces'])
    )
    make_bare(os.path.join(WORK, 'hosts'), 'gitlab', 'conduit/backend-v2', {
        'src/routes.ts': f"// @feedev {' '.join(all_req_ids)}\n{all_if_routes}\n",
        'src/schema.sql': patched_col['ddlSql'],
        'tests/api.test.ts': f"// @feedev {' '.join(all_req_ids)}\ntest('conduit v0.2 contract parity', () => {{}});\n",
    })
    gl_host = expect('Conduit GitLab 호스트 등록', 'admin', 'POST', '/api/git/hosts', 201, {
        'provider': 'gitlab', 'name': 'Conduit GitLab', 'baseUrl': f'{git_base}/gitlab', 'apiUrl': f'{git_base}/api/gitlab',
    })['id']
    gl_token = next(t for t, k in TOKENS['gitlab'].items() if k == 'full')
    conn_id = expect('GitLab 연결', 'admin', 'POST', '/api/projects/conduit-ade/git/connections', 201, {
        'hostId': gl_host, 'label': 'Conduit Token', 'token': gl_token,
    })['id']
    code_repo = expect('개발 코드 저장소 연결', 'admin', 'POST', '/api/projects/conduit-ade/git/repos', 201, {
        'connectionId': conn_id, 'role': 'code', 'path': 'conduit/backend-v2',
    })
    for _ in range(100):
        repos = call('dev', 'GET', '/api/projects/conduit-ade/git')[1]['repos']
        hit = [r for r in repos if r['id'] == code_repo['id']][0]
        if hit['state'] != 'syncing':
            break
        time.sleep(0.2)
    expect('테스트 통과 기록 저장', 'dev', 'POST', '/api/projects/conduit-ade/test-runs', 201, {
        'command': 'pytest -q',
        'passed': True,
        'exitCode': 0,
        'durationMs': 410,
        'summary': 'conduit v0.2 tests passed',
        'linkedRefs': all_req_ids,
        'outputTail': '7 passed in 0.41s',
    })
    trace_v2 = expect('v0.2 양방향 추적 및 Spec Drift 검사', 'dev', 'POST', '/api/projects/conduit-ade/trace', 200, {'version': 'v0.2'})
    check('설계↔코드↔테스트 검증률 100% 및 Shadow/Missing API Drift 0건 달성',
          trace_v2['coveragePct'] == 100 and trace_v2['drifts'] == [],
          {'coverage': trace_v2['coveragePct'], 'drifts': trace_v2['drifts']})

    # ==========================================================================
    # Phase D-2. 새 프로젝트 템플릿(공지 목록): Mock 계약 일치 · 서식 보존 편집 · 최상위 새 필드 실호출 · 기존 오류 허용 · 실호출 허용 표시
    # ==========================================================================
    tpl_dir = os.path.join(WORK, 'notice-tpl-design')
    os.makedirs(tpl_dir, exist_ok=True)
    expect('템플릿 시험 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {
        'slug': 'notice-tpl',
        'name': '공지 템플릿 시험',
        'rootPath': tpl_dir,
        'description': '새 프로젝트 템플릿의 API 계약 · 서식 보존 검증',
    })
    expect('새 프로젝트 템플릿(설계 원본) 놓기', 'admin', 'POST', '/api/projects/notice-tpl/design/init', 201, {})
    expect('템플릿 프로젝트 개발자 멤버 등록', 'admin', 'POST', '/api/projects/notice-tpl/members', 200, {
        'email': 'dev@test.example', 'roleId': 'developer',
    })
    TPL_API = '/p/notice-tpl/api/backend'
    tpl_model_path = os.path.join(tpl_dir, 'design', 'model.json')

    # (가) 템플릿이 자기 계약으로 만든 Mock 응답은 그 계약과 그대로 맞아야 한다(목록 원소 키를 최상위 필드로 섞지 않음)
    for scenario in ('ok', 'empty'):
        sim_tpl = expect(f'템플릿 IF-EX-01 Mock 시뮬레이션({scenario})', 'dev', 'POST', f'{TPL_API}/simulate', 200, {
            'version': 'work', 'view': 'internal', 'interfaceId': 'IF-EX-01', 'mode': 'mock', 'scenario': scenario,
        })
        cc_tpl = sim_tpl.get('contractCheck') or {}
        check(f'템플릿 Mock({scenario}) 응답이 자기 계약과 일치 · 미선언 필드 0건 · Mock 응답 시간은 비움(null)',
              cc_tpl.get('passed') is True
              and cc_tpl.get('undeclaredFields') == []
              and 'durationMs' in sim_tpl and sim_tpl['durationMs'] is None,
              {'contractCheck': cc_tpl, 'durationMs': sim_tpl.get('durationMs', '(없음)')})

    # (나) 계약 편집은 바뀐 자리만 고치고 템플릿의 한 줄 서식을 지킨다
    tpl_text_0 = read_text(tpl_model_path)
    resp_lines_0 = array_item_lines(tpl_text_0, '"response":[')
    p_page = expect('템플릿 응답 필드 pageSize 추가', 'dev', 'PATCH', f'{TPL_API}/contract', 200, {
        'op': 'upsert_field',
        'interfaceId': 'IF-EX-01',
        'section': 'response',
        'payload': {'name': 'pageSize', 'type': 'integer', 'required': False, 'desc': '한 번에 보인 건수'},
    })
    tpl_text_1 = read_text(tpl_model_path)
    removed_t, added_t = line_changes(tpl_text_0, tpl_text_1)
    check('필드 하나 추가는 한 줄만 늘고, 지워진 줄은 쉼표가 붙은 직전 response 원소 한 줄뿐 · 새 줄도 한 줄 서식(formatPreserved)',
          bool(resp_lines_0)
          and p_page.get('formatPreserved') is True
          and len(tpl_text_1.splitlines()) == len(tpl_text_0.splitlines()) + 1
          and removed_t == resp_lines_0[-1:]
          and (resp_lines_0[-1] + ',') in added_t
          and any('"pageSize"' in ln for ln in added_t)
          and all('": "' not in ln for ln in added_t),
          {'formatPreserved': p_page.get('formatPreserved'), 'removed': removed_t[:6], 'added': added_t[:6]})

    # (나-2) 웹 '컬럼 반영'과 같은 본문(pk·ref 없음)으로 기본 키 컬럼의 설명만 고쳐도 기본 키는 남는다
    p_id = expect('템플릿 id 컬럼 설명만 고치기(웹 본문: name·type·nullable·desc)', 'dev', 'PATCH', f'{TPL_API}/contract', 200, {
        'op': 'upsert_column', 'entityId': 'ENT-EX-01',
        'payload': {'name': 'id', 'type': 'uuid', 'nullable': False, 'desc': '공지마다 하나인 번호'},
    })
    id_col = next(col for col in json.loads(read_text(tpl_model_path))['entities'][0]['columns'] if col['name'] == 'id')
    check('기본 키 컬럼의 설명을 고쳐도 pk 표시가 남고 DDL 에 PRIMARY KEY 가 있음',
          id_col == {'name': 'id', 'type': 'uuid', 'pk': True, 'desc': '공지마다 하나인 번호'} and 'PRIMARY KEY' in p_id.get('ddlSql', ''),
          {'column': id_col, 'ddl': p_id.get('ddlSql', '')[:300]})

    # (다) 로컬 백엔드 실호출: 최상위에 새로 생긴 필드만 미선언으로 잡고, 추정 타입 그대로 등록하면 같은 응답이 바로 통과
    notice_srv = NoticeLiveBackend()
    notice_base = notice_srv.start()
    live_tpl = {'version': 'work', 'view': 'internal', 'interfaceId': 'IF-EX-01', 'mode': 'live', 'baseUrl': notice_base}
    sim_n1 = expect('템플릿 공지 목록 로컬 백엔드 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, live_tpl)
    cc_n1 = sim_n1.get('contractCheck') or {}
    guessed_type = (cc_n1.get('undeclaredTypes') or {}).get('readingTime')
    check('최상위 새 필드 readingTime 하나만 미선언으로 잡고(id·title 등 원소 키는 섞이지 않음) 타입을 integer 로 추정',
          sim_n1.get('status') == 200 and cc_n1.get('undeclaredFields') == ['readingTime'] and guessed_type == 'integer',
          cc_n1)
    check('작은 실호출 응답은 잘리지 않았다고 알림(truncated=false)', sim_n1.get('truncated') is False, sim_n1.get('truncated', '(없음)'))
    expect('추정 타입 그대로 readingTime 응답 필드 등록', 'dev', 'PATCH', f'{TPL_API}/contract', 200, {
        'op': 'upsert_field',
        'interfaceId': 'IF-EX-01',
        'section': 'response',
        'payload': {'name': 'readingTime', 'type': guessed_type, 'required': False, 'desc': '예상 읽기 시간(분)'},
    })
    sim_n2 = expect('등록 뒤 같은 응답으로 다시 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, live_tpl)
    cc_n2 = sim_n2.get('contractCheck') or {}
    check('등록한 타입이 실제 값과 맞아 바로 통과(타입 불일치 0건 · 미선언 필드 0건)',
          cc_n2.get('passed') is True and cc_n2.get('undeclaredFields') == [] and cc_n2.get('typeMismatches') == [],
          cc_n2)

    # (라) 작업본에 원래 있던 검사 오류는 상관없는 편집을 막지 않고, 편집으로 새로 생긴 오류만 막는다
    RULE_LINE = '{"id":"RL-EX-99","name":"연결 안 된 조건","text":"어디에도 쓰이지 않는 조건","status":"설계 기준"}'
    write_text(tpl_model_path, insert_array_line(read_text(tpl_model_path), '"rules": [', RULE_LINE))
    chk_pre = expect('어디에도 연결되지 않은 동작 조건을 끼워 넣은 작업본 검사', 'dev', 'POST', '/api/projects/notice-tpl/design/check', 200, {})
    pre_errors = chk_pre.get('errors') or []
    check('끼워 넣은 RL-EX-99 하나만 검사 오류로 잡힘',
          chk_pre.get('passed') is False and len(pre_errors) == 1 and 'RL-EX-99' in pre_errors[0],
          chk_pre)
    p_keep = expect('기존 오류가 있어도 상관없는 필드 편집은 반영(200)', 'dev', 'PATCH', f'{TPL_API}/contract', 200, {
        'op': 'upsert_field',
        'interfaceId': 'IF-EX-01',
        'section': 'response',
        'payload': {'name': 'pageSize', 'type': 'integer', 'required': False, 'desc': '한 번에 보인 공지 건수'},
    })
    check('새 오류가 없어 passed 이고, 편집 전부터 있던 RL-EX-99 오류는 preexistingErrors 로 따로 알림',
          p_keep.get('passed') is True and any('RL-EX-99' in str(e) for e in (p_keep.get('preexistingErrors') or [])),
          {k: p_keep.get(k, '(없음)') for k in ('passed', 'preexistingErrors', 'error')})
    tpl_text_before_bad = read_text(tpl_model_path)
    p_bad = expect('없는 엔티티(ENT-NOPE-99)를 거는 편집은 새 검사 오류로 422 거부', 'dev', 'PATCH', f'{TPL_API}/contract', 422, {
        'op': 'update_interface',
        'interfaceId': 'IF-EX-01',
        'payload': {'entities': ['ENT-NOPE-99']},
    })
    bad_msg = p_bad.get('error', '') if isinstance(p_bad, dict) else str(p_bad)
    check('거부 메시지에는 새 오류(ENT-NOPE-99)만 있고 편집 전부터 있던 RL-EX-99 는 없음',
          'ENT-NOPE-99' in bad_msg and 'RL-EX-99' not in bad_msg,
          bad_msg)
    check('422 거부 뒤 작업본 글이 거부 직전 그대로', read_text(tpl_model_path) == tpl_text_before_bad)
    tpl_text_restored = remove_array_line(read_text(tpl_model_path), RULE_LINE)
    check('끼워 넣은 줄이 편집 뒤에도 그대로 남아 있어 글로 지울 수 있음', tpl_text_restored is not None)
    if tpl_text_restored is None:
        model_now = json.loads(read_text(tpl_model_path))
        model_now['rules'] = [r for r in model_now['rules'] if r.get('id') != 'RL-EX-99']
        tpl_text_restored = json.dumps(model_now, ensure_ascii=False, indent=2) + '\n'
    write_text(tpl_model_path, tpl_text_restored)
    chk_back = expect('끼워 넣은 줄을 지운 작업본 검사', 'dev', 'POST', '/api/projects/notice-tpl/design/check', 200, {})
    check('원래대로 돌린 작업본이 검사 통과', chk_back.get('passed') is True and chk_back.get('errors') == [], chk_back)

    # (마) 백엔드 번들의 실호출 허용 표시: 루프백에 띄운 서버의 개발자는 허용, 고객은 까닭과 함께 막힘
    b_tpl = expect('템플릿 작업본 백엔드 번들 조회(개발자)', 'dev', 'GET', '/p/notice-tpl/api/versions/work/backend', 200)
    check('개발자에게는 로컬 백엔드 실호출을 허용한다고 알림(liveAllowed=true · 막힌 까닭은 빈 글)',
          b_tpl.get('liveAllowed') is True and b_tpl.get('liveBlockedReason') == '',
          {k: b_tpl.get(k, '(없음)') for k in ('liveAllowed', 'liveBlockedReason')})
    b_cust_live = expect('고객 v0.1 백엔드 번들의 실호출 허용 표시 조회', 'cust', 'GET', '/p/conduit-ade/api/versions/v0.1/backend?view=external', 200)
    check('고객에게는 실호출이 막혔다고 까닭과 함께 알림(liveAllowed=false)',
          b_cust_live.get('liveAllowed') is False
          and isinstance(b_cust_live.get('liveBlockedReason'), str)
          and b_cust_live['liveBlockedReason'].strip() != '',
          {k: b_cust_live.get(k, '(없음)') for k in ('liveAllowed', 'liveBlockedReason')})
    b_tpl_int = expect('템플릿 작업본 백엔드 번들 조회(개발자 · 내부용 보기)', 'dev', 'GET', '/p/notice-tpl/api/versions/work/backend?view=internal', 200)
    check('코드 에이전트 탭은 내부용 보기의 설계 작업자에게만(개발자 내부용 true · 개발자 회의용 false · 고객 false)',
          b_tpl_int.get('canUseAgent') is True and b_tpl.get('canUseAgent') is False and b_cust_live.get('canUseAgent') is False,
          {'devInternal': b_tpl_int.get('canUseAgent'), 'devExternal': b_tpl.get('canUseAgent'), 'customer': b_cust_live.get('canUseAgent')})

    # (바) JSON 이 아니거나 256KiB 에서 잘린 응답은 계약 필드를 비교하지 않는다(거짓 '누락'과 '_rawText' 미선언 필드를 내지 않음)
    html_srv = FixedBackend('html')
    html_base = html_srv.start()
    sim_html = expect('HTML 을 돌려주는 주소(프런트 개발 서버 포트를 잘못 적은 경우) 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': html_base})
    cc_html = sim_html.get('contractCheck') or {}
    check('text/html 200 응답: checked=false · 누락·미선언 0건 · 까닭을 요약에 · 본문은 글자(responseText)로',
          cc_html.get('checked') is False
          and cc_html.get('missingFields') == [] and cc_html.get('undeclaredFields') == [] and cc_html.get('undeclaredTypes') == {}
          and 'JSON 이 아닌 응답' in cc_html.get('summary', '')
          and sim_html.get('responseBody') is None and '<!doctype html>' in (sim_html.get('responseText') or ''),
          {'contractCheck': cc_html, 'responseText': (sim_html.get('responseText') or '')[:80]})
    big_srv = FixedBackend('big')
    big_base = big_srv.start()
    bightml_srv = FixedBackend('bightml')
    extra_srvs.append(bightml_srv)
    bightml_base = bightml_srv.start()
    sim_big = expect('300KiB 를 넘는 응답 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': big_base})
    cc_big = sim_big.get('contractCheck') or {}
    check('256KiB 에서 잘린 응답: truncated=true · checked=false · 미선언 0건 · 글자는 앞 16K 자까지',
          sim_big.get('truncated') is True and cc_big.get('checked') is False and cc_big.get('undeclaredFields') == []
          and '잘려' in cc_big.get('summary', '') and 0 < len(sim_big.get('responseText') or '') <= 16 * 1024,
          {'truncated': sim_big.get('truncated'), 'contractCheck': cc_big, 'textLen': len(sim_big.get('responseText') or '')})
    # 웹이 '앞 16,384자만 보임'을 사실대로 적도록 실호출 응답은 돌려준 글자의 한도를 함께 싣는다(서버가 읽은 256KiB 와 다른 수)
    check('실호출 응답은 글자로 돌려준 본문의 한도(responseTextLimit=16384)를 싣고, 잘린 응답의 글자는 그 수에서 끊김',
          sim_big.get('responseTextLimit') == 16 * 1024 and len(sim_big.get('responseText') or '') == 16 * 1024 and sim_html.get('responseTextLimit') == 16 * 1024,
          {'big': (sim_big.get('responseTextLimit'), len(sim_big.get('responseText') or '')), 'html': sim_html.get('responseTextLimit')})

    # (사) 웹에 보이는 판정 글: 본문 없는 204, 계약에 선언하지 않은 403, 다른 이름의 목록, 흔하지 않은 봉투
    def fixed_base(mode):
        srv = FixedBackend(mode)
        extra_srvs.append(srv)
        return srv.start()

    nocontent_base = fixed_base('nocontent')
    forbidden_base = fixed_base('forbidden')
    sim_204 = expect('필수 응답 필드(items·totalCount)를 약속한 목록 계약에 204(본문 없음) 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200,
                     {**live_tpl, 'baseUrl': nocontent_base})
    cc_204 = sim_204.get('contractCheck') or {}
    check('필수 응답 필드를 약속한 계약에 온 204 는 비교한 실패(checked=true·passed=false)로 누락 [items, totalCount] 과 기대 상태(200)와 다름을 알림',
          sim_204.get('status') == 204 and cc_204.get('checked') is True and cc_204.get('passed') is False and cc_204.get('missingFields') == ['items', 'totalCount']
          and '본문이 없는 응답(204)' in cc_204.get('summary', '') and '계약의 성공 상태(200)와 다름' in cc_204.get('summary', ''),
          cc_204)
    sim_403 = expect('계약 errors 에 없는 403(text/plain) 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': forbidden_base})
    cc_403 = sim_403.get('contractCheck') or {}
    check("로그인이 필요한 API 에 선언하지 않은 403 은 통과가 아니라 비교하지 않은 경고(checked=false)이고, 실호출이면 인증 머리글과 역할을 확인하라고 덧붙임",
          sim_403.get('status') == 403 and cc_403.get('checked') is False and cc_403.get('passed') is False
          and '계약에 선언하지 않은 권한 오류(403)' in cc_403.get('summary', '') and '인증 머리글(Authorization)' in cc_403.get('summary', ''),
          cc_403)
    sim_ntc = expect('목록을 notices 라는 이름으로 맡긴 공지 목록 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': fixed_base('notices')})
    cc_ntc = sim_ntc.get('contractCheck') or {}
    check("원소 필드 없는 목록 계약(items)은 다른 이름의 목록(notices)을 items 로 보아 통과하고, 요약에 '목록 이름이 다름'을 알림",
          cc_ntc.get('passed') is True and cc_ntc.get('missingFields') == [] and '목록 이름이 다름: notices 를 items 로 봄' in cc_ntc.get('summary', ''),
          cc_ntc)
    sim_env = expect('{success, response:{…}, error} 로 싼 공지 목록 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': fixed_base('envelope')})
    cc_env = sim_env.get('contractCheck') or {}
    check('흔한 봉투 키가 아닌 이름(response)으로 싼 응답도 봉투로 보아 누락 없이 통과하고, 미선언은 봉투 옆의 success·error 뿐',
          cc_env.get('passed') is True and cc_env.get('missingFields') == [] and sorted(cc_env.get('undeclaredFields') or []) == ['error', 'success'],
          cc_env)
    # (아) 실호출 판정은 무엇을 확인하려던 호출인지에 맞춘다(UX-37). 표기만 다른 이름은 미선언 필드가 아니라 이름 표기 차이로 짝짓는다
    sim_camel = expect('표기만 다른 이름(total_count·next_cursor)으로 온 공지 목록 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': fixed_base('camel')})
    cc_camel = sim_camel.get('contractCheck') or {}
    pairs = sorted((v.get('declared'), v.get('actual'), v.get('required')) for v in cc_camel.get('nameVariants') or [])
    check('필수 totalCount ↔ total_count 는 누락이 아니라 이름 표기 차이로 실패, 선택 nextCursor ↔ next_cursor 는 경고 · 두 응답 이름은 미선언(1-클릭 등록 후보)에 없음',
          cc_camel.get('passed') is False and cc_camel.get('missingFields') == [] and cc_camel.get('undeclaredFields') == []
          and pairs == [('nextCursor', 'next_cursor', False), ('totalCount', 'total_count', True)]
          and '이름 표기 차이 1건 (totalCount ↔ total_count)' in cc_camel.get('summary', '')
          and any('nextCursor ↔ next_cursor' in w for w in cc_camel.get('warnings') or []),
          cc_camel)
    unauth_base = fixed_base('unauth')
    sim_401 = expect('계약에 선언한 401 이 성공 경로 요청에 온 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': unauth_base})
    cc_401 = sim_401.get('contractCheck') or {}
    check("성공 경로로 보낸 요청에 계약에 선언한 401 이 오면 '선언된 오류와 일치'로 통과시키지 않고 '성공 경로 미확인(오류 401)'과 기대 상태(200)를 알림(경고)",
          cc_401.get('passed') is False and cc_401.get('checked') is False
          and cc_401.get('summary', '').startswith('성공 경로 미확인(오류 401) · 기대 상태 200') and '일치' not in cc_401.get('summary', ''),
          cc_401)
    sim_401x = expect('일부러 보낸 오류 요청(기대 401) 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': unauth_base, 'expectError': 401})
    cc_401x = sim_401x.get('contractCheck') or {}
    check('오류 요청을 일부러 보낸 경우(expectError=401)에만 선언된 오류와 일치로 통과하고, 응답에 그 기대 상태를 되돌려 줌',
          cc_401x.get('passed') is True and cc_401x.get('summary') == '선언된 오류 상태 코드(401)와 일치함 · 일부러 보낸 오류 요청' and sim_401x.get('expectError') == 401,
          {'contractCheck': cc_401x, 'expectError': sim_401x.get('expectError')})
    sim_201 = expect('계약은 200 인데 201 로 온 공지 목록 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {**live_tpl, 'baseUrl': fixed_base('created')})
    cc_201 = sim_201.get('contractCheck') or {}
    check('성공 상태가 계약과 다른 2xx(기대 200 · 응답 201)는 필드 판정은 통과로 두고 경고로 요약에 덧붙임',
          cc_201.get('passed') is True and cc_201.get('warnings') == ['성공 상태가 다름(기대 200 · 응답 201)'] and cc_201.get('summary', '').endswith('성공 상태가 다름(기대 200 · 응답 201)'),
          cc_201)
    # (자) 세션 쿠키로 로그인하는 레거시(UX-48): Cookie 는 넘기지 않고 넘기지 않았다고 알리며, 302 의 Location 을 보이고 로그인 페이지로 보냈다고 풀어 쓴다.
    #      Set-Cookie 는 쿠키 이름만 보인다. 계약에 없는 쿼리도 실호출에 실어 보낸다
    redirect_srv = FixedBackend('redirect')
    extra_srvs.append(redirect_srv)
    sim_302 = expect('세션 쿠키·계약에 없는 쿼리를 넣어 302(로그인으로 보냄)를 돌려주는 레거시 실호출', 'dev', 'POST', f'{TPL_API}/simulate', 200, {
        **live_tpl, 'baseUrl': redirect_srv.start(), 'queryParams': {'limit': '5', 'status': 'OPEN'},
        'headers': {'cookie': 'JSESSIONID=from-browser', 'authorization': 'Bearer legacy-token'},
    })
    cc_302 = sim_302.get('contractCheck') or {}
    seen_302 = (redirect_srv.headers_seen or [{}])[-1]
    check("302 실호출: 보내지 않은 머리글 [cookie] 를 알리고 레거시에는 cookie 가 가지 않음 · Location(/login)을 보이고 '로그인 페이지로 보냄 · 인증 필요'로 풀어 씀 · Set-Cookie 는 이름만",
          sim_302.get('status') == 302 and sim_302.get('droppedHeaders') == ['cookie'] and 'cookie' not in seen_302 and seen_302.get('authorization') == 'Bearer legacy-token'
          and (sim_302.get('headers') or {}).get('location') == '/login' and (sim_302.get('headers') or {}).get('set-cookie') == 'JSESSIONID (값은 보이지 않음)'
          and 'secret-session-value' not in json.dumps(sim_302, ensure_ascii=False)
          and cc_302.get('checked') is False and cc_302.get('passed') is False and '로그인 페이지로 보냄 · 인증 필요(Location: /login)' in cc_302.get('summary', ''),
          {'droppedHeaders': sim_302.get('droppedHeaders'), 'seen': seen_302, 'headers': sim_302.get('headers'), 'contractCheck': cc_302})
    check('계약에 없는 쿼리(status=OPEN)도 계약의 쿼리(limit)와 함께 레거시에 감',
          bool(redirect_srv.paths) and 'status=OPEN' in redirect_srv.paths[-1] and 'limit=5' in redirect_srv.paths[-1],
          redirect_srv.paths)
    # 작업본이 보이지 않는 프로젝트의 안내를 고르는 표시: 작업본 보이기(프로젝트 설정)를 바꿀 수 있는 사람인지
    b_tpl_admin = expect('템플릿 작업본 백엔드 번들 조회(관리자 · 내부용 보기)', 'admin', 'GET', '/p/notice-tpl/api/versions/work/backend?view=internal', 200)
    check('번들은 프로젝트 설정 권한이 있는지 알림(관리자 canChangeSettings=true · 개발자 false)',
          b_tpl_admin.get('canChangeSettings') is True and b_tpl_int.get('canChangeSettings') is False,
          {'admin': b_tpl_admin.get('canChangeSettings', '(없음)'), 'dev': b_tpl_int.get('canChangeSettings', '(없음)')})
    # [편집]으로 불러온 매개변수는 원래 위치(prevIn)로 고른다: 같은 이름의 query·header 매개변수가 있을 때 header 행을 query 로 옮기면 409(다른 행을 덮지 않음)
    HEADER_CURSOR = '{"name":"cursor","in":"header","type":"string","required":false,"desc":"헤더로 보내는 이어보기 기준값(앱 전용)"}'
    write_text(tpl_model_path, insert_array_line(read_text(tpl_model_path), '"params":[', HEADER_CURSOR))
    tpl_text_params = read_text(tpl_model_path)
    p_move = expect("header 행([편집], prevKey·prevIn)을 query 로 옮기면 이미 있는 query 행과 겹쳐 409", 'dev', 'PATCH', f'{TPL_API}/contract', 409, {
        'op': 'upsert_field', 'interfaceId': 'IF-EX-01', 'section': 'params', 'prevKey': 'cursor', 'prevIn': 'header',
        'payload': {'name': 'cursor', 'in': 'query', 'type': 'string', 'required': False, 'desc': '헤더로 보내는 이어보기 기준값(앱 전용)'},
    })
    check("prevIn 으로 고른 행을 다른 행 자리로 옮기면 '이미 있는 매개변수입니다: cursor(query)' 로 거부되고 작업본 글이 그대로",
          '이미 있는 매개변수입니다: cursor(query)' in str((p_move or {}).get('error', '') if isinstance(p_move, dict) else p_move) and read_text(tpl_model_path) == tpl_text_params,
          p_move)
    if DB_NAME:
        # 도중에 끊긴 실호출: 3초 걸리는 백엔드에 보내고 1초 뒤 연결을 끊어도 시도·결과가 기록에 남는다
        slow_srv = FixedBackend('slow')
        slow_base = slow_srv.start()
        slow_where = f"detail->>'url' like '{slow_base}/%'"
        post_and_drop(f'{TPL_API}/simulate', {**live_tpl, 'baseUrl': slow_base}, c.tokens['dev'], 1.0)
        got_result = wait_audit(f"detail->>'phase' = 'result' and {slow_where}", 1, 10)
        check('요청을 보낸 쪽이 도중에 끊어도 백엔드에 간 실호출의 시도·결과가 감사 기록에 남음',
              bool(slow_srv.paths) and got_result == 1 and live_audit(f"detail->>'phase' = 'attempt' and {slow_where}") == 1,
              {'backendGot': slow_srv.paths, 'result': got_result})
        slow_srv.stop()
        slow_srv = None

    # ==========================================================================
    # Phase E. 실제 Headless Chrome(CDP) 브라우저 UI · 매트릭스 전환 애니메이션 · 코멘트 E2E 검증
    # ==========================================================================
    chrome_bin = find_chrome()
    if chrome_bin:
        # 브라우저 UI 검증을 위해 새 오픈 세션을 하나 열어 둔다
        ui_sess = expect('브라우저 UI 검증용 오픈 세션 생성', 'admin', 'POST', '/p/conduit-ade/api/sessions', 201, {
            'versionId': 'v0.2',
            'title': '브라우저 매트릭스 X-Ray 라이브 검증',
            'date': '2026-11-28',
            'owner': '시험 관리자',
        })
        expect('회의 세션 지정', 'admin', 'POST', '/p/conduit-ade/api/meeting-session', 200, {'sessionId': ui_sess['id']})
        ticket = expect('웹뷰/브라우저 로그인 티켓 발급', 'admin', 'POST', '/api/auth/ticket', 200)['ticket']
        entry_url = f'{SERVER_URL}/auth/ticket/{ticket}?next=/p/conduit-ade/'

        cdp_port = free_port()
        profile_dir = os.path.join(WORK, 'chrome-profile')
        os.makedirs(profile_dir, exist_ok=True)
        chrome_proc = subprocess.Popen(
            [
                chrome_bin,
                '--headless=new',
                '--disable-gpu',
                '--no-first-run',
                '--no-default-browser-check',
                # 외부 주소로 나가지 않게: 없는 프록시(127.0.0.1:9)로 보내고 이름 풀이를 막는다. 루프백(127.0.0.1)은 크롬이 늘 직접 붙는다
                '--proxy-server=http://127.0.0.1:9',
                '--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1',
                '--disable-background-networking',
                '--disable-component-update',
                '--disable-sync',
                '--no-pings',
                '--disable-domain-reliability',
                '--window-size=1520,940',
                f'--user-data-dir={profile_dir}',
                f'--remote-debugging-port={cdp_port}',
                'about:blank',
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

        ws_url = None
        for _ in range(60):
            try:
                with urllib.request.urlopen(f'http://127.0.0.1:{cdp_port}/json', timeout=1) as r:
                    tabs = json.loads(r.read().decode('utf-8'))
                page_tab = next((t for t in tabs if t.get('type') == 'page' and 'webSocketDebuggerUrl' in t), None)
                if page_tab:
                    ws_url = page_tab['webSocketDebuggerUrl']
                    break
            except Exception:
                pass
            time.sleep(0.15)

        check('Headless Chrome CDP 디버거 연결 성공', ws_url is not None, cdp_port)
        if ws_url:
            cdp = MiniCdpClient(ws_url)
            cdp.send('Page.enable')
            cdp.send('Runtime.enable')
            # 처음 테마는 운영체제 설정을 따른다. 시험하는 기기가 어두운 모드여도 같은 화면을 보게 밝은 쪽으로 고정한다
            cdp.send('Emulation.setEmulatedMedia', {'features': [{'name': 'prefers-color-scheme', 'value': 'light'}]})
            cdp.send('Page.navigate', {'url': entry_url})
            for _ in range(60):
                try:
                    loc = cdp.eval_js('location.pathname + "|" + document.readyState') or ''
                    if loc.startswith('/p/conduit-ade/') and loc.endswith('|complete'):
                        break
                except Exception:
                    pass
                time.sleep(0.15)

            # 1) 초기 시연(demo) 모드 로드 대기 + 콘솔 에러 수집기 장착
            ready_info = cdp.eval_js('''
                (async () => {
                  window.__e2eErrors = [];
                  window.addEventListener('error', (e) => window.__e2eErrors.push(String(e.message)));
                  window.addEventListener('unhandledrejection', (e) => window.__e2eErrors.push(String(e.reason)));
                  for (let i = 0; i < 60; i++) {
                    const f = document.getElementById('screen');
                    if (f && f.contentDocument && f.contentDocument.body && f.contentDocument.body.dataset.screen) break;
                    await new Promise((r) => setTimeout(r, 100));
                  }
                  // 내부용 보기로 전환해 DDL·실호출 탭까지 모두 활성화
                  const intBtn = document.getElementById('view-internal');
                  if (intBtn && intBtn.getAttribute('aria-pressed') !== 'true') {
                    intBtn.click();
                    await new Promise((r) => setTimeout(r, 350));
                  }
                  return {
                    title: document.getElementById('project')?.textContent || '',
                    demoBg: getComputedStyle(document.body).backgroundColor,
                    hasBackendBtn: Boolean(document.getElementById('mode-backend')),
                  };
                })()
            ''')
            check('초기 시연 모드 로드 및 상단 [백엔드 API] 버튼 표시 확인',
                  ready_info['hasBackendBtn'] is True and 'Conduit' in ready_info['title'],
                  ready_info)
            if SHOTS_DIR:
                cdp.screenshot(os.path.join(SHOTS_DIR, '01-frontend-demo-mode.png'))

            # 2) [백엔드 API] 버튼 클릭 → 매트릭스 전환 애니메이션 + X-Ray 배지 + 인스펙터 열림 확인
            bx_info = cdp.eval_js('''
                (async () => {
                  document.getElementById('mode-backend').click();
                  const hadScanClass = document.documentElement.classList.contains('anim-enter-backend');
                  for (let i = 0; i < 50; i++) {
                    const cards = document.querySelectorAll('.bx-api-card');
                    const w = document.getElementById('backend-inspector')?.getBoundingClientRect().width || 0;
                    if (cards.length > 0 && w >= 380) break;
                    await new Promise((r) => setTimeout(r, 100));
                  }
                  await new Promise((r) => setTimeout(r, 350));
                  const frameHtml = document.getElementById('screen')?.contentDocument?.documentElement;
                  return {
                    hadScanClass,
                    isBackendClass: document.documentElement.classList.contains('is-backend'),
                    matrixBg: getComputedStyle(document.body).backgroundColor,
                    accentVar: getComputedStyle(document.documentElement).getPropertyValue('--accent').trim(),
                    inspectorWidth: Math.round(document.getElementById('backend-inspector').getBoundingClientRect().width),
                    apiCardCount: document.querySelectorAll('.bx-api-card').length,
                    xrayVisible: !document.getElementById('xray-layer').hidden,
                    xrayBadgeCount: document.querySelectorAll('#xray-layer .xray-pill, #xray-layer .xray-onload').length,
                    iframeHasRvBackend: Boolean(frameHtml && frameHtml.classList.contains('rv-backend')),
                    codeBlockSample: (document.querySelector('#backend-inspector .bx-code')?.textContent || '').slice(0, 120),
                  };
                })()
            ''')
            check('매트릭스 포스퍼 그린 테마(rgb(3, 11, 6) / #00e676) · 스캔빔 애니메이션 · 인스펙터 분할 전환 성공',
                  bx_info['isBackendClass'] is True
                  and bx_info['hadScanClass'] is True
                  and bx_info['matrixBg'] == 'rgb(3, 11, 6)'
                  and bx_info['accentVar'] == '#00e676'
                  and bx_info['inspectorWidth'] >= 380,
                  bx_info)
            check('화면 위 실시간 X-Ray 배지(onLoad/요소) · iframe 와이어프레임 · API 카드 및 JSON 페이로드 표시 확인',
                  bx_info['xrayVisible'] is True
                  and bx_info['xrayBadgeCount'] >= 1
                  and bx_info['iframeHasRvBackend'] is True
                  and bx_info['apiCardCount'] >= 1
                  and len(bx_info['codeBlockSample']) > 5,
                  bx_info)
            if SHOTS_DIR:
                cdp.screenshot(os.path.join(SHOTS_DIR, '02-matrix-backend-xray-payload.png'))

            compact_ui = page_js(cdp, """
                const scenario = () => insp().querySelector('select[data-fk="scenario"]');
                const selected = shownIf();
                const result = {
                  count: scenario().options.length,
                  comments: insp().querySelectorAll('[data-fk="api-comment"]').length,
                  duplicate: insp().querySelectorAll('.bx-api-card button:not(.bx-api-pick)').length,
                  unnamed: [...insp().querySelectorAll('button')].filter((btn) => !btn.textContent.trim() && !btn.getAttribute('aria-label')).length,
                };
                scenario().value = '400';
                scenario().dispatchEvent(new Event('change'));
                tabBtn('실행').click();
                result.runner = scenario().value;
                scenario().value = 'ok';
                scenario().dispatchEvent(new Event('change'));
                tabBtn('페이로드').click();
                const search = insp().querySelector('[data-fk="search"]');
                search.focus();
                search.value = '일치하지않는검색어';
                search.dispatchEvent(new Event('input'));
                result.empty = Boolean(insp().querySelector('[data-fk="no-api"]')) && !shownIf() && !insp().querySelector('.bx-tabs');
                search.value = '';
                search.dispatchEvent(new Event('input'));
                result.back = Boolean(selected && shownIf() === selected && scenario().value === 'ok' && document.activeElement === search);
                return result;
            """)
            check('응답 상태 목록은 두 탭에서 선택을 공유하며, API 코멘트는 한 곳에 표시하고 아이콘에는 이름이 있음',
                  compact_ui['count'] == 6 and compact_ui['runner'] == '400' and compact_ui['comments'] == 1
                  and compact_ui['duplicate'] == 0 and compact_ui['unnamed'] == 0, compact_ui)
            check('검색 결과가 없으면 다른 API를 노출하지 않고, 검색어를 지우면 선택한 API와 검색 초점을 유지함',
                  compact_ui['empty'] and compact_ui['back'], compact_ui)

            # 좁은 화면에서 두 패널이 본문을 함께 가리지 않고, 진입 API도 시연 화면을 덮지 않는다.
            cdp.send('Emulation.setDeviceMetricsOverride', {'width': 390, 'height': 810, 'deviceScaleFactor': 1, 'mobile': False})
            try:
                narrow = page_js(cdp, """
                    await wait(650);
                    const panelOpen = (side) => $('toggle-' + side).getAttribute('aria-expanded') === 'true'
                        && !document.querySelector('.' + side).inert && document.querySelector('.' + side).getClientRects().length > 0;
                    const r = { closed: !panelOpen('left') && !panelOpen('right') };
                    const badge = document.querySelector('.xray-onload');
                    r.clear = !badge || badge.getBoundingClientRect().top >= $('frame').getBoundingClientRect().bottom;
                    r.fits = ['.top', '.stage-bar', '.bx-head', '.bx-tabs', '.bx-toolbar'].every((selector) => {
                        const el = document.querySelector(selector);
                        return el.clientWidth > 0 && el.scrollWidth <= el.clientWidth + 1;
                    });
                    $('toggle-left').click();
                    r.left = panelOpen('left') && !panelOpen('right');
                    $('toggle-right').click();
                    r.right = !panelOpen('left') && panelOpen('right');
                    $('toggle-right').click();
                    return r;
                """)
            finally:
                cdp.send('Emulation.clearDeviceMetricsOverride')
            check('390px에서 도구와 탭이 넘치지 않고, 패널은 하나씩 열리며 진입 API가 시연 화면을 가리지 않음',
                  all(narrow[k] for k in ('closed', 'fits', 'clear', 'left', 'right')), narrow)

            # 3) 인스펙터 표에서 API 필드 [코멘트] 클릭 → 프리셋 선택 → 코멘트 등록 E2E!
            comment_ui = cdp.eval_js('''
                (async () => {
                  const rowBtn = document.querySelector('#backend-inspector .bx-table button[aria-label$=" 코멘트"]');
                  if (rowBtn) rowBtn.click();
                  else document.querySelector('#backend-inspector [data-fk="api-comment"]')?.click();
                  await new Promise((r) => setTimeout(r, 150));
                  const placeholder = document.querySelector('#composer textarea')?.placeholder || '';
                  const preset = document.querySelector('#composer [data-fk="comment-preset"]');
                  if (preset) {
                    preset.value = '0';
                    preset.dispatchEvent(new Event('change'));
                  }
                  await new Promise((r) => setTimeout(r, 100));
                  const ta = document.querySelector('#composer textarea');
                  const beforeVal = ta ? ta.value : '';
                  const submitBtn = [...document.querySelectorAll('#composer button')].find((b) => b.textContent.trim() === '등록');
                  if (submitBtn) submitBtn.click();
                  for (let i = 0; i < 40; i++) {
                    if (document.querySelectorAll('#comment-list article.card').length > 0) break;
                    await new Promise((r) => setTimeout(r, 100));
                  }
                  return {
                    placeholder,
                    presetFilled: beforeVal.length > 5,
                    commentCards: document.querySelectorAll('#comment-list article.card').length,
                    firstTargetText: document.querySelector('#comment-list article.card .target')?.textContent || '',
                  };
                })()
            ''')
            check('백엔드 인스펙터 필드에서 프리셋으로 코멘트를 등록하고 오른쪽 목록에 즉시 반영됨',
                  comment_ui['presetFilled'] is True and comment_ui['commentCards'] >= 1 and 'IF-' in comment_ui['firstTargetText'],
                  comment_ui)
            check('백엔드 모드 코멘트 칸에도 실제 개인정보를 적지 않는다는 안내가 있음(환자 정보처럼 한 업무에 묶인 말이 아님)',
                  '실제 개인정보는 적지 않습니다' in comment_ui['placeholder'] and '환자' not in comment_ui['placeholder'], comment_ui['placeholder'])

            # 4) [실행] 탭에서 실제 Conduit 로컬 서버를 브라우저 UI 로 실호출!
            live_ui = cdp.eval_js(f'''
                (async () => {{
                  const tabs = [...document.querySelectorAll('#backend-inspector .bx-tabs button')];
                  const runnerTab = tabs.find((b) => b.textContent.includes('실행'));
                  runnerTab?.click();
                  await new Promise((r) => setTimeout(r, 120));
                  const liveToggle = [...document.querySelectorAll('#backend-inspector button')].find((b) => b.textContent.trim() === '실호출' && b.title === '로컬 백엔드 실호출');
                  liveToggle?.click();
                  await new Promise((r) => setTimeout(r, 100));
                  const urlInput = document.querySelector('#backend-inspector .bx-form input');
                  if (urlInput) {{
                    urlInput.value = {json.dumps(live_base)};
                    urlInput.dispatchEvent(new Event('input', {{ bubbles: true }}));
                  }}
                  const runBtn = [...document.querySelectorAll('#backend-inspector button')].find((b) => b.textContent.includes('요청 실행'));
                  runBtn?.click();
                  for (let i = 0; i < 40; i++) {{
                    if (document.querySelector('#backend-inspector .bx-drift')) break;
                    await new Promise((r) => setTimeout(r, 100));
                  }}
                  await new Promise((r) => setTimeout(r, 200));
                  const drift = document.querySelector('#backend-inspector .bx-drift');
                  const resultLine = [...document.querySelectorAll('#backend-inspector .bx-body .row')].find((r) => r.querySelector('.m-badge') && r.textContent.includes('HTTP '));
                  return {{
                    driftText: drift?.textContent || '',
                    driftFailed: drift ? drift.classList.contains('fail') : null,
                    driftHead: drift?.querySelector('strong')?.textContent || '',
                    resultLine: resultLine?.textContent || '',
                    codeOut: (document.querySelector('#backend-inspector .bx-code')?.textContent || '').slice(0, 160),
                  }};
                }})()
            ''')
            # 실호출 결과(실행 결과 줄에 '실서버 응답')이고, 계약 불일치(fail) 배너가 아니어야 한다('일치' 글자만 보면 '불일치'에도 통과함)
            check('브라우저 인스펙터에서 실제 로컬 Conduit 백엔드 실호출 결과가 실서버 응답이고 계약 불일치 배너가 아님',
                  '실서버 응답' in live_ui['resultLine'] and live_ui['driftFailed'] is False and live_ui['driftHead'].startswith('✓'),
                  live_ui)
            if SHOTS_DIR:
                cdp.screenshot(os.path.join(SHOTS_DIR, '03-matrix-live-runner-verified.png'))

            # 5) 시연 모드로 복귀 전환 애니메이션 + 콘솔 에러 0건 확인
            exit_info = cdp.eval_js('''
                (async () => {
                  document.getElementById('mode-demo').click();
                  const hadExitScan = document.documentElement.classList.contains('anim-exit-backend');
                  await new Promise((r) => setTimeout(r, 520));
                  const host = document.getElementById('backend-inspector');
                  return {
                    hadExitScan,
                    inspectorInert: host.hasAttribute('inert') && host.getAttribute('aria-hidden') === 'true',
                    isBackendClass: document.documentElement.classList.contains('is-backend'),
                    restoredBg: getComputedStyle(document.body).backgroundColor,
                    xrayHidden: document.getElementById('xray-layer').hidden,
                    errors: window.__e2eErrors || [],
                  };
                })()
            ''')
            check('시연 모드로 자연스럽게 복귀(스캔빔 역전환 · 라이트 배경 복원 · X-Ray 숨김 · 숨은 인스펙터는 inert·aria-hidden · JS 오류 0건)',
                  exit_info['hadExitScan'] is True
                  and exit_info['inspectorInert'] is True
                  and exit_info['isBackendClass'] is False
                  and exit_info['restoredBg'] == 'rgb(233, 237, 241)'
                  and exit_info['xrayHidden'] is True
                  and exit_info['errors'] == [],
                  exit_info)
            # ==================================================================
            # Phase F. 인스펙터의 편집·코멘트 흐름(작업본 · 고정 버전+세션 · 끼워 넣기 · 고객)
            # ==================================================================
            ui_sid = ui_sess['id']
            # 계약과 다른 JSON 을 돌려주는 백엔드: 필수 필드 누락(불일치)과 미선언 필드(unexpected)가 늘 함께 나온다
            wrong_srv = FixedBackend('wrong')
            wrong_base = wrong_srv.start()
            bundle_work = c.call('admin', 'GET', '/p/conduit-ade/api/versions/work/backend?view=internal')[1]
            linked = {iid: ents for iid, ents in (bundle_work.get('interfaceEntities') or {}).items() if ents}
            pair = next(((a, b) for a in linked for b in linked if linked[a][0] != linked[b][0]), None)
            check('작업본에 연결 엔티티가 서로 다른 인터페이스 둘이 있음(엔티티 고르기 시험 재료)', pair is not None, linked)

            # F1) 작업본: 펼침 목록 값이 다시 그린 뒤에도 고른 값, 삭제 버튼은 확인한 뒤에만 지움
            page_js(cdp, f'''
                hookPatches();
                await selectVersion('work');
                $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick'));
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('페이로드').click();
                await until(() => insp().querySelector('[data-fk="fd-section"]'));
            ''')
            sel_ui = page_js(cdp, '''
                const section = () => insp().querySelector('[data-fk="fd-section"]');
                const show = (s) => s ? { value: s.value, shown: s.options[s.selectedIndex]?.textContent || null } : null;
                section().value = 'request'; section().dispatchEvent(new Event('change'));
                await wait(150);
                const afterRequest = show(section());
                const type = insp().querySelector('[data-fk="fd-type"]');
                type.value = 'integer'; type.dispatchEvent(new Event('change'));
                section().value = 'params'; section().dispatchEvent(new Event('change'));
                await wait(150);
                const r = { afterRequest, afterParams: show(section()), type: show(insp().querySelector('[data-fk="fd-type"]')), loc: show(insp().querySelector('[data-fk="fd-loc"]')) };
                section().value = 'response'; section().dispatchEvent(new Event('change'));
                await wait(150);
                // 삭제 버튼은 누르면 확인창이 뜨고, 닫으면 아무것도 보내지 않는다
                const rows = () => [...insp().querySelectorAll('.bx-table tbody tr')];
                const before = rows().length;
                const x = insp().querySelector('.bx-table tbody button[data-fk^="remove-"]');
                window.__patches = [];
                x.click();
                r.dialogOpen = Boolean(await until(() => $('dlg-confirm').open, 3000));
                r.dialogText = $('cf-text').textContent;
                $('dlg-confirm').querySelector('[data-close]').click();
                await wait(300);
                r.patchesAfterCancel = window.__patches.length;
                r.rowsKept = rows().length === before;
                return r;
            ''')
            check('계약 편집기의 펼침 목록이 다시 그린 뒤에도 고른 구분·타입을 보임(보이는 값과 보낼 값이 같음)',
                  sel_ui['afterRequest']['value'] == 'request' and sel_ui['afterRequest']['shown'].startswith('요청')
                  and sel_ui['afterParams']['value'] == 'params' and sel_ui['type']['value'] == 'integer' and sel_ui['loc']['value'] == 'query',
                  sel_ui)
            check('계약 항목 삭제 버튼은 확인창을 띄우고, 닫으면 지우지 않음(PATCH 없음)',
                  sel_ui['dialogOpen'] is True and '작업본에서 지웁니다' in sel_ui['dialogText'] and sel_ui['patchesAfterCancel'] == 0 and sel_ui['rowsKept'] is True,
                  sel_ui)

            # F2) 1-클릭 계약 등록: 서버가 추정한 타입으로, 설명은 지어 넣지 않고(빈 칸) 출처는 내부 메모로만
            #     단추를 찾기 전에 이번 실행의 결과가 왔는지 먼저 기다린다(앞 실행 결과에 남아 있던 등록 단추를 집지 않게, UX-22):
            #     실행 요청의 응답이 오고, 실행 단추가 다시 눌리게 된 뒤 그려진 판정 요약 줄을 본다
            reg_ui = page_js(cdp, f'''
                if (!window.__simHook) {{
                  window.__simHook = true; window.__simDone = 0;
                  const origFetch = window.fetch.bind(window);
                  window.fetch = async (url, opts) => {{ const res = await origFetch(url, opts); if (String(url).includes('/api/backend/simulate')) window.__simDone++; return res; }};
                }}
                tabBtn('실행').click();
                await until(() => insp().querySelector('[data-fk="rn-live"]'));
                insp().querySelector('[data-fk="rn-live"]').click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                base.value = {json.dumps(wrong_base)}; base.dispatchEvent(new Event('input'));
                const slug = insp().querySelector('[data-fk="rn-path-slug"]');
                if (slug) {{ slug.value = 'ade-e2e-verified'; slug.dispatchEvent(new Event('input')); }}
                // 펼침 목록(확인할 것)은 .bx-form 밖이어도 인스펙터의 어두운 색(UX-35)
                const expectSel = insp().querySelector('[data-fk="rn-expect"]');
                const expectStyle = expectSel ? {{ bg: getComputedStyle(expectSel).backgroundColor, color: getComputedStyle(expectSel).color }} : null;
                const simBefore = window.__simDone;
                const summaryBefore = insp().querySelector('[data-fk="drift-summary"]');
                insp().querySelector('[data-fk="rn-run"]').click();
                const fresh = await until(() => window.__simDone > simBefore && !insp().querySelector('[data-fk="rn-run"]')?.disabled
                                              && insp().querySelector('[data-fk="drift-summary"]') && insp().querySelector('[data-fk="drift-summary"]') !== summaryBefore, 12000);
                if (!fresh) return {{ error: 'no fresh result', simDone: window.__simDone, drift: insp().querySelector('.bx-drift')?.textContent || '' }};
                const reg = await until(() => insp().querySelector('[data-fk^="register-"]'), 10000);
                if (!reg) return {{ error: 'no register button', drift: insp().querySelector('.bx-drift')?.textContent || '' }};
                const title = reg.getAttribute('title') || '';
                const name = reg.getAttribute('data-fk').slice('register-'.length);
                window.__patches = [];
                reg.click();
                await until(() => window.__patches.length > 0);
                await settle();
                return {{
                  name, title, body: window.__patches[0]?.body ?? null, toast: $('toast').textContent,
                  // 등록한 이름은 결과 칸에서 '미선언'·등록 단추로 다시 보이지 않고 '계약에 등록함'으로 보인다
                  registerLeft: Boolean(insp().querySelector(`[data-fk="register-${{CSS.escape(name)}}"]`)),
                  registeredLine: insp().querySelector('[data-fk="registered"]')?.textContent || '',
                  undeclaredLine: [...insp().querySelectorAll('.bx-drift span')].map((x) => x.textContent).find((t) => t.startsWith('미선언 응답 필드')) || '',
                  summary: insp().querySelector('[data-fk="drift-summary"]')?.textContent || '',
                  expectStyle,
                }};
            ''')
            check("실호출 '확인할 것' 펼침 목록은 .bx-form 밖이어도 인스펙터 입력 칸과 같은 어두운 바탕·밝은 글자(흰 바탕에 밝은 글자로 읽히지 않는 일 없음)",
                  ((reg_ui or {}).get('expectStyle') or {}).get('bg') == 'rgb(2, 10, 5)' and ((reg_ui or {}).get('expectStyle') or {}).get('color') == 'rgb(220, 255, 232)',
                  (reg_ui or {}).get('expectStyle'))
            check('1-클릭 등록 뒤 결과 칸에 그 이름의 등록 단추가 남지 않고 계약에 등록함으로 보임(다시 눌러 필수가 되돌아가지 않게)',
                  (reg_ui or {}).get('registerLeft') is False and (reg_ui or {}).get('name', '?') in (reg_ui or {}).get('registeredLine', '')
                  and (reg_ui or {}).get('name', '?') not in (reg_ui or {}).get('undeclaredLine', ''),
                  {k: (reg_ui or {}).get(k) for k in ('name', 'registerLeft', 'registeredLine', 'undeclaredLine')})
            check("1-클릭 등록 뒤 판정 요약 줄은 실행했을 때의 판정이라고 '(등록 전 판정)'을 붙여, 바로 아래 '계약에 등록함'과 어긋나지 않음",
                  (reg_ui or {}).get('summary', '').endswith('(등록 전 판정)'),
                  {k: (reg_ui or {}).get(k) for k in ('name', 'summary', 'registeredLine')})
            reg_body = (reg_ui or {}).get('body') or {}
            reg_payload = reg_body.get('payload') or {}
            guessed = re.search(r'\(([^()]+)\) 항목 추가', (reg_ui or {}).get('title', ''))
            check('1-클릭 등록 본문: 서버가 추정한 타입 · 빈 설명 · 출처는 internalNote(내부 메모)',
                  bool(guessed) and reg_payload.get('type') == guessed.group(1) and reg_payload.get('desc') == ''
                  and '응답에서 발견' in (reg_payload.get('internalNote') or '') and reg_payload.get('name') == reg_ui.get('name'),
                  reg_ui)
            work_ext = json.dumps(c.call('dev', 'GET', '/p/conduit-ade/api/versions/work/model?view=external')[1], ensure_ascii=False)
            work_int = json.dumps(c.call('dev', 'GET', '/p/conduit-ade/api/versions/work/model?view=internal')[1], ensure_ascii=False)
            check('1-클릭 등록 뒤 회의용(고객) 원본에는 도구가 지어 넣은 설명이 없고, 출처는 내부용 보기에만 있음',
                  '응답에서 감지된' not in work_ext and '백엔드 모드에서 추가한' not in work_ext and '응답에서 발견' not in work_ext and '응답에서 발견' in work_int,
                  reg_ui.get('name'))

            # F3) 검색 칸: 실제 키 입력이 칸에 남고(단축키로 새지 않음), 고른 API 가 바뀌면 앞 API 의 실행 결과·등록 단추가 없다
            other_if = pair[1] if pair and pair[1] != get_art_if['id'] else (pair[0] if pair else None)
            page_js(cdp, '''
                const q = insp().querySelector('[data-fk="search"]');
                q.focus();
            ''')
            type_keys(cdp, other_if or 'IF-')
            search_ui = page_js(cdp, '''
                await wait(300);
                const q = insp().querySelector('[data-fk="search"]');
                return {
                  value: q.value,
                  focused: document.activeElement === q,
                  mode: document.getElementById('mode-backend').getAttribute('aria-pressed'),
                  shown: shownIf(),
                  drift: Boolean(insp().querySelector('.bx-drift')),
                  register: insp().querySelectorAll('[data-fk^="register-"]').length,
                };
            ''')
            check('검색 칸에 친 글자가 그대로 남고 초점도 남음(다음 글자가 단축키로 가 모드가 바뀌지 않음)',
                  search_ui['value'] == other_if and search_ui['focused'] is True and search_ui['mode'] == 'true',
                  search_ui)
            check('검색으로 다른 API 가 골라지면 앞 API 의 실행 결과와 계약 등록 단추가 없음',
                  search_ui['shown'] == other_if and search_ui['drift'] is False and search_ui['register'] == 0,
                  search_ui)
            page_js(cdp, '''
                const q = insp().querySelector('[data-fk="search"]');
                q.value = ''; q.dispatchEvent(new Event('input')); q.blur();
                await wait(200);
            ''')

            # F4) 엔티티 컬럼 추가: 인터페이스를 바꾼 뒤에는 지금 보이는 엔티티로 간다
            if pair:
                ent_ui = page_js(cdp, f'''
                    await pickApi({json.dumps(pair[0])});
                    tabBtn('데이터').click();
                    await until(() => insp().querySelector('[data-fk="cd-entity"]'));
                    const first = insp().querySelector('[data-fk="cd-entity"]').value;
                    await pickApi({json.dumps(pair[1])});
                    await until(() => insp().querySelector('[data-fk="cd-entity"]'));
                    const sel = insp().querySelector('[data-fk="cd-entity"]');
                    const shown = sel.options[sel.selectedIndex]?.textContent || '';
                    const name = insp().querySelector('[data-fk="cd-name"]');
                    name.value = 'e2e_note'; name.dispatchEvent(new Event('input'));
                    const desc = insp().querySelector('[data-fk="cd-desc"]');
                    desc.value = '브라우저 시험이 넣은 메모 칸'; desc.dispatchEvent(new Event('input'));
                    window.__patches = [];
                    insp().querySelector('[data-fk="cd-apply"]').click();
                    await until(() => window.__patches.length > 0);
                    await settle();
                    return {{ first, value: sel.value, shown, body: window.__patches[0]?.body ?? null }};
                ''')
                check('인터페이스를 바꾼 뒤 컬럼 반영은 지금 보이는 엔티티로 감(펼침 목록 값 · 보낸 entityId · payload 에 unique 없음)',
                      ent_ui['first'] == linked[pair[0]][0] and ent_ui['value'] == linked[pair[1]][0] and ent_ui['shown'].startswith(linked[pair[1]][0])
                      and (ent_ui.get('body') or {}).get('entityId') == linked[pair[1]][0] and 'unique' not in ((ent_ui.get('body') or {}).get('payload') or {}),
                      ent_ui)

            # F5) API 카드는 키보드로 고른다(Tab 으로 가서 Enter)
            page_js(cdp, f'''
                tabBtn('페이로드').click();
                await wait(150);
                insp().querySelector('.bx-api-pick[data-fk="api-{get_art_if['id']}"]').focus();
            ''')
            press_enter(cdp)
            kb_ui = page_js(cdp, f'''
                await wait(300);
                const pick = insp().querySelector('.bx-api-pick[data-fk="api-{get_art_if['id']}"]');
                return {{ shown: shownIf(), pressed: pick?.getAttribute('aria-pressed'), tag: pick?.tagName, focused: document.activeElement === pick }};
            ''')
            check('API 카드 고르기는 단추라 키보드(Enter)로 고르고, 고른 뒤에도 초점이 그 카드에 남음',
                  kb_ui['shown'] == get_art_if['id'] and kb_ui['pressed'] == 'true' and kb_ui['tag'] == 'BUTTON' and kb_ui['focused'] is True,
                  kb_ui)

            # F13) 작업본 편집기: 상태 번호로 기존 오류의 코드·조건을 채운다(폼의 기본 코드로 기존 코드를 덮지 않음)
            work_iface = lambda: next(i for i in json.loads(read_text(os.path.join(proj_dir, 'design', 'model.json')))['interfaces'] if i['id'] == get_art_if['id'])
            err_seed = c.call('admin', 'PATCH', '/p/conduit-ade/api/backend/contract', {
                'op': 'upsert_field', 'interfaceId': get_art_if['id'], 'section': 'errors',
                'payload': {'status': 401, 'code': 'AUTH_REQUIRED', 'when': '로그인 토큰이 없을 때'},
            })
            check('오류 코드 채움 시험 재료: 401 오류 응답 등록', err_seed[0] == 200, err_seed[1])
            err_ui = page_js(cdp, f'''
                await selectVersion('work');
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick'));
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('페이로드').click();
                const section = await until(() => insp().querySelector('[data-fk="fd-section"]'));
                section.value = 'errors'; section.dispatchEvent(new Event('change'));
                const status = await until(() => insp().querySelector('[data-fk="fd-status"]'));
                status.value = '401'; status.dispatchEvent(new Event('input')); status.dispatchEvent(new Event('change'));
                await wait(100);
                const r = {{ code: insp().querySelector('[data-fk="fd-code"]').value, when: insp().querySelector('[data-fk="fd-when"]').value }};
                const when = insp().querySelector('[data-fk="fd-when"]');
                when.value = '로그인 토큰이 없거나 만료되었을 때(고침)'; when.dispatchEvent(new Event('input'));
                window.__patches = [];
                insp().querySelector('[data-fk="fd-apply"]').click();
                await until(() => window.__patches.length > 0);
                await settle();
                r.sent = window.__patches[0]?.body?.payload ?? null;
                const sec2 = insp().querySelector('[data-fk="fd-section"]');
                sec2.value = 'response'; sec2.dispatchEvent(new Event('change'));
                await wait(150);
                return r;
            ''')
            saved_err = next((e for e in work_iface()['contract'].get('errors', []) if e.get('status') == 401), None)
            check('오류 상태 번호를 적으면 기존 오류의 코드·조건을 채우고, 조건만 고쳐도 코드는 그대로 남음',
                  err_ui.get('code') == 'AUTH_REQUIRED' and err_ui.get('when') == '로그인 토큰이 없을 때' and (err_ui.get('sent') or {}).get('code') == 'AUTH_REQUIRED'
                  and (saved_err or {}).get('code') == 'AUTH_REQUIRED' and (saved_err or {}).get('when') == '로그인 토큰이 없거나 만료되었을 때(고침)',
                  {'ui': err_ui, 'saved': saved_err})

            # F14) 기존 필드 이름을 적고 설명 칸을 실제 마우스로 누르면 초점이 그 칸에 남고, 이어 친 글자는 칸에 들어감(단축키로 가지 않음)
            resp_fields = work_iface()['contract'].get('response', [])
            fill = next((f for f in resp_fields if f.get('desc') and not f['name'].startswith('item.')), None) or next(iter(resp_fields), None)
            check('이름 채움 시험 재료: 응답 필드가 있음', fill is not None, resp_fields)
            if fill:
                page_js(cdp, '''
                    const name = insp().querySelector('[data-fk="fd-name"]');
                    name.scrollIntoView({ block: 'center' });
                    name.value = ''; name.dispatchEvent(new Event('input'));
                    name.focus();
                ''')
                type_keys(cdp, fill['name'])
                pos = page_js(cdp, '''
                    // 반영 알림(토스트)이 떠 있는 채로 누른다. 알림을 설명 칸 바로 위에 띄워 두어도(겹침) 누름은 아래 칸으로 가야 한다
                    const r = insp().querySelector('[data-fk="fd-desc"]').getBoundingClientRect();
                    const t = $('toast');
                    t.textContent = '작업본 반영 완료: 알림이 설명 칸을 덮은 시험';
                    t.hidden = false;
                    Object.assign(t.style, { left: `${r.left + r.width / 2}px`, top: `${r.top - 6}px`, bottom: 'auto' });
                    await wait(50);
                    const q = t.getBoundingClientRect();
                    window.__toastOverDesc = !t.hidden && q.left <= r.left + r.width / 2 && q.right >= r.left + r.width / 2 && q.top <= r.top + r.height / 2 && q.bottom >= r.top + r.height / 2;
                    return [r.left + r.width / 2, r.top + r.height / 2];
                ''')
                click_at(cdp, pos[0], pos[1])
                focus_ui = page_js(cdp, '''
                    await wait(200);
                    const el = document.activeElement;
                    const t = $('toast');
                    const r = { active: el?.getAttribute('data-fk') || el?.tagName || '', desc: insp().querySelector('[data-fk="fd-desc"]')?.value ?? null, toastOver: window.__toastOverDesc === true };
                    t.style.left = ''; t.style.top = ''; t.style.bottom = ''; t.hidden = true;
                    return r;
                ''')
                cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': 'End', 'code': 'End', 'windowsVirtualKeyCode': 35, 'nativeVirtualKeyCode': 35})
                cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': 'End', 'code': 'End', 'windowsVirtualKeyCode': 35, 'nativeVirtualKeyCode': 35})
                type_keys(cdp, ' b1')
                focus_after = page_js(cdp, '''
                    await wait(250);
                    const r = { desc: insp().querySelector('[data-fk="fd-desc"]')?.value ?? null, backend: $('mode-backend').getAttribute('aria-pressed'), active: document.activeElement?.getAttribute('data-fk') || '' };
                    for (const fk of ['fd-name', 'fd-desc']) {
                      const el = insp().querySelector(`[data-fk="${fk}"]`);
                      if (el) { el.value = ''; el.dispatchEvent(new Event('input')); }
                    }
                    document.activeElement?.blur();
                    // 이 시험이 실패해 친 글자가 단축키로 가 백엔드 모드가 꺼졌어도 다음 시험이 끌려가지 않게 되돌려 둔다
                    if ($('mode-backend').getAttribute('aria-pressed') !== 'true') { $('mode-backend').click(); await until(() => insp().querySelector('.bx-api-pick')); await wait(300); }
                    return r;
                ''')
                want_desc = fill.get('desc') or ''
                check('기존 필드 이름을 적고 설명 칸을 누르면 그 칸에 초점과 기존 설명이 있고, 이어 친 글자(b 포함)가 칸에 들어가 모드가 그대로',
                      focus_ui.get('active') == 'fd-desc' and focus_ui.get('desc') == want_desc
                      and focus_after.get('backend') == 'true' and focus_after.get('desc') == want_desc + ' b1' and focus_after.get('active') == 'fd-desc',
                      {'name': fill['name'], 'focus': focus_ui, 'after': focus_after})
                check('반영 알림(토스트)이 설명 칸을 덮고 떠 있어도 누름은 그 칸으로 가고(알림이 가로채지 않음) 이어 친 글이 칸에 들어감',
                      focus_ui.get('toastOver') is True and focus_ui.get('active') == 'fd-desc' and focus_after.get('desc') == want_desc + ' b1',
                      {'focus': focus_ui, 'after': focus_after})

            # F15) 컬럼 [편집] 뒤 이름을 바꾸면 그 컬럼의 '이름 바꾸기'로 바로 보이고(칠 때마다), 엔티티를 바꾸면 고치기를 끝내고 비움(다른 테이블에 새 컬럼을 고치기처럼 만들지 않게)
            col_ui = page_js(cdp, f"await pickApi({json.dumps(pair[0] if pair else get_art_if['id'])});" + '''
                tabBtn('데이터').click();
                const edit = await until(() => insp().querySelector('[data-fk^="col-edit-"]'));
                if (!edit) return { error: 'no column edit button' };
                const orig = edit.getAttribute('data-fk').split('-').slice(-1)[0];
                edit.click();
                await wait(150);
                const title = () => insp().querySelector('[data-fk="cd-title"]')?.textContent || '';
                const apply = () => insp().querySelector('[data-fk="cd-apply"]')?.textContent || '';
                const r = { orig, editTitle: title(), editApply: apply() };
                const name = insp().querySelector('[data-fk="cd-name"]');
                // input 만 보낸다(change 를 기다리지 않고 글이 바뀌어야 한다)
                name.value = 'e2e_new_col_name'; name.dispatchEvent(new Event('input'));
                await wait(100);
                r.renamedTitle = title(); r.renamedApply = apply();
                r.entities = insp().querySelector('[data-fk="cd-entity"]')?.options.length || 0;
                if (r.entities > 1) {
                  insp().querySelector('[data-fk^="col-edit-"]').click();
                  await wait(150);
                  const sel = insp().querySelector('[data-fk="cd-entity"]');
                  sel.value = [...sel.options].map((o) => o.value).find((v) => v !== sel.value);
                  sel.dispatchEvent(new Event('change'));
                  await wait(150);
                  r.afterEntity = { title: title(), apply: apply(), name: insp().querySelector('[data-fk="cd-name"]').value, desc: insp().querySelector('[data-fk="cd-desc"]').value };
                }
                for (const fk of ['cd-name', 'cd-desc']) {
                  const el = insp().querySelector(`[data-fk="${fk}"]`);
                  el.value = ''; el.dispatchEvent(new Event('input'));
                }
                return r;
            ''')
            check("컬럼 [편집] 뒤 이름을 치면 곧바로 '컬럼 이름 바꾸기: <엔티티>.<원래> → <새 이름>'·'컬럼 이름 바꾸기'로 보이고, 엔티티를 바꾸면 고치기를 끝내고 이름·설명도 비움",
                  col_ui.get('editTitle', '').startswith('컬럼 고치기:') and col_ui.get('editApply') == '컬럼 고치기'
                  and col_ui.get('renamedTitle', '').startswith('컬럼 이름 바꾸기:') and col_ui.get('renamedTitle', '').endswith(f"{col_ui.get('orig')} → e2e_new_col_name")
                  and col_ui.get('renamedApply') == '컬럼 이름 바꾸기'
                  and (col_ui.get('entities', 0) < 2 or (col_ui['afterEntity']['title'] == '+ 엔티티 컬럼 추가 · 수정' and col_ui['afterEntity']['name'] == '' and col_ui['afterEntity']['desc'] == '')),
                  col_ui)

            # F16) 본문 스크롤: 다른 API·다른 탭은 맨 위에서 연다(실행 단추·판정이 보이게). 같은 API·탭을 다시 그릴 때만 읽던 자리를 지킨다
            scroll_ui = page_js(cdp, f'''
                tabBtn('페이로드').click();
                await wait(150);
                const body = () => insp().querySelector('.bx-body');
                body().scrollTop = body().scrollHeight;
                await wait(60);
                const r = {{ before: body().scrollTop }};
                btnIn(insp().querySelector('.bx-toolbar'), '전체 API').click();
                await wait(150);
                r.sameAfter = body().scrollTop;
                await pickApi({json.dumps(other_if or get_art_if['id'])});
                await wait(150);
                r.otherApi = body().scrollTop;
                body().scrollTop = body().scrollHeight;
                await wait(60);
                tabBtn('실행').click();
                await wait(150);
                r.otherTab = body().scrollTop;
                const run = insp().querySelector('[data-fk="rn-run"]').getBoundingClientRect();
                const br = body().getBoundingClientRect();
                r.runVisible = run.top >= br.top - 1 && run.bottom <= br.bottom + 1;
                await pickApi({json.dumps(get_art_if['id'])});
                return r;
            ''')
            check('다른 API·다른 탭은 본문 맨 위에서 열리고(실행 단추가 보임), 같은 API·탭을 다시 그릴 때는 읽던 자리를 지킴',
                  scroll_ui['before'] > 50 and abs(scroll_ui['sameAfter'] - scroll_ui['before']) <= 2 and scroll_ui['otherApi'] == 0
                  and scroll_ui['otherTab'] == 0 and scroll_ui['runVisible'] is True,
                  scroll_ui)

            # F17) 256KiB 에서 잘린 JSON 응답은 'JSON 이 아닌 응답'이 아니라 잘려서 읽지 않았다고 알림
            big_ui = page_js(cdp, f'''
                tabBtn('실행').click();
                await until(() => insp().querySelector('[data-fk="rn-live"]'));
                insp().querySelector('[data-fk="rn-live"]').click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                base.value = {json.dumps(big_base)}; base.dispatchEvent(new Event('input'));
                const slug = insp().querySelector('[data-fk="rn-path-slug"]');
                if (slug) {{ slug.value = 'big-response'; slug.dispatchEvent(new Event('input')); }}
                insp().querySelector('[data-fk="rn-run"]').click();
                await until(() => insp().querySelector('[data-fk="rn-text-note"]'), 10000);
                await wait(200);
                const r = {{ read: insp().querySelector('[data-fk="rn-truncated"]')?.textContent || '', note: insp().querySelector('[data-fk="rn-text-note"]')?.textContent || '',
                            shown: [...insp().querySelectorAll('.bx-body pre.bx-code')].pop()?.textContent.length || 0 }};
                // 같은 크기의 HTML(프록시 오류 화면 등)은 JSON 이 잘린 것처럼 말하지 않고 content-type 을 알린다
                const base2 = insp().querySelector('[data-fk="rn-base"]');
                base2.value = {json.dumps(bightml_base)}; base2.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-run"]').click();
                await until(() => (insp().querySelector('[data-fk="rn-text-note"]')?.textContent || '').includes('text/html'), 10000);
                await wait(200);
                r.htmlNote = insp().querySelector('[data-fk="rn-text-note"]')?.textContent || '';
                return r;
            ''')
            check("256KiB 에서 잘린 JSON 응답은 '잘린 JSON 응답의 앞부분'과 실제로 보이는 글자 수(앞 16,384자)를 알리고, 서버가 읽은 양(256KB)과 섞지 않음",
                  big_ui['read'] == '응답이 커서 앞 256KB만 읽음' and big_ui['note'].startswith('잘린 JSON 응답의 앞부분') and '앞 16,384자만 보임' in big_ui['note']
                  and '256KB' not in big_ui['note'] and 'JSON 이 아닌 응답' not in big_ui['note'] and big_ui['shown'] == 16 * 1024,
                  big_ui)
            check("256KiB 에서 잘린 HTML 응답은 'JSON 이 아닌 응답(text/html)의 앞부분'으로 알리고 JSON 이 잘린 것처럼 말하지 않음",
                  big_ui['htmlNote'].startswith('JSON 이 아닌 응답(text/html)의 앞부분') and '앞 16,384자만 보임' in big_ui['htmlNote'] and '잘린 JSON' not in big_ui['htmlNote'],
                  big_ui)

            # F18) 1440 폭(양쪽 패널을 편 기본 인스펙터 390px)에서 계약·컬럼 표의 단추가 인스펙터 안에 있고 설명이 읽힘. 화면 폭 단추는 줄지 않음
            narrow = {}
            for width in (1440, 1280):
                cdp.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': 900, 'deviceScaleFactor': 1, 'mobile': False})
                narrow[width] = page_js(cdp, '''
                    await wait(800);
                    document.body.classList.remove('no-left', 'no-right');
                    if (document.getElementById('stage-split')?.classList.contains('is-expanded')) insp().querySelector('[data-fk="head-expand"]').click();
                    await wait(600);
                    tabBtn('페이로드').click();
                    await wait(300);
                    const ir = insp().getBoundingClientRect();
                    const outside = () => [...insp().querySelectorAll('.bx-table td.bx-act button')].filter((b) => { const q = b.getBoundingClientRect(); return q.right > ir.right + 0.5 || q.left < ir.left - 0.5; }).length;
                    const minDesc = () => { const ws = [...insp().querySelectorAll('.bx-table td.bx-desc')].map((td) => td.getBoundingClientRect().width); return ws.length ? Math.round(Math.min(...ws)) : -1; };
                    const r = { width: Math.round(ir.width), payloadButtons: insp().querySelectorAll('.bx-table td.bx-act button').length, payloadOutside: outside(), payloadDesc: minDesc() };
                    tabBtn('데이터').click();
                    await wait(300);
                    Object.assign(r, { entityButtons: insp().querySelectorAll('.bx-table td.bx-act button').length, entityOutside: outside(), entityDesc: minDesc() });
                    const seg = $('width-seg');
                    r.segFits = seg.getBoundingClientRect().width + 1 >= seg.scrollWidth;
                    r.segHit = [...seg.querySelectorAll('button')].every((b) => { const q = b.getBoundingClientRect(); return document.elementFromPoint(q.left + q.width * 0.8, q.top + q.height / 2) === b; });
                    tabBtn('페이로드').click();
                    await wait(150);
                    return r;
                ''')
            cdp.send('Emulation.clearDeviceMetricsOverride')
            page_js(cdp, 'await wait(600);')
            n1440 = narrow[1440]
            check('1440 폭 기본 인스펙터에서 계약·컬럼 표의 [편집]·[삭제]·[코멘트] 가 인스펙터 안에 있고 설명 칸이 한 글자 폭이 아님',
                  n1440['width'] < 450 and n1440['payloadButtons'] > 0 and n1440['payloadOutside'] == 0 and n1440['payloadDesc'] >= 80
                  and n1440['entityButtons'] > 0 and n1440['entityOutside'] == 0 and n1440['entityDesc'] >= 80,
                  narrow)
            check('백엔드 모드의 안내문이 길어도 화면 폭 단추(PC·휴대폰)가 줄거나 가려지지 않음(1440 · 1280)',
                  all(narrow[w]['segFits'] is True and narrow[w]['segHit'] is True for w in (1440, 1280)),
                  narrow)

            # F6) 코멘트 근거: 근거와 백엔드 지시문은 확정한 세션의 확정본 코멘트로만 만든다(UX-17).
            #     확정한 세션(v0.2)의 코멘트를 근거로 고르면 근거를 잡은 채 작업본으로 옮기고, 이름(label) 없이 보낸다.
            #     작업본으로 옮겨도 고른 확정 세션은 남아(UX-35) 작업본에서 그 코멘트를 보며 고친다. 근거 칸에 글·발언자·세션을 보인다
            sess_now = c.call('admin', 'GET', f'/p/conduit-ade/api/sessions/{ui_sid}')[1]
            ui_comment = next((cm for cm in sess_now.get('comments', []) if not cm.get('internal')), None)
            check('브라우저에서 단 코멘트가 세션에 있음(근거 시험 재료)', ui_comment is not None, sess_now.get('comments'))
            basis_iid = (ui_comment or {}).get('target', {}).get('id', '').split(':')[0].split('.')[0]
            basis_sess = expect('근거 시험용 확정 세션 생성(v0.2)', 'admin', 'POST', '/p/conduit-ade/api/sessions', 201, {
                'versionId': 'v0.2', 'title': '백엔드 계약 확정 협의', 'date': '2026-11-28', 'owner': '시험 관리자',
            })
            bsid = basis_sess['id']
            basis_comment = expect('근거 시험용 코멘트 등록(고객 의견)', 'cust', 'POST', f'/p/conduit-ade/api/sessions/{bsid}/comments', 201, {
                'target': (ui_comment or {}).get('target'), 'kind': '의견', 'speaker': '고객', 'text': '목록 화면에서도 읽기 시간을 보여 주세요',
            })
            dropped_comment = expect('공유에서 뺄 코멘트 등록', 'cust', 'POST', f'/p/conduit-ade/api/sessions/{bsid}/comments', 201, {
                'target': (ui_comment or {}).get('target'), 'kind': '의견', 'speaker': '고객', 'text': '철회한 요청: 읽기 시간 숨기기',
            })
            expect('공유에서 뺄 코멘트를 공유 제외로 바꿈(근거 시험)', 'admin', 'PATCH', f"/p/conduit-ade/api/sessions/{bsid}/comments/{dropped_comment['id']}", 200, {'include': False})
            expect('근거 시험용 세션 확정', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{bsid}/share', 200, {})
            basis_ui = page_js(cdp, f'''
                window.__copied = [];
                navigator.clipboard.writeText = async (t) => {{ window.__copied.push(String(t)); }};
                // 방금 만든 확정 세션은 10초 받아 오기로 세션 목록에 들어오고, 버전을 다시 고르면 고르기 칸에 보인다
                const ss = $('sel-session');
                for (let i = 0; i < 8 && ![...ss.options].some((o) => o.value === {json.dumps(bsid)}); i++) {{
                  await selectVersion('v0.2');
                  if (![...ss.options].some((o) => o.value === {json.dumps(bsid)})) await wait(1500);
                }}
                if (![...ss.options].some((o) => o.value === {json.dumps(bsid)})) return {{ error: 'no confirmed session option', options: [...ss.options].map((o) => o.value) }};
                ss.value = {json.dumps(bsid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(bsid)});
                await wait(400);
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick'));
                await pickApi({json.dumps(basis_iid)});
                tabBtn('코멘트').click();
                const b = await until(() => insp().querySelector('[data-fk="basis-{basis_comment['id']}"]'));
                if (!b) return {{ error: 'no basis button', text: insp().innerText.slice(0, 600) }};
                const r = {{ refSelect: insp().querySelector('[data-fk="ref-session"]')?.value || '', droppedButton: Boolean(insp().querySelector('[data-fk="basis-{dropped_comment['id']}"]')),
                             excludedNote: insp().querySelector('[data-fk="ref-excluded"]')?.textContent || '', prompt: insp().querySelector('[data-fk="prompt-preview"]')?.textContent || '' }};
                b.click();
                await until(() => $('sel-version').value === 'work');
                await until(() => insp().querySelector('[data-fk="fd-name"]'));
                r.version = $('sel-version').value;
                r.chip = [...insp().querySelectorAll('.chip')].map((x) => x.textContent).find((t) => t.startsWith('근거:')) || '';
                r.detail = insp().querySelector('[data-fk="basis-detail"]')?.textContent || '';
                r.refBox = insp().querySelector('[data-fk="ref-comments"]')?.textContent || '';
                const name = insp().querySelector('[data-fk="fd-name"]');
                name.value = 'basisProbe'; name.dispatchEvent(new Event('input'));
                const desc = insp().querySelector('[data-fk="fd-desc"]');
                desc.value = '근거를 붙여 넣은 시험 필드'; desc.dispatchEvent(new Event('input'));
                window.__patches = [];
                insp().querySelector('[data-fk="fd-apply"]').click();
                await until(() => window.__patches.length > 0);
                await settle();
                r.body = window.__patches[0]?.body ?? null;
                r.chipAfter = [...insp().querySelectorAll('.chip')].some((x) => x.textContent.startsWith('근거:'));
                // 작업본에서 지시문을 만들면 작업본 계약 + 고른 확정 세션의 코멘트(공유 제외 빼고). cURL 은 실행 탭의 경로값·본문을 채운다
                tabBtn('코멘트').click();
                await until(() => insp().querySelector('[data-fk="copy-prompt"]'));
                r.workRefSelect = insp().querySelector('[data-fk="ref-session"]')?.value || '';
                // 반영할 확정 세션 펼침 목록: 인라인 색 없이 인스펙터 규칙(어두운 바탕·밝은 글자)으로 그린다(UX-35)
                const refSel = insp().querySelector('[data-fk="ref-session"]');
                r.refStyle = refSel ? {{ inline: refSel.getAttribute('style'), bg: getComputedStyle(refSel).backgroundColor, color: getComputedStyle(refSel).color }} : null;
                // 복사 옆에는 복사한 뒤 할 일이 한 줄로 있고, 복사 알림도 다음 할 일을 말한다(UX-54)
                r.copyNext = insp().querySelector('[data-fk="copy-next"]')?.textContent || '';
                insp().querySelector('[data-fk="copy-prompt"]').click();
                await wait(150);
                r.copyToast = $('toast').textContent;
                insp().querySelector('[data-fk="copy-curl"]').click();
                await wait(200);
                r.copiedPrompt = window.__copied[0] || '';
                r.copiedCurl = window.__copied[1] || '';
                r.pathValue = insp().querySelector('[data-fk="rn-path-slug"]')?.value ?? null;
                return r;
            ''')
            check("'반영할 확정 세션' 펼침 목록은 인라인 색 없이 인스펙터 규칙으로 어두운 바탕·밝은 글자",
                  ((basis_ui or {}).get('refStyle') or {}).get('inline') is None and ((basis_ui or {}).get('refStyle') or {}).get('bg') == 'rgb(2, 10, 5)'
                  and ((basis_ui or {}).get('refStyle') or {}).get('color') == 'rgb(220, 255, 232)',
                  (basis_ui or {}).get('refStyle'))
            check("[지시문 복사] 옆에 복사한 뒤 할 일(코드 에이전트에 붙여 넣기 · 세션 전체는 [설계 작업])이 한 줄로 있고, 복사 알림도 다음 할 일을 말함",
                  '코드 에이전트에 붙여 넣어' in (basis_ui or {}).get('copyNext', '') and '[설계 작업]' in (basis_ui or {}).get('copyNext', '')
                  and (basis_ui or {}).get('copyToast') == '백엔드 수정 지시문을 복사했습니다 · 다음: 코드 에이전트에 붙여 넣으십시오',
                  {k: (basis_ui or {}).get(k) for k in ('copyNext', 'copyToast')})
            sent_basis = ((basis_ui or {}).get('body') or {}).get('basis')
            check('확정한 세션의 코멘트를 근거로 고르면 근거를 잡은 채 작업본으로 옮기고, 근거 칩을 보이며, 보낼 때는 세션·코멘트 번호만 보냄',
                  basis_ui.get('version') == 'work' and basis_ui.get('chip') == f"근거: {basis_comment['id']}"
                  and sent_basis == {'session': bsid, 'comment': basis_comment['id']} and basis_ui.get('chipAfter') is False,
                  basis_ui)
            check('근거 칸에 근거 코멘트의 발언자·세션(기준 버전)·글 앞부분을 보이고, 작업본에서도 고른 확정 세션의 코멘트를 읽기 전용으로 보임',
                  f'고객 · {bsid}(기준 v0.2)' in basis_ui.get('detail', '') and '목록 화면에서도' in basis_ui.get('detail', '')
                  and f'확정 코멘트 · {bsid}(기준 v0.2)' in basis_ui.get('refBox', '') and '목록 화면에서도 읽기 시간을' in basis_ui.get('refBox', '')
                  and '철회한 요청' not in basis_ui.get('refBox', '') and basis_ui.get('workRefSelect') == bsid,
                  {k: basis_ui.get(k) for k in ('detail', 'refBox', 'workRefSelect')})
            check('공유에서 뺀 코멘트는 근거 단추도 지시문도 없고(뺀 건수만 알림), 지시문은 확정 세션의 확정본 코멘트로 만듦',
                  basis_ui.get('refSelect') == bsid and basis_ui.get('droppedButton') is False and '1건은 넣지 않았습니다' in basis_ui.get('excludedNote', '')
                  and f'확정한 피드백 세션 {bsid}' in basis_ui.get('prompt', '') and '목록 화면에서도 읽기 시간을' in basis_ui.get('prompt', '') and '철회한 요청' not in basis_ui.get('prompt', ''),
                  {k: basis_ui.get(k) for k in ('refSelect', 'droppedButton', 'excludedNote', 'prompt')})
            check("작업본에서 복사한 지시문은 '계약 기준: 작업본(최신 계약)'과 확정 세션 코멘트를 담고, cURL 은 실행 탭의 경로값을 채움({slug} 자리 표시 없이)",
                  '계약 기준: 작업본(최신 계약)' in basis_ui.get('copiedPrompt', '') and '목록 화면에서도 읽기 시간을' in basis_ui.get('copiedPrompt', '')
                  and basis_ui.get('copiedCurl', '').startswith('curl -X GET ') and '{slug}' not in basis_ui.get('copiedCurl', '') and ':slug' not in basis_ui.get('copiedCurl', '')
                  and (basis_ui.get('pathValue') is None or str(basis_ui.get('pathValue')) in basis_ui.get('copiedCurl', '')),
                  {k: basis_ui.get(k) for k in ('copiedPrompt', 'copiedCurl', 'pathValue')})
            work_model_now = json.loads(read_text(os.path.join(proj_dir, 'design', 'model.json')))
            basis_saved = next((i.get('basis') for i in work_model_now['interfaces'] if i['id'] == basis_iid), None)
            check('작업본에 남은 근거의 이름은 서버가 세션 이름·일자·발언자로 만든 것',
                  basis_saved == {'session': bsid, 'comment': basis_comment['id'], 'label': '백엔드 계약 확정 협의(2026-11-28) 발주처 의견'},
                  basis_saved)
            # 지시문의 AS-IS 매핑 줄(UX-33): 리빌드 초안은 코드 위치를 asIs.internal(file·line·handler)에 둔다. 위치가 있으면 '파일:줄'을, 없으면 빈 괄호 없이 쓴다
            basis_itf_now = next((i for i in work_model_now['interfaces'] if i['id'] == basis_iid), {})
            asis_inner = ((basis_itf_now.get('asIs') or {}) if isinstance(basis_itf_now.get('asIs'), dict) else {}).get('internal') or {}
            asis_line = next((ln for ln in (basis_ui or {}).get('copiedPrompt', '').splitlines() if ln.startswith('AS-IS 매핑: ')), '')
            want_where = f"{asis_inner.get('file')}:{asis_inner.get('line')}" if asis_inner.get('file') and asis_inner.get('line') else asis_inner.get('file')
            check("백엔드 지시문의 AS-IS 매핑 줄은 리빌드 초안의 코드 위치(asIs.internal 의 파일:줄)를 쓰고 빈 괄호 '()'를 붙이지 않음",
                  asis_line != '' and '()' not in asis_line and (not want_where or want_where in asis_line),
                  {'line': asis_line, 'asIs': basis_itf_now.get('asIs')})
            # 확정 전 세션(ui_sid)을 고르면 그 코멘트는 '확정 전'으로 보이고 근거 단추가 없으며 지시문에는 넣지 않았다고 적는다(고른 확정 세션은 그대로)
            pending_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                await wait(400);
                await pickApi({json.dumps(basis_iid)});
                tabBtn('코멘트').click();
                await until(() => insp().querySelector('[data-fk="pending-note"]'));
                return {{
                  pendingCards: insp().querySelectorAll('[data-fk^="amend-pending-"]').length,
                  pendingBasis: [...insp().querySelectorAll('[data-fk^="amend-pending-"] [data-fk^="basis-"]')].length,
                  chip: [...insp().querySelectorAll('[data-fk^="amend-pending-"] .chip')].map((x) => x.textContent).includes('확정 전'),
                  refSelect: insp().querySelector('[data-fk="ref-session"]')?.value || '',
                  prompt: insp().querySelector('[data-fk="prompt-preview"]')?.textContent || '',
                }};
            ''')
            check("확정 전 세션의 코멘트는 '확정 전'으로 보이되 근거 단추가 없고, 지시문은 고른 확정 세션의 코멘트만 담으며 확정 전 코멘트는 넣지 않았다고 적음",
                  pending_ui.get('pendingCards', 0) > 0 and pending_ui.get('pendingBasis') == 0 and pending_ui.get('chip') is True and pending_ui.get('refSelect') == bsid
                  and f'확정 전 세션 {ui_sid}' in pending_ui.get('prompt', '') and (ui_comment or {}).get('text', '@@') not in pending_ui.get('prompt', ''),
                  pending_ui)

            # F27) 버전을 바꿔도 세션을 닫지 않는다(UX-35): 다른 버전의 세션은 읽기 전용으로 남아 코멘트가 그대로 보이고, 고치기·코멘트 단추는 없다.
            #      고르기 칸·상태 표시에 기준 버전과 '읽기 전용'을 보이고, [v0.2 버전으로 돌아가 코멘트 달기]로 돌아가면 다시 코멘트를 달 수 있다
            kept_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)} && $('session-status').textContent.startsWith('진행 중'), 6000);
                $('mode-demo').click();
                await wait(300);
                document.querySelector('[data-scope="all"]')?.click();
                await wait(150);
                const cards = () => document.querySelectorAll('#comment-list article').length;
                const editable = () => [...document.querySelectorAll('#comment-list article button')].some((b) => ['수정', '삭제'].includes(b.textContent));
                const itemButtons = () => document.querySelectorAll('#items button[title="이 항목에 코멘트"]').length;
                const r = {{ v02: {{ cards: cards(), editable: editable(), itemButtons: itemButtons() }} }};
                await selectVersion('work');
                await until(() => $('composer').textContent.includes('읽기만'), 6000);
                await wait(300);
                document.querySelector('[data-scope="all"]')?.click();
                await wait(150);
                r.work = {{ version: $('sel-version').value, session: $('sel-session').value, option: $('sel-session').selectedOptions[0]?.textContent || '',
                           pill: $('session-status').textContent, composer: $('composer').textContent,
                           back: document.querySelector('#composer [data-fk="session-back"]')?.textContent || '',
                           cards: cards(), editable: editable(), itemButtons: itemButtons() }};
                $('mode-comment').click();
                await wait(200);
                r.work.modeToast = $('toast').textContent;
                r.work.commentMode = $('mode-comment').getAttribute('aria-pressed');
                // 돌아가기는 앱이 v0.2 원본을 받아 화면을 다시 띄운 뒤에야 끝난다(고르기 칸 값·남은 화면의 data-screen 은 그 전에도 맞다)
                const backFrom = $('screen').contentDocument;
                document.querySelector('#composer [data-fk="session-back"]')?.click();
                await untilVersion('v0.2', backFrom);
                await wait(500);
                r.back = {{ version: $('sel-version').value, session: $('sel-session').value, pill: $('session-status').textContent,
                           backButton: Boolean(document.querySelector('#composer [data-fk="session-back"]')), itemButtons: itemButtons(), editable: editable() }};
                return r;
            ''')
            check("버전을 작업본으로 바꿔도 고른 세션(v0.2 · 진행 중)을 닫지 않고 읽기 전용으로 둠: 코멘트는 그대로 보이고 고치기·[코멘트] 단추가 없으며, 고르기 칸·상태 표시에 '기준 v0.2 · 읽기 전용'",
                  kept_ui['v02']['cards'] > 0 and kept_ui['v02']['editable'] is True and kept_ui['v02']['itemButtons'] > 0
                  and kept_ui['work']['version'] == 'work' and kept_ui['work']['session'] == ui_sid and '기준 v0.2 · 읽기 전용' in kept_ui['work']['option']
                  and '기준 v0.2 · 읽기 전용' in kept_ui['work']['pill'] and kept_ui['work']['cards'] == kept_ui['v02']['cards']
                  and kept_ui['work']['editable'] is False and kept_ui['work']['itemButtons'] == 0,
                  kept_ui)
            check("작업본에서 다른 버전의 세션이면 코멘트 칸이 '읽기만'과 돌아갈 길을 알리고, 코멘트 모드는 같은 말로 막으며, [v0.2 버전으로 돌아가 코멘트 달기]로 돌아가면 다시 코멘트를 달 수 있음",
                  '지금 보는 작업본에서는 코멘트를 읽기만 할 수 있습니다' in kept_ui['work']['composer'] and kept_ui['work']['back'] == 'v0.2 버전으로 돌아가 코멘트 달기'
                  and '읽기만' in kept_ui['work']['modeToast'] and kept_ui['work']['commentMode'] == 'false'
                  and kept_ui['back']['version'] == 'v0.2' and kept_ui['back']['session'] == ui_sid and '읽기 전용' not in kept_ui['back']['pill']
                  and kept_ui['back']['backButton'] is False and kept_ui['back']['itemButtons'] > 0 and kept_ui['back']['editable'] is True,
                  kept_ui)

            # F27b) 확정 세션(v0.2)을 작업본에서 읽기 전용으로 볼 때: 작업본으로는 세션을 열 수 없으므로 담당자 안내는 고정 버전을 먼저 고른 뒤
            #       [새 세션]을 누르라고 하고, 코멘트 칸에는 [새 세션] 대신 [v0.2 버전으로 돌아가기]만 둔다. v0.2 로 돌아오면 [새 세션]이 다시 있다
            shared_ro = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(bsid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(bsid)} && $('session-status').textContent.startsWith('확정'), 6000);
                $('mode-demo').click();
                await wait(300);
                const buttons = () => [...$('composer').querySelectorAll('button')].map((b) => b.textContent);
                await selectVersion('work');
                // v0.2 확정 세션의 코멘트 칸도 '읽기만'이라 그 글로는 기다릴 수 없다. 작업본을 그린 뒤에만 보이는 상태 표시('기준 v0.2 · 읽기 전용')를 기다린다
                await until(() => $('session-status').textContent.includes('기준 v0.2 · 읽기 전용'), 6000);
                const r = {{ work: {{ version: $('sel-version').value, session: $('sel-session').value, composer: $('composer').textContent, buttons: buttons(), pill: $('session-status').textContent }} }};
                const backFrom = $('screen').contentDocument;
                $('composer').querySelector('[data-fk="session-back"]')?.click();
                await untilVersion('v0.2', backFrom);
                await wait(500);
                r.v02 = {{ version: $('sel-version').value, session: $('sel-session').value, composer: $('composer').textContent, buttons: buttons() }};
                return r;
            ''')
            check("작업본에서 확정 세션(v0.2)을 읽기 전용으로 볼 때 담당자 안내는 '고정된 버전을 고른 뒤 [새 세션]'이고, 코멘트 칸에는 [v0.2 버전으로 돌아가기]만 있음(작업본으로는 세션을 열 수 없음)",
                  shared_ro['work']['version'] == 'work' and shared_ro['work']['session'] == bsid and '기준 v0.2 · 읽기 전용' in shared_ro['work']['pill']
                  and shared_ro['work']['composer'].startswith('확정해 공유한 세션(기준 v0.2)입니다. 읽기 전용입니다.')
                  and '위의 [버전]에서 고정된 버전을 고른 뒤 [새 세션]을 여세요.' in shared_ro['work']['composer']
                  and shared_ro['work']['buttons'] == ['v0.2 버전으로 돌아가기'],
                  shared_ro['work'])
            check("[v0.2 버전으로 돌아가기]로 돌아오면 같은 확정 세션이고, 안내는 '[새 세션]을 여세요'와 [새 세션] 단추",
                  shared_ro['v02']['version'] == 'v0.2' and shared_ro['v02']['session'] == bsid and shared_ro['v02']['buttons'] == ['새 세션']
                  and '[새 세션]을 여세요.' in shared_ro['v02']['composer'] and '고정된 버전을 고른 뒤' not in shared_ro['v02']['composer'],
                  shared_ro['v02'])

            # F28) 공유에서 뺀 코멘트(include=false, UX-17): 내부용 보기에서는 '공유 제외' 표시와 함께 보이고, 회의용 보기에서는 목록·건수·검토 표에서 빠진다
            excl_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') {{ $('view-internal').click(); await wait(900); }}
                const ss = $('sel-session');
                ss.value = {json.dumps(bsid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(bsid)});
                document.querySelector('[data-scope="all"]')?.click();
                const ids = () => [...document.querySelectorAll('#comment-list article')].map((a) => a.querySelector('.mono')?.textContent || '');
                await until(() => ids().includes({json.dumps(dropped_comment['id'])}) && ids().includes({json.dumps(basis_comment['id'])}), 6000);
                await wait(300);
                const card = (id) => [...document.querySelectorAll('#comment-list article')].find((a) => a.querySelector('.mono')?.textContent === id)?.textContent || '';
                const review = () => {{
                  $('btn-review').click();
                  const out = {{ rows: [...document.querySelectorAll('#rv-body tbody tr')].map((tr) => tr.querySelector('.mono')?.textContent || ''),
                                excludedChips: [...document.querySelectorAll('#rv-body tbody tr.is-excluded .chip')].map((x) => x.textContent),
                                count: $('rv-count').textContent, hidden: document.querySelector('#rv-body [data-fk="rv-hidden"]')?.textContent || '' }};
                  $('dlg-review').close();
                  return out;
                }};
                const r = {{ internal: {{ ids: ids(), count: $('n-comments').textContent, pill: $('session-status').textContent, dropped: card({json.dumps(dropped_comment['id'])}), review: review() }} }};
                $('view-external').click();
                await until(() => !ids().includes({json.dumps(dropped_comment['id'])}), 6000);
                await wait(400);
                r.external = {{ ids: ids(), count: $('n-comments').textContent, pill: $('session-status').textContent, review: review() }};
                $('view-internal').click();
                await until(() => ids().includes({json.dumps(dropped_comment['id'])}), 6000);
                await wait(400);
                return r;
            ''')
            dropped_id, kept_id = dropped_comment['id'], basis_comment['id']
            check("공유에서 뺀 코멘트는 내부용 보기의 목록·검토 표에 '공유 제외' 표시와 함께 보이고, 건수는 모두 셈",
                  dropped_id in excl_ui['internal']['ids'] and kept_id in excl_ui['internal']['ids'] and '공유 제외' in excl_ui['internal']['dropped']
                  and excl_ui['internal']['count'] == str(len(excl_ui['internal']['ids'])) and dropped_id in excl_ui['internal']['review']['rows']
                  and '공유 제외' in excl_ui['internal']['review']['excludedChips'] and excl_ui['internal']['review']['count'].startswith('코멘트 2건 · 공유 대상 1건 · 제외 1건'),
                  excl_ui['internal'])
            check("회의용 보기에서는 공유에서 뺀 코멘트가 목록·건수·상태 표시·검토 표에서 빠지고, 검토 표는 숨긴 건수를 알림",
                  dropped_id not in excl_ui['external']['ids'] and kept_id in excl_ui['external']['ids']
                  and excl_ui['external']['count'] == str(len(excl_ui['internal']['ids']) - 1) and f"코멘트 {len(excl_ui['internal']['ids']) - 1}" in excl_ui['external']['pill']
                  and dropped_id not in excl_ui['external']['review']['rows'] and excl_ui['external']['review']['count'] == '코멘트 1건 · 회의용 보기에서 숨김 1건'
                  and excl_ui['external']['review']['hidden'] == '공유에서 뺀 코멘트 1건은 회의용 보기에서 숨겼습니다.',
                  excl_ui['external'])

            # F28b) 회의용 보기의 검토 표에 숨긴 코멘트(내부 메모·공유 제외)만 있으면 '코멘트가 없다'고 하지 않고 '회의용 보기에 보일 코멘트가 없습니다'와
            #       숨긴 건수(내부 메모 1건과 공유에서 뺀 코멘트 1건)를 알림. 내부용 보기에서는 두 행이 그대로 보임.
            #       같은 세션에서, 이모지가 대상 이름을 자르는 자리에 걸린 글(UTF-16 반쪽 글자)도 코멘트 대상 이름으로 보낼 수 있음(clipUnits). 끝에 세션을 폐기한다
            hid_sess = expect('숨긴 코멘트만 있는 세션 생성(v0.2)', 'admin', 'POST', '/p/conduit-ade/api/sessions', 201, {
                'versionId': 'v0.2', 'title': '회의용 숨김 확인', 'date': '2026-11-29', 'owner': '시험 관리자',
            })
            hid_sid = hid_sess['id']
            hid_target = (ui_comment or {}).get('target')
            expect('숨김 확인 세션에 내부 메모 등록', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{hid_sid}/comments', 201, {
                'target': hid_target, 'kind': '의견', 'speaker': '우리', 'internal': True, 'text': '우리끼리 확인할 메모',
            })
            hid_ex = expect('숨김 확인 세션에 공유에서 뺄 코멘트 등록', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{hid_sid}/comments', 201, {
                'target': hid_target, 'kind': '의견', 'speaker': '고객', 'text': '회의에서 철회한 의견',
            })
            expect('숨김 확인 세션의 코멘트를 공유 제외로 바꿈', 'admin', 'PATCH', f"/p/conduit-ade/api/sessions/{hid_sid}/comments/{hid_ex['id']}", 200, {'include': False})
            hid_ui = page_js(cdp, f'''
                const SID = {json.dumps(hid_sid)};
                const ss = $('sel-session');
                // 방금 만든 세션은 10초 받아 오기로 세션 목록에 들어오고, 버전을 다시 고르면 고르기 칸에 보인다
                for (let i = 0; i < 10 && ![...ss.options].some((o) => o.value === SID); i++) {{
                  await selectVersion('v0.2');
                  if (![...ss.options].some((o) => o.value === SID)) await wait(1500);
                }}
                if (![...ss.options].some((o) => o.value === SID)) return {{ error: 'no session option', options: [...ss.options].map((o) => o.value) }};
                ss.value = SID; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === SID && $('session-status').textContent.startsWith('진행 중'), 6000);
                const review = () => {{
                  $('btn-review').click();
                  const out = {{ rows: document.querySelectorAll('#rv-body tbody tr').length, empty: document.querySelector('#rv-body [data-fk="rv-empty"]')?.textContent || '',
                                hidden: document.querySelector('#rv-body [data-fk="rv-hidden"]')?.textContent || '', count: $('rv-count').textContent }};
                  $('dlg-review').close();
                  return out;
                }};
                if ($('view-external').getAttribute('aria-pressed') !== 'true') {{ $('view-external').click(); await wait(900); }}
                const r = {{ external: review() }};
                $('view-internal').click();
                await until(() => $('view-internal').getAttribute('aria-pressed') === 'true', 6000);
                await wait(900);
                r.internal = review();
                // 대상 이름: 앞 59단위에서 자르는 글의 끝이 이모지(두 단위)의 가운데면 반쪽을 '�'로 바꿔 보낸다(Rust 쪽과 같은 이름).
                // 반쪽 글자를 그대로 보내면 서버가 요청을 읽지 못한다(그 항목에 코멘트를 달 수 없던 문제)
                const pm = await import(new URL('app/prose-model.js', location.href).href);
                const para = '가'.repeat(58) + '😀' + '끝끝';
                const label = pm.parseProse('# 시험 문서\\n\\n' + para, {{ no: '99' }}).sections.flatMap((s) => s.blocks).find((b) => b.kind === 'p')?.target.label ?? '';
                const post = async (name) => (await fetch(`api/sessions/${{SID}}/comments`, {{ method: 'POST', headers: {{ 'content-type': 'application/json' }},
                  body: JSON.stringify({{ target: {{ type: 'section', id: 'D99-0-b1', label: name, context: '', screen: '', state: '' }}, kind: '의견', speaker: '우리', text: `대상 이름 시험 ${{name.length}}` }}) }})).status;
                r.label = label;
                r.labelBroken = /[\\uD800-\\uDFFF]/.test(label);
                r.clipped = pm.clipUnits('가😀', 2);
                r.status = await post(label);
                r.naiveStatus = await post(para.slice(0, 59) + '…');
                const sess = await (await fetch(`api/sessions/${{SID}}`)).json();
                r.stored = (sess.comments || []).filter((c) => c.target?.id === 'D99-0-b1').map((c) => c.target.label);
                return r;
            ''')
            check("회의용 보기의 검토 표에 숨긴 코멘트만 있으면 '회의용 보기에 보일 코멘트가 없습니다'와 숨긴 건수(내부 메모 1건과 공유에서 뺀 코멘트 1건)를 알림",
                  (hid_ui.get('external') or {}).get('rows') == 0 and (hid_ui.get('external') or {}).get('empty') == '회의용 보기에 보일 코멘트가 없습니다.'
                  and (hid_ui.get('external') or {}).get('hidden') == '내부 메모 1건과 공유에서 뺀 코멘트 1건은 회의용 보기에서 숨겼습니다. 확정 전에 내부용 보기로 바꿔 함께 검토하십시오.'
                  and (hid_ui.get('external') or {}).get('count') == '코멘트 0건 · 회의용 보기에서 숨김 2건',
                  hid_ui.get('external') or hid_ui)
            check('내부용 보기의 검토 표에는 숨김 확인 세션의 두 코멘트가 그대로 있고 빈 안내가 없음',
                  (hid_ui.get('internal') or {}).get('rows') == 2 and (hid_ui.get('internal') or {}).get('empty') == ''
                  and (hid_ui.get('internal') or {}).get('count') == '코멘트 2건 · 공유 대상 1건 · 제외 1건',
                  hid_ui.get('internal') or hid_ui)
            check("코멘트 대상 이름을 자르는 자리에 이모지가 걸리면 반쪽 글자 대신 '�'로 바꿔(Rust 쪽 이름과 같음) 서버가 받음. 예전처럼 반쪽 글자를 보내면 서버가 요청을 읽지 못함",
                  hid_ui.get('label') == '가' * 58 + '\ufffd…' and hid_ui.get('labelBroken') is False and hid_ui.get('clipped') == '가\ufffd'
                  and hid_ui.get('status') == 201 and hid_ui.get('stored') == ['가' * 58 + '\ufffd…'] and (hid_ui.get('naiveStatus') or 0) >= 400,
                  {k: hid_ui.get(k) for k in ('label', 'labelBroken', 'clipped', 'status', 'naiveStatus', 'stored')})
            expect('숨김 확인 세션 폐기(뒤 시험에 남기지 않음)', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{hid_sid}/discard', 200, {'reason': '시험 끝'})

            # F29) AS-IS 표시(UX-33): 리빌드 초안은 화면의 원본 경로를 internal.asIsSource 에, 인터페이스의 코드 위치를 asIs.internal(file·line·handler)에 둔다.
            #      내부용 보기에서는 화면 항목 카드와 호출 흐름 카드에 그 값이 보이고(빈 괄호 없음), 회의용 보기에서는 AS-IS 칩이 아예 없다
            model_v02_int = c.call('dev', 'GET', '/p/conduit-ade/api/versions/v0.2/model?view=internal')[1]
            asis_screen = next((s for s in model_v02_int.get('screens', []) if (s.get('internal') or {}).get('asIsSource')), None)
            asis_pick = None
            for a in model_v02_int.get('actions', []):
                itf = next((i for i in model_v02_int.get('interfaces', []) if i['id'] == a.get('interface')), None)
                inner = ((itf or {}).get('asIs') or {}).get('internal') or {}
                host = next((s for s in model_v02_int.get('screens', []) if any(e.get('action') == a['id'] for e in s.get('elements', []))), None)
                if inner.get('file') and host:
                    asis_pick = {'action': a['id'], 'screen': host['id'], 'file': inner['file'], 'line': inner.get('line'), 'handler': inner.get('handler') or ''}
                    break
            check('리빌드 초안의 화면·인터페이스에 새 자리의 AS-IS 값이 있음(시험 재료)', asis_screen is not None and asis_pick is not None,
                  {'screen': (asis_screen or {}).get('internal'), 'pick': asis_pick})
            if asis_screen and asis_pick:
                asis_ui = page_js(cdp, f'''
                    const openScreen = async (id) => {{
                      document.querySelector('[data-left="screens"]').click();
                      await wait(100);
                      [...document.querySelectorAll('#nav-screens .nav-item')].find((b) => b.querySelector('.s')?.textContent === id)?.click();
                      await until(() => $('screen').contentDocument?.body?.dataset.screen === id, 6000);
                      await wait(300);
                      document.querySelector('[data-right="items"]').click();
                      await wait(150);
                    }};
                    await selectVersion('v0.2');
                    $('mode-demo').click();
                    await wait(300);
                    await openScreen({json.dumps(asis_screen['id'])});
                    const r = {{ screenChip: document.querySelector('#items [data-fk="screen-as-is"]')?.textContent || '' }};
                    await openScreen({json.dumps(asis_pick['screen'])});
                    [...document.querySelectorAll('#items button')].find((b) => b.textContent === '▶ ' + {json.dumps(asis_pick['action'])})?.click();
                    await until(() => document.querySelector('#flow-current [data-fk="flow-as-is"]'), 4000);
                    r.flowLine = document.querySelector('#flow-current [data-fk="flow-as-is"]')?.textContent || '';
                    $('view-external').click();
                    await until(() => $('view-external').getAttribute('aria-pressed') === 'true' && !document.querySelector('#flow-current [data-fk="flow-as-is"]'), 6000);
                    await wait(500);
                    await openScreen({json.dumps(asis_screen['id'])});
                    r.external = {{ chips: document.querySelectorAll('#items .chip.as-is, #flow-current .chip.as-is').length,
                                   text: document.querySelector('#items')?.textContent + ' ' + (document.querySelector('#flow-current')?.textContent || '') }};
                    $('view-internal').click();
                    await until(() => $('view-internal').getAttribute('aria-pressed') === 'true' && document.querySelector('#items [data-fk="screen-as-is"]'), 6000);
                    await wait(400);
                    return r;
                ''')
                where = f"{asis_pick['file']}:{asis_pick['line']}" if asis_pick.get('line') else asis_pick['file']
                check("내부용 보기: 화면 항목 카드의 AS-IS 칩은 internal.asIsSource 를, 호출 흐름 카드는 asIs.internal 의 파일:줄 · 처리 함수를 보임(빈 괄호 없음)",
                      asis_screen['internal']['asIsSource'] in asis_ui.get('screenChip', '') and where in asis_ui.get('flowLine', '')
                      and (not asis_pick['handler'] or f"{where} · {asis_pick['handler']}" in asis_ui.get('flowLine', '')) and '()' not in asis_ui.get('flowLine', ''),
                      {'ui': asis_ui, 'pick': asis_pick, 'screen': asis_screen['internal']})
                check('회의용 보기: 화면 항목 카드·호출 흐름 카드에 AS-IS 칩과 소스 경로가 없음',
                      asis_ui.get('external', {}).get('chips') == 0 and asis_pick['file'] not in asis_ui.get('external', {}).get('text', '')
                      and asis_screen['internal']['asIsSource'] not in asis_ui.get('external', {}).get('text', ''),
                      asis_ui.get('external'))
                # F29b) 백엔드 API 목록 카드의 AS-IS 표시도 내부용 보기에서만: 내부용 보기에서는 마우스를 올리면 기존 API 와 코드 위치(파일:줄 · 처리 함수)가 보이고,
                #       회의용 보기에서는 목록 카드에 AS-IS 표시가 없다(화면 항목·호출 흐름 카드와 같은 규칙)
                asis_if = next((a.get('interface') for a in model_v02_int.get('actions', []) if a['id'] == asis_pick['action']), '')
                api_asis = page_js(cdp, f'''
                    await selectVersion('v0.2');
                    if ($('view-internal').getAttribute('aria-pressed') !== 'true') {{ $('view-internal').click(); await wait(900); }}
                    if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                    await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'), 8000);
                    const scopeAll = btnIn(insp().querySelector('.bx-toolbar'), '전체 API');
                    if (scopeAll && scopeAll.getAttribute('aria-pressed') !== 'true') {{ scopeAll.click(); await wait(150); }}
                    const chipOf = () => insp().querySelector({json.dumps(f'[data-fk="api-as-is-{asis_if}"]')});
                    await until(() => chipOf(), 6000);
                    const r = {{ internal: {{ chip: chipOf()?.textContent || '', title: chipOf()?.getAttribute('title') || '', all: insp().querySelectorAll('.bx-api-card .chip.as-is').length }} }};
                    $('view-external').click();
                    await until(() => $('view-external').getAttribute('aria-pressed') === 'true' && insp().querySelector('.bx-api-card') && !insp().querySelector('.bx-api-card .chip.as-is'), 8000);
                    await wait(600);
                    r.external = {{ all: insp().querySelectorAll('.bx-api-card .chip.as-is').length, cards: insp().querySelectorAll('.bx-api-card').length,
                                   titles: [...insp().querySelectorAll('.bx-api-card [title]')].map((x) => x.getAttribute('title')).join(' | ') }};
                    $('view-internal').click();
                    await until(() => $('view-internal').getAttribute('aria-pressed') === 'true' && insp().querySelector('.bx-api-card .chip.as-is'), 8000);
                    await wait(400);
                    $('mode-demo').click();
                    await wait(600);
                    return r;
                ''')
                check("백엔드 API 목록 카드(내부용 보기)의 AS-IS 표시는 마우스를 올리면 기존 API 와 코드 위치(파일:줄 · 처리 함수)를 보임",
                      bool(asis_if) and api_asis['internal']['chip'] == 'AS-IS' and api_asis['internal']['all'] >= 1 and where in api_asis['internal']['title']
                      and (not asis_pick['handler'] or f"{where} · {asis_pick['handler']}" in api_asis['internal']['title']) and '()' not in api_asis['internal']['title'],
                      {'ui': api_asis.get('internal'), 'if': asis_if, 'pick': asis_pick})
                check('회의용 보기: 백엔드 API 목록 카드에 AS-IS 표시와 소스 경로가 없음',
                      api_asis['external']['all'] == 0 and api_asis['external']['cards'] > 0 and asis_pick['file'] not in api_asis['external']['titles'],
                      api_asis.get('external'))

            # F30) 머리띠(UX-원래 있던 문제): 1024·1280 폭의 담당자 보기(세션을 고른 상태)에서도 [검토 · 확정]·모드·보기 단추가 잘리지 않고 눌림.
            #      한 줄에 다 들어가지 않으면 오른쪽 묶음이 아랫줄로 내려가고, 머리띠가 가로로 밀리지 않는다
            page_js(cdp, f'''
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)} && $('session-status').textContent.startsWith('진행 중'), 6000);
            ''')
            top_ui = {}
            for width in (1024, 1280):
                cdp.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': 800, 'deviceScaleFactor': 1, 'mobile': False})
                top_ui[width] = page_js(cdp, '''
                    await wait(800);
                    const top = document.querySelector('.top');
                    const hit = (el) => { const q = el.getBoundingClientRect(); return q.width > 0 && q.left >= -0.5 && q.right <= window.innerWidth + 0.5
                                            && document.elementFromPoint(q.left + q.width / 2, q.top + q.height / 2) === el; };
                    return { review: hit($('btn-review')), backend: hit($('mode-backend')), internal: hit($('view-internal')), session: hit($('sel-session')),
                             pill: !$('session-status').hidden, overflow: top.scrollWidth > top.clientWidth + 1, height: Math.round(top.getBoundingClientRect().height) };
                ''')
            cdp.send('Emulation.clearDeviceMetricsOverride')
            page_js(cdp, 'await wait(600);')
            check('1024·1280 폭 담당자 보기(세션 상태 표시까지)에서 [검토 · 확정]·[백엔드 API]·[내부용]·세션 고르기가 화면 안에서 눌리고 머리띠가 가로로 넘치지 않음',
                  all(top_ui[w]['review'] is True and top_ui[w]['backend'] is True and top_ui[w]['internal'] is True and top_ui[w]['session'] is True
                      and top_ui[w]['pill'] is True and top_ui[w]['overflow'] is False for w in (1024, 1280)),
                  top_ui)

            # F7) 고치던 코멘트 보호(확인창) · 미리 채운 글은 쓰던 글 뒤에 붙임
            edit_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                await wait(400);
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick'));
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('페이로드').click();
                await until(() => insp().querySelector('.bx-table tbody tr'));
                document.querySelector('[data-scope="all"]')?.click();
                await wait(150);
                const card = await until(() => [...document.querySelectorAll('#comment-list article')].find((a) => btnIn(a, '수정')));
                btnIn(card, '수정').click();
                await wait(150);
                const ta = () => document.querySelector('#composer textarea');
                const head = () => document.querySelector('#composer strong')?.textContent || '';
                const original = ta().value;
                ta().value = original + ' (고친 글)'; ta().dispatchEvent(new Event('input'));
                const row = () => insp().querySelector('.bx-table tbody tr');
                row().click();
                const r = {{ dialog: Boolean(await until(() => $('dlg-confirm').open, 3000)) }};
                $('dlg-confirm').querySelector('[data-close]').click();
                await wait(250);
                r.keptHead = head(); r.keptText = ta().value.endsWith('(고친 글)');
                row().click();
                await until(() => $('dlg-confirm').open, 3000);
                $('cf-ok').click();
                await wait(300);
                r.afterHead = head(); r.afterText = ta().value;
                // 새 코멘트로 쓰던 글이 있을 때 '코멘트로 기록'은 그 글 뒤에 붙인다
                ta().value = 'E2E 쓰던 글'; ta().dispatchEvent(new Event('input'));
                tabBtn('실행').click();
                await until(() => insp().querySelector('[data-fk="rn-live"]'));
                insp().querySelector('[data-fk="rn-live"]').click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                base.value = {json.dumps(wrong_base)}; base.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-run"]').click();
                const rec = await until(() => btnIn(insp().querySelector('.bx-drift'), '코멘트로 기록'), 10000);
                if (!rec) return {{ ...r, error: 'no record button', drift: insp().querySelector('.bx-drift')?.textContent || '' }};
                rec.click();
                await wait(300);
                r.merged = ta().value;
                r.kind = document.querySelector('#composer .comment-choice select')?.value || '';
                r.toast = $('toast').textContent;
                return r;
            ''')
            check('고치던 코멘트에서 표의 행을 누르면 확인창: 닫으면 고치던 글이 남고, 확인하면 새 코멘트로 비움',
                  edit_ui.get('dialog') is True and edit_ui.get('keptHead', '').endswith('수정') and edit_ui.get('keptText') is True
                  and edit_ui.get('afterHead') == '새 코멘트' and edit_ui.get('afterText') == '',
                  edit_ui)
            check("쓰던 글이 있으면 '코멘트로 기록'의 글은 줄을 바꿔 뒤에 붙고 종류가 바뀌며 알림이 뜸",
                  (edit_ui.get('merged') or '').startswith('E2E 쓰던 글\n') and '미선언 필드' in (edit_ui.get('merged') or '')
                  and edit_ui.get('kind') == '결정 필요' and '뒤에' in (edit_ui.get('toast') or ''),
                  edit_ui)

            # F8·F9) 코멘트 따라가기: 코멘트 모드의 인터페이스 코멘트는 08 정의서로(모드 그대로), 백엔드 모드의 다른 API 필드 코멘트는 그 API 를 보임
            page_screen = page_js(cdp, "return $('screen').contentDocument?.body?.dataset.screen || ''")
            bound = next((sb.get('interfaces', []) for sb in (bundle_work.get('screenBindings') or []) if sb.get('screenId') == page_screen), [])
            unbound = next((i['id'] for i in model_v1['interfaces'] if i['id'] not in bound), None)
            c_doc = expect('화면에 묶이지 않은 인터페이스 코멘트 등록(처리 흐름 카드와 같은 대상)', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{ui_sid}/comments', 201, {
                'target': {'type': 'interface', 'id': get_art_if['id'], 'label': f"{get_art_if['method']} {get_art_if['path']}", 'screen': '', 'state': ''},
                'kind': '질문', 'speaker': '우리', 'text': '정의서로 가는지 보는 코멘트',
            })
            c_unb = expect('이 화면에 묶이지 않은 API 의 응답 필드 코멘트 등록', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{ui_sid}/comments', 201, {
                'target': {'type': 'api-field', 'id': f'{unbound}:response.items', 'label': '응답 목록', 'screen': page_screen, 'state': ''},
                'kind': '의견', 'speaker': '우리', 'text': '다른 API 를 보이는지 보는 코멘트',
            })
            follow_ui = page_js(cdp, f'''
                const ss = $('sel-session');
                ss.value = ''; ss.dispatchEvent(new Event('change')); await wait(300);
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                await wait(400);
                $('mode-comment').click();
                document.querySelector('[data-scope="all"]')?.click();
                await wait(200);
                const line = await until(() => document.querySelector('#comment-list article[data-target="{get_art_if['id']}"] button.target'));
                [...document.querySelectorAll('#comment-list article[data-target="{get_art_if['id']}"]')].find((a) => a.textContent.includes('정의서로 가는지'))?.querySelector('button.target')?.click();
                await wait(500);
                const r = {{ screenId: $('screen-id').textContent, title: $('screen-title').textContent, comment: $('mode-comment').getAttribute('aria-pressed'), backend: $('mode-backend').getAttribute('aria-pressed') }};
                // 화면으로 돌아가 백엔드 모드 · 이 화면 API 범위에서 다른 API 필드 코멘트를 누른다
                [...document.querySelectorAll('#nav-screens .nav-item')].find((b) => b.textContent.includes({json.dumps(page_screen)}))?.click();
                await until(() => $('screen-id').textContent === {json.dumps(page_screen)});
                await wait(400);
                $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick'));
                btnIn(insp().querySelector('.bx-toolbar'), '이 화면 API')?.click();
                await wait(200);
                r.scopeBefore = btnIn(insp().querySelector('.bx-toolbar'), '이 화면 API')?.getAttribute('aria-pressed');
                document.querySelector('[data-scope="all"]')?.click();
                await wait(150);
                const unb = await until(() => document.querySelector('#comment-list article[data-target="{unbound}:response.items"] button.target'));
                unb?.click();
                await wait(500);
                r.shown = shownIf();
                r.tab = [...insp().querySelectorAll('.bx-tabs button')].find((b) => b.getAttribute('aria-pressed') === 'true')?.textContent || '';
                return r;
            ''')
            check('코멘트 모드에서 화면에 묶이지 않은 인터페이스 코멘트를 누르면 08 인터페이스 정의서를 열고 모드는 그대로',
                  follow_ui['screenId'] == '문서' and follow_ui['title'].startswith('08') and follow_ui['comment'] == 'true' and follow_ui['backend'] == 'false',
                  follow_ui)
            check('백엔드 모드(이 화면 API 범위)에서 이 화면에 묶이지 않은 API 필드 코멘트를 누르면 그 API 를 보임',
                  follow_ui['scopeBefore'] == 'true' and follow_ui['shown'] == unbound and follow_ui['tab'].startswith('페이로드'),
                  {**follow_ui, 'unbound': unbound})

            # F10) 백엔드 모드에서 새 세션을 시작해도 인스펙터는 닫히지 않음(데스크톱 앱과 같음)
            ns_ui = page_js(cdp, '''
                $('btn-new-session').click();
                await until(() => $('dlg-session').open);
                $('ns-title').value = 'E2E 백엔드 모드 새 세션';
                $('ns-owner').value = '시험 담당';
                $('form-session').requestSubmit();
                await until(() => !$('dlg-session').open);
                await wait(600);
                return { backend: $('mode-backend').getAttribute('aria-pressed'), inert: insp().hasAttribute('inert'), toast: $('toast').textContent };
            ''')
            check('백엔드 모드에서 새 세션을 시작해도 모드는 백엔드이고 인스펙터가 닫히지 않음',
                  ns_ui['backend'] == 'true' and ns_ui['inert'] is False and '세션을 시작했습니다' in ns_ui['toast'],
                  ns_ui)
            # F19) 내부용 보기에서 [회의용]을 누르면 새 번들이 오기 전에도(번들 응답을 0.8초 늦춤) 지시문 탭과 FEEDEV 지시문이 보이지 않음.
            #      회의용 보기(관리자)의 인스펙터·화면 배지·안내문에는 작업본·실호출·도구 표기가 없음
            flash_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                await wait(300);
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') {{ $('view-internal').click(); await wait(700); }}
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => tabBtn('에이전트'));
                tabBtn('에이전트').click();
                await wait(200);
                const r = {{ before: Boolean(tabBtn('에이전트')) && insp().innerText.includes('FEEDEV') }};
                const orig = window.fetch;
                window.fetch = (url, opts) => String(url).includes('/backend?view=external') ? new Promise((res) => setTimeout(res, 800)).then(() => orig(url, opts)) : orig(url, opts);
                const seen = [];
                const obs = new MutationObserver(() => seen.push(Boolean(tabBtn('에이전트')) || insp().innerText.includes('FEEDEV')));
                obs.observe(insp(), {{ childList: true, subtree: true, characterData: true }});
                $('view-external').click();
                await wait(1800);
                obs.disconnect();
                window.fetch = orig;
                Object.assign(r, {{ renders: seen.length, leaked: seen.filter(Boolean).length, external: $('view-external').getAttribute('aria-pressed') }});
                const texts = await shownTexts();
                r.tabs = [...insp().querySelectorAll('.bx-tabs button')].map((b) => b.textContent.trim());
                r.leakWords = leaksIn(texts);
                r.leakLines = r.leakWords.map((p) => texts.flatMap((t) => t.split('\\n')).find((l) => new RegExp(p).test(l)));
                r.hint = $('mode-hint').textContent;
                $('view-internal').click();
                await wait(800);
                return r;
            ''')
            check('[회의용]으로 바꾸면 새 번들이 오기 전에도 지시문 탭·FEEDEV 지시문이 보이지 않음',
                  flash_ui['before'] is True and flash_ui['renders'] > 0 and flash_ui['leaked'] == 0 and flash_ui['external'] == 'true',
                  flash_ui)
            check("관리자의 회의용 보기 인스펙터·화면 배지·안내문과 툴팁(title)에 작업본·실호출·도구 표기(X-Ray·Mock·Drift·onLoad·SYS://·매트릭스)와 영어 덧말(OK·EMPTY·(Rules)·Request)이 없음",
                  flash_ui['leakWords'] == [] and len(flash_ui['tabs']) == 3 and flash_ui['hint'] == '화면 요소를 눌러 API 확인',
                  flash_ui)
            # F24) 내부용 보기에서 레거시를 실호출한 뒤 [회의용]으로 바꾸면(UX-13): 실호출 결과(이 컴퓨터 주소·실제 응답 본문·차이)와
            #      내부용에서 친 경로값이 회의용 보기에 남지 않는다. 내부용으로 돌아와도 앞 결과는 버려져 있다(다시 실행해야 보임)
            leak_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') {{ $('view-internal').click(); await wait(700); }}
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-title')?.textContent === 'API X-Ray' && insp().querySelector('.bx-tabs'));
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'))).click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                base.value = {json.dumps(live_base)}; base.dispatchEvent(new Event('input'));
                const slug = insp().querySelector('[data-fk="rn-path-slug"]');
                if (slug) {{ slug.value = 'ade-e2e-verified'; slug.dispatchEvent(new Event('input')); }}
                insp().querySelector('[data-fk="rn-run"]').click();
                await until(() => (insp().innerText || '').includes('실서버 응답'), 10000);
                await wait(200);
                const r = {{ before: insp().innerText.includes('127.0.0.1') && insp().innerText.includes('ADE 백엔드 모드 실호출 검증 아티클') }};
                $('view-external').click();
                await until(() => insp().querySelector('.bx-title')?.textContent === '백엔드 API' && insp().querySelector('.bx-tabs'), 8000);
                await wait(300);
                const runner = tabBtn('응답');
                runner?.click();
                await wait(250);
                const t = insp().innerText;
                Object.assign(r, {{ host: t.includes('127.0.0.1'), live: t.includes('실서버 응답'), body: t.includes('ADE 백엔드 모드 실호출 검증 아티클'), typed: [...insp().querySelectorAll('input')].some((i) => i.value === 'ade-e2e-verified'),
                                   drift: Boolean(insp().querySelector('.bx-drift')), leakWords: leaksIn([t]), runnerTab: Boolean(runner) }});
                $('view-internal').click();
                await until(() => insp().querySelector('.bx-title')?.textContent === 'API X-Ray' && insp().querySelector('.bx-tabs'), 8000);
                await wait(300);
                tabBtn('실행').click();
                await wait(250);
                r.backLive = insp().innerText.includes('실서버 응답');
                return r;
            ''')
            check('내부용에서 실호출한 결과(이 컴퓨터 주소·레거시 응답 본문·판정)와 친 경로값이 [회의용]으로 바꾼 뒤의 응답 확인 탭에 남지 않고, 내부용으로 돌아와도 버려져 있음',
                  leak_ui.get('before') is True and leak_ui.get('runnerTab') is True and leak_ui.get('host') is False and leak_ui.get('live') is False
                  and leak_ui.get('body') is False and leak_ui.get('typed') is False and leak_ui.get('drift') is False and leak_ui.get('leakWords') == []
                  and leak_ui.get('backLive') is False,
                  leak_ui)
            # F25) 고정 버전(v0.2)을 보며 세션 없이 실호출해 차이가 나오면(UX-53): 다음 할 일([작업본에서 계약에 반영], 세션을 여는 길)과
            #      [결과 복사](판정·차이만 담은 Markdown, 응답 본문·이 컴퓨터 주소는 뺌)를 보이고, [작업본에서 계약에 반영]은 작업본으로 옮겨 같은 요청을 다시 보낸다
            next_ui = page_js(cdp, f'''
                window.__copied = [];
                navigator.clipboard.writeText = async (t) => {{ window.__copied.push(String(t)); }};
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = ''; ss.dispatchEvent(new Event('change'));
                await wait(400);
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-title')?.textContent === 'API X-Ray' && insp().querySelector('.bx-tabs'));
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'))).click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                base.value = {json.dumps(wrong_base)}; base.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-run"]').click();
                const box = await until(() => insp().querySelector('[data-fk="rn-next"]'), 10000);
                if (!box) return {{ error: 'no next steps', text: insp().innerText.slice(0, 600) }};
                const r = {{ next: box.textContent, toWork: Boolean(insp().querySelector('[data-fk="rn-to-work"]')), noSession: insp().querySelector('[data-fk="rn-no-session"]')?.textContent || '',
                             registerOnVersion: Boolean(insp().querySelector('[data-fk^="register-"]')), expect: insp().querySelector('[data-fk="rn-expect"]')?.value ?? null,
                             cookieNote: insp().querySelector('[data-fk="rn-cookie-note"]')?.textContent || '' }};
                insp().querySelector('[data-fk="rn-copy-result"]').click();
                await wait(200);
                r.md = window.__copied[0] || '';
                insp().querySelector('[data-fk="rn-to-work"]').click();
                await until(() => $('sel-version').value === 'work', 8000);
                // 작업본에서 다시 보낸 결과(버전을 바꾸면 앞 결과는 버리므로 '실서버 응답'은 새로 보낸 결과다)와 작업본에서 고치는 안내
                const again = await until(() => insp().innerText.includes('실서버 응답') && insp().querySelector('[data-fk="rn-next"]'), 10000);
                r.afterVersion = $('sel-version').value;
                r.liveAfter = Boolean(again);
                r.editHere = Boolean(insp().querySelector('[data-fk="rn-edit-here"]'));
                r.toWorkAfter = Boolean(insp().querySelector('[data-fk="rn-to-work"]'));
                r.head = insp().querySelector('.bx-head .chip')?.textContent || '';
                // 작업본에서 다시 보낸 결과의 코멘트 안내: 작업본으로는 세션을 열 수 없으니 고정 버전을 고른 뒤 [새 세션](web-6)
                r.noSessionWork = insp().querySelector('[data-fk="rn-no-session"]')?.textContent || '';
                r.composerWork = $('composer').textContent;
                return r;
            ''')
            # v0.2 에는 진행 중 세션(ui_sid)이 있어, 세션을 고르지 않은 채면 새 세션을 열라고 하지 않고 [피드백 세션]에서 고르라고 한다(코멘트 칸 안내와 같은 판단)
            check("고정 버전에서 세션 없이 실호출해 차이가 나오면 '다음 할 일'에 [작업본에서 계약에 반영]과 세션을 여는 길(이 버전의 진행 중 세션 고르기)을 보이고(등록 단추는 작업본에서만), 성공 경로가 기본이며 쿠키를 보내지 않는다고 알림",
                  '다음 할 일' in next_ui.get('next', '') and next_ui.get('toWork') is True
                  and next_ui.get('noSession') == '차이를 코멘트로 남기려면 위의 [피드백 세션]에서 진행 중인 세션을 고르십시오.'
                  and next_ui.get('registerOnVersion') is False and next_ui.get('expect') == '' and '쿠키(Cookie) 머리글은 보내지 않습니다' in next_ui.get('cookieNote', ''),
                  next_ui)
            check("작업본에서 다시 보낸 결과의 '다음 할 일'은 그 자리에서 쓸 수 없는 [새 세션]을 바로 권하지 않고, 고정된 버전을 고른 뒤 [새 세션]이라고 코멘트 칸과 같은 판단으로 안내",
                  '위의 [버전]에서 고정된 버전을 고른 뒤 [새 세션]' in next_ui.get('noSessionWork', '') and '작업본에는 세션을 열 수 없습니다' in next_ui.get('noSessionWork', '')
                  and '작업본에서는 세션을 열 수 없습니다' in next_ui.get('composerWork', ''),
                  {k: next_ui.get(k) for k in ('noSessionWork', 'composerWork')})
            check('[결과 복사]는 판정과 차이를 Markdown 으로 담고 응답 본문과 이 컴퓨터 주소는 넣지 않음',
                  next_ui.get('md', '').startswith('### 레거시 실호출 결과') and '판정: ⚠' in next_ui.get('md', '') and '미선언 응답 필드: unexpected' in next_ui.get('md', '')
                  and '127.0.0.1' not in next_ui.get('md', '') and '"unexpected": true' not in next_ui.get('md', '') and '기준 계약: v0.2' in next_ui.get('md', ''),
                  next_ui.get('md'))
            check("[작업본에서 계약에 반영]은 작업본으로 옮겨 같은 요청을 다시 보내고, 작업본에서는 '작업본 계약에 바로 반영할 수 있습니다'로 고치는 길을 알림(옮기는 단추는 없어짐)",
                  next_ui.get('afterVersion') == 'work' and next_ui.get('liveAfter') is True and next_ui.get('editHere') is True
                  and next_ui.get('toWorkAfter') is False and next_ui.get('head', '').startswith('work · 계약 편집 가능'),
                  {k: next_ui.get(k) for k in ('afterVersion', 'liveAfter', 'editHere', 'toWorkAfter', 'head')})

            # F22) 번들이 지금 버전·보기의 것이 아닌 동안(받는 중·받지 못함·늦게 옴): 고른 탭·실행 방식을 바꾸지 않고, 앞 번들의 내용(DDL 등)을 그리지 않으며,
            #      늦게 온 앞 요청의 응답은 버리고 지금 열쇠로 다시 받는다. 받지 못하면 까닭과 [다시 시도]를 보인다
            fresh_ui = page_js(cdp, f'''
                const origFetch = window.fetch;
                const hook = (rules) => {{
                  window.fetch = (url, opts) => {{
                    const u = String(url);
                    const rule = rules.find((x) => u.includes(x.match));
                    if (!rule) return origFetch(url, opts);
                    const later = new Promise((res) => setTimeout(res, rule.delay || 0));
                    if (rule.status) return later.then(() => new Response(JSON.stringify({{ error: `시험 실패 ${{rule.status}}` }}), {{ status: rule.status, headers: {{ 'content-type': 'application/json' }} }}));
                    return later.then(() => origFetch(url, opts));
                  }};
                }};
                const unhook = () => {{ window.fetch = origFetch; }};
                const active = () => [...insp().querySelectorAll('.bx-tabs button')].find((b) => b.getAttribute('aria-pressed') === 'true')?.getAttribute('data-fk') || '';
                const title = () => insp().querySelector('.bx-title')?.textContent || '';
                // 도구 화면(지금 버전·보기의 번들로 그림). ver 를 주면 머리의 버전도 그 버전이어야 한다(남아 있던 앞 버전의 도구 화면에 맞지 않게)
                const headVersion = () => (insp().querySelector('.bx-head .chip')?.textContent || '').split(' · ')[0];
                const tool = (ver) => until(() => title() === 'API X-Ray' && insp().querySelector('.bx-tabs') && (!ver || headVersion() === ver), 8000);
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') {{ $('view-internal').click(); await wait(700); }}
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await tool();
                await pickApi({json.dumps(get_art_if['id'])});
                const r = {{ hintFixed: $('mode-hint').textContent }};
                // (가) 지시문 탭을 고른 채 v0.2 → 작업본 → v0.2(번들 0.8초 늦춤): 받는 동안 고객 모양(응답 확인 탭)으로 그리지 않고, 탭이 그대로
                tabBtn('에이전트').click(); await wait(200);
                const seen = [];
                const obs = new MutationObserver(() => seen.push({{ title: title(), tabs: [...insp().querySelectorAll('.bx-tabs button')].map((b) => b.textContent.trim()) }}));
                obs.observe(insp(), {{ childList: true, subtree: true, characterData: true }});
                hook([{{ match: '/backend?view=internal', delay: 800 }}]);
                await selectVersion('work'); await tool('work'); await wait(200);
                r.workTab = active();
                r.hintWork = $('mode-hint').textContent;
                await selectVersion('v0.2'); await tool('v0.2'); await wait(200);
                r.backTab = active();
                // (나) 실행 탭에서 실호출을 고른 채 버전을 바꿔도 실호출 그대로
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'))).click();
                await wait(150);
                await selectVersion('work'); await tool('work'); await wait(200);
                r.liveWork = insp().querySelector('[data-fk="rn-live"]')?.getAttribute('aria-pressed') || '';
                await selectVersion('v0.2'); await tool('v0.2'); await wait(200);
                r.liveBack = insp().querySelector('[data-fk="rn-live"]')?.getAttribute('aria-pressed') || '';
                obs.disconnect();
                r.customerLook = seen.filter((s) => s.title === '백엔드 API' || s.tabs.includes('응답 확인')).length;
                r.loadingSeen = seen.filter((s) => s.title === '백엔드 API · 불러오는 중').length;
                unhook();
                // (다) 늦게 온 번들: 회의용 번들은 0.9초, 내부용은 0.05초 늦추고 [회의용] → 0.15초 뒤 [내부용]. 끝에는 내부용 도구가 돌아와 있어야 한다
                await selectVersion('work'); await tool('work');
                tabBtn('페이로드').click(); await wait(200);
                hook([{{ match: '/backend?view=external', delay: 900 }}, {{ match: '/backend?view=internal', delay: 50 }}]);
                $('view-external').click(); await wait(150); $('view-internal').click();
                await wait(2400);
                r.rapid = {{ view: $('view-internal').getAttribute('aria-pressed'), title: title(), agent: Boolean(tabBtn('에이전트')), edit: insp().querySelectorAll('[data-fk^="edit-"]').length }};
                unhook();
                // (라) 내부용 '데이터' 탭에서 [회의용](번들 1.5초 늦춤): 받는 동안에도 내부용 DDL(FEEDEV·DDL·schema.sql)이 보이지 않음
                // 버전을 고른 뒤 그 버전 원본을 받는 동안(컴퓨터가 바쁘면 0.5초를 넘는다)에는 앞 버전(작업본)을 그린 도구 화면이 남아 있다.
                // 그 화면에서 탭을 누르면 v0.2 번들을 받는 중이라 DDL 이 아직 없다(통합 1차 전체 시험에서 흔들린 까닭). 머리의 버전이 v0.2 인 도구 화면을 기다린다
                await selectVersion('v0.2');
                await tool('v0.2');
                tabBtn('데이터').click();
                r.ddlBefore = Boolean(await until(() => insp().innerText.includes('schema.sql'), 4000));
                const leaks = [];
                const watch = () => {{ const t = insp().innerText; if (['FEEDEV', 'DDL', 'schema.sql'].some((w) => t.includes(w))) leaks.push(t.slice(0, 120)); }};
                const obs2 = new MutationObserver(watch);
                obs2.observe(insp(), {{ childList: true, subtree: true, characterData: true }});
                hook([{{ match: '/backend?view=external', delay: 1500 }}]);
                $('view-external').click();
                await wait(500);
                watch();
                r.midLoading = title() === '백엔드 API · 불러오는 중';
                await wait(1500);
                watch();
                r.afterExternal = {{ title: title(), tabs: [...insp().querySelectorAll('.bx-tabs button')].map((b) => b.textContent.trim()) }};
                obs2.disconnect();
                r.flashLeaks = leaks.length;
                unhook();
                // (마) 회의용 번들 요청이 실패하면(500) 옛 번들을 쓰지 않고 까닭과 [다시 시도]. 다시 시도하면 받아 온다
                $('view-internal').click(); await tool();
                tabBtn('데이터').click(); await wait(250);
                hook([{{ match: '/backend?view=external', status: 500 }}]);
                $('view-external').click();
                await until(() => insp().querySelector('[data-fk="bundle-retry"]'), 6000);
                await wait(200);
                const failText = insp().innerText;
                r.fail = {{ title: title(), retry: Boolean(insp().querySelector('[data-fk="bundle-retry"]')), reason: insp().querySelector('[data-fk="bundle-error"]')?.textContent || '',
                           leak: ['FEEDEV', 'DDL', 'schema.sql'].filter((w) => failText.includes(w)) }};
                unhook();
                insp().querySelector('[data-fk="bundle-retry"]')?.click();
                await until(() => insp().querySelector('.bx-tabs'), 6000);
                await wait(200);
                r.retried = {{ title: title(), tabs: [...insp().querySelectorAll('.bx-tabs button')].length, ddl: insp().innerText.includes('schema.sql') }};
                $('view-internal').click(); await tool();
                tabBtn('페이로드').click(); await wait(150);
                return r;
            ''')
            check("지시문 탭·실호출을 고른 채 v0.2 ↔ 작업본을 오가도(번들 늦춤) 고른 탭·실행 방식이 그대로이고, 받는 동안 고객 모양으로 그리지 않고 '불러오는 중'을 보임",
                  fresh_ui.get('workTab') == 'tab-amend' and fresh_ui.get('backTab') == 'tab-amend' and fresh_ui.get('liveWork') == 'true' and fresh_ui.get('liveBack') == 'true'
                  and fresh_ui.get('customerLook') == 0 and fresh_ui.get('loadingSeen', 0) > 0,
                  fresh_ui)
            check('늦게 온 회의용 번들이 내부용 번들을 덮지 않음: [회의용]→[내부용]을 빠르게 눌러도 내부용 도구(지시문 탭·[편집])가 돌아옴',
                  (fresh_ui.get('rapid') or {}).get('view') == 'true' and (fresh_ui.get('rapid') or {}).get('title') == 'API X-Ray'
                  and (fresh_ui.get('rapid') or {}).get('agent') is True and (fresh_ui.get('rapid') or {}).get('edit', 0) > 0,
                  fresh_ui.get('rapid'))
            check("내부용→회의용으로 바꾸는 동안(번들 늦춤)과 회의용 번들 요청이 실패한 뒤에도 '데이터' 탭에 FEEDEV·DDL·schema.sql 이 보이지 않고, 실패하면 까닭과 [다시 시도]",
                  fresh_ui.get('ddlBefore') is True and fresh_ui.get('midLoading') is True and fresh_ui.get('flashLeaks') == 0
                  and (fresh_ui.get('fail') or {}).get('title') == '백엔드 API · 불러오지 못함' and (fresh_ui.get('fail') or {}).get('retry') is True
                  and '시험 실패 500' in (fresh_ui.get('fail') or {}).get('reason', '') and (fresh_ui.get('fail') or {}).get('leak') == []
                  and (fresh_ui.get('retried') or {}).get('tabs') == 3 and (fresh_ui.get('retried') or {}).get('ddl') is False,
                  {k: fresh_ui.get(k) for k in ('ddlBefore', 'midLoading', 'flashLeaks', 'afterExternal', 'fail', 'retried')})
            check("작업본이 있는 프로젝트의 고정 버전 안내문은 지금 할 수 있는 일([작업본 편집]으로 고침)을, 작업본에서는 계약 편집 가능을 알림",
                  '[작업본 편집]' in fresh_ui.get('hintFixed', '') and fresh_ui.get('hintWork', '') == '작업본에서 계약 편집 가능',
                  {k: fresh_ui.get(k) for k in ('hintFixed', 'hintWork')})

            # F20) 작업본 보이기가 꺼진 프로젝트: 근거 단추 대신 켜는 곳을 알리고, 작업본으로 옮기는 단추를 내지 않음(옮긴다고 알리고 옮기지 않던 문제)
            proj_settings = lambda show: c.call('admin', 'PATCH', '/api/projects/conduit-ade', {'settings': {'showWork': show, 'customerVersions': []}})
            off = proj_settings(False)
            hidden_ui = page_js(cdp, f'''
                await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(ui_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)});
                await wait(300);
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick'));
                await pickApi({json.dumps(basis_iid)});
                tabBtn('에이전트').click();
                await wait(250);
                const r = {{ basisButtons: insp().querySelectorAll('[data-fk^="basis-C-"]').length, hint: insp().querySelector('[data-fk^="basis-hint-"]')?.textContent || '' }};
                tabBtn('페이로드').click();
                await wait(150);
                r.switchHint = [...insp().querySelectorAll('.bx-form .meta')].map((x) => x.textContent).find((t) => t.includes('작업본')) || '';
                r.switchButton = Boolean(btnIn(insp(), '작업본(work) 열기'));
                r.headWork = Boolean(insp().querySelector('[data-fk="head-work"]'));
                r.modeHint = $('mode-hint').textContent;
                tabBtn('에이전트').click();
                await wait(150);
                return r;
            ''')
            # 관리자가 작업본 보이기를 다시 켜면, 보기를 바꾸거나 새로 고치지 않아도 10초 받아 오기가 버전 목록과 번들을 다시 받아 근거 단추가 돌아온다
            on = proj_settings(True)
            poll_ui = page_js(cdp, '''
                const btn = await until(() => insp().querySelector('[data-fk^="basis-C-"]'), 14000);
                return { basisButtons: insp().querySelectorAll('[data-fk^="basis-C-"]').length, versions: [...$('sel-version').options].map((o) => o.value), hint: $('mode-hint').textContent, found: Boolean(btn) };
            ''')
            check('작업본 보이기가 꺼진 프로젝트에서는 근거 단추·작업본 전환 단추 대신 프로젝트 설정에서 켜라는 안내를 보임',
                  off[0] == 200 and on[0] == 200 and hidden_ui['basisButtons'] == 0 and '작업본이 숨겨져 있습니다' in hidden_ui['hint']
                  and '작업본이 숨겨져 있습니다' in hidden_ui['switchHint'] and hidden_ui['switchButton'] is False and hidden_ui['headWork'] is False,
                  {'off': off[0], 'on': on[0], **hidden_ui})
            check("작업본이 보이지 않으면 위쪽 안내문이 '작업본 계약을 고칩니다'를 말하지 않고, 프로젝트 설정 권한이 있는 관리자에게는 데스크톱 앱의 실제 설정 이름을 알림",
                  '작업본' not in hidden_ui.get('modeHint', '') and '[내부용 보기에 작업본 표시]' in hidden_ui['hint']
                  and '데스크톱 앱의 프로젝트 설정' in hidden_ui['switchHint'],
                  hidden_ui)
            check('관리자가 작업본 보이기를 켜면 보기를 바꾸지 않아도 10초 받아 오기 뒤 버전 목록에 작업본이 생기고 근거 단추가 돌아옴',
                  poll_ui.get('found') is True and poll_ui.get('basisButtons', 0) > 0 and 'work' in poll_ui.get('versions', []),
                  poll_ui)
            # 프로젝트 설정 권한이 없는 개발자에게는 켤 수 없는 설정 이름 대신 관리자에게 부탁하라고 알린다(다른 사람으로 열기 전에 지금 쪽의 JS 오류를 모아 둔다)
            errs_admin = page_js(cdp, 'return window.__e2eErrors || []')
            off2 = proj_settings(False)
            open_as(cdp, 'dev', '/p/conduit-ade/')
            dev_hidden = page_js(cdp, '''
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') { $('view-internal').click(); await wait(700); }
                await selectVersion('v0.2');
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'));
                tabBtn('페이로드').click();
                await wait(200);
                return { switchHint: [...insp().querySelectorAll('.bx-form .meta')].map((x) => x.textContent).find((t) => t.includes('작업본')) || '', modeHint: $('mode-hint').textContent, title: insp().querySelector('.bx-title')?.textContent || '' };
            ''')
            on2 = proj_settings(True)
            check('작업본이 보이지 않는 프로젝트에서 프로젝트 설정 권한이 없는 개발자에게는 관리자에게 켜 달라고 요청하라고 알리고, 안내문은 작업본을 고친다고 하지 않음',
                  off2[0] == 200 and on2[0] == 200 and dev_hidden.get('title') == 'API X-Ray'
                  and '프로젝트 관리자에게 작업본 표시를 요청하세요' in dev_hidden.get('switchHint', '') and '데스크톱 앱' not in dev_hidden.get('switchHint', '')
                  and '작업본' not in dev_hidden.get('modeHint', ''),
                  dev_hidden)

            errs_main = errs_admin + page_js(cdp, 'return window.__e2eErrors || []')
            check('브라우저 편집·코멘트 흐름 동안 JS 오류 0건', errs_main == [], errs_main)

            # F11) 끼워 넣기(데스크톱 앱 안): 알림으로만 앱에 알리고, 버전 고르기는 앱에 부탁한다
            cdp.send('Page.addScriptToEvaluateOnNewDocument', {'source': 'window.__msgs = []; window.ipc = { postMessage: (m) => window.__msgs.push(JSON.parse(m)) };'})
            open_as(cdp, 'admin', f'/p/conduit-ade/?embed=1&v=v0.2&view=internal&s={ui_sid}')
            embed_ui = page_js(cdp, f'''
                hookPatches();
                await until(() => (window.__msgs || []).some((m) => m.type === 'ready'));
                await until(() => $('sel-session').value === {json.dumps(ui_sid)}, 4000);
                window.__feedev.cmd({{ type: 'mode', mode: 'backend' }});
                await until(() => insp().querySelector('.bx-api-pick'));
                await pickApi({json.dumps(get_art_if['id'])});
                insp().querySelector('[data-fk="search"]').focus();
                return {{ ready: true }};
            ''')
            window_msgs_before = page_js(cdp, 'return window.__msgs.length')
            type_keys(cdp, 'sub')
            embed_ui = page_js(cdp, f'''
                await wait(300);
                const q = insp().querySelector('[data-fk="search"]');
                const msgs = window.__msgs.slice({window_msgs_before});
                const r = {{ value: q.value, keyMsgs: msgs.filter((m) => m.type === 'key').length, backend: document.documentElement.classList.contains('is-backend') }};
                q.value = ''; q.dispatchEvent(new Event('input')); q.blur();
                await wait(200);
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('실행').click();
                await until(() => insp().querySelector('[data-fk="rn-live"]'));
                insp().querySelector('[data-fk="rn-live"]').click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                base.value = {json.dumps(wrong_base)}; base.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-run"]').click();
                const fix = await until(() => btnIn(insp().querySelector('.bx-drift'), '불일치 수정 코멘트'), 10000);
                const mark = window.__msgs.length;
                fix?.click();
                await wait(200);
                r.fixMsg = window.__msgs.slice(mark).find((m) => m.type === 'target') || null;
                const rec = await until(() => btnIn(insp().querySelector('.bx-drift'), '코멘트로 기록'), 4000);
                const mark2 = window.__msgs.length;
                rec?.click();
                await wait(200);
                r.recordMsg = window.__msgs.slice(mark2).find((m) => m.type === 'target') || null;
                // '작업본 편집'은 앱에 부탁만 하고, 앱이 시키기 전에는 버전을 바꾸지 않는다
                const mark3 = window.__msgs.length;
                insp().querySelector('[data-fk="head-work"]')?.click();
                await wait(500);
                r.versionMsgs = window.__msgs.slice(mark3).filter((m) => m.type === 'version-request');
                r.chipAfterRequest = insp().querySelector('.bx-head .chip')?.textContent || '';
                r.viewAfterRequest = window.__msgs.slice(mark3).filter((m) => m.type === 'view').map((m) => m.version);
                // 앱이 작업본으로 옮기라고 시키면 옮긴다. 거기서 삭제 버튼은 한 번 눌러서는 지우지 않는다(대화상자 대신 두 번 누름)
                window.__feedev.cmd({{ type: 'version', id: 'work' }});
                await until(() => (insp().querySelector('.bx-head .chip')?.textContent || '').startsWith('work'), 8000);
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('페이로드').click();
                await until(() => insp().querySelector('.bx-table tbody tr'));
                window.__patches = [];
                const x = () => insp().querySelector('.bx-table tbody button[data-fk^="remove-"]');
                x().click();
                await wait(200);
                r.armed = x()?.textContent.trim();
                r.patchesAfterOne = window.__patches.length;
                await wait(3300);
                r.disarmed = x()?.querySelector('svg') && x().getAttribute('aria-label')?.endsWith('항목 삭제');
                r.errors = window.__e2eErrors || [];
                return r;
            ''')
            check('끼워 넣기: 검색 칸에 친 글자는 칸에 남고 앱으로 단축키 알림이 가지 않음(모드 그대로)',
                  embed_ui['value'] == 'sub' and embed_ui['keyMsgs'] == 0 and embed_ui['backend'] is True,
                  embed_ui)
            check("끼워 넣기: '불일치 수정 코멘트 등록'은 종류 '의견'으로, '코멘트로 기록'은 '결정 필요'로 미리 채운 글과 함께 앱에 알림",
                  ((embed_ui.get('fixMsg') or {}).get('draft') or {}).get('kind') == '의견'
                  and '수정 필요' in ((embed_ui.get('fixMsg') or {}).get('draft') or {}).get('text', '')
                  and ((embed_ui.get('recordMsg') or {}).get('draft') or {}).get('kind') == '결정 필요'
                  and '미선언 필드' in ((embed_ui.get('recordMsg') or {}).get('draft') or {}).get('text', ''),
                  {k: embed_ui.get(k) for k in ('fixMsg', 'recordMsg')})
            check("끼워 넣기: '작업본 편집'은 앱에 버전을 부탁(version-request)만 하고 앱이 시키기 전에는 v0.2 그대로",
                  embed_ui['versionMsgs'] == [{'type': 'version-request', 'id': 'work'}] and embed_ui['chipAfterRequest'].startswith('v0.2')
                  and all(v == 'v0.2' for v in embed_ui['viewAfterRequest']),
                  {k: embed_ui.get(k) for k in ('versionMsgs', 'chipAfterRequest', 'viewAfterRequest')})
            check("끼워 넣기: 삭제 버튼은 한 번 누르면 '삭제 확인'으로 바뀔 뿐 보내지 않고, 3초가 지나면 되돌아감",
                  embed_ui['armed'] == '삭제 확인' and embed_ui['patchesAfterOne'] == 0 and embed_ui['disarmed'] is True and embed_ui['errors'] == [],
                  {k: embed_ui.get(k) for k in ('armed', 'patchesAfterOne', 'disarmed', 'errors')})

            # F21) 단추를 누르는 중(누름과 뗌 사이)에 코멘트를 받아 와도 다시 그리지 않고, 뗀 뒤에 그림(그 누름이 사라지지 않게)
            hold_ui = page_js(cdp, '''
                const tab = tabBtn('데이터');
                window.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
                window.__feedev.cmd({ type: 'refresh' });
                await wait(900);
                const kept = Boolean(tab?.isConnected);
                window.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }));
                await wait(300);
                return { kept, redrawn: Boolean(tab) && !tab.isConnected };
            ''')
            check('단추를 누르는 중에 코멘트를 받아 와도 인스펙터를 다시 그리지 않고, 손을 뗀 뒤에 다시 그림',
                  hold_ui['kept'] is True and hold_ui['redrawn'] is True, hold_ui)
            # F26) 앱(데스크톱)의 확정 세션 코멘트 카드 [근거로 계약 편집](UX-35): 앱이 작업본으로 옮긴 뒤 mode·focus(코멘트의 대상 + basis)를 보내면
            #      인스펙터가 그 API 의 페이로드 탭을 열고 근거를 잡아 근거 칸에 발언자·세션·글을 보인다. 모양이 틀린 근거는 받지 않는다
            embed_basis = page_js(cdp, f'''
                window.__feedev.cmd({{ type: 'mode', mode: 'backend' }});
                const target = {json.dumps(basis_comment['target'])};
                window.__feedev.cmd({{ type: 'focus', target: {{ ...target, basis: {{ session: '../x', comment: {json.dumps(basis_comment['id'])} }} }} }});
                await wait(400);
                const r = {{ badChip: [...insp().querySelectorAll('.chip')].some((x) => x.textContent.startsWith('근거:')) }};
                window.__feedev.cmd({{ type: 'focus', target: {{ ...target, basis: {{ session: {json.dumps(bsid)}, comment: {json.dumps(basis_comment['id'])}, speaker: '고객', text: '목록 화면에서도 읽기 시간을 보여 주세요', version: 'v0.2' }} }} }});
                await until(() => [...insp().querySelectorAll('.chip')].some((x) => x.textContent === '근거: {basis_comment['id']}'), 6000);
                Object.assign(r, {{ chip: [...insp().querySelectorAll('.chip')].map((x) => x.textContent).find((t) => t.startsWith('근거:')) || '',
                  head: insp().querySelector('.bx-head .chip')?.textContent || '', detail: insp().querySelector('[data-fk="basis-detail"]')?.textContent || '',
                  editor: Boolean(insp().querySelector('[data-fk="fd-apply"]')), errors: window.__e2eErrors || [] }});
                insp().querySelector('[data-fk="basis-clear"]')?.click();
                await wait(150);
                r.cleared = ![...insp().querySelectorAll('.chip')].some((x) => x.textContent.startsWith('근거:'));
                return r;
            ''')
            check('끼워 넣기: 앱이 보낸 focus 의 basis(확정 세션·코멘트)로 작업본 페이로드 탭에 근거를 잡아 발언자·세션·글을 보이고, 모양이 틀린 근거(../x)는 받지 않음',
                  embed_basis.get('badChip') is False and embed_basis.get('chip') == f"근거: {basis_comment['id']}" and embed_basis.get('head', '').startswith('work')
                  and f'고객 · {bsid}(기준 v0.2)' in embed_basis.get('detail', '') and embed_basis.get('editor') is True and embed_basis.get('cleared') is True
                  and embed_basis.get('errors') == [],
                  embed_basis)
            # F26b) 앱의 [근거로 계약 편집]을 앱이 보내는 차례 그대로: 고정 버전(v0.2)을 보던 중에 version(work) → mode(backend) → focus(대상 + basis)를
            #       잇달아 보내면(앞 명령이 끝나기를 기다리지 않음) 작업본으로 옮겨 그 API 의 페이로드 탭에 근거를 잡는다. 앱이 연 세션(v0.2 · 진행 중)은
            #       작업본에서도 닫히지 않고 읽기 전용으로 남는다(작업본에서는 코멘트 단추가 없고, v0.2 로 돌아오면 다시 생김). 화면은 버전을 따로 부탁하지 않는다.
            #       모드 명령이 빠져도(시연 모드에서 근거가 붙은 focus 만 와도) 백엔드 모드로 바꿔 근거를 받는다
            basis_target = json.dumps({**basis_comment['target'], 'basis': {'session': bsid, 'comment': basis_comment['id'], 'speaker': '고객', 'text': '목록 화면에서도 읽기 시간을 보여 주세요', 'version': 'v0.2'}})
            embed_seq = page_js(cdp, f'''
                const chipOf = () => [...insp().querySelectorAll('.chip')].map((x) => x.textContent).find((t) => t.startsWith('근거:')) || '';
                window.__feedev.cmd({{ type: 'version', id: 'v0.2' }});
                await until(() => $('sel-version').value === 'v0.2' && (insp().querySelector('.bx-head .chip')?.textContent || '').startsWith('v0.2') && insp().querySelector('.bx-tabs'), 8000);
                await wait(400);
                const r = {{ v02: {{ session: $('sel-session').value, apiComment: Boolean(btnIn(insp(), '이 API 코멘트')) }} }};
                const mark = window.__msgs.length;
                window.__feedev.cmd({{ type: 'version', id: 'work' }});
                window.__feedev.cmd({{ type: 'mode', mode: 'backend' }});
                window.__feedev.cmd({{ type: 'focus', target: {basis_target} }});
                await until(() => $('sel-version').value === 'work' && chipOf() && insp().querySelector('[data-fk="fd-apply"]') && (insp().querySelector('.bx-head .chip')?.textContent || '').startsWith('work'), 10000);
                await wait(400);
                r.work = {{ version: $('sel-version').value, chip: chipOf(), head: insp().querySelector('.bx-head .chip')?.textContent || '', shown: shownIf(),
                           detail: insp().querySelector('[data-fk="basis-detail"]')?.textContent || '', session: $('sel-session').value,
                           apiComment: Boolean(btnIn(insp(), '이 API 코멘트')), versionRequests: window.__msgs.slice(mark).filter((m) => m.type === 'version-request').length }};
                // 끝까지: 그 근거를 잡은 채 작업본 계약에 반영하면 PATCH 본문에 근거(세션·코멘트 번호)가 실리고, 반영한 뒤 근거는 풀린다
                const nm = insp().querySelector('[data-fk="fd-name"]');
                nm.value = 'embedBasisProbe'; nm.dispatchEvent(new Event('input'));
                const ds = insp().querySelector('[data-fk="fd-desc"]');
                ds.value = '앱에서 넘긴 근거로 반영한 시험 필드'; ds.dispatchEvent(new Event('input'));
                window.__patches = [];
                insp().querySelector('[data-fk="fd-apply"]').click();
                await until(() => window.__patches.length > 0, 6000);
                await settle();
                r.applied = {{ body: window.__patches[0]?.body ?? null, chipAfter: Boolean(chipOf()) }};
                insp().querySelector('[data-fk="basis-clear"]')?.click();
                await wait(150);
                window.__feedev.cmd({{ type: 'mode', mode: 'demo' }});
                await wait(500);
                const mark2 = window.__msgs.length;
                window.__feedev.cmd({{ type: 'focus', target: {basis_target} }});
                await until(() => document.documentElement.classList.contains('is-backend') && chipOf(), 8000);
                await wait(300);
                r.noMode = {{ backend: $('mode-backend').getAttribute('aria-pressed'), chip: chipOf(), modeMsgs: window.__msgs.slice(mark2).filter((m) => m.type === 'mode').map((m) => m.mode) }};
                insp().querySelector('[data-fk="basis-clear"]')?.click();
                window.__feedev.cmd({{ type: 'version', id: 'v0.2' }});
                await until(() => $('sel-version').value === 'v0.2' && (insp().querySelector('.bx-head .chip')?.textContent || '').startsWith('v0.2') && insp().querySelector('.bx-tabs'), 8000);
                await wait(400);
                r.back = {{ session: $('sel-session').value, apiComment: Boolean(btnIn(insp(), '이 API 코멘트')) }};
                r.errors = window.__e2eErrors || [];
                return r;
            ''')
            basis_api = basis_comment['target']['id'].split(':')[0].split('.')[0]
            check('끼워 넣기: 앱이 version(work)·mode·focus(근거)를 잇달아 보내면 작업본 페이로드 탭에 그 API 와 근거를 잡고(발언자·세션·글), 화면이 버전을 따로 부탁하지 않음',
                  embed_seq['work']['version'] == 'work' and embed_seq['work']['chip'] == f"근거: {basis_comment['id']}" and embed_seq['work']['head'].startswith('work')
                  and embed_seq['work']['shown'] == basis_api and f'고객 · {bsid}(기준 v0.2)' in embed_seq['work']['detail'] and embed_seq['work']['versionRequests'] == 0
                  and embed_seq['errors'] == [],
                  embed_seq)
            check('끼워 넣기: 앱이 연 세션(v0.2 · 진행 중)은 작업본으로 옮겨도 닫히지 않고 읽기 전용(작업본에서는 [이 API 코멘트] 없음), v0.2 로 돌아오면 다시 코멘트를 달 수 있음',
                  embed_seq['v02']['session'] == ui_sid and embed_seq['v02']['apiComment'] is True and embed_seq['work']['session'] == ui_sid and embed_seq['work']['apiComment'] is False
                  and embed_seq['back']['session'] == ui_sid and embed_seq['back']['apiComment'] is True,
                  {k: embed_seq.get(k) for k in ('v02', 'work', 'back')})
            check("끼워 넣기: 모드 명령 없이 근거가 붙은 focus 만 와도(시연 모드) 백엔드 모드로 바꿔 근거를 받고 앱에 모드를 알림",
                  embed_seq['noMode']['backend'] == 'true' and embed_seq['noMode']['chip'] == f"근거: {basis_comment['id']}" and 'backend' in embed_seq['noMode']['modeMsgs'],
                  embed_seq['noMode'])
            applied_body = ((embed_seq.get('applied') or {}).get('body') or {})
            check('끼워 넣기: 앱이 넘긴 근거로 작업본 계약에 반영하면 PATCH 본문에 근거(세션·코멘트 번호만)가 실리고, 반영한 뒤 근거 칩이 풀림',
                  applied_body.get('basis') == {'session': bsid, 'comment': basis_comment['id']} and (applied_body.get('payload') or {}).get('name') == 'embedBasisProbe'
                  and applied_body.get('interfaceId') == basis_api and (embed_seq.get('applied') or {}).get('chipAfter') is False,
                  embed_seq.get('applied'))
            embed_work = json.loads(read_text(os.path.join(proj_dir, 'design', 'model.json')))
            embed_probe = next((i.get('basis') for i in embed_work['interfaces'] if i['id'] == basis_api), None)
            check('끼워 넣기: 작업본 원본에 남은 근거는 서버가 세션 기록으로 만든 이름(확정 세션의 공유 대상 코멘트)',
                  embed_probe == {'session': bsid, 'comment': basis_comment['id'], 'label': '백엔드 계약 확정 협의(2026-11-28) 발주처 의견'},
                  embed_probe)
            expect('앱 근거 시험 필드를 작업본 계약에서 지움', 'dev', 'PATCH', '/p/conduit-ade/api/backend/contract', 200,
                   {'op': 'remove_field', 'interfaceId': basis_api, 'section': 'response', 'key': 'embedBasisProbe'})

            # F31) 끼워 넣기: 지시문 탭 '다음:' 옆 [설계 작업으로]는 반영할 확정 세션을 앱에 넘긴다(open-work). 세션을 고르기 전에는 꺼져 있고 까닭을 알린다
            to_work_ui = page_js(cdp, f"""
                window.__feedev.cmd({{ type: 'mode', mode: 'backend' }});
                await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'), 8000);
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('에이전트').click();
                await until(() => insp().querySelector('[data-fk="ref-session"]'), 6000);
                const sel = insp().querySelector('[data-fk="ref-session"]');
                sel.value = ''; sel.dispatchEvent(new Event('change'));
                await wait(300);
                const r = {{ before: {{ disabled: insp().querySelector('[data-fk="to-work-session"]')?.disabled ?? null, hint: insp().querySelector('[data-fk="to-work-hint"]')?.textContent || '' }} }};
                const sel2 = insp().querySelector('[data-fk="ref-session"]');
                sel2.value = {json.dumps(bsid)}; sel2.dispatchEvent(new Event('change'));
                await until(() => insp().querySelector('[data-fk="to-work-session"]') && !insp().querySelector('[data-fk="to-work-session"]').disabled, 6000);
                const mark = window.__msgs.length;
                insp().querySelector('[data-fk="to-work-session"]')?.click();
                await wait(200);
                r.msgs = window.__msgs.slice(mark).filter((m) => m.type === 'open-work');
                r.next = insp().querySelector('[data-fk="copy-next"]')?.textContent || '';
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            check("끼워 넣기: 지시문 탭 '다음:' 옆 [설계 작업으로]는 반영할 확정 세션을 고르기 전에는 꺼져 있고(까닭 안내), 고르면 그 세션을 앱에 넘김(open-work)",
                  to_work_ui['before']['disabled'] is True and '반영할 확정 세션을 고르면' in to_work_ui['before']['hint']
                  and to_work_ui['msgs'] == [{'type': 'open-work', 'session': bsid}] and f'이 세션({bsid})' in to_work_ui['next'] and to_work_ui['errors'] == [],
                  to_work_ui)

            # F31b) 끼워 넣기에서는 웹의 위쪽 막대가 감춰지고 버전·세션 고르기 칸이 앱의 왼쪽 패널에 있다. 코멘트 안내도 '왼쪽 [버전]'·'왼쪽 [피드백 세션]'을 가리킨다(web-7)
            pickers_ui = page_js(cdp, f"""
                const v0 = $('screen').contentDocument;
                window.__feedev.cmd({{ type: 'version', id: 'v0.2' }});
                await untilVersion('v0.2', v0);
                window.__feedev.cmd({{ type: 'session', id: '' }});
                await until(() => $('sel-session').value === '', 4000);
                await wait(300);
                const mark = window.__msgs.length;
                // 코멘트를 달 수 없으면 코멘트 모드로 바꾸지 않고 안내를 앱에 알린다(v0.2 에는 진행 중 세션이 있다)
                window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                await wait(300);
                const r = {{ composer: $('composer').textContent, toasts: window.__msgs.slice(mark).filter((m) => m.type === 'toast').map((m) => m.text) }};
                const v1 = $('screen').contentDocument;
                window.__feedev.cmd({{ type: 'version', id: 'work' }});
                await untilVersion('work', v1);
                await until(() => $('composer').textContent.includes('작업본에서는'), 4000);
                r.work = $('composer').textContent;
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            picker_texts = (pickers_ui or {}).get('composer', '') + (pickers_ui or {}).get('work', '') + ''.join((pickers_ui or {}).get('toasts') or [])
            check("끼워 넣기(데스크톱 앱)의 코멘트 안내는 앱의 고르기 칸 '왼쪽 [피드백 세션]'·'왼쪽 [버전]'을 가리키고 '위의 ['를 쓰지 않음(앱 패널의 안내와 같은 낱말)",
                  '왼쪽 [피드백 세션]에서 진행 중인 세션을 고르세요.' in (pickers_ui or {}).get('composer', '')
                  and any('왼쪽 [피드백 세션]' in t for t in (pickers_ui or {}).get('toasts') or [])
                  and '작업본에서는 세션을 열 수 없습니다. 왼쪽 [버전]에서 고정된 버전을 고르세요.' in (pickers_ui or {}).get('work', '')
                  and '위의 [' not in picker_texts and (pickers_ui or {}).get('errors') == [],
                  pickers_ui)

            # F31c) 끼워 넣기에서 진행 중 세션(v0.2)을 고른 채 작업본으로 옮기면(세션은 닫지 않는다) 실호출 차이의 '다음 할 일'은 그 세션의 기준 버전으로 돌아가라고 하고,
            #       앱 코멘트 칸의 단추 이름('v0.2 로 돌아가 코멘트 달기', 데스크톱 review/right.rs)을 쓴다. 웹 코멘트 칸의 'v0.2 버전으로 …' 단추는 앱 안에서는 보이지 않는다(web-6)
            back_ui = page_js(cdp, f"""
                const savedBase = localStorage.getItem('feedev-live-backend-url');
                const v0 = $('screen').contentDocument;
                window.__feedev.cmd({{ type: 'session', id: {json.dumps(ui_sid)} }});
                await untilVersion('v0.2', v0);
                await until(() => $('sel-session').value === {json.dumps(ui_sid)}, 4000);
                const v1 = $('screen').contentDocument;
                window.__feedev.cmd({{ type: 'version', id: 'work' }});
                await untilVersion('work', v1);
                window.__feedev.cmd({{ type: 'mode', mode: 'backend' }});
                await until(() => insp().querySelector('.bx-tabs') && (insp().querySelector('.bx-head .chip')?.textContent || '').split(' · ')[0] === 'work', 8000);
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'), 6000))?.click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'), 6000);
                base.value = {json.dumps(wrong_base)}; base.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-run"]').click();
                const hint = await until(() => !insp().querySelector('[data-fk="rn-run"]')?.disabled && insp().querySelector('[data-fk="rn-no-session"]'), 10000);
                const r = {{ hint: hint?.textContent || '', session: $('sel-session').value, version: $('sel-version').value, errors: window.__e2eErrors || [] }};
                try {{ if (savedBase === null) localStorage.removeItem('feedev-live-backend-url'); else localStorage.setItem('feedev-live-backend-url', savedBase); }} catch {{}}
                return r;
            """)
            check("끼워 넣기에서 다른 버전(v0.2)의 진행 중 세션을 고른 채 작업본에서 실호출 차이가 나면, '다음 할 일'은 그 버전으로 돌아가라고 하고 앱 코멘트 칸의 단추 이름 '[v0.2 로 돌아가 코멘트 달기]'를 씀(web-6)",
                  (back_ui or {}).get('version') == 'work' and (back_ui or {}).get('session') == ui_sid
                  and f'고른 세션({ui_sid})의 기준 버전(v0.2)으로 돌아가 코멘트를 다십시오' in (back_ui or {}).get('hint', '')
                  and '[v0.2 로 돌아가 코멘트 달기]' in (back_ui or {}).get('hint', '') and '버전으로 돌아가 코멘트 달기' not in (back_ui or {}).get('hint', '')
                  and (back_ui or {}).get('errors') == [],
                  back_ui)

            # F30) 동작 비교(UX-27) 화면: 실호출 칸의 AS-IS·TO-BE 주소로 같은 요청을 나란히 보내 왼쪽(기존)·오른쪽(새) 응답을 보이고 다른 칸의 줄을 강조한다.
            #      다르면 '설계 계약을 고칠지, 새 코드를 고칠지' 안내와 [비교 결과 복사](주소·본문 없음). 저장된 결과는 다시 열어도 보이고, 회의용 보기에는 동작 비교 칸·주소·응답 본문이 없다.
            #      브라우저(끼워 넣기 아님)에서는 [설계 작업으로] 단추 없이 안내만 보인다
            # 이 시험이 바꾸는 브라우저 저장값(고른 버전·실호출 주소)은 끝에 되돌린다(뒤 시험이 여는 버전·주소가 달라지지 않게)
            CMP_KEYS = ['rv-prefs', 'feedev-live-backend-url', 'feedev-live-tobe-url', 'feedev-compare-ignore']
            stored_before = page_js(cdp, f'return Object.fromEntries({json.dumps(CMP_KEYS)}.map((k) => [k, localStorage.getItem(k)]));')
            open_as(cdp, 'admin', '/p/conduit-ade/')
            # 브라우저는 주소의 버전(v=)을 따르지 않고 회의 세션의 버전(v0.2)으로 연다. 저장된 비교가 있는 v0.1 을 고른다
            CMP_OPEN_V01 = '''
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') { $('view-internal').click(); await wait(700); }
                await selectVersion('v0.1');
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs') && (insp().querySelector('.bx-head .chip')?.textContent || '').split(' · ')[0] === 'v0.1', 10000);
            '''
            # 목록 고르기 재료(web-4): API 가 묶인 v0.1 화면과, 그 화면에 묶이지 않았지만 견준 결과가 있는 API
            b_v1 = c.call('admin', 'GET', '/p/conduit-ade/api/versions/v0.1/backend?view=internal')[1]
            bound = {sb.get('screenId'): set(sb.get('interfaces') or []) for sb in ((b_v1 or {}).get('screenBindings') or [])} if isinstance(b_v1, dict) else {}
            pick_screen, pick_if = next(((sc['id'], i['id']) for sc in model_v1['screens'] if bound.get(sc['id'])
                                         for i in model_v1['interfaces'] if i['id'] not in bound[sc['id']] and i['id'] != get_art_if['id']), (None, None))
            check('목록 고르기 재료: v0.1 에 API 가 묶인 화면과 그 화면에 묶이지 않은 API 가 있음', pick_screen is not None and pick_if is not None, bound)
            seen_before_ui, seen_same_before_ui = len(twin_asis.seen), len(twin_same.seen)
            cmp_ui = page_js(cdp, CMP_OPEN_V01 + f"""
                window.__copied = [];
                navigator.clipboard.writeText = async (t) => {{ window.__copied.push(String(t)); }};
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('에이전트').click();
                await wait(250);
                const r = {{ browserToWork: Boolean(insp().querySelector('[data-fk="to-work-session"]')), browserNext: insp().querySelector('[data-fk="copy-next"]')?.textContent || '' }};
                tabBtn('실행').click();
                // 실호출을 고르기 전(계약 Mock): 저장된 비교 결과가 있다는 한 줄과 [비교 결과 보기]
                const line = await until(() => insp().querySelector('[data-fk="cmp-saved-line"]'), 6000);
                r.savedLine = line?.textContent || '';
                insp().querySelector('[data-fk="cmp-open"]')?.click();
                await until(() => insp().querySelector('[data-fk="cmp-result"]'), 6000);
                r.saved = {{ verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '', when: insp().querySelector('[data-fk="cmp-when"]')?.textContent || '',
                            live: insp().querySelector('[data-fk="rn-live"]')?.getAttribute('aria-pressed') || '', summary: insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '',
                            base: insp().querySelector('[data-fk="rn-base"]')?.getAttribute('aria-label') || '', tobe: insp().querySelector('[data-fk="rn-tobe"]')?.getAttribute('aria-label') || '',
                            next: insp().querySelector('[data-fk="cmp-next"]')?.textContent || '', notes: [...insp().querySelectorAll('[data-fk="cmp-note"]')].map((x) => x.textContent) }};
                // 새로 견줌: 기존(AS-IS)·새(TO-BE) 주소를 넣고 [나란히 비교]
                const setVal = (fk, v) => {{ const el = insp().querySelector(`[data-fk="${{fk}}"]`); el.value = v; el.dispatchEvent(new Event('input')); }};
                setVal('rn-base', {json.dumps(asis_base)});
                setVal('rn-tobe', {json.dumps(diff_base)});
                const slug = insp().querySelector('[data-fk="rn-path-slug"]');
                if (slug) {{ slug.value = 'matrix-api-xray-guide'; slug.dispatchEvent(new Event('input')); }}
                const before = insp().querySelector('[data-fk="cmp-result"]');
                insp().querySelector('[data-fk="rn-compare"]').click();
                await until(() => insp().querySelector('[data-fk="cmp-result"]') && insp().querySelector('[data-fk="cmp-result"]') !== before
                                  && (insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '') === '다름' && !insp().querySelector('[data-fk="rn-compare"]')?.disabled, 10000);
                await wait(200);
                const hitText = (fk) => [...insp().querySelectorAll(`[data-fk="${{fk}}"] .cmp-line.cmp-hit`)].map((x) => x.textContent.trim());
                r.fresh = {{
                  verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '',
                  left: Boolean(insp().querySelector('[data-fk="cmp-left-body"]')), right: Boolean(insp().querySelector('[data-fk="cmp-right-body"]')),
                  leftHits: hitText('cmp-left'), rightHits: hitText('cmp-right'),
                  leftHead: insp().querySelector('[data-fk="cmp-left"] strong')?.textContent || '', rightHead: insp().querySelector('[data-fk="cmp-right"] strong')?.textContent || '',
                  rows: [...insp().querySelectorAll('[data-fk="cmp-diffs"] tbody tr')].map((tr) => tr.getAttribute('data-fk')),
                  next: insp().querySelector('[data-fk="cmp-next"]')?.textContent || '',
                  summary: insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '',
                  line: insp().querySelector('[data-fk="cmp-diff-line"]')?.textContent || '',
                }};
                insp().querySelector('[data-fk="cmp-copy"]')?.click();
                await wait(200);
                r.md = window.__copied[window.__copied.length - 1] || '';
                // 두 시스템이 같은 오류(404)를 돌려주면 같음으로 세지만, 다음 할 일로 성공 경로를 확인하지 않았으니 요청을 맞춰 다시 견주라고 알린다
                setVal('rn-tobe', {json.dumps(same_base)});
                const slug404 = insp().querySelector('[data-fk="rn-path-slug"]');
                if (slug404) {{ slug404.value = 'missing-one'; slug404.dispatchEvent(new Event('input')); }}
                const before404 = insp().querySelector('[data-fk="cmp-result"]');
                insp().querySelector('[data-fk="rn-compare"]').click();
                await until(() => insp().querySelector('[data-fk="cmp-result"]') !== before404 && (insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '') === '같음'
                                  && !insp().querySelector('[data-fk="rn-compare"]')?.disabled, 10000);
                await wait(200);
                r.sameError = {{ verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '', next: insp().querySelector('[data-fk="cmp-next"]')?.textContent || '',
                                notes: [...insp().querySelectorAll('[data-fk="cmp-note"]')].map((x) => x.textContent),
                                // 성공 경로 미확인(F-2): 결과·목록·요약에서 같음과 나눠 보인다
                                unconfirmed: insp().querySelector('[data-fk="cmp-unconfirmed"]')?.textContent || '',
                                listChip: insp().querySelector('[data-fk="cmp-unchecked-{get_art_if['id']}"]')?.textContent || '',
                                summary: insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '' }};
                // 세션으로 로그인하는 레거시처럼 두 시스템이 똑같이 로그인 화면으로 보내면(302) 같음이되 성공 경로 미확인이고,
                // 다음 할 일은 쿠키 대신 Authorization 으로 다시 견주기(계약에 없는 쿼리 feedev_case=login 을 더하면 시험 서버가 302 를 준다)
                insp().querySelector('[data-fk="rn-qx-add"]').click();
                await wait(150);
                setVal('rn-qx-name-0', 'feedev_case');
                setVal('rn-qx-value-0', 'login');
                setVal('rn-path-slug', 'matrix-api-xray-guide');
                const beforeLogin = insp().querySelector('[data-fk="cmp-result"]');
                insp().querySelector('[data-fk="rn-compare"]').click();
                await until(() => insp().querySelector('[data-fk="cmp-result"]') !== beforeLogin && !insp().querySelector('[data-fk="rn-compare"]')?.disabled
                                  && (insp().querySelector('[data-fk="cmp-diff-line"]')?.textContent || '').includes('HTTP 302'), 10000);
                await wait(200);
                r.login = {{ verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '', unconfirmed: insp().querySelector('[data-fk="cmp-unconfirmed"]')?.textContent || '',
                            line: insp().querySelector('[data-fk="cmp-diff-line"]')?.textContent || '', next: insp().querySelector('[data-fk="cmp-next"]')?.textContent || '' }};
                insp().querySelector('[data-fk="rn-qx-del-0"]')?.click();
                await wait(150);
                // 이 버전의 모든 API 비교(같은 응답을 주는 새 시스템): 요약·목록·보내지 않은 쓰기 요청
                setVal('rn-tobe', {json.dumps(same_base)});
                const sumBefore = insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '';
                insp().querySelector('[data-fk="rn-compare-all"]').click();
                await until(() => !insp().querySelector('[data-fk="rn-compare-all"]')?.disabled && (insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '') !== sumBefore, 15000);
                await wait(200);
                r.all = {{ summary: insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '', verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '',
                          list: insp().querySelectorAll('[data-fk^="cmp-item-"]').length, skipped: insp().querySelector('[data-fk="cmp-skipped"]')?.textContent || '',
                          unconfirmedChips: insp().querySelectorAll('[data-fk^="cmp-unchecked-"]').length }};
                // 목록에서 이 화면에 묶이지 않은 API 를 누르면(web-4) 전체 API 로 넓혀 그 API 로 옮긴다(목록의 첫 API 로 되돌아가지 않음)
                const navTo = [...document.querySelectorAll('#nav-screens .nav-item')].find((b) => b.querySelector('.s')?.textContent === {json.dumps(pick_screen)});
                navTo?.click();
                await until(() => $('screen').contentDocument?.body?.dataset.screen === {json.dumps(pick_screen)}, 6000);
                await wait(300);
                insp().querySelector('[data-fk="scope-screen"]')?.click();
                await wait(200);
                r.pick = {{ screen: $('screen').contentDocument?.body?.dataset.screen || '', visibleBefore: Boolean(insp().querySelector('.bx-api-pick[data-fk="api-{pick_if}"]')),
                           scopeBefore: insp().querySelector('[data-fk="scope-screen"]')?.getAttribute('aria-pressed') || '' }};
                const listPick = await until(() => insp().querySelector('[data-fk="cmp-pick-{pick_if}"]'), 6000);
                listPick?.click();
                await until(() => shownIf() === {json.dumps(pick_if)}, 4000);
                await wait(900);
                r.pick.shown = shownIf();
                r.pick.scopeAfter = insp().querySelector('[data-fk="scope-all"]')?.getAttribute('aria-pressed') || '';
                r.pick.result = Boolean(insp().querySelector('[data-fk="cmp-result"]'));
                // 한 API [나란히 비교]도 쓰기 요청(POST)이면 보내기 전에 두 시스템의 데이터가 바뀔 수 있다고 묻고, 그만두면 보내지 않는다(K4)
                await pickApi({json.dumps(post_art_if['id'])});
                await until(() => insp().querySelector('[data-fk="rn-compare"]') && !insp().querySelector('[data-fk="rn-compare"]').disabled, 6000);
                insp().querySelector('[data-fk="rn-compare"]').click();
                await until(() => $('dlg-confirm').open, 4000);
                r.oneWrite = {{ open: $('dlg-confirm').open, title: $('cf-title').textContent, text: $('cf-text').textContent, ok: $('cf-ok').textContent }};
                $('dlg-confirm').close();
                await wait(600);
                r.oneWrite.busyAfter = insp().querySelector('[data-fk="rn-compare"]')?.disabled ?? null;
                r.oneWrite.result = insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '';
                await pickApi({json.dumps(get_art_if['id'])});
                // [쓰기 요청도 보내기]를 켜면 보내기 전에 묻고, 그만두면 아무것도 보내지 않는다
                const writes = insp().querySelector('[data-fk="rn-compare-writes"]');
                writes.checked = true; writes.dispatchEvent(new Event('change'));
                insp().querySelector('[data-fk="rn-compare-all"]').click();
                await until(() => $('dlg-confirm').open, 4000);
                r.confirm = {{ open: $('dlg-confirm').open, title: $('cf-title').textContent, text: $('cf-text').textContent, ok: $('cf-ok').textContent }};
                $('dlg-confirm').close();
                await wait(500);
                r.confirm.busyAfter = insp().querySelector('[data-fk="rn-compare-all"]')?.disabled ?? null;
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            ui_posts = [x for x in twin_asis.seen[seen_before_ui:] + twin_same.seen[seen_same_before_ui:] if x['method'] != 'GET']
            check("브라우저(끼워 넣기 아님)에서는 지시문 탭에 [설계 작업으로] 단추가 없고 '[설계 작업]에서 이 세션을 맡기십시오' 안내만 보임",
                  cmp_ui.get('browserToWork') is False and '데스크톱 앱의 [설계 작업]에서' in cmp_ui.get('browserNext', '') and '맡기십시오' in cmp_ui.get('browserNext', ''),
                  {k: cmp_ui.get(k) for k in ('browserToWork', 'browserNext')})
            check("실호출 칸에 'AS-IS 주소(기존 시스템)'·'TO-BE 주소(새 시스템)' 두 칸이 있고, 다시 들어오면 저장된 비교 결과를 한 줄로 알린 뒤 [비교 결과 보기]로 실호출 칸에서 펼침(저장됨)",
                  '동작 비교 오류' in cmp_ui.get('savedLine', '') and '저장된 AS-IS ↔ TO-BE 비교' in cmp_ui.get('savedLine', '')
                  and (cmp_ui.get('saved') or {}).get('verdict') == '오류' and '저장됨' in (cmp_ui.get('saved') or {}).get('when', '')
                  and (cmp_ui.get('saved') or {}).get('live') == 'true' and '다름 2 · 오류 1' in (cmp_ui.get('saved') or {}).get('summary', '')
                  and (cmp_ui.get('saved') or {}).get('base') == 'AS-IS 주소(기존 시스템)' and (cmp_ui.get('saved') or {}).get('tobe') == 'TO-BE 주소(새 시스템)',
                  {k: cmp_ui.get(k) for k in ('savedLine', 'saved')})
            check("오류 결과의 '다음 할 일'은 까닭(연결 실패·응답 시간 초과·큰 응답)마다 할 일을 알리고, 서버가 적은 까닭(새 시스템 연결 실패)을 함께 보임",
                  all(w in (cmp_ui.get('saved') or {}).get('next', '') for w in ('다음 할 일', '연결 실패면', '응답 시간 초과면', '256KB'))
                  and any('TO-BE(새 시스템): 연결 실패' in n for n in (cmp_ui.get('saved') or {}).get('notes') or []),
                  cmp_ui.get('saved'))
            fresh_cmp = cmp_ui.get('fresh') or {}
            check('[나란히 비교]: 왼쪽은 기존(AS-IS), 오른쪽은 새(TO-BE) 응답이고, 다른 칸(값 다른 title, 왼쪽에만 있는 favoritesCount, 오른쪽에만 있는 tagList)의 줄을 강조하며 다른 점 표를 보임',
                  fresh_cmp.get('verdict') == '다름' and fresh_cmp.get('left') is True and fresh_cmp.get('right') is True
                  and fresh_cmp.get('leftHead', '').startswith('AS-IS(기존)') and asis_base in fresh_cmp.get('leftHead', '') and fresh_cmp.get('rightHead', '').startswith('TO-BE(새)')
                  and any(x.startswith('"title"') for x in fresh_cmp.get('leftHits', [])) and any(x.startswith('"favoritesCount"') for x in fresh_cmp.get('leftHits', []))
                  and any(x.startswith('"title"') for x in fresh_cmp.get('rightHits', [])) and any(x.startswith('"tagList"') for x in fresh_cmp.get('rightHits', []))
                  and not any(x.startswith('"slug"') for x in fresh_cmp.get('leftHits', []) + fresh_cmp.get('rightHits', []))
                  and {'cmp-diff-value', 'cmp-diff-missing', 'cmp-diff-extra'} <= set(fresh_cmp.get('rows', [])),
                  fresh_cmp)
            # 요약: '같음 n · 다름 m · 오류 k'. 같지만 성공(2xx)이 아닌 API(시험 서버가 모르는 경로의 404 등)는 '성공 경로 미확인 u'로 같음과 따로 센다(F-2)
            check("다르면 '다음 할 일'로 설계 계약을 고칠지 새 코드를 고칠지 정하라고 안내하고, 요약은 '같음 n · 다름 m · 오류 k'",
                  '설계 계약을 고칠지, 새 코드를 고칠지' in fresh_cmp.get('next', '') and '새 코드를 고칩니다' in fresh_cmp.get('next', '') and '설계 계약을 고칩니다' in fresh_cmp.get('next', '')
                  and re.search(r'요약: 같음 \d+( · 성공 경로 미확인 \d+)? · 다름 3 · 오류 0', fresh_cmp.get('summary', '')) is not None and 'article.title' in fresh_cmp.get('line', ''),
                  {k: fresh_cmp.get(k) for k in ('next', 'summary', 'line')})
            check('[쓰기 요청도 보내기]를 켠 모든 API 비교는 두 시스템의 데이터가 바뀐다고 먼저 묻고, 그만두면 쓰기 요청을 하나도 보내지 않음(화면에서 보낸 비교도 GET 만)',
                  (cmp_ui.get('confirm') or {}).get('open') is True and (cmp_ui.get('confirm') or {}).get('title') == '쓰기 요청도 보내기'
                  and '데이터를 바꿉니다' in (cmp_ui.get('confirm') or {}).get('text', '') and (cmp_ui.get('confirm') or {}).get('busyAfter') is False and ui_posts == [],
                  {'confirm': cmp_ui.get('confirm'), 'posts': ui_posts})
            check('[비교 결과 복사]는 판정과 다른 자리만 Markdown 으로 담고 이 컴퓨터 주소와 응답 값은 넣지 않음',
                  cmp_ui.get('md', '').startswith('### 동작 비교 결과') and '값 다름: article.title' in cmp_ui.get('md', '') and '127.0.0.1' not in cmp_ui.get('md', '')
                  and '설계 가이드' not in cmp_ui.get('md', '') and '안내서' not in cmp_ui.get('md', ''),
                  cmp_ui.get('md'))
            same_err = cmp_ui.get('sameError') or {}
            check("두 시스템이 같은 오류(404)를 돌려준 같음은 성공 경로를 확인하지 않았다고 알리고(통과율에 넣지 않고 따로 셈), 다음 할 일로 경로값·요청 본문·Authorization 을 맞춰 다시 견주라고 안내",
                  same_err.get('verdict') == '같음' and '같은 오류(HTTP 404)' in same_err.get('next', '')
                  and '성공 경로는 확인하지 않았으니' in same_err.get('next', '') and "통과율에는 넣지 않고 '성공 경로 미확인'으로 따로 셉니다" in same_err.get('next', '')
                  and any('성공 경로를 확인한 것은 아닙니다' in n for n in same_err.get('notes') or []),
                  same_err)
            check("같은 오류의 같음은 결과·목록에 '성공 경로 미확인' 표시가 붙고, 요약은 같음과 나눠 '성공 경로 미확인 n'으로 셈(F-2: 2xx 가 아님)",
                  same_err.get('unconfirmed') == '성공 경로 미확인' and same_err.get('listChip') == '성공 경로 미확인'
                  and re.search(r'같음 \d+ · 성공 경로 미확인 [1-9]\d* · 다름 \d+ · 오류 \d+', same_err.get('summary', '')) is not None,
                  same_err)
            login_ui = cmp_ui.get('login') or {}
            check("두 시스템이 똑같이 로그인으로 보낸 302 는 화면에서도 같음 · 성공 경로 미확인이고, 다음 할 일은 쿠키 대신 Authorization 으로 다시 견주라고 안내",
                  login_ui.get('verdict') == '같음' and login_ui.get('unconfirmed') == '성공 경로 미확인'
                  and login_ui.get('line', '').startswith('성공 경로 미확인(HTTP 302 · 로그인 페이지로 보냄') and '같은 곳으로 보냈습니다(HTTP 302)' in login_ui.get('next', '')
                  and 'Authorization' in login_ui.get('next', '') and '통과율에는 넣지 않고' in login_ui.get('next', ''),
                  login_ui)
            all_cmp = cmp_ui.get('all') or {}
            all_sum = re.search(r'같음 (\d+)(?: · 성공 경로 미확인 (\d+))? · 다름 0 · 오류 0 / 전체 API (\d+)', all_cmp.get('summary', ''))
            check('[이 버전의 모든 API 비교]: 요약이 같음 n(성공 경로 미확인은 따로) · 다름 0 · 오류 0 으로 바뀌고 API 목록을 보이며, 보내지 않은 쓰기 요청을 알림(그 API 는 앞서 견준 결과가 남음)',
                  all_sum is not None and int(all_sum.group(1)) + int(all_sum.group(2) or 0) == len(v1_ids) and int(all_sum.group(3)) == len(v1_ids)
                  and int(all_sum.group(2) or 0) == all_cmp.get('unconfirmedChips')
                  and all_cmp.get('verdict') == '같음' and all_cmp.get('list') == len(v1_ids) and '쓰기 요청' in all_cmp.get('skipped', '') and cmp_ui.get('errors') == [],
                  {**all_cmp, 'errors': cmp_ui.get('errors')})
            pick_ui = cmp_ui.get('pick') or {}
            check('동작 비교 목록에서 이 화면에 묶이지 않은 API 를 누르면 전체 API 로 넓혀 그 API 로 옮기고, 다시 그려도 목록의 첫 API 로 되돌아가지 않음(web-4)',
                  pick_ui.get('screen') == pick_screen and pick_ui.get('visibleBefore') is False and pick_ui.get('scopeBefore') == 'true'
                  and pick_ui.get('shown') == pick_if and pick_ui.get('scopeAfter') == 'true' and pick_ui.get('result') is True,
                  {**pick_ui, 'want': (pick_screen, pick_if)})
            one_write = cmp_ui.get('oneWrite') or {}
            check('한 API [나란히 비교]도 쓰기 요청(POST)이면 보내기 전에 두 시스템의 데이터가 바뀔 수 있다고 묻고, 그만두면 보내지 않음(K4)',
                  one_write.get('open') is True and one_write.get('title') == '쓰기 요청 나란히 보내기' and one_write.get('ok') == '두 시스템에 보내기'
                  and f"POST {post_art_if['path']}" in one_write.get('text', '') and '데이터를 만들거나 바꾸거나 지울 수 있습니다' in one_write.get('text', '')
                  and one_write.get('busyAfter') is False and ui_posts == [],
                  {'oneWrite': one_write, 'posts': ui_posts})
            # 확인하면 같은 쓰기 요청(본문 포함)을 두 시스템에 함께 보내 견준다
            seen_ok_a, seen_ok_s = len(twin_asis.seen), len(twin_same.seen)
            one_write_ok = page_js(cdp, f"""
                await pickApi({json.dumps(post_art_if['id'])});
                await until(() => insp().querySelector('[data-fk="rn-compare"]') && !insp().querySelector('[data-fk="rn-compare"]').disabled, 6000);
                const key = insp().querySelector('[data-fk="rn-header-Idempotency-Key"]');
                if (key) {{
                    key.value = 'compare-one';
                    key.dispatchEvent(new Event('input', {{ bubbles: true }}));
                }}
                const before = insp().querySelector('[data-fk="cmp-result"]');
                insp().querySelector('[data-fk="rn-compare"]').click();
                await until(() => $('dlg-confirm').open, 4000);
                $('cf-ok').click();
                await until(() => insp().querySelector('[data-fk="cmp-result"]') !== before && !insp().querySelector('[data-fk="rn-compare"]')?.disabled, 10000);
                await wait(200);
                const r = {{ verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '' }};
                await pickApi({json.dumps(get_art_if['id'])});
                return r;
            """)
            ok_posts_a = [x for x in twin_asis.seen[seen_ok_a:] if x['method'] == 'POST']
            ok_posts_s = [x for x in twin_same.seen[seen_ok_s:] if x['method'] == 'POST']
            check('쓰기 요청을 확인하면 같은 요청(본문 포함)을 두 시스템에 한 번씩 보내 견줌',
                  len(ok_posts_a) == 1 and ok_posts_a == ok_posts_s and bool(ok_posts_a[0]['body']) and ok_posts_a[0]['key'] == 'compare-one'
                  and (one_write_ok or {}).get('verdict') in ('같음', '다름'),
                  {'asis': ok_posts_a, 'same': ok_posts_s, 'ui': one_write_ok})
            open_as(cdp, 'admin', '/p/conduit-ade/')
            cmp_back = page_js(cdp, CMP_OPEN_V01 + f"""
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('실행').click();
                await until(() => insp().querySelector('[data-fk="cmp-saved-line"]'), 6000);
                insp().querySelector('[data-fk="cmp-open"]')?.click();
                await until(() => insp().querySelector('[data-fk="cmp-result"]'), 6000);
                const r = {{ verdict: insp().querySelector('[data-fk="cmp-verdict"]')?.textContent || '', right: insp().querySelector('[data-fk="cmp-right"] strong')?.textContent || '',
                            tobe: insp().querySelector('[data-fk="rn-tobe"]')?.value || '' }};
                // 회의용 보기: 동작 비교 칸·이 컴퓨터 주소·응답 본문을 그리지 않는다
                $('view-external').click();
                await until(() => insp().querySelector('.bx-title')?.textContent === '백엔드 API' && insp().querySelector('.bx-tabs'), 8000);
                await wait(300);
                insp().querySelector('[data-fk="tab-runner"]')?.click();
                await wait(400);
                const text = insp().innerText;
                r.meeting = {{ cmp: insp().querySelectorAll('[data-fk^="cmp-"]').length, compareBtn: Boolean(insp().querySelector('[data-fk="rn-compare"]')),
                              ports: [{twin_asis.port}, {twin_same.port}, {twin_diff.port}].filter((p) => text.includes(String(p))),
                              body: text.includes('매트릭스 API 설계'), words: ['AS-IS', 'TO-BE', '동작 비교', '127.0.0.1'].filter((w) => text.includes(w)) }};
                // 실호출이 막힌 서버(공유 서버·프록시 뒤): 내부용 번들의 허용을 막힘으로 바꿔 받으면, 동작 비교 칸 대신 같은 까닭으로 쓸 수 없다는 안내가 보인다
                const origFetch = window.fetch;
                window.fetch = async (url, opts) => {{
                  const res = await origFetch(url, opts);
                  if (!String(url).includes('/backend?view=internal')) return res;
                  const data = await res.clone().json();
                  return new Response(JSON.stringify({{ ...data, liveAllowed: false, liveBlockedReason: '시험: 이 서버에서는 로컬 백엔드 실호출이 막혀 있습니다' }}), {{ status: res.status, headers: {{ 'content-type': 'application/json' }} }});
                }};
                $('view-internal').click();
                await until(() => insp().querySelector('[data-fk="rn-blocked"]'), 8000);
                r.blocked = {{ reason: insp().querySelector('[data-fk="rn-blocked"]')?.textContent || '', compare: insp().querySelector('[data-fk="rn-blocked-compare"]')?.textContent || '',
                              card: Boolean(insp().querySelector('[data-fk="cmp-card"]')), line: Boolean(insp().querySelector('[data-fk="cmp-saved-line"]')), live: Boolean(insp().querySelector('[data-fk="rn-live"]')) }};
                window.fetch = origFetch;
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            page_js(cdp, f'''
                const before = {json.dumps(stored_before)};
                for (const [k, v] of Object.entries(before)) {{ if (v === null) localStorage.removeItem(k); else localStorage.setItem(k, v); }}
                return true;
            ''')
            check('다시 열면(새로 고침) 저장된 마지막 결과(모든 API 비교의 같음)와 새 시스템 주소가 그대로 보임',
                  cmp_back.get('verdict') == '같음' and same_base in cmp_back.get('right', '') and cmp_back.get('tobe') == same_base,
                  {k: cmp_back.get(k) for k in ('verdict', 'right', 'tobe')})
            check('회의용 보기의 응답 확인 탭에는 동작 비교 칸·이 컴퓨터 주소·실제 응답 본문이 없음(C-G)',
                  (cmp_back.get('meeting') or {}) == {'cmp': 0, 'compareBtn': False, 'ports': [], 'body': False, 'words': []} and cmp_back.get('errors') == [],
                  cmp_back)
            check('실호출이 막힌 서버에서는 동작 비교 칸·저장된 결과 줄 없이, 막힌 까닭과 함께 동작 비교도 같은 까닭으로 쓸 수 없다고 알림',
                  (cmp_back.get('blocked') or {}).get('reason', '').startswith('시험: ') and '동작 비교(나란히 비교)도 쓸 수 없습니다' in (cmp_back.get('blocked') or {}).get('compare', '')
                  and not any((cmp_back.get('blocked') or {}).get(k) for k in ('card', 'line', 'live')),
                  cmp_back.get('blocked'))

            # F32) 적대적 검토 뒤 고친 것: [비교 기록 지우기](K5·F-3), 반영할 확정 세션의 폐기(web-1), 실호출 중 회의용으로 바꿈(web-2),
            #      보기를 빨리 바꿀 때 늦게 온 내부용 글 문서(web-3). 이 시험이 바꾸는 브라우저 저장값(고른 버전·실호출 주소)은 끝에 되돌린다
            stored_before2 = page_js(cdp, f'return Object.fromEntries({json.dumps(CMP_KEYS)}.map((k) => [k, localStorage.getItem(k)]));')
            v01_rows = lambda: sql("select count(*) from equivalence_checks e join projects p on p.id = e.project_id where p.slug = 'conduit-ade' and e.version = 'v0.1'")
            other_rows = lambda: sql("select count(*) from equivalence_checks e join projects p on p.id = e.project_id where not (p.slug = 'conduit-ade' and e.version = 'v0.1')")
            v01_rows_before, other_rows_before = v01_rows(), other_rows()
            open_as(cdp, 'admin', '/p/conduit-ade/')
            clear_ui = page_js(cdp, CMP_OPEN_V01 + f"""
                await pickApi({json.dumps(get_art_if['id'])});
                tabBtn('실행').click();
                await until(() => insp().querySelector('[data-fk="cmp-saved-line"]') || insp().querySelector('[data-fk="cmp-card"]'), 6000);
                insp().querySelector('[data-fk="cmp-open"]')?.click();
                const btn = await until(() => insp().querySelector('[data-fk="cmp-clear"]'), 6000);
                if (!btn) return {{ error: 'no clear button', text: insp().innerText.slice(0, 800) }};
                const r = {{ button: btn.textContent, items: insp().querySelectorAll('[data-fk^="cmp-item-"]').length }};
                // 묻는 창에서 그만두면 지우지 않는다
                btn.click();
                await until(() => $('dlg-confirm').open, 4000);
                r.ask = {{ title: $('cf-title').textContent, text: $('cf-text').textContent, ok: $('cf-ok').textContent }};
                $('dlg-confirm').close();
                await wait(600);
                r.afterCancel = insp().querySelectorAll('[data-fk^="cmp-item-"]').length;
                // 확인하면 이 버전의 기록을 모두 지우고 결과·목록이 비며, 지운 수와 다시 견주는 길을 알린다.
                // 지우는 동안(DELETE 응답을 0.8초 늦춤)에는 [비교 기록 지우기]와 함께 [나란히 비교]·[이 버전의 모든 API 비교]도 꺼져 있다(방금 견준 결과가 함께 지워지지 않게)
                insp().querySelector('[data-fk="cmp-clear"]').click();
                await until(() => $('dlg-confirm').open, 4000);
                // DELETE 는 지우는 중 화면을 읽은 뒤에 보낸다(시간 간격에 기대지 않게)
                const origFetch = window.fetch;
                let releaseDelete;
                const deleteGate = new Promise((res) => {{ releaseDelete = res; }});
                window.fetch = (url, opts) => (opts && opts.method === 'DELETE' ? deleteGate.then(() => origFetch(url, opts)) : origFetch(url, opts));
                $('cf-ok').click();
                await until(() => insp().querySelector('[data-fk="cmp-clear"]')?.textContent === '지우는 중…', 4000);
                r.during = {{ clear: insp().querySelector('[data-fk="cmp-clear"]')?.textContent || '', clearOff: insp().querySelector('[data-fk="cmp-clear"]')?.disabled ?? null,
                             compareOff: insp().querySelector('[data-fk="rn-compare"]')?.disabled ?? null, compareAllOff: insp().querySelector('[data-fk="rn-compare-all"]')?.disabled ?? null }};
                releaseDelete();
                await until(() => insp().querySelector('[data-fk="cmp-none"]') && !insp().querySelector('[data-fk="cmp-clear"]'), 8000);
                window.fetch = origFetch;
                await wait(200);
                r.after = {{ none: insp().querySelector('[data-fk="cmp-none"]')?.textContent || '', items: insp().querySelectorAll('[data-fk^="cmp-item-"]').length,
                            summary: insp().querySelector('[data-fk="cmp-summary"]')?.textContent || '', toast: $('toast').textContent,
                            clear: Boolean(insp().querySelector('[data-fk="cmp-clear"]')) }};
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            clear_ask = (clear_ui or {}).get('ask') or {}
            clear_after = (clear_ui or {}).get('after') or {}
            check("[비교 기록 지우기]는 지우기 전에 묻고(그 버전의 API 수 · 되돌릴 수 없음 · 통과율도 다시 셈), 그만두면 지우지 않음",
                  (clear_ui or {}).get('button') == '비교 기록 지우기' and (clear_ui or {}).get('items', 0) > 0 and (clear_ui or {}).get('afterCancel') == (clear_ui or {}).get('items')
                  and clear_ask.get('title') == '비교 기록 지우기' and clear_ask.get('ok') == '지우기' and 'v0.1 버전에서 견준 API' in clear_ask.get('text', '')
                  and '되돌릴 수 없습니다' in clear_ask.get('text', '') and '통과율' in clear_ask.get('text', ''),
                  clear_ui)
            check("지우는 동안에는 [비교 기록 지우기]('지우는 중…')와 [나란히 비교]·[이 버전의 모든 API 비교]가 모두 꺼져 있음(지우기와 새 비교가 겹치지 않게)",
                  (clear_ui or {}).get('during') == {'clear': '지우는 중…', 'clearOff': True, 'compareOff': True, 'compareAllOff': True},
                  (clear_ui or {}).get('during'))
            after_clear = expect('지운 뒤 v0.1 의 저장된 결과(없음)', 'dev', 'GET', f'{CMP}?version=v0.1&view=internal', 200)
            check("확인하면 이 버전의 동작 비교 기록을 모두 지워 결과·목록이 비고 요약은 '아직 견주지 않음'으로 세며, 지운 수와 다시 견주는 길을 알림",
                  clear_after.get('items') == 0 and clear_after.get('clear') is False and '이 API 는 아직 견주지 않았습니다' in clear_after.get('none', '')
                  and f'같음 0 · 다름 0 · 오류 0 / 전체 API {len(v1_ids)} · 아직 견주지 않음 {len(v1_ids)}' in clear_after.get('summary', '')
                  and 'v0.1 버전의 동작 비교 기록' in clear_after.get('toast', '') and '지웠습니다' in clear_after.get('toast', '') and '[나란히 비교]' in clear_after.get('toast', '')
                  and isinstance(after_clear, dict) and after_clear.get('results') == [] and ((after_clear.get('summary') or {}).get('items')) == []
                  and (clear_ui or {}).get('errors') == [],
                  {'ui': clear_after, 'api': after_clear})
            if DB_NAME:
                check('[비교 기록 지우기]는 그 버전의 기록만 지우고(다른 기록은 그대로) 지운 일과 지운 수를 감사 기록에 남김',
                      v01_rows() == '0' and other_rows() == other_rows_before
                      and compare_audit(f"detail->>'phase' = 'delete' and detail->>'version' = 'v0.1' and detail->>'interface' = '*' and (detail->>'deleted')::int = {int(v01_rows_before or 0)}") == 1,
                      {'v01': (v01_rows_before, v01_rows()), 'others': (other_rows_before, other_rows())})

            # 한 API [나란히 비교]의 쓰기 요청 확인 창이 떠 있는 동안 버전이 바뀌면(앱의 버전 명령·받아 오기가 버전을 옮김) 확인을 눌러도 보내지 않고,
            # 그 까닭을 내부용 보기에 알린다(확인한 API·계약과 다른 버전으로 쓰기 요청을 두 시스템에 보내지 않게, K4)
            seen_k4_a, seen_k4_s = len(twin_asis.seen), len(twin_same.seen)
            k4_ui = page_js(cdp, f"""
                await pickApi({json.dumps(post_art_if['id'])});
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'), 6000))?.click();
                await until(() => insp().querySelector('[data-fk="rn-tobe"]'), 6000);
                const setVal = (fk, v) => {{ const el = insp().querySelector(`[data-fk="${{fk}}"]`); el.value = v; el.dispatchEvent(new Event('input')); }};
                setVal('rn-base', {json.dumps(asis_base)});
                setVal('rn-tobe', {json.dumps(same_base)});
                await until(() => insp().querySelector('[data-fk="rn-compare"]') && !insp().querySelector('[data-fk="rn-compare"]').disabled, 6000);
                const toasts = [];
                const obs = new MutationObserver(() => {{ if (!$('toast').hidden) toasts.push($('toast').textContent); }});
                obs.observe($('toast'), {{ childList: true, subtree: true, characterData: true, attributes: true }});
                insp().querySelector('[data-fk="rn-compare"]').click();
                const asked = await until(() => $('dlg-confirm').open && $('cf-title').textContent === '쓰기 요청 나란히 보내기', 4000);
                const v0 = $('screen').contentDocument;
                const sel = $('sel-version');
                sel.value = 'v0.2'; sel.dispatchEvent(new Event('change'));
                await wait(50);
                $('cf-ok').click();
                await untilVersion('v0.2', v0);
                await until(() => (insp().querySelector('.bx-head .chip')?.textContent || '').split(' · ')[0] === 'v0.2' && insp().querySelector('.bx-tabs'), 8000);
                await wait(600);
                obs.disconnect();
                return {{ asked: Boolean(asked), closed: !$('dlg-confirm').open, version: $('sel-version').value, toasts, busy: insp().querySelector('[data-fk="rn-compare"]')?.disabled ?? null,
                         errors: window.__e2eErrors || [] }};
            """)
            k4_posts = [x for x in twin_asis.seen[seen_k4_a:] + twin_same.seen[seen_k4_s:] if x['method'] != 'GET']
            check("쓰기 요청 확인 창이 떠 있는 동안 버전이 바뀌면 [두 시스템에 보내기]를 눌러도 두 시스템에 아무것도 보내지 않고, 보내지 않았다고 내부용 보기에 알림(K4)",
                  (k4_ui or {}).get('asked') is True and (k4_ui or {}).get('closed') is True and (k4_ui or {}).get('version') == 'v0.2' and k4_posts == []
                  and any('묻는 동안 버전·보기가 바뀌어 보내지 않았습니다' in t for t in (k4_ui or {}).get('toasts') or []) and (k4_ui or {}).get('errors') == [],
                  {'ui': k4_ui, 'posts': k4_posts})

            # 반영할 확정 세션이 그 뒤 폐기되면(web-1): 10초 받아 오기가 세션 목록의 '폐기'를 받으면 고르기를 풀고 알린다(받아 둔 옛 사본을 확정본으로 쓰지 않음)
            ref_sess = expect('반영할 확정 세션 시험용 세션 생성(v0.2)', 'admin', 'POST', '/p/conduit-ade/api/sessions', 201, {
                'versionId': 'v0.2', 'title': '확정 뒤 폐기할 세션', 'date': '2026-11-30', 'owner': '시험 관리자',
            })
            ref_sid = ref_sess['id']
            ref_text = '폐기될 세션의 확정 코멘트: 목록에 작성자 이름을 보여 주세요'
            expect('그 세션에 API 코멘트 등록(고객)', 'cust', 'POST', f'/p/conduit-ade/api/sessions/{ref_sid}/comments', 201, {
                'target': {'type': 'interface', 'id': get_art_if['id'], 'label': f"{get_art_if['method']} {get_art_if['path']}", 'screen': '', 'state': ''},
                'kind': '의견', 'speaker': '고객', 'text': ref_text,
            })
            expect('그 세션 확정', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{ref_sid}/share', 200, {})
            ref_ui = page_js(cdp, f"""
                window.__copied = [];
                navigator.clipboard.writeText = async (t) => {{ window.__copied.push(String(t)); }};
                await selectVersion('v0.2');
                await until(() => insp().querySelector('.bx-tabs') && (insp().querySelector('.bx-head .chip')?.textContent || '').split(' · ')[0] === 'v0.2', 8000);
                await pickApi({json.dumps(get_art_if['id'])});
                // 방금 확정한 세션은 10초 받아 오기로 세션 목록에 들어온다(탭을 다시 눌러 다시 그린다)
                let opt = null;
                for (let i = 0; i < 12 && !opt; i++) {{
                  tabBtn('에이전트').click();
                  await wait(250);
                  opt = [...(insp().querySelector('[data-fk="ref-session"]')?.options || [])].find((o) => o.value === {json.dumps(ref_sid)});
                  if (!opt) await wait(1200);
                }}
                if (!opt) return {{ error: 'no ref option' }};
                const sel = insp().querySelector('[data-fk="ref-session"]');
                sel.value = {json.dumps(ref_sid)}; sel.dispatchEvent(new Event('change'));
                await until(() => (insp().querySelector('[data-fk="prompt-preview"]')?.textContent || '').includes({json.dumps(ref_text)}), 6000);
                return {{ prompt: insp().querySelector('[data-fk="prompt-preview"]')?.textContent || '', sel: insp().querySelector('[data-fk="ref-session"]')?.value || '' }};
            """)
            check('반영할 확정 세션으로 고르면 그 세션의 확정 코멘트가 지시문에 들어감(시험 재료)',
                  (ref_ui or {}).get('sel') == ref_sid and ref_text in (ref_ui or {}).get('prompt', '') and f'확정한 피드백 세션 {ref_sid}' in (ref_ui or {}).get('prompt', ''),
                  ref_ui)
            expect('반영할 확정 세션으로 고른 세션을 관리자가 폐기', 'admin', 'POST', f'/p/conduit-ade/api/sessions/{ref_sid}/discard', 200, {'reason': '시험: 확정 뒤 폐기'})
            ref_after = page_js(cdp, f"""
                await until(() => (insp().querySelector('[data-fk="ref-session"]')?.value ?? 'x') === '', 16000);
                await wait(300);
                const r = {{ sel: insp().querySelector('[data-fk="ref-session"]')?.value ?? null, prompt: insp().querySelector('[data-fk="prompt-preview"]')?.textContent || '',
                            box: [...insp().querySelectorAll('.sec')].map((x) => x.textContent).find((t) => t.startsWith('반영할 확정 코멘트')) || '', toast: $('toast').textContent,
                            option: [...(insp().querySelector('[data-fk="ref-session"]')?.options || [])].some((o) => o.value === {json.dumps(ref_sid)}) }};
                insp().querySelector('[data-fk="copy-prompt"]')?.click();
                await wait(200);
                r.copied = window.__copied[window.__copied.length - 1] || '';
                return r;
            """)
            check("반영할 확정 세션이 그 뒤 폐기되면 10초 받아 오기 뒤 고르기를 풀고 알리며, 지시문·복사한 글·확정 코멘트 목록에 그 세션의 코멘트가 남지 않음(web-1)",
                  (ref_after or {}).get('sel') == '' and ref_text not in (ref_after or {}).get('prompt', '') and '반영할 확정 세션을 고르지 않음' in (ref_after or {}).get('prompt', '')
                  and (ref_after or {}).get('copied', '') != '' and ref_text not in (ref_after or {}).get('copied', '') and (ref_after or {}).get('box') == '반영할 확정 코멘트'
                  and (ref_after or {}).get('option') is False and f'반영할 확정 세션({ref_sid})이 폐기되어 고르기를 풀었습니다' in (ref_after or {}).get('toast', ''),
                  ref_after)

            # 한 API 실호출의 [결과 복사](코멘트·이슈에 붙여 넣는 글)는 계약에 없는 쿼리 행에 친 토큰 값을 가린 경로를 쓴다(보낼 때는 실제 값. 동작 비교 결과의 보낸 주소와 같은 규칙)
            wrong_seen0 = len(wrong_srv.paths)
            md_ui = page_js(cdp, f"""
                window.__copied = [];
                navigator.clipboard.writeText = async (t) => {{ window.__copied.push(String(t)); }};
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'), 6000))?.click();
                const base = await until(() => insp().querySelector('[data-fk="rn-base"]'), 6000);
                base.value = {json.dumps(wrong_base)}; base.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-qx-add"]').click();
                await wait(150);
                const setVal = (fk, v) => {{ const el = insp().querySelector(`[data-fk="${{fk}}"]`); el.value = v; el.dispatchEvent(new Event('input')); }};
                setVal('rn-qx-name-0', 'access_token');
                setVal('rn-qx-value-0', {json.dumps(SECRET_Q)});
                const prev = insp().querySelector('[data-fk="rn-next"]');
                insp().querySelector('[data-fk="rn-run"]').click();
                const copyBtn = await until(() => insp().querySelector('[data-fk="rn-next"]') && insp().querySelector('[data-fk="rn-next"]') !== prev
                                            && !insp().querySelector('[data-fk="rn-run"]')?.disabled && insp().querySelector('[data-fk="rn-copy-result"]'), 10000);
                copyBtn?.click();
                await wait(200);
                const r = {{ md: window.__copied[window.__copied.length - 1] || '' }};
                insp().querySelector('[data-fk="rn-qx-del-0"]')?.click();
                await wait(150);
                r.rowsLeft = insp().querySelectorAll('[data-fk^="rn-qx-name-"]').length;
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            md_sent = wrong_srv.paths[wrong_seen0:]
            check("한 API 실호출의 [결과 복사] 글은 쿼리에 친 토큰 값을 가린 경로(access_token=(비밀값 · 저장하지 않음))를 쓰고, 보낸 요청에는 실제 값이 갔음",
                  (md_ui or {}).get('md', '').startswith('### 레거시 실호출 결과') and 'access_token=(비밀값 · 저장하지 않음)' in (md_ui or {}).get('md', '')
                  and SECRET_Q not in (md_ui or {}).get('md', '') and '127.0.0.1' not in (md_ui or {}).get('md', '')
                  and any(f'access_token={SECRET_Q}' in p for p in md_sent) and (md_ui or {}).get('rowsLeft') == 0 and (md_ui or {}).get('errors') == [],
                  {'ui': md_ui, 'sent': md_sent})

            # 실호출을 보낸 뒤 [회의용]으로 바꾸면(web-2): 응답하지 않는 서버로 보낸 실호출이 5초 뒤 실패해도, 회의용 화면에 이 컴퓨터 주소·요청 경로가 든 알림이 뜨지 않는다
            hang = socket.socket()
            hang.bind(('127.0.0.1', 0))
            hang.listen(8)
            hang_port = hang.getsockname()[1]
            try:
                slow_ui = page_js(cdp, f"""
                    tabBtn('실행').click();
                    (await until(() => insp().querySelector('[data-fk="rn-live"]'), 6000))?.click();
                    const base = await until(() => insp().querySelector('[data-fk="rn-base"]'), 6000);
                    base.value = 'http://127.0.0.1:{hang_port}'; base.dispatchEvent(new Event('input'));
                    const seen = [];
                    const obs = new MutationObserver(() => {{ if (!$('toast').hidden) seen.push($('toast').textContent); }});
                    obs.observe($('toast'), {{ childList: true, subtree: true, characterData: true, attributes: true }});
                    insp().querySelector('[data-fk="rn-run"]').click();
                    await wait(400);
                    $('view-external').click();
                    await until(() => $('view-external').getAttribute('aria-pressed') === 'true', 4000);
                    // 실호출은 5초까지 기다린다. 끝난 뒤(실패)에도 회의용 화면에 실패 글이 뜨지 않아야 한다
                    await wait(6500);
                    obs.disconnect();
                    const r = {{ view: $('view-external').getAttribute('aria-pressed'), toasts: seen, busy: insp().querySelector('[data-fk="rn-run"]')?.disabled ?? null }};
                    $('view-internal').click();
                    await until(() => insp().querySelector('.bx-title')?.textContent === 'API X-Ray' && insp().querySelector('.bx-tabs'), 8000);
                    await wait(300);
                    r.errors = window.__e2eErrors || [];
                    return r;
                """)
            finally:
                hang.close()
            check("실호출을 보낸 뒤 [회의용]으로 바꾸면, 그 실호출이 실패(응답 시간 초과)해도 회의용 화면에 이 컴퓨터 주소·요청 경로가 든 실패 알림이 뜨지 않음(web-2)",
                  (slow_ui or {}).get('view') == 'true' and not any(str(hang_port) in t or '127.0.0.1' in t or '응답 시간 초과' in t for t in (slow_ui or {}).get('toasts') or [])
                  and (slow_ui or {}).get('errors') == [],
                  slow_ui)

            # 보기를 빨리 바꿀 때(web-3): 내부용 글 문서 응답만 늦춰 [내부용] → [회의용]을 누르면, 늦게 온 내부용 응답이 회의용 보기를 덮지 않는다(내부 메모 블록이 보이지 않음)
            race_ui = page_js(cdp, """
                $('mode-demo').click();
                await wait(200);
                let found = '';
                for (const b of [...document.querySelectorAll('#nav-docs .nav-item')]) {
                  b.click();
                  await wait(250);
                  if (document.querySelector('#doc .prose-internal')) { found = b.querySelector('.t')?.textContent || ''; break; }
                }
                if (!found) return { error: 'no internal prose block' };
                const r = { found, internalBlocks: document.querySelectorAll('#doc .prose-internal').length };
                $('view-external').click();
                await until(() => $('view-external').getAttribute('aria-pressed') === 'true' && !document.querySelector('#doc .prose-internal'), 6000);
                await wait(500);
                const clean = $('doc').textContent;
                const origFetch = window.fetch;
                window.fetch = (url, opts) => (String(url).includes('/prose?view=internal') ? new Promise((res) => setTimeout(res, 1200)).then(() => origFetch(url, opts)) : origFetch(url, opts));
                $('view-internal').click();
                await wait(300);
                $('view-external').click();
                await wait(2500);
                window.fetch = origFetch;
                r.view = $('view-external').getAttribute('aria-pressed');
                r.blocks = document.querySelectorAll('#doc .prose-internal').length;
                r.same = $('doc').textContent === clean;
                $('view-internal').click();
                await until(() => $('view-internal').getAttribute('aria-pressed') === 'true' && document.querySelector('#doc .prose-internal'), 6000);
                r.backInternal = document.querySelectorAll('#doc .prose-internal').length;
                r.errors = window.__e2eErrors || [];
                return r;
            """)
            check("보기를 빨리 바꿔(내부용 → 회의용) 늦게 온 내부용 글 문서 응답이 와도 회의용 보기를 덮지 않음: [회의용]이 눌린 채 내부 메모 블록이 보이지 않고 깨끗하게 받은 글과 같음(web-3)",
                  bool((race_ui or {}).get('found')) and (race_ui or {}).get('internalBlocks', 0) > 0 and (race_ui or {}).get('view') == 'true'
                  and (race_ui or {}).get('blocks') == 0 and (race_ui or {}).get('same') is True and (race_ui or {}).get('backInternal', 0) > 0
                  and (race_ui or {}).get('errors') == [],
                  race_ui)
            # 버전을 바꾸는 받기를 보기를 바꾸는 받기가 앞지른 채 둘 다 실패하면(그 버전의 원본을 받지 못함): 그린 원본의 버전·보기로 되돌린다.
            # 고르기 칸이 받지 못한 버전에 남거나(앱에도 그 버전이라고 알림) 보기 단추가 그린 원본과 어긋나지 않고, 실패 까닭을 알린다
            fail_ui = page_js(cdp, """
                const shown = { version: $('sel-version').value, internal: $('view-internal').getAttribute('aria-pressed'), src: $('screen').src };
                const toasts = [];
                const obs = new MutationObserver(() => { if (!$('toast').hidden) toasts.push($('toast').textContent); });
                obs.observe($('toast'), { childList: true, subtree: true, characterData: true, attributes: true });
                // v0.1 원본 받기는 보기 바꾸기를 누른 뒤에야 실패로 돌려준다(두 받기가 반드시 겹치게. 시간 간격에 기대지 않음)
                const origFetch = window.fetch;
                let release;
                const gate = new Promise((res) => { release = res; });
                const broken = (u) => u.includes('/api/versions/v0.1/model') || u.includes('/api/versions/v0.1/prose');
                window.fetch = (url, opts) => (broken(String(url))
                  ? gate.then(() => new Promise((res) => setTimeout(res, 150))).then(() => new Response(JSON.stringify({ error: '시험: 원본을 받지 못했습니다' }), { status: 500, headers: { 'content-type': 'application/json' } }))
                  : origFetch(url, opts));
                const sel = $('sel-version');
                sel.value = 'v0.1'; sel.dispatchEvent(new Event('change'));
                await wait(50);
                $('view-external').click();
                release();
                await until(() => toasts.some((t) => t.includes('시험: 원본을 받지 못했습니다')), 6000);
                await wait(600);
                window.fetch = origFetch;
                obs.disconnect();
                const r = { shown, version: $('sel-version').value, internal: $('view-internal').getAttribute('aria-pressed'), external: $('view-external').getAttribute('aria-pressed'),
                            src: $('screen').src, toasts, errors: window.__e2eErrors || [] };
                // 되돌린 뒤에도 평소대로 버전을 바꿀 수 있다
                await selectVersion('v0.1');
                r.after = $('sel-version').value;
                return r;
            """)
            check("버전 바꾸기를 앞지른 보기 바꾸기가 실패하면 그린 원본의 버전·보기로 되돌림: 고르기 칸은 그린 버전, 보기 단추는 그린 보기(내부용), 화면은 그대로이고 실패 까닭을 알림(web-3)",
                  bool((fail_ui or {}).get('shown', {}).get('version')) and (fail_ui or {}).get('shown', {}).get('version') != 'v0.1'
                  and (fail_ui or {}).get('version') == (fail_ui or {}).get('shown', {}).get('version')
                  and (fail_ui or {}).get('internal') == 'true' and (fail_ui or {}).get('external') == 'false'
                  and (fail_ui or {}).get('src') == (fail_ui or {}).get('shown', {}).get('src')
                  and any('시험: 원본을 받지 못했습니다' in t for t in (fail_ui or {}).get('toasts') or []) and (fail_ui or {}).get('after') == 'v0.1'
                  and (fail_ui or {}).get('errors') == [],
                  fail_ui)
            page_js(cdp, f'''
                const before = {json.dumps(stored_before2)};
                for (const [k, v] of Object.entries(before)) {{ if (v === null) localStorage.removeItem(k); else localStorage.setItem(k, v); }}
                return true;
            ''')

            # ==================================================================
            # Phase G. 새 프로젝트 템플릿(공지 목록) 작업본: 편집 칸의 고치기·추가 규칙, 거부 까닭, 표 줄바꿈, 무대 막대, 본문 없는 응답·선언하지 않은 403 그리기
            # ==================================================================
            # 표 줄바꿈 재료: 밑줄 없는 긴 오류 코드와 타입(빠른 반영 칸이나 API 로 사용자가 적을 수 있는 값)
            for seed in (
                {'op': 'upsert_field', 'interfaceId': 'IF-EX-01', 'section': 'errors', 'payload': {'status': 409, 'code': 'ResourceAlreadyExistsException', 'when': '같은 공지를 두 번 올리려 할 때'}},
                {'op': 'upsert_field', 'interfaceId': 'IF-EX-01', 'section': 'response', 'payload': {'name': 'deliveryStatus', 'type': 'NotificationDeliveryStatusEnum', 'required': False, 'desc': '공지 알림 발송 상태'}},
                {'op': 'upsert_field', 'interfaceId': 'IF-EX-01', 'section': 'response', 'payload': {'name': 'item.attachments', 'type': 'array<AttachmentDownloadLink>', 'required': False, 'desc': '첨부 파일 내려받기 주소 목록'}},
            ):
                expect(f"표 줄바꿈 재료 넣기: {seed['section']} {seed['payload'].get('name', seed['payload'].get('status'))}", 'admin', 'PATCH', f'{TPL_API}/contract', 200, seed)
            tpl_params = lambda: [(p['name'], p.get('in'), p.get('desc')) for p in next(i for i in json.loads(read_text(tpl_model_path))['interfaces'] if i['id'] == 'IF-EX-01')['contract']['params']]
            open_as(cdp, 'admin', '/p/notice-tpl/')
            page_js(cdp, '''
                hookPatches();
                if ($('view-internal').getAttribute('aria-pressed') !== 'true') { $('view-internal').click(); await wait(700); }
                if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'));
                await pickApi('IF-EX-01');
                tabBtn('페이로드').click();
                const sec = await until(() => insp().querySelector('[data-fk="fd-section"]'));
                sec.value = 'params'; sec.dispatchEvent(new Event('change'));
                const name = await until(() => insp().querySelector('[data-fk="fd-loc"]') && insp().querySelector('[data-fk="fd-name"]'));
                name.scrollIntoView({ block: 'center' });
                name.focus();
            ''')
            # G1) 추가 상태: 이름을 먼저 치고(실제 키) 위치를 나중에 바꾸면 (이름, 새 위치)의 행으로 다시 채우고, 그 위치에 없으면 저절로 채운 값을 비움
            type_keys(cdp, 'cursor')
            g1 = page_js(cdp, '''
                await wait(150);
                const v = (fk) => insp().querySelector(`[data-fk="${fk}"]`);
                const snap = () => ({ title: (v('fd-title')?.textContent ?? null), apply: v('fd-apply').textContent, desc: v('fd-desc').value, loc: v('fd-loc').value });
                const r = { q: snap() };
                const setLoc = async (x) => { const loc = v('fd-loc'); loc.value = x; loc.dispatchEvent(new Event('change')); await wait(120); };
                await setLoc('header'); r.h = snap();
                await setLoc('path'); r.p = snap();
                await setLoc('header'); r.h2 = snap();
                window.__patches = [];
                v('fd-apply').click();
                await until(() => window.__patches.length > 0);
                await settle();
                r.sent = window.__patches[0]?.body ?? null;
                r.afterTitle = v('fd-title')?.textContent || '';
                return r;
            ''')
            q_desc, h_desc = '다음 목록 시작 기준값', '헤더로 보내는 이어보기 기준값(앱 전용)'
            g1_sent = (g1 or {}).get('sent') or {}
            check("추가 상태에서 이름을 치면 (이름, 지금 위치)의 행으로 채우고 머리·단추가 '고치기'로, 위치를 header 로 바꾸면 header 행으로 다시 채우고, 그 이름이 없는 위치(path)면 저절로 채운 설명을 비우고 '새 항목 추가'",
                  g1['q'] == {'title': '고치기: params.cursor(query)', 'apply': '고치기', 'desc': q_desc, 'loc': 'query'}
                  and g1['h'] == {'title': '고치기: params.cursor(header)', 'apply': '고치기', 'desc': h_desc, 'loc': 'header'}
                  and g1['p'] == {'title': '새 항목 추가: params.cursor(path)', 'apply': '새로 추가', 'desc': '', 'loc': 'path'}
                  and g1['h2']['desc'] == h_desc,
                  g1)
            check('위치를 바꿔 다시 고른 header 행을 반영하면 header 행만 그 행의 값으로 고치고(앞 위치의 설명으로 덮지 않음) query 행은 그대로',
                  (g1_sent.get('payload') or {}).get('in') == 'header' and (g1_sent.get('payload') or {}).get('desc') == h_desc and 'prevKey' not in g1_sent
                  and ('cursor', 'query', q_desc) in tpl_params() and ('cursor', 'header', h_desc) in tpl_params()
                  and g1.get('afterTitle') == '+ 작업본(model.json) 필드 · 오류 빠른 반영',
                  {'sent': g1_sent, 'params': tpl_params(), 'afterTitle': g1.get('afterTitle')})
            # G2) 고치기 상태([편집]): 원래 이름·위치를 기억해 prevKey·prevIn 으로 보낸다. 위치를 옮겨 다른 행과 겹치면 409 까닭을 반영 칸 안에 보인다
            text_before_g2 = read_text(tpl_model_path)
            g2 = page_js(cdp, '''
                const v = (fk) => insp().querySelector(`[data-fk="${fk}"]`);
                const e = await until(() => v('edit-params-cursor-header'));
                e.click(); await wait(200);
                const r = { loaded: { title: (v('fd-title')?.textContent ?? null), apply: v('fd-apply').textContent, loc: v('fd-loc').value, desc: v('fd-desc').value } };
                const loc = v('fd-loc'); loc.value = 'query'; loc.dispatchEvent(new Event('change')); await wait(120);
                r.moved = { title: (v('fd-title')?.textContent ?? null), apply: v('fd-apply').textContent };
                window.__patches = [];
                v('fd-apply').click();
                await until(() => window.__patches.length > 0);
                await settle();
                r.sent = window.__patches[0]?.body ?? null;
                r.note = v('fd-note')?.textContent || '';
                r.stillTitle = v('fd-title')?.textContent || '';
                v('fd-new')?.click(); await wait(150);
                r.afterNew = { title: (v('fd-title')?.textContent ?? null), name: v('fd-name').value, apply: v('fd-apply').textContent, note: Boolean(v('fd-note')) };
                return r;
            ''')
            g2_sent = (g2 or {}).get('sent') or {}
            check("[편집]으로 불러온 header 행의 위치를 query 로 바꾸면 누르기 전부터 '위치 옮기기: params.cursor(header) → cursor(query)'이고, 원래 이름·위치(prevKey·prevIn)를 함께 보냄",
                  g2['loaded']['title'] == '고치기: params.cursor(header)' and g2['loaded']['desc'] == h_desc
                  and g2['moved'] == {'title': '위치 옮기기: params.cursor(header) → cursor(query)', 'apply': '위치 옮기기'}
                  and g2_sent.get('prevKey') == 'cursor' and g2_sent.get('prevIn') == 'header' and (g2_sent.get('payload') or {}).get('in') == 'query',
                  g2)
            check("겹쳐서 거부된(409) 까닭 '이미 있는 매개변수입니다: cursor(query)'가 반영 칸 안에 남고 작업본 글은 그대로, [새 항목]을 누르면 고치기를 끝내고 빈 칸",
                  '이미 있는 매개변수입니다: cursor(query)' in g2.get('note', '') and g2.get('stillTitle') == g2['moved']['title'] and read_text(tpl_model_path) == text_before_g2
                  and g2['afterNew'] == {'title': '+ 작업본(model.json) 필드 · 오류 빠른 반영', 'name': '', 'apply': '새로 추가', 'note': False},
                  g2)
            # G3) 컬럼 [편집] 뒤 이름을 고치고(실제 키) 곧바로 누르면: 누르기 전에 이미 '컬럼 이름 바꾸기'이고, 누르는 동안 글이 바뀌지 않으며, 그 컬럼의 이름이 바뀜(새 컬럼이 생기지 않음)
            page_js(cdp, '''
                tabBtn('데이터').click();
                const e = await until(() => insp().querySelector('[data-fk="col-edit-ENT-EX-01-body"]'));
                e.click(); await wait(200);
                const name = insp().querySelector('[data-fk="cd-name"]');
                name.focus(); name.select();
            ''')
            type_keys(cdp, 'content')
            g3a = page_js(cdp, '''
                await wait(150);
                const v = (fk) => insp().querySelector(`[data-fk="${fk}"]`);
                const b = v('cd-apply');
                b.scrollIntoView({ block: 'center' });
                await wait(100);
                const q = b.getBoundingClientRect();
                window.__patches = [];
                return { title: (v('cd-title')?.textContent ?? null), apply: b.textContent, x: q.left + q.width / 2, y: q.top + q.height / 2, active: document.activeElement?.getAttribute('data-fk') || '' };
            ''')
            cdp.send('Input.dispatchMouseEvent', {'type': 'mouseMoved', 'x': g3a['x'], 'y': g3a['y']})
            cdp.send('Input.dispatchMouseEvent', {'type': 'mousePressed', 'x': g3a['x'], 'y': g3a['y'], 'button': 'left', 'clickCount': 1})
            g3b = page_js(cdp, '''
                await wait(120);
                return { title: insp().querySelector('[data-fk="cd-title"]').textContent, apply: insp().querySelector('[data-fk="cd-apply"]').textContent };
            ''')
            cdp.send('Input.dispatchMouseEvent', {'type': 'mouseReleased', 'x': g3a['x'], 'y': g3a['y'], 'button': 'left', 'clickCount': 1})
            g3c = page_js(cdp, '''
                await until(() => window.__patches.length > 0);
                await settle();
                return { sent: window.__patches[0]?.body ?? null, title: insp().querySelector('[data-fk="cd-title"]')?.textContent || '' };
            ''')
            g3_cols = [(col['name'], col.get('desc')) for col in next(e for e in json.loads(read_text(tpl_model_path))['entities'] if e['id'] == 'ENT-EX-01')['columns']]
            check("컬럼 [편집] 뒤 이름을 고치면 누르기 전부터 '컬럼 이름 바꾸기: ENT-EX-01.body → content'이고 누르는 동안에도 같으며, 그 컬럼의 이름이 바뀜(prevKey · 같은 설명의 새 컬럼 없음)",
                  g3a.get('title') == '컬럼 이름 바꾸기: ENT-EX-01.body → content' and g3a.get('apply') == '컬럼 이름 바꾸기' and g3a.get('active') == 'cd-name'
                  and g3b == {'title': g3a.get('title'), 'apply': g3a.get('apply')}
                  and ((g3c.get('sent') or {}).get('prevKey') == 'body') and (((g3c.get('sent') or {}).get('payload') or {}).get('name') == 'content')
                  and [n for n, _ in g3_cols] == ['id', 'title', 'content', 'published_at', 'pinned'] and dict(g3_cols).get('content') == '공지 본문 내용'
                  and g3c.get('title') == '+ 엔티티 컬럼 추가 · 수정',
                  {'before': g3a, 'pressed': g3b, 'after': g3c, 'columns': g3_cols})
            # G4) 서버가 거부한 까닭은 알림(토스트)이 사라진 뒤에도 고치는 동안 반영 칸 안에 보인다
            g4 = page_js(cdp, '''
                const v = (fk) => insp().querySelector(`[data-fk="${fk}"]`);
                tabBtn('페이로드').click(); await wait(150);
                const sec = v('fd-section'); sec.value = 'errors'; sec.dispatchEvent(new Event('change')); await wait(150);
                const st = v('fd-status'); st.value = '418'; st.dispatchEvent(new Event('input'));
                const when = v('fd-when'); when.value = ''; when.dispatchEvent(new Event('input'));
                await wait(50);
                const r = { title: (v('fd-title')?.textContent ?? null), apply: v('fd-apply').textContent };
                window.__patches = [];
                v('fd-apply').click();
                await until(() => window.__patches.length > 0);
                await settle();
                await wait(6300);
                r.toastHidden = $('toast').hidden;
                r.note = v('fd-note')?.textContent || '';
                v('fd-new')?.click(); await wait(100);
                const sec2 = v('fd-section'); sec2.value = 'response'; sec2.dispatchEvent(new Event('change')); await wait(150);
                return r;
            ''')
            check('거부된 까닭(오류 발생 조건을 적으라는 400)이 알림이 사라진 뒤에도 반영 칸 안의 안내 줄로 남음',
                  g4.get('title') == '새 항목 추가: 오류 418' and g4.get('apply') == '새로 추가' and g4.get('toastHidden') is True and '오류 발생 조건(when)을 적으십시오' in g4.get('note', ''),
                  g4)
            # G5) 표 줄바꿈: 밑줄 없는 긴 코드·타입 행이 있어도 1440×900·1280×800 기본(양쪽 패널 편 상태)에서 가로 스크롤이 없고 [편집]·[삭제]가 인스펙터 안이며,
            #     이름(nextCursor·totalCount·published_at)은 낱말 경계에서만 줄이 바뀜(줄마다 첫 글자 위치를 글자별 Range 로 잼)
            table_ui = {}
            for width, height in ((1440, 900), (1280, 800)):
                cdp.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': height, 'deviceScaleFactor': 1, 'mobile': False})
                table_ui[width] = page_js(cdp, r'''
                    await wait(800);
                    document.body.classList.remove('no-left', 'no-right');
                    if (document.getElementById('stage-split')?.classList.contains('is-expanded')) insp().querySelector('[data-fk="head-expand"]').click();
                    await wait(700);
                    // 줄마다 첫 글자의 번호(글자마다 Range 의 줄 위치를 잰다)
                    const lineStarts = (el) => {
                      const starts = [];
                      let prev = null, idx = 0;
                      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
                      let n;
                      while ((n = walker.nextNode())) {
                        for (let i = 0; i < n.length; i++, idx++) {
                          const rg = document.createRange(); rg.setStart(n, i); rg.setEnd(n, i + 1);
                          const rect = [...rg.getClientRects()].pop();
                          if (!rect || !rect.width) continue;
                          const top = Math.round(rect.top);
                          if (prev !== null && top > prev + 2) starts.push(idx);
                          prev = top;
                        }
                      }
                      return starts;
                    };
                    // 낱말 경계: 밑줄·점·/·<·>·쉼표·- 뒤, 소문자·숫자 뒤 대문자 앞, 대문자 낱말 뒤 대문자+소문자 앞
                    const allowedAt = (text) => {
                      const ok = new Set();
                      for (let i = 1; i < text.length; i++) {
                        const a = text[i - 1], b = text[i], c = text[i + 1] || '';
                        if ('_./<>,-'.includes(a) || (/[a-z0-9]/.test(a) && /[A-Z]/.test(b)) || (/[A-Z]/.test(a) && /[A-Z]/.test(b) && /[a-z]/.test(c))) ok.add(i);
                      }
                      return ok;
                    };
                    const word = (el) => { if (!el) return null; const text = el.textContent; const starts = lineStarts(el); const ok = allowedAt(text); return { text, starts, ok: starts.every((i) => ok.has(i)) }; };
                    const ir = insp().getBoundingClientRect();
                    const measure = () => {
                      const body = insp().querySelector(':scope > .bx-body');
                      const btns = [...insp().querySelectorAll('.bx-table td.bx-act button')];
                      return {
                        hscroll: body.scrollWidth > body.clientWidth + 1,
                        buttons: btns.length,
                        outside: btns.filter((b) => { const q = b.getBoundingClientRect(); return q.right > ir.right + 0.5 || q.left < ir.left - 0.5; }).length,
                        squeezed: insp().querySelectorAll('td.bx-squeeze').length,
                        tables: [...insp().querySelectorAll('.bx-table')].map((t) => Math.round(t.getBoundingClientRect().width)),
                        descMin: Math.round(Math.min(...[...insp().querySelectorAll('.bx-table td.bx-desc')].map((td) => td.getBoundingClientRect().width))),
                      };
                    };
                    const nameOf = (fk) => insp().querySelector(`[data-fk="${fk}"]`)?.closest('tr')?.querySelector('td.bx-name .bx-word');
                    tabBtn('페이로드').click(); await wait(400);
                    const r = { width: Math.round(ir.width), payload: measure(), next: word(nameOf('edit-response-nextCursor')), total: word(nameOf('edit-response-totalCount')),
                                types: [...insp().querySelectorAll('.bx-table td.bx-type')].map((td) => td.textContent) };
                    tabBtn('데이터').click(); await wait(400);
                    r.entities = measure();
                    r.published = word(nameOf('col-edit-ENT-EX-01-published_at'));
                    tabBtn('페이로드').click(); await wait(150);
                    return r;
                ''')
            cdp.send('Emulation.clearDeviceMetricsOverride')
            page_js(cdp, 'await wait(600);')
            check('밑줄 없는 긴 코드(ResourceAlreadyExistsException)·타입(NotificationDeliveryStatusEnum·array<AttachmentDownloadLink>) 행이 있어도 1440·1280 기본 폭에서 계약·컬럼 표에 가로 스크롤이 없고 [편집]·[삭제]가 인스펙터 안',
                  all(set(['ResourceAlreadyExistsException', 'NotificationDeliveryStatusEnum', 'array<AttachmentDownloadLink>']) <= set(table_ui[w]['types'])
                      and table_ui[w]['payload']['hscroll'] is False and table_ui[w]['payload']['buttons'] > 0 and table_ui[w]['payload']['outside'] == 0
                      and table_ui[w]['entities']['hscroll'] is False and table_ui[w]['entities']['buttons'] > 0 and table_ui[w]['entities']['outside'] == 0
                      for w in (1440, 1280)),
                  table_ui)
            check('이름 칸의 nextCursor·totalCount·published_at 은 낱말 가운데에서 끊기지 않음(줄이 바뀌면 낱말 경계에서만, 1440·1280)',
                  all((table_ui[w].get(k) or {}).get('text') == want and (table_ui[w].get(k) or {}).get('ok') is True
                      for w in (1440, 1280) for k, want in (('next', 'nextCursor'), ('total', 'totalCount'), ('published', 'published_at'))),
                  {w: {k: table_ui[w].get(k) for k in ('next', 'total', 'published')} for w in (1440, 1280)})
            # G6) 무대 막대: 1280·양쪽 패널을 편 상태에서 제목이 길어도(30자) 오른쪽 패널 단추(◨)와 폭 단추(PC·휴대폰)가 보이고 눌림. 제목은 말줄임, 전체 이름은 툴팁
            cdp.send('Emulation.setDeviceMetricsOverride', {'width': 1280, 'height': 800, 'deviceScaleFactor': 1, 'mobile': False})
            long_title = ('공지 목록 화면의 아주 긴 제목 예시 ' * 3)[:30]
            bar_ui = page_js(cdp, f'''
                await wait(800);
                document.body.classList.remove('no-left', 'no-right');
                await wait(600);
                const t = $('screen-title');
                const r = {{ tooltip: t.title !== '' && t.title === t.textContent }};
                t.textContent = {json.dumps(long_title)};
                await wait(300);
                const hit = (el) => {{ const q = el.getBoundingClientRect(); return q.width > 0 && document.elementFromPoint(q.left + q.width / 2, q.top + q.height / 2) === el; }};
                const bar = document.querySelector('.stage-bar').getBoundingClientRect();
                r.len = t.textContent.length;
                r.toggleRight = hit($('toggle-right'));
                r.inside = $('toggle-right').getBoundingClientRect().right <= bar.right + 0.5;
                r.widthButtons = [...$('width-seg').querySelectorAll('button')].map((b) => [b.textContent, hit(b)]);
                r.ellipsis = t.scrollWidth > t.clientWidth;
                return r;
            ''')
            cdp.send('Emulation.clearDeviceMetricsOverride')
            page_js(cdp, 'await wait(600);')
            check('1280·양쪽 패널 편 상태에서 화면 제목이 30자여도 ◨ 와 PC·휴대폰 단추가 무대 막대 안에서 눌리고, 제목은 말줄임으로 줄며 전체 이름은 툴팁',
                  bar_ui.get('len') == 30 and bar_ui.get('toggleRight') is True and bar_ui.get('inside') is True and bar_ui.get('ellipsis') is True and bar_ui.get('tooltip') is True
                  and len(bar_ui.get('widthButtons') or []) >= 2 and all(hit for _, hit in bar_ui['widthButtons']),
                  bar_ui)
            # G7) 본문 없는 204(필수 응답 필드를 약속한 계약)는 불일치(누락 줄)로, 계약에 선언하지 않은 403 은 비교하지 않은 경고(누락 줄 없음)로 그림
            g7 = page_js(cdp, f'''
                tabBtn('실행').click();
                (await until(() => insp().querySelector('[data-fk="rn-live"]'))).click();
                const run = async (base) => {{
                  const b = await until(() => insp().querySelector('[data-fk="rn-base"]'));
                  b.value = base; b.dispatchEvent(new Event('input'));
                  const before = insp().querySelector('.bx-drift');
                  insp().querySelector('[data-fk="rn-run"]').click();
                  await until(() => insp().querySelector('.bx-drift') && insp().querySelector('.bx-drift') !== before && !insp().querySelector('[data-fk="rn-run"]').disabled, 8000);
                  await wait(200);
                  const d = insp().querySelector('.bx-drift');
                  return {{ cls: d?.className || '', head: d?.querySelector('strong')?.textContent || '', text: d?.textContent || '', note: insp().querySelector('[data-fk="rn-text-note"]')?.textContent || '' }};
                }};
                const r = {{ c204: await run({json.dumps(nocontent_base)}), c403: await run({json.dumps(forbidden_base)}) }};
                tabBtn('페이로드').click(); await wait(150);
                return r;
            ''')
            check("본문 없는 204 를 필수 응답 필드를 약속한 계약에 받으면 불일치(fail)로 '필수 누락 필드: items, totalCount' 를 보이고, 선언하지 않은 403 은 경고(warn)로 누락 줄 없이 인증 머리글 확인을 알림",
                  'fail' in g7['c204']['cls'] and '필수 누락 필드: items, totalCount' in g7['c204']['text'] and '본문이 없는 응답(204)' in g7['c204']['head']
                  and 'warn' in g7['c403']['cls'] and 'fail' not in g7['c403']['cls'] and '필수 누락 필드' not in g7['c403']['text']
                  and '계약에 선언하지 않은 권한 오류(403)' in g7['c403']['head'] and g7['c403']['note'].startswith('JSON 이 아닌 응답(text/plain)'),
                  g7)
            errs_tpl = page_js(cdp, 'return window.__e2eErrors || []')
            check('템플릿 작업본 편집·표·무대 막대 시험 동안 JS 오류 0건', errs_tpl == [], errs_tpl)

            # ==================================================================
            # Phase H. 인스펙터 회귀(실제 키·마우스): 숫자가 아닌 오류 상태, 같은 열쇠의 번들 실패, 검색으로 바뀐 API 의 초안, 빈칸이 든 타입의 줄바꿈,
            # 글자 본문의 잘림 표시, 버전·보기를 바꿀 때 읽던 자리, 받는 동안 누른 화면 요소, 작업본 보이기가 꺼진 뒤의 받아 오기, 버전이 없는 프로젝트
            # ==================================================================
            H_SUB_IF = {
                'id': 'IF-EX-02', 'name': '알림 구독 목록', 'method': 'GET', 'path': '/subscriptions', 'service': 'api', 'function': 'FN-EX-02', 'entities': ['ENT-EX-01'],
                'contract': {'auth': 'bearer', 'roles': ['사용자'], 'params': [], 'request': [],
                             'response': [{'name': 'items', 'type': 'array', 'required': True, 'desc': '알림을 받기로 한 사용자 목록'}],
                             'errors': [{'status': 401, 'code': 'AUTH_REQUIRED', 'when': '로그인이 만료되었을 때'}]},
            }
            H_LONG_COLS = [
                {'name': 'notification_subscription_consented_at', 'type': 'timestamp with time zone', 'nullable': True, 'desc': '알림 수신에 동의한 때'},
                {'name': 'attachmentStorageObjectKey', 'type': 'character varying(255)', 'nullable': True, 'desc': '첨부 파일을 둔 자리의 이름'},
            ]
            h_dir = os.path.join(WORK, 'notice-h-design')
            os.makedirs(h_dir, exist_ok=True)
            expect('회귀 시험 프로젝트 생성(고정 버전과 작업본을 함께 둠)', 'admin', 'POST', '/api/projects', 201, {
                'slug': 'notice-h', 'name': '공지 회귀 시험', 'rootPath': h_dir, 'description': '고정 버전 v0.1 과 작업본을 오가는 인스펙터 회귀 시험',
            })
            expect('회귀 시험 프로젝트에 새 프로젝트 템플릿 놓기', 'admin', 'POST', '/api/projects/notice-h/design/init', 201, {})
            h_model_path = os.path.join(h_dir, 'design', 'model.json')
            h_model = json.loads(read_text(h_model_path))
            h_model['interfaces'].append(H_SUB_IF)
            for h_act in h_model['actions']:
                if h_act['id'] == 'ACT-EX-02':
                    h_act['interface'] = 'IF-EX-02'
            write_text(h_model_path, json.dumps(h_model, ensure_ascii=False, indent=2) + '\n')
            h_chk = expect('IF-EX-02(알림 구독 목록)를 더한 원본 검사', 'admin', 'POST', '/api/projects/notice-h/design/check', 200, {})
            check('IF-EX-02 를 더한 회귀 시험 원본이 검사를 통과', (h_chk or {}).get('passed') is True, h_chk)
            expect('회귀 시험 v0.1 발행', 'admin', 'POST', '/api/projects/notice-h/design/versions', 201, {'id': 'v0.1', 'title': '회귀 시험 기준'})
            h_sid = expect('회귀 시험 v0.1 세션 열기', 'admin', 'POST', '/p/notice-h/api/sessions', 201, {
                'versionId': 'v0.1', 'title': '회귀 시험 세션', 'date': '2026-11-29', 'owner': '시험 관리자',
            })['id']
            # 작업본 재료: 손으로 적은 숫자가 아닌 오류 상태(default), 빈칸이 든 긴 타입의 컬럼(웹 편집 칸의 타입 고르기에는 없는 값)
            h_model = json.loads(read_text(h_model_path))
            next(i for i in h_model['interfaces'] if i['id'] == 'IF-EX-01')['contract']['errors'].append({'status': 'default', 'code': 'UNEXPECTED', 'when': '예상하지 못한 오류가 났을 때'})
            next(e for e in h_model['entities'] if e['id'] == 'ENT-EX-01')['columns'].extend(H_LONG_COLS)
            write_text(h_model_path, json.dumps(h_model, ensure_ascii=False, indent=2) + '\n')
            h_errors = lambda: [(e.get('status'), e.get('code')) for e in next(i for i in json.loads(read_text(h_model_path))['interfaces'] if i['id'] == 'IF-EX-01')['contract']['errors']]
            H_FK = lambda k: f'''document.querySelector('#backend-inspector [data-fk="{k}"]')'''
            H_FORM = '''
                const v = (k) => insp().querySelector(`[data-fk="${k}"]`);
                const ap = v('fd-apply'), ck = v('fd-check');
                return { title: v('fd-title')?.textContent ?? null, apply: ap?.textContent ?? null, disabled: ap ? ap.disabled : null, check: ck && !ck.hidden ? ck.textContent : '',
                         status: v('fd-status')?.value ?? null, name: v('fd-name')?.value ?? null, desc: v('fd-desc')?.value ?? null, shown: shownIf(), toasts: (window.__toasts || []).slice() };
            '''
            H_TOASTS = '''window.__toasts = []; new MutationObserver(() => { if (!$('toast').hidden && $('toast').textContent) window.__toasts.push($('toast').textContent); }).observe($('toast'), { childList: true, subtree: true, characterData: true, attributes: true });'''
            h_js_errors = []

            def h_open(version, api_id='IF-EX-01', tab='페이로드', slug='notice-h'):
                """준비 단계(프로그램으로 누름): 내부용 보기 · 버전 · 백엔드 API 모드 · API · 탭"""
                open_as(cdp, 'admin', f'/p/{slug}/')
                return page_js(cdp, f'''
                    hookPatches();
                    {H_TOASTS}
                    if ($('view-internal').getAttribute('aria-pressed') !== 'true') {{ $('view-internal').click(); await wait(700); }}
                    if ({json.dumps(version)} && $('sel-version').value !== {json.dumps(version)}) await selectVersion({json.dumps(version)});
                    if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                    await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'), 10000);
                    if ({json.dumps(api_id)}) await pickApi({json.dumps(api_id)});
                    if ({json.dumps(tab)}) {{ tabBtn({json.dumps(tab)}).click(); await wait(300); }}
                    await wait(300);
                    return {{ version: $('sel-version').value, shown: shownIf() }};
                ''')

            def h_collect_errors():
                h_js_errors.extend(page_js(cdp, 'return window.__e2eErrors || []') or [])

            # H1) 숫자가 아닌 오류 상태: [편집]으로 불러온 401 의 상태 칸을 실제 키로 비우면 '상태 바꾸기'를 막고 까닭을 보이며 아무것도 보내지 않는다.
            #     숫자를 다시 치면 그 상태로 보낸다(prevKey 401). 손으로 적은 'default' 행은 이 칸으로 고칠 수 없다고 알리고 보내지 않는다
            h_open('work')
            h1 = {}
            errors_h1 = h_errors()
            real_click(cdp, H_FK('edit-errors-401'))
            time.sleep(0.3)
            real_click(cdp, H_FK('fd-status'))
            clear_typed(cdp)
            h1['cleared'] = page_js(cdp, 'await wait(150);' + H_FORM)
            page_js(cdp, 'window.__patches = [];')
            real_click(cdp, H_FK('fd-apply'))
            h1['afterClick'] = page_js(cdp, 'await wait(700); return { patches: window.__patches.length };')
            h1['errorsAfterClick'] = h_errors()
            real_click(cdp, H_FK('fd-status'))
            type_keys(cdp, '403')
            h1['typed'] = page_js(cdp, 'await wait(150);' + H_FORM)
            real_click(cdp, H_FK('fd-apply'))
            h1['sent'] = page_js(cdp, 'await until(() => window.__patches.length > 0); await settle(); return window.__patches[0]?.body ?? null;')
            h1['errorsSent'] = h_errors()
            real_click(cdp, H_FK('edit-errors-default'))
            h1['default'] = page_js(cdp, 'await wait(200);' + H_FORM)
            real_click(cdp, H_FK('fd-when'))
            press_key(cdp, 'End', 'End', 35)
            type_keys(cdp, ' fix')
            page_js(cdp, 'window.__patches = [];')
            real_click(cdp, H_FK('fd-apply'))
            h1['defaultClick'] = page_js(cdp, 'await wait(700); return { patches: window.__patches.length };')
            h1['errorsDefault'] = h_errors()
            check("[편집]으로 불러온 오류 401 의 상태 칸을 실제 키로 비우면 '상태 바꾸기' 단추가 막히고 반영 칸 안에 '상태는 숫자로 적으십시오'를 보이며, 눌러도 아무것도 보내지 않음(400 으로 바꿔 보내지 않음)",
                  h1['cleared']['title'] == '상태 바꾸기: 오류 401 → (빈 상태)' and h1['cleared']['disabled'] is True and '상태는 숫자로 적으십시오' in h1['cleared']['check']
                  and h1['afterClick']['patches'] == 0 and h1['errorsAfterClick'] == errors_h1,
                  h1)
            check("상태 칸에 숫자(403)를 다시 치면 막힘이 풀리고 '상태 바꾸기: 오류 401 → 403' 으로 status 403 과 원래 상태(prevKey 401)를 보냄",
                  h1['typed']['title'] == '상태 바꾸기: 오류 401 → 403' and h1['typed']['disabled'] is False and h1['typed']['check'] == ''
                  and (h1['sent'] or {}).get('prevKey') == '401' and ((h1['sent'] or {}).get('payload') or {}).get('status') == 403
                  and (403, 'AUTH_REQUIRED') in h1['errorsSent'] and not any(s == 401 for s, _ in h1['errorsSent']),
                  h1)
            check("손으로 적은 'default' 오류 행은 [편집]해도 '숫자가 아닌 상태(default)는 이 칸에서 고칠 수 없습니다'로 막히고, 조건을 고쳐 눌러도 보내지 않아 그 행이 400 으로 바뀌지 않음",
                  h1['default']['title'] == '고치기: 오류 default' and h1['default']['disabled'] is True and '숫자가 아닌 상태(default)' in h1['default']['check']
                  and h1['defaultClick']['patches'] == 0 and ('default', 'UNEXPECTED') in h1['errorsDefault'] and not any(s == 400 for s, _ in h1['errorsDefault']),
                  h1)

            # H1b) 오류 상태는 HTTP 상태 범위(100~599)의 숫자만 받는다. 새 항목에 실제 키로 '0'·'4040'·'600' 을 치면 '100~599 사이의 숫자'로 막고 보내지 않는다.
            #      앞의 0 은 떼어 읽는다(403 행을 '0403' 으로 고치면 403 그대로 고치기, 새 항목 '00404' 는 404). 서버도 범위 밖 상태를 400 으로 막는다
            h1b_model = read_text(h_model_path)
            h1b = {}
            page_js(cdp, '''
                insp().querySelector('[data-fk="fd-new"]')?.click(); await wait(150);
                const sec = insp().querySelector('[data-fk="fd-section"]'); sec.value = 'errors'; sec.dispatchEvent(new Event('change')); await wait(200);
                window.__patches = [];
            ''')
            real_click(cdp, H_FK('fd-when'))
            type_keys(cdp, 'range')
            for typed in ('0', '4040', '600'):
                real_click(cdp, H_FK('fd-status'))
                clear_typed(cdp)
                type_keys(cdp, typed)
                h1b[typed] = page_js(cdp, 'await wait(150);' + H_FORM)
            real_click(cdp, H_FK('fd-apply'))
            h1b['blockedClick'] = page_js(cdp, 'await wait(700); return { patches: window.__patches.length };')
            real_click(cdp, H_FK('fd-status'))
            clear_typed(cdp)
            type_keys(cdp, '00404')
            h1b['00404'] = page_js(cdp, 'await wait(150);' + H_FORM)
            real_click(cdp, H_FK('fd-apply'))
            h1b['sent404'] = page_js(cdp, 'await until(() => window.__patches.length > 0); await settle(); return window.__patches[0]?.body ?? null;')
            h1b['errors404'] = h_errors()
            real_click(cdp, H_FK('edit-errors-403'))
            time.sleep(0.3)
            real_click(cdp, H_FK('fd-status'))
            clear_typed(cdp)
            type_keys(cdp, '0403')
            h1b['0403'] = page_js(cdp, 'await wait(150); window.__patches = [];' + H_FORM)
            real_click(cdp, H_FK('fd-apply'))
            h1b['sent403'] = page_js(cdp, 'await until(() => window.__patches.length > 0); await settle(); return window.__patches[0]?.body ?? null;')
            h1b['api0'] = c.call('admin', 'PATCH', '/p/notice-h/api/backend/contract', {'op': 'upsert_field', 'interfaceId': 'IF-EX-01', 'section': 'errors', 'payload': {'status': 0, 'code': 'ZERO', 'when': '범위 밖'}})
            h1b['errorsEnd'] = h_errors()
            check("오류 상태 칸에 실제 키로 '0'·'4040'·'600' 을 치면 단추가 막히고 '상태는 100~599 사이의 숫자로 적으십시오'를 보이며, 눌러도 보내지 않음(오류 0 행이 생기지 않음)",
                  all(h1b[t]['disabled'] is True and '100~599 사이의 숫자' in h1b[t]['check'] for t in ('0', '4040', '600'))
                  and h1b['blockedClick']['patches'] == 0 and not any(s in (0, 4040, 600) for s, _ in h1b['errors404']),
                  h1b)
            check("앞의 0 은 떼어 읽음: 새 항목 '00404' 는 '새 항목 추가: 오류 404' 로 status 404 를 보내고, 403 행을 '0403' 으로 고치면 '고치기: 오류 403' 으로 그 행(prevKey 403)을 403 그대로 고침",
                  h1b['00404']['title'] == '새 항목 추가: 오류 404' and h1b['00404']['disabled'] is False and ((h1b['sent404'] or {}).get('payload') or {}).get('status') == 404
                  and (404, 'UNPROCESSABLE') in h1b['errors404']
                  and h1b['0403']['title'] == '고치기: 오류 403' and h1b['0403']['disabled'] is False
                  and (h1b['sent403'] or {}).get('prevKey') == '403' and ((h1b['sent403'] or {}).get('payload') or {}).get('status') == 403,
                  h1b)
            check('서버도 범위 밖 오류 상태(0)를 400 으로 막고 원본에 쓰지 않음',
                  h1b['api0'][0] == 400 and '100~599 사이의 숫자' in str(h1b['api0'][1]) and not any(s == 0 for s, _ in h1b['errorsEnd']),
                  h1b['api0'])
            write_text(h_model_path, h1b_model)
            h_open('work')

            # H2) 같은 버전·보기의 번들을 다시 받다 못 받으면(반영 뒤) 그려 둔 번들은 두고 머리 아래에 '최신 내용을 받지 못함'과 [다시 시도]를 보인다
            page_js(cdp, '''
                insp().querySelector('[data-fk="fd-new"]')?.click(); await wait(150);
                const sec = insp().querySelector('[data-fk="fd-section"]'); sec.value = 'response'; sec.dispatchEvent(new Event('change')); await wait(200);
                window.__failBundle = true;
                const orig = window.fetch;
                window.fetch = async (url, opts) => (window.__failBundle && String(url).includes('/backend?')
                  ? new Response(JSON.stringify({ error: '시험용 번들 실패' }), { status: 500, headers: { 'content-type': 'application/json' } })
                  : orig(url, opts));
                window.__patches = [];
            ''')
            real_click(cdp, H_FK('fd-name'))
            type_keys(cdp, 'pageSize')
            real_click(cdp, H_FK('fd-apply'))
            H_STALE = '''
                const pres = [...insp().querySelectorAll('pre.bx-code')].map((p) => p.textContent);
                const s = insp().querySelector('[data-fk="bundle-stale"]');
                return { stale: s?.textContent || '', role: s?.getAttribute('role') || '', retry: Boolean(insp().querySelector('[data-fk="bundle-stale-retry"]')),
                         row: Boolean(insp().querySelector('[data-fk="edit-response-pageSize"]')), example: pres.some((t) => t.includes('"pageSize"')), title: insp().querySelector('.bx-title')?.textContent || '' };
            '''
            h2 = {'failed': page_js(cdp, 'await until(() => window.__patches.length > 0); await settle(); await wait(400);' + H_STALE)}
            page_js(cdp, 'window.__failBundle = false;')
            real_click(cdp, H_FK('bundle-stale-retry'))
            h2['retried'] = page_js(cdp, "await until(() => !insp().querySelector('[data-fk=\"bundle-stale\"]'), 6000); await wait(300);" + H_STALE)
            check("반영 뒤 같은 버전·보기의 번들을 다시 받지 못하면 그려 둔 표는 두고 머리 아래에 '최신 내용을 받지 못함: <까닭>'과 [다시 시도]를 알림(role=alert)으로 보임",
                  h2['failed']['stale'].startswith('최신 내용을 받지 못함: 시험용 번들 실패') and h2['failed']['role'] == 'alert' and h2['failed']['retry'] is True
                  and h2['failed']['row'] is True and h2['failed']['example'] is False and h2['failed']['title'] == 'API X-Ray',
                  h2)
            check('[다시 시도]를 실제 마우스로 누르면 다시 받아 알림 줄이 사라지고 응답 예시에도 새 필드(pageSize)가 들어감',
                  h2['retried']['stale'] == '' and h2['retried']['example'] is True,
                  h2)

            # H3) 검색으로 고른 API 가 목록에서 빠져 저절로 다른 API 로 바뀌어도 [편집]으로 고치던 글은 그 API 로 돌아오면 그대로이고, 사람이 다른 API 를 고르면 비웠다고 알린다
            page_js(cdp, 'window.__toasts = [];')
            real_click(cdp, H_FK('edit-response-items'))
            time.sleep(0.2)
            real_click(cdp, H_FK('fd-desc'))
            clear_typed(cdp)
            type_keys(cdp, 'pinned first')
            h3 = {'edited': page_js(cdp, H_FORM)}
            real_click(cdp, H_FK('search'))
            type_keys(cdp, 'subscr')
            h3['searched'] = page_js(cdp, 'await wait(300);' + H_FORM)
            clear_typed(cdp)
            time.sleep(0.3)
            real_click(cdp, H_FK('api-IF-EX-01'))
            h3['back'] = page_js(cdp, 'await wait(300);' + H_FORM)
            real_click(cdp, H_FK('api-IF-EX-02'))
            h3['manual'] = page_js(cdp, 'await wait(300);' + H_FORM)
            check("[편집]으로 고치던 설명을 둔 채 API 검색 칸에 실제 키로 'subscr' 를 쳐 고른 API 가 IF-EX-02 로 바뀌어도, 검색어를 지우고 IF-EX-01 을 누르면 '고치기: response.items' 와 고친 설명이 그대로이고 알림 없음",
                  h3['edited']['title'] == '고치기: response.items' and h3['searched']['shown'] == 'IF-EX-02'
                  and h3['back']['shown'] == 'IF-EX-01' and h3['back']['title'] == '고치기: response.items' and h3['back']['desc'] == 'pinned first' and h3['back']['toasts'] == [],
                  h3)
            check("고치던 글이 있는 채로 사람이 다른 API 를 누르면 칸을 비우고 'IF-EX-01 response.items 고치던 글은 저장하지 않고 닫았습니다'로 알림",
                  h3['manual']['shown'] == 'IF-EX-02' and 'IF-EX-01 response.items 고치던 글은 저장하지 않고 닫았습니다' in h3['manual']['toasts'],
                  h3)

            # H4) 빈칸·괄호가 든 타입('timestamp with time zone', 'character varying(255)')은 가장 긴 낱말로 재고(data-longest), 1440·1280 기본 폭에서 낱말 경계(빈칸 뒤·괄호 앞)에서만
            #     줄이 바뀐다. 표가 넘치면 설명 칸을 먼저 좁혀(80px 까지) 짧은 이름(published_at, attachmentStorageObjectKey)은 낱말 가운데서 끊지 않고, 가장 긴 낱말이 든 칸만 끊는다.
            #     표를 맞추려고 끊게 한 칸은 하나라도 되돌리면 표가 넘친다(끊을 필요가 없던 칸이 남지 않음)
            real_click(cdp, H_FK('api-IF-EX-01'))
            real_click(cdp, H_FK('tab-entities'))
            h4 = {}
            for width, height in ((1440, 900), (1280, 800)):
                cdp.send('Emulation.setDeviceMetricsOverride', {'width': width, 'height': height, 'deviceScaleFactor': 1, 'mobile': False})
                h4[width] = page_js(cdp, r'''
                    await wait(800);
                    document.body.classList.remove('no-left', 'no-right');
                    if (document.getElementById('stage-split')?.classList.contains('is-expanded')) insp().querySelector('[data-fk="head-expand"]').click();
                    await wait(800);
                    const lineStarts = (el) => {
                      const starts = []; let prev = null, idx = 0; const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT); let n;
                      while ((n = walker.nextNode())) for (let i = 0; i < n.length; i++, idx++) {
                        const rg = document.createRange(); rg.setStart(n, i); rg.setEnd(n, i + 1); const rect = [...rg.getClientRects()].pop();
                        if (!rect || !rect.width) continue; const top = Math.round(rect.top); if (prev !== null && top > prev + 2) starts.push(idx); prev = top;
                      }
                      return starts;
                    };
                    const rowOf = (col) => insp().querySelector(`[data-fk="col-edit-ENT-EX-01-${col}"]`)?.closest('tr');
                    const typeCell = (col) => rowOf(col)?.querySelector('td.bx-type');
                    const nameCell = (col) => rowOf(col)?.querySelector('td.bx-name');
                    // 낱말 경계: 밑줄·점·/·<·>·쉼표·- 뒤, 빈칸 뒤, 여는 괄호 앞, camelCase 대문자 앞, 대문자 낱말 뒤 대문자+소문자 앞
                    const boundary = (t, i) => { const a = t[i - 1], b = t[i], c = t[i + 1] || ''; return '_./<>,-'.includes(a) || /\s/.test(a) || b === '(' || (/[a-z0-9]/.test(a) && /[A-Z]/.test(b)) || (/[A-Z]/.test(a) && /[A-Z]/.test(b) && /[a-z]/.test(c)); };
                    const cellOf = (td) => { if (!td) return null; const w = td.querySelector('.bx-word'); const text = w.textContent; const starts = lineStarts(w);
                      const pieces = []; let last = 0; for (const s of starts) { pieces.push(text.slice(last, s)); last = s; } pieces.push(text.slice(last));
                      return { text, longest: td.dataset.longest, squeezed: td.classList.contains('bx-squeeze'), wordsOnly: starts.every((i) => boundary(text, i)), pieces: pieces.join('|'), lines: starts.length + 1 }; };
                    const table = typeCell('notification_subscription_consented_at')?.closest('table');
                    const box = table.parentElement; const cs = getComputedStyle(box);
                    const room = box.clientWidth - parseFloat(cs.paddingLeft || '0') - parseFloat(cs.paddingRight || '0');
                    const squeezed = [...table.querySelectorAll('td.bx-squeeze')];
                    const needed = squeezed.map((td) => { td.classList.remove('bx-squeeze'); const over = table.getBoundingClientRect().width > room + 0.5; td.classList.add('bx-squeeze'); return over; });
                    const body = insp().querySelector(':scope > .bx-body');
                    return { tz: cellOf(typeCell('notification_subscription_consented_at')), vc: cellOf(typeCell('attachmentStorageObjectKey')), hscroll: body.scrollWidth > body.clientWidth + 1,
                             published: cellOf(nameCell('published_at')), attachment: cellOf(nameCell('attachmentStorageObjectKey')),
                             descMin: table.querySelector('td.bx-desc')?.style.minWidth || '', squeezed: squeezed.map((td) => td.textContent), needed, fits: table.getBoundingClientRect().width <= room + 0.5 };
                ''')
            cdp.send('Emulation.clearDeviceMetricsOverride')
            page_js(cdp, 'await wait(600);')
            check("빈칸·괄호가 든 타입은 가장 긴 낱말로 잼(data-longest: 'timestamp with time zone' 9, 'character varying(255)' 9 — 'character', 'varying', '(255)')",
                  all(h4[w]['tz']['longest'] == '9' and h4[w]['vc']['longest'] == '9' for w in (1440, 1280)),
                  h4)
            check("1440·1280 기본 폭(양쪽 패널 편 상태)의 '데이터 · 규칙' 표에서 빈칸·괄호가 든 타입 칸은 끊게 하지 않고 낱말 경계(빈칸 뒤·괄호 앞)에서만 줄이 바뀌며, 끊게 한 칸은 하나라도 되돌리면 표가 넘침 · 가로 스크롤 없음",
                  all(h4[w]['tz']['squeezed'] is False and h4[w]['vc']['squeezed'] is False and h4[w]['tz']['wordsOnly'] is True and h4[w]['vc']['wordsOnly'] is True
                      and all(h4[w]['needed']) and h4[w]['fits'] is True and h4[w]['hscroll'] is False for w in (1440, 1280)),
                  h4)
            check("같은 표에서 짧은 이름 published_at 과 attachmentStorageObjectKey 도 끊게 하지 않고 낱말 경계에서만 줄이 바뀜(설명 칸을 먼저 좁혀 'publis|hed_at'·'attach|ment' 처럼 갈리지 않음)",
                  all(h4[w]['published']['squeezed'] is False and h4[w]['published']['wordsOnly'] is True and h4[w]['attachment']['squeezed'] is False and h4[w]['attachment']['wordsOnly'] is True
                      for w in (1440, 1280)),
                  h4)

            # H5) 글자 본문의 '앞 16,384자만 보임'은 서버가 글자를 실제로 잘랐을 때만(responseTextCut). 이모지 9000자·정확히 16384자는 잘리지 않았다
            h5_bases = {mode: fixed_base(mode) for mode in ('emoji', 'exact', 'over')}
            h5_api = {}
            for mode, base in h5_bases.items():
                sim = expect(f'글자 본문 실호출({mode})', 'admin', 'POST', '/p/notice-h/api/backend/simulate', 200,
                             {'version': 'work', 'view': 'internal', 'interfaceId': 'IF-EX-01', 'mode': 'live', 'baseUrl': base})
                h5_api[mode] = {'cut': sim.get('responseTextCut', '(없음)'), 'chars': len(sim.get('responseText') or ''), 'limit': sim.get('responseTextLimit'), 'truncated': sim.get('truncated')}
            check('실호출 응답의 responseTextCut 은 글자를 실제로 잘랐을 때만 true(이모지 9000자·정확히 16384자는 false, 16385자는 true)',
                  h5_api['emoji']['cut'] is False and h5_api['exact']['cut'] is False and h5_api['over']['cut'] is True
                  and h5_api['emoji']['chars'] == 9000 and h5_api['exact']['chars'] == 16 * 1024 and h5_api['over']['chars'] == 16 * 1024,
                  h5_api)
            real_click(cdp, H_FK('tab-runner'))
            real_click(cdp, H_FK('rn-live'))
            h5 = {}
            for mode, base in h5_bases.items():
                real_click(cdp, H_FK('rn-base'))
                clear_typed(cdp)
                type_keys(cdp, base)
                page_js(cdp, "window.__prevDrift = insp().querySelector('.bx-drift');")
                real_click(cdp, H_FK('rn-run'))
                h5[mode] = page_js(cdp, '''
                    await until(() => insp().querySelector('.bx-drift') && insp().querySelector('.bx-drift') !== window.__prevDrift && !insp().querySelector('[data-fk="rn-run"]').disabled, 10000);
                    await wait(200);
                    return insp().querySelector('[data-fk="rn-text-note"]')?.textContent || '';
                ''')
            check("글자 본문 설명에 '앞 16,384자만 보임'은 잘린 응답(16385자)에만 붙고, 잘리지 않은 이모지 9000자·정확히 16384자 응답에는 붙지 않음",
                  h5['emoji'] == 'JSON 이 아닌 응답(text/plain)의 앞부분(글자 그대로)' and h5['exact'] == 'JSON 이 아닌 응답(text/plain)의 앞부분(글자 그대로)'
                  and h5['over'] == 'JSON 이 아닌 응답(text/plain)의 앞부분(글자 그대로) · 앞 16,384자만 보임',
                  h5)
            h_collect_errors()

            # H6) 같은 API·같은 탭에서 버전·보기를 바꿔도 본문의 읽던 자리(스크롤)를 지킨다(받는 동안 '불러오는 중' 화면을 거쳐도)
            h_open('v0.1')
            cdp.send('Emulation.setDeviceMetricsOverride', {'width': 1440, 'height': 900, 'deviceScaleFactor': 1, 'mobile': False})
            page_js(cdp, 'await wait(900);')
            H_BODY = "document.querySelector('#backend-inspector > .bx-body')"
            H_SCROLL = '''
                await until(() => insp().querySelector('.bx-tabs') && !insp().querySelector('[data-fk="bundle-loading"]'), 10000);
                await wait(700);
                const b = insp().querySelector(':scope > .bx-body');
                return { top: Math.round(b.scrollTop), max: b.scrollHeight - b.clientHeight, shown: insp().dataset.shown, version: $('sel-version').value,
                         view: $('view-internal').getAttribute('aria-pressed') === 'true' ? 'internal' : 'external' };
            '''

            def h_wheel_bottom():
                pos = center_of(cdp, H_BODY)
                wheel_at(cdp, pos[0], pos[1], 1500, 5)
                return page_js(cdp, 'await wait(300);' + H_SCROLL)

            h6 = {'v01': h_wheel_bottom()}
            real_click(cdp, H_FK('head-work'))
            h6['work'] = page_js(cdp, H_SCROLL)
            h6['workBottom'] = h_wheel_bottom()
            page_js(cdp, "$('sel-version').focus();")
            cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': 'v', 'text': 'v', 'unmodifiedText': 'v', 'code': 'KeyV', 'windowsVirtualKeyCode': 86})
            cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': 'v', 'code': 'KeyV', 'windowsVirtualKeyCode': 86})
            h6['back'] = page_js(cdp, 'await wait(400);' + H_SCROLL)
            h6['backBottom'] = h_wheel_bottom()
            real_click(cdp, "document.getElementById('view-external')")
            h6['external'] = page_js(cdp, H_SCROLL)
            real_click(cdp, "document.getElementById('view-internal')")
            page_js(cdp, H_SCROLL)
            cdp.send('Emulation.clearDeviceMetricsOverride')
            page_js(cdp, 'await wait(500);')
            h6_kept = lambda before, after: after['shown'] == before['shown'] and after['top'] > 0 and after['top'] >= min(before['top'], after['max']) - 2
            check('같은 API·같은 탭(IF-EX-01 페이로드)에서 v0.1 → 작업본([작업본 편집] 단추), 작업본 → v0.1(버전 칸에 실제 키), 내부용 → 회의용(실제 마우스)으로 바꿔도 휠로 내린 본문의 자리를 지킴',
                  h6['v01']['top'] > 0 and h6['work']['version'] == 'work' and h6_kept(h6['v01'], h6['work'])
                  and h6['back']['version'] == 'v0.1' and h6_kept(h6['workBottom'], h6['back'])
                  and h6['external']['view'] == 'external' and h6_kept(h6['backBottom'], h6['external']),
                  h6)
            h_collect_errors()

            # H7) 보기를 바꿔 번들을 받는 동안 화면의 API 연결 요소(더 보기 → IF-EX-01)를 실제 마우스로 누르면 그 API 를 고른다(요소 코멘트 쓰기 칸을 열지 않음)
            h_open('v0.1', 'IF-EX-02')
            page_js(cdp, f'''
                const ss = $('sel-session'); ss.value = {json.dumps(h_sid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(h_sid)} && $('composer').textContent.includes('코멘트 아이콘'), 6000);
                await wait(400);
                if (shownIf() !== 'IF-EX-02') await pickApi('IF-EX-02');
                window.__bundleDelay = 1500;
                const orig = window.fetch;
                window.fetch = async (url, opts) => {{ if (window.__bundleDelay && String(url).includes('/backend?')) await wait(window.__bundleDelay); return orig(url, opts); }};
            ''')
            real_click(cdp, "document.getElementById('view-external')")
            time.sleep(0.9)
            h7 = {'loading': page_js(cdp, "return Boolean(insp().querySelector('[data-fk=\"bundle-loading\"]'));")}
            h7_pos = page_js(cdp, '''
                const f = $('screen'); const r = f.getBoundingClientRect(); const s = r.width / f.offsetWidth;
                const e = f.contentDocument.querySelector('[data-rid="UI-EX-010-02"]').getBoundingClientRect();
                return [r.left + (e.left + e.width / 2) * s, r.top + (e.top + e.height / 2) * s];
            ''')
            click_at(cdp, h7_pos[0], h7_pos[1])
            h7['after'] = page_js(cdp, '''
                await until(() => insp().querySelector('.bx-tabs') && !insp().querySelector('[data-fk="bundle-loading"]'), 8000);
                await wait(500);
                window.__bundleDelay = 0;
                return { shown: shownIf(), composerEditor: Boolean($('composer').querySelector('textarea')), composer: $('composer').innerText.slice(0, 80) };
            ''')
            real_click(cdp, "document.getElementById('view-internal')")
            page_js(cdp, H_SCROLL)
            check("번들을 받는 동안(회의용 보기로 바꾼 직후) 화면의 '더 보기'(IF-EX-01 연결)를 실제 마우스로 누르면 받은 뒤 IF-EX-01 을 보이고 그 요소의 새 코멘트 쓰기 칸은 열리지 않음",
                  h7['loading'] is True and h7['after']['shown'] == 'IF-EX-01' and h7['after']['composerEditor'] is False,
                  h7)
            h_collect_errors()

            # H8) 작업본을 보는 중 작업본 보이기가 꺼지면 마지막 고정 버전으로 옮기고 알린다. 없는 작업본 번들을 10초마다 다시 받지 않고(404 없음),
            #     받아 오기가 인스펙터를 다시 그리지 않아 검색 칸의 한글 조합이 이어진다
            h_open('work')
            page_js(cdp, '''
                window.__renders = 0;
                new MutationObserver((ms) => { for (const m of ms) if ([...m.removedNodes].some((n) => n.classList && n.classList.contains('bx-head'))) window.__renders++; }).observe(insp(), { childList: true });
                window.__bundleRes = [];
                const orig = window.fetch;
                window.fetch = async (url, opts) => { const res = await orig(url, opts); if (String(url).includes('/backend?')) window.__bundleRes.push(`${String(url).split('/versions/')[1]} ${res.status}`); return res; };
            ''')
            expect('회귀 시험 프로젝트의 작업본 보이기 끄기', 'admin', 'PATCH', '/api/projects/notice-h', 200, {'settings': {'showWork': False, 'customerVersions': []}})
            h8 = {'moved': page_js(cdp, '''
                await until(() => $('sel-version').value === 'v0.1' && insp().querySelector('.bx-tabs'), 14000);
                await wait(800);
                return { version: $('sel-version').value, toasts: window.__toasts.slice(), bundles: window.__bundleRes.slice(), title: insp().querySelector('.bx-title')?.textContent || '' };
            ''')}
            real_click(cdp, H_FK('search'))
            cdp.send('Input.insertText', {'text': '공'})
            cdp.send('Input.imeSetComposition', {'text': '지', 'selectionStart': 1, 'selectionEnd': 1})
            page_js(cdp, 'window.__node = document.activeElement; window.__r0 = window.__renders; window.__b0 = window.__bundleRes.length;')
            time.sleep(11)
            h8['poll'] = page_js(cdp, '''return { sameNode: document.activeElement === window.__node, fk: document.activeElement?.getAttribute('data-fk') || '', value: document.activeElement?.value ?? null,
                                                  renders: window.__renders - window.__r0, bundles: window.__bundleRes.slice(window.__b0) };''')
            cdp.send('Input.insertText', {'text': '지'})
            h8['committed'] = page_js(cdp, 'return document.activeElement?.value ?? null;')
            clear_typed(cdp)
            expect('회귀 시험 프로젝트의 작업본 보이기 다시 켜기', 'admin', 'PATCH', '/api/projects/notice-h', 200, {'settings': {'showWork': True, 'customerVersions': []}})
            check("작업본을 보는 중 작업본 보이기가 꺼지면 다음 받아 오기에서 v0.1 로 옮기고 '작업본을 볼 수 없게 되어 v0.1 버전을 엽니다'로 알림 · 받은 번들은 v0.1 하나(없는 작업본 번들 404 없음)",
                  h8['moved']['version'] == 'v0.1' and '작업본을 볼 수 없게 되어 v0.1 버전을 엽니다' in h8['moved']['toasts']
                  and h8['moved']['bundles'] == ['v0.1/backend?view=internal 200'],
                  h8)
            check("그 뒤 받아 오기(10초)는 번들을 다시 받지 않고 인스펙터를 다시 그리지 않아, 검색 칸에 '공'을 치고 '지'를 조합 중으로 둔 칸이 그대로이고 조합이 이어짐",
                  h8['poll']['sameNode'] is True and h8['poll']['fk'] == 'search' and h8['poll']['renders'] == 0 and h8['poll']['bundles'] == [] and h8['committed'] == '공지',
                  h8)
            h_collect_errors()

            # H9) 고정 버전이 없는(작업본만 있는) 프로젝트에서 작업본 보이기가 꺼지면: 볼 수 있는 다른 버전이 없다고 알리고, 번들은 한 번만 받아 보고(404) 머리 아래에 까닭을 남긴다
            hw_dir = os.path.join(WORK, 'notice-hw-design')
            os.makedirs(hw_dir, exist_ok=True)
            expect('작업본만 있는 회귀 시험 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'notice-hw', 'name': '작업본만 있는 회귀 시험', 'rootPath': hw_dir, 'description': '고정 버전이 없는 프로젝트'})
            expect('작업본만 있는 회귀 시험 프로젝트에 템플릿 놓기', 'admin', 'POST', '/api/projects/notice-hw/design/init', 201, {})
            h_open('work', slug='notice-hw')
            page_js(cdp, '''
                window.__bundleRes = [];
                const orig = window.fetch;
                window.fetch = async (url, opts) => { const res = await orig(url, opts); if (String(url).includes('/backend?')) window.__bundleRes.push(`${String(url).split('/versions/')[1]} ${res.status}`); return res; };
            ''')
            expect('작업본만 있는 프로젝트의 작업본 보이기 끄기', 'admin', 'PATCH', '/api/projects/notice-hw', 200, {'settings': {'showWork': False, 'customerVersions': []}})
            h9 = {'first': page_js(cdp, '''
                await until(() => window.__bundleRes.length > 0 && insp().querySelector('[data-fk="bundle-stale"]'), 14000);
                await wait(500);
                return { toasts: window.__toasts.slice(), bundles: window.__bundleRes.slice(), stale: insp().querySelector('[data-fk="bundle-stale"]')?.textContent || '' };
            ''')}
            time.sleep(10.5)
            h9['later'] = page_js(cdp, 'return { bundles: window.__bundleRes.slice() };')
            expect('작업본만 있는 프로젝트의 작업본 보이기 다시 켜기', 'admin', 'PATCH', '/api/projects/notice-hw', 200, {'settings': {'showWork': True, 'customerVersions': []}})
            check("고정 버전이 없는 프로젝트에서 작업본 보이기가 꺼지면 '작업본을 볼 수 없게 되었습니다. 볼 수 있는 다른 버전이 없습니다'로 알리고, 번들은 한 번만 받아 보며(404) 머리 아래에 '최신 내용을 받지 못함'을 남김 · 다음 받아 오기에서 다시 받지 않음",
                  '작업본을 볼 수 없게 되었습니다. 볼 수 있는 다른 버전이 없습니다' in h9['first']['toasts'] and h9['first']['bundles'] == ['work/backend?view=internal 404']
                  and h9['first']['stale'].startswith('최신 내용을 받지 못함: ') and h9['later']['bundles'] == ['work/backend?view=internal 404'],
                  h9)
            h_collect_errors()

            # H10) 설계 버전이 하나도 없는 프로젝트에서 [백엔드 API]를 누르면 '불러오는 중' 대신 버전이 없다는 빈 상태를 보인다.
            #      인스펙터의 안내는 가운데 안내와 같은 글이다(내부용 보기 권한이 있는 사람: 버전을 만드는 곳. 브라우저에는 버전을 만드는 곳이 없어 데스크톱 앱의 [설계 작업]으로 안내)
            he_dir = os.path.join(WORK, 'empty-h')
            os.makedirs(he_dir, exist_ok=True)
            expect('버전이 없는 회귀 시험 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'empty-h', 'name': '버전 없는 회귀 시험', 'rootPath': he_dir, 'description': '설계 원본이 없는 폴더'})
            open_as(cdp, 'admin', '/p/empty-h/')
            real_click(cdp, "document.getElementById('mode-backend')")
            # 인스펙터의 빈 상태 안내(제목·줄·[다시 시도])와 가운데 안내(제목·줄)
            H_NONE = '''
                const card = insp().querySelector('[data-fk="bundle-none"]');
                return { pressed: $('mode-backend').getAttribute('aria-pressed'), title: insp().querySelector('.bx-title')?.textContent || '', none: card?.textContent || '',
                         noneTitle: card?.querySelector('strong')?.textContent || '', noneLines: [...(card?.querySelectorAll('p') || [])].map((p) => p.textContent),
                         stageTitle: $('empty-stage').hidden ? '' : ($('empty-stage').querySelector('h2')?.textContent || ''), stageLines: [...$('empty-stage').querySelectorAll('p')].map((p) => p.textContent),
                         retry: Boolean(insp().querySelector('[data-fk="bundle-none-retry"]')), loading: Boolean(insp().querySelector('[data-fk="bundle-loading"]')) };
            '''
            h10 = page_js(cdp, 'await wait(1500);' + H_NONE)
            check("설계 버전이 없는 프로젝트에서 [백엔드 API]를 실제 마우스로 누르면 '불러오는 중'이 아니라 가운데와 같은 '아직 설계 버전이 없습니다' 안내(데스크톱 앱의 [설계 작업]에서 버전을 만듦)를 보임",
                  h10['pressed'] == 'true' and h10['title'] == '백엔드 API' and h10['loading'] is False and h10['retry'] is False
                  and h10['noneTitle'] == h10['stageTitle'] == '아직 설계 버전이 없습니다' and h10['noneLines'] == h10['stageLines']
                  and any(line.startswith('검토는 고정된 설계 버전으로 합니다. 데스크톱 앱의 [설계 작업]에서') for line in h10['noneLines']),
                  h10)
            # 그 사이 볼 버전이 생기면(설계 원본을 놓아 작업본이 보이게 됨) 10초 받아 오기 뒤 처음 열 때와 같은 규칙(마지막 고정 버전, 없으면 작업본)으로
            # 그 버전을 열고, 인스펙터가 '설계 버전이 없습니다'에 남지 않는다
            page_js(cdp, H_TOASTS)
            expect('버전이 없던 회귀 시험 프로젝트에 템플릿 놓기(작업본이 보이게 됨)', 'admin', 'POST', '/api/projects/empty-h/design/init', 201, {})
            h10b = page_js(cdp, '''
                await until(() => $('sel-version').value === 'work' && insp().querySelector('.bx-tabs'), 16000);
                await wait(400);
                return { version: $('sel-version').value, none: insp().querySelector('[data-fk="bundle-none"]')?.textContent || '', tabs: Boolean(insp().querySelector('.bx-tabs')),
                         title: insp().querySelector('.bx-title')?.textContent || '', toasts: (window.__toasts || []).slice() };
            ''')
            check("버전이 없던 프로젝트에 볼 버전이 생기면 받아 오기 뒤 처음 열 때와 같은 규칙으로 그 버전(고정 버전이 없어 작업본)을 한 번만 열어 '설계 버전이 생겨 작업본을 엽니다'로 알리고, 인스펙터가 그 버전의 API 를 보임",
                  h10b.get('version') == 'work' and h10b.get('none') == '' and h10b.get('tabs') is True
                  and [t for t in h10b.get('toasts', []) if '생겨' in t] == ['설계 버전이 생겨 작업본을 엽니다'],
                  h10b)
            h_collect_errors()

            # H10c) 고객: 공유된 설계 버전이 없는 프로젝트(작업본만 있음)에서 [백엔드 API]를 누르면 가운데와 같은 '아직 공유된 설계가 없습니다'를 보이고,
            #       버전을 만들라고 하지 않는다(고객에게는 버전을 만들 권한도 메뉴도 없다)
            expect('버전이 없던 회귀 시험 프로젝트에 고객을 넣음', 'admin', 'POST', '/api/projects/empty-h/members', 200, {'email': 'cust@test.example', 'roleId': 'customer'})
            open_as(cdp, 'cust', '/p/empty-h/')
            real_click(cdp, "document.getElementById('mode-backend')")
            h10c = page_js(cdp, 'await wait(1500);' + H_NONE)
            check("고객: 공유된 설계 버전이 없는 프로젝트에서 [백엔드 API]를 누르면 가운데와 같은 '아직 공유된 설계가 없습니다' 안내를 보이고 버전을 만들라고 하지 않음",
                  h10c['pressed'] == 'true' and h10c['loading'] is False and h10c['retry'] is False
                  and h10c['noneTitle'] == h10c['stageTitle'] == '아직 공유된 설계가 없습니다' and h10c['noneLines'] == h10c['stageLines']
                  and '만드십시오' not in h10c['none'] and '[설계 작업]' not in h10c['none'],
                  h10c)
            h_collect_errors()

            # H11)화면 시연에서 작업본을 보다 작업본 보이기가 꺼져 v0.1 로 옮겨지면, 앞서 백엔드 모드에서 받아 둔 v0.1 번들(작업본이 보이던 때의 것)을 다시 쓰지 않는다.
            #      옮겨진 뒤 10초 안에 [백엔드 API]를 눌러도 v0.1 번들을 새로 받고 [작업본 편집]이 없다. 받아 오기 전에 [작업본 편집]을 눌러 작업본을 열지 못하면
            #      v0.1 에 그대로 남는다('불러오는 중'에 갇히지 않음)
            H_BUNDLES = '''
                window.__bundleRes = []; window.__polls = 0;
                const orig = window.fetch;
                window.fetch = async (url, opts) => { const u = String(url); if (u.includes('/api/state')) window.__polls++;
                  const res = await orig(url, opts); if (u.includes('/backend?')) window.__bundleRes.push(`${u.split('/versions/')[1]} ${res.status}`); return res; };
            '''
            H_HEAD = '''return { version: $('sel-version').value, headWork: Boolean(insp().querySelector('[data-fk="head-work"]')), tabs: Boolean(insp().querySelector('.bx-tabs')),
                                 loading: Boolean(insp().querySelector('[data-fk="bundle-loading"]')), hint: $('mode-hint').textContent, toasts: window.__toasts.slice(), bundles: window.__bundleRes.slice() };'''
            h_open('v0.1')
            page_js(cdp, H_BUNDLES)
            h11 = {'start': page_js(cdp, H_HEAD)}
            real_click(cdp, "document.getElementById('mode-demo')")
            time.sleep(0.5)
            page_js(cdp, "$('sel-version').focus();")
            cdp.send('Input.dispatchKeyEvent', {'type': 'keyDown', 'key': 'w', 'text': 'w', 'unmodifiedText': 'w', 'code': 'KeyW', 'windowsVirtualKeyCode': 87})
            cdp.send('Input.dispatchKeyEvent', {'type': 'keyUp', 'key': 'w', 'code': 'KeyW', 'windowsVirtualKeyCode': 87})
            h11['work'] = page_js(cdp, "await until(() => $('sel-version').value === 'work' && $('screen').contentDocument?.body?.dataset.screen, 6000); await wait(500); document.activeElement?.blur(); window.__toasts = [];" + H_HEAD)
            expect('회귀 시험 프로젝트의 작업본 보이기 끄기(화면 시연 중)', 'admin', 'PATCH', '/api/projects/notice-h', 200, {'settings': {'showWork': False, 'customerVersions': []}})
            h11['moved'] = page_js(cdp, "await until(() => $('sel-version').value === 'v0.1' && window.__toasts.length > 0, 14000); await wait(400);" + H_HEAD)
            real_click(cdp, "document.getElementById('mode-backend')")
            h11['enter'] = page_js(cdp, "await until(() => insp().querySelector('.bx-tabs') && !insp().querySelector('[data-fk=\"bundle-loading\"]'), 8000); await wait(500);" + H_HEAD)
            check("화면 시연에서 작업본을 보다 작업본 보이기가 꺼져 v0.1 로 옮겨진 직후 [백엔드 API]를 누르면 v0.1 번들을 새로 받고(앞서 받아 둔 번들을 쓰지 않음) [작업본 편집]과 그 안내가 없음",
                  h11['start']['headWork'] is True and h11['work']['version'] == 'work' and h11['moved']['version'] == 'v0.1'
                  and '작업본을 볼 수 없게 되어 v0.1 버전을 엽니다' in h11['moved']['toasts']
                  and h11['enter']['bundles'] == ['v0.1/backend?view=internal 200'] and h11['enter']['headWork'] is False and '[작업본 편집]' not in h11['enter']['hint']
                  and h11['enter']['tabs'] is True,
                  h11)
            expect('회귀 시험 프로젝트의 작업본 보이기 다시 켜기(H11 앞)', 'admin', 'PATCH', '/api/projects/notice-h', 200, {'settings': {'showWork': True, 'customerVersions': []}})
            h_open('v0.1')
            page_js(cdp, H_BUNDLES)
            # 받아 오기가 막 지난 뒤에 작업본 보이기를 끄고 곧바로 [작업본 편집]을 누른다(버전 목록에는 아직 작업본이 있는 때)
            page_js(cdp, 'const p0 = window.__polls; await until(() => window.__polls > p0, 12000); await wait(300); window.__toasts = []; window.__bundleRes = [];')
            expect('회귀 시험 프로젝트의 작업본 보이기 끄기(백엔드 모드 v0.1)', 'admin', 'PATCH', '/api/projects/notice-h', 200, {'settings': {'showWork': False, 'customerVersions': []}})
            real_click(cdp, H_FK('head-work'))
            h11['clicked'] = page_js(cdp, 'await until(() => window.__toasts.length > 0, 6000); await wait(600);' + H_HEAD)
            real_click(cdp, H_FK('tab-runner'))
            h11['tab'] = page_js(cdp, 'await wait(800);' + H_HEAD)
            h11['polled'] = page_js(cdp, "await until(() => !insp().querySelector('[data-fk=\"head-work\"]'), 12000); await wait(400);" + H_HEAD)
            expect('회귀 시험 프로젝트의 작업본 보이기 다시 켜기(H11 끝)', 'admin', 'PATCH', '/api/projects/notice-h', 200, {'settings': {'showWork': True, 'customerVersions': []}})
            check("작업본 보이기가 꺼진 직후(받아 오기 전) [작업본 편집]을 실제 마우스로 누르면 '작업본을 열지 못했습니다'를 알리고 v0.1 에 그대로 남아 탭을 눌러도 '불러오는 중'에 갇히지 않으며, 다음 받아 오기에서 [작업본 편집]이 사라짐",
                  any(t.startswith('작업본을 열지 못했습니다') for t in h11['clicked']['toasts']) and h11['clicked']['version'] == 'v0.1' and h11['clicked']['tabs'] is True
                  and h11['tab']['version'] == 'v0.1' and h11['tab']['tabs'] is True and h11['tab']['loading'] is False
                  and h11['polled']['headWork'] is False and h11['polled']['loading'] is False and h11['polled']['bundles'] == ['v0.1/backend?view=internal 200'],
                  h11)
            h_collect_errors()

            # H12) 설계 원본을 읽지 못한 프로젝트(설계 폴더도 설계 저장소도 없어 검토 기록이 409): [백엔드 API]는 버전을 만들라고 하지 않고
            #      가운데와 같은 '설계 검토를 열 수 없습니다'와 서버가 알려 준 까닭, [다시 시도]를 보인다. 원본이 생긴 뒤 [다시 시도]를 누르면
            #      받아 오기(10초)를 기다리지 않고 처음 열 때와 같은 규칙으로 그 버전을 연다
            hn_dir = os.path.join(WORK, 'nodesign-h')
            os.makedirs(hn_dir, exist_ok=True)
            expect('설계 원본이 없는 회귀 시험 프로젝트 생성(설계 폴더 없음)', 'admin', 'POST', '/api/projects', 201, {'slug': 'nodesign-h', 'name': '원본 없는 회귀 시험', 'rootPath': '', 'description': '설계 폴더도 설계 저장소도 없는 프로젝트'})
            open_as(cdp, 'admin', '/p/nodesign-h/')
            page_js(cdp, H_TOASTS + '''
                window.__polls = 0;
                const orig = window.fetch;
                window.fetch = async (url, opts) => { if (String(url).includes('/api/state')) window.__polls++; return orig(url, opts); };
            ''')
            # [코멘트]를 눌러도 코멘트를 달 수 없는 까닭으로 버전을 만들라고 하지 않고 가운데와 같은 까닭을 알린다
            real_click(cdp, "document.getElementById('mode-comment')")
            h12 = {'comment': page_js(cdp, "await until(() => window.__toasts.some((t) => t.includes('코멘트')), 4000); await wait(200); return window.__toasts.slice();")}
            real_click(cdp, "document.getElementById('mode-backend')")
            h12['failed'] = page_js(cdp, 'await wait(800);' + H_NONE)
            # 받아 오기가 막 지난 뒤에 원본(설계 폴더와 템플릿)을 놓고 곧바로 [다시 시도]를 누른다(다음 받아 오기 전에 열리는지 본다)
            page_js(cdp, 'const p0 = window.__polls; await until(() => window.__polls > p0, 12000); await wait(300); window.__toasts = [];')
            expect('원본 없는 회귀 시험 프로젝트에 설계 폴더 지정', 'admin', 'PATCH', '/api/projects/nodesign-h', 200, {'rootPath': hn_dir})
            expect('원본 없는 회귀 시험 프로젝트에 템플릿 놓기', 'admin', 'POST', '/api/projects/nodesign-h/design/init', 201, {})
            h12['clicked'] = real_click(cdp, H_FK('bundle-none-retry'))
            h12['retried'] = page_js(cdp, '''
                await until(() => $('sel-version').value === 'work' && insp().querySelector('.bx-tabs'), 8000);
                await wait(300);
                return { version: $('sel-version').value, tabs: Boolean(insp().querySelector('.bx-tabs')), none: Boolean(insp().querySelector('[data-fk="bundle-none"]')),
                         stage: !$('empty-stage').hidden, toasts: window.__toasts.slice() };
            ''')
            check("설계 원본을 읽지 못한 프로젝트에서 [백엔드 API]를 누르면 가운데와 같은 '설계 검토를 열 수 없습니다'와 서버가 알려 준 까닭, [다시 시도]를 보이고 버전을 만들라고 하지 않음",
                  h12['failed']['noneTitle'] == h12['failed']['stageTitle'] == '설계 검토를 열 수 없습니다' and h12['failed']['noneLines'] == h12['failed']['stageLines']
                  and '아직 설계 원본이 없습니다' in h12['failed']['none'] and h12['failed']['retry'] is True and '버전을 먼저 만드십시오' not in h12['failed']['none'],
                  h12['failed'])
            check("설계 원본을 읽지 못한 프로젝트에서 [코멘트]를 누르면 '버전을 먼저 만드십시오' 대신 '설계 검토를 열 수 없어 코멘트를 달 수 없습니다'와 서버가 알려 준 까닭을 알림",
                  any(t.startswith('설계 검토를 열 수 없어 코멘트를 달 수 없습니다. ') and '아직 설계 원본이 없습니다' in t for t in h12['comment'])
                  and not any('버전을 먼저 만드십시오' in t for t in h12['comment']),
                  h12['comment'])
            check("원본을 놓은 뒤 [다시 시도]를 실제 마우스로 누르면 받아 오기를 기다리지 않고 처음 열 때와 같은 규칙으로 작업본을 열어 '작업본을 열었습니다'로 알리고, 인스펙터가 그 버전의 API 를 보임",
                  h12['clicked'] is True and h12['retried']['version'] == 'work' and h12['retried']['tabs'] is True and h12['retried']['none'] is False
                  and h12['retried']['stage'] is False and '작업본을 열었습니다' in h12['retried']['toasts'] and not any('생겨' in t for t in h12['retried']['toasts']),
                  h12)
            h_collect_errors()

            # H12 끝) 검토 기록은 다시 읽었는데 볼 버전을 열지 못하면(원본은 생겼지만 원본 받기가 503): 가운데·인스펙터·알림이 같은 '설계 버전을 열지 못했습니다'와
            #   까닭, 고를 곳을 말하고, 이미 풀린 읽기 실패 안내('아직 설계 원본이 없습니다')는 가운데·인스펙터·오른쪽 어디에도 남지 않는다.
            #   받아 오기로 풀린 때와 [다시 시도]로 풀린 때가 같고, 까닭이 바뀌면(서버에 닿지 못함) 새 까닭을 같은 글로(브라우저의 영어 글 없이) 알린다.
            #   [코멘트]도 세션 안내 대신 같은 까닭을 알린다. 원본을 받을 수 있게 되면 [다시 시도]로 연다
            H12M_FETCH = '''
                window.__polls = 0; window.__failModel = ''; window.__offlineModel = false;
                const orig = window.fetch;
                window.fetch = (url, opts) => {
                  const u = String(url);
                  if (u.includes('/api/state')) window.__polls++;
                  if (u.includes('/api/versions/') && u.includes('/model?')) {
                    if (window.__offlineModel) return Promise.reject(new TypeError('Failed to fetch'));
                    if (window.__failModel) return Promise.resolve(new Response(JSON.stringify({ error: window.__failModel }), { status: 503, headers: { 'content-type': 'application/json' } }));
                  }
                  return orig(url, opts);
                };
            '''
            H12M_STATE = '''
                const card = insp().querySelector('[data-fk="bundle-none"]');
                const btn = insp().querySelector('[data-fk="bundle-none-retry"]');
                const stageShown = !$('empty-stage').hidden;
                return { version: $('sel-version').value, options: $('sel-version').options.length,
                         noneTitle: card?.querySelector('strong')?.textContent || '', noneLines: [...(card?.querySelectorAll('p') || [])].map((p) => p.textContent),
                         stageTitle: stageShown ? ($('empty-stage').querySelector('h2')?.textContent || '') : '', stageLines: stageShown ? [...$('empty-stage').querySelectorAll('p')].map((p) => p.textContent) : [],
                         bar: $('screen-title').textContent, composer: $('composer').textContent, text: [$('empty-stage').innerText, insp().innerText, $('composer').innerText].join('\\n'),
                         retry: Boolean(btn), retryEnabled: Boolean(btn && !btn.disabled), tabs: Boolean(insp().querySelector('.bx-tabs')), toasts: window.__toasts.slice(), polls: window.__polls };
            '''
            H12M_PICK = '위의 [버전]에서 고르십시오'
            H12M_AUTO = '문제가 풀리면 이 화면이 저절로 다시 엽니다.'

            def h12m_same(st, reason):
                """가운데·인스펙터·무대 제목·오른쪽 코멘트 칸이 같은 '설계 버전을 열지 못했습니다'와 까닭을 말하고, 알림도 같은 글이며, 이미 풀린 읽기 실패 안내가 남지 않음"""
                title = '설계 버전을 열지 못했습니다'
                return (st['version'] == '' and st['noneTitle'] == st['stageTitle'] == st['bar'] == st['composer'] == title
                        and st['noneLines'] == st['stageLines'] == [reason, f'{H12M_PICK}.', H12M_AUTO]
                        and [t for t in st['toasts'] if '열지 못했습니다' in t] == [f'{title}: {reason}. {H12M_PICK}']
                        and '아직 설계 원본이 없습니다' not in st['text'] and '설계 검토를 열 수 없습니다' not in st['text'] and 'Failed to fetch' not in st['text']
                        and st['retryEnabled'] is True and st['tabs'] is False)

            hm_dir = os.path.join(WORK, 'nodesign-hm')
            os.makedirs(hm_dir, exist_ok=True)
            expect('설계 원본이 없는 두 번째 회귀 시험 프로젝트 생성(원본 받기 실패 시험)', 'admin', 'POST', '/api/projects', 201, {'slug': 'nodesign-hm', 'name': '원본 받기 실패 회귀 시험', 'rootPath': '', 'description': '설계 원본은 생기지만 원본 받기가 실패하는 프로젝트'})
            open_as(cdp, 'admin', '/p/nodesign-hm/')
            page_js(cdp, H_TOASTS + H12M_FETCH)
            real_click(cdp, "document.getElementById('mode-backend')")
            h12m = {'loadError': page_js(cdp, 'await wait(800);' + H12M_STATE)}
            # 1) 받아 오기로 풀림: 원본을 놓되 원본 받기는 503 으로 둔다. 원본을 놓은 뒤의 첫 받아 오기가 검토 기록은 읽지만 버전을 열지 못한다
            page_js(cdp, "window.__toasts = []; window.__failModel = '설계 원본을 잠시 읽지 못했습니다';")
            expect('원본 받기 실패 회귀 시험 프로젝트에 설계 폴더 지정', 'admin', 'PATCH', '/api/projects/nodesign-hm', 200, {'rootPath': hm_dir})
            expect('원본 받기 실패 회귀 시험 프로젝트에 템플릿 놓기', 'admin', 'POST', '/api/projects/nodesign-hm/design/init', 201, {})
            h12m['polled'] = page_js(cdp, 'const p0 = window.__polls; await until(() => window.__polls > p0, 12000); await wait(1500);' + H12M_STATE)
            # 2) 설계 폴더를 다시 떼고 [다시 시도]: 검토 기록을 읽지 못한 안내로 돌아간다(앞서 열지 못한 까닭과 옛 버전 목록을 남기지 않음).
            #    받아 오기가 막 지난 때라 3) 까지 다음 받아 오기가 끼어들지 않는다
            expect('원본 받기 실패 회귀 시험 프로젝트의 설계 폴더 떼기', 'admin', 'PATCH', '/api/projects/nodesign-hm', 200, {'rootPath': ''})
            page_js(cdp, 'window.__toasts = [];')
            h12m['clickedBack'] = real_click(cdp, H_FK('bundle-none-retry'))
            h12m['back'] = page_js(cdp, '''await until(() => insp().querySelector('[data-fk="bundle-none"] strong')?.textContent === '설계 검토를 열 수 없습니다'
                                                       && insp().querySelector('[data-fk="bundle-none-retry"]:not([disabled])'), 6000); await wait(300);''' + H12M_STATE)
            # 3) 검토자가 재현한 장면: 원본이 다시 생겼지만(원본 받기는 여전히 503) 읽기 실패 안내가 떠 있는 채 [다시 시도]를 누른다
            expect('원본 받기 실패 회귀 시험 프로젝트에 설계 폴더 다시 지정', 'admin', 'PATCH', '/api/projects/nodesign-hm', 200, {'rootPath': hm_dir})
            page_js(cdp, 'window.__toasts = [];')
            h12m['clickedRetry'] = real_click(cdp, H_FK('bundle-none-retry'))
            h12m['retried'] = page_js(cdp, '''await until(() => window.__toasts.length > 0 && insp().querySelector('[data-fk="bundle-none-retry"]:not([disabled])'), 6000); await wait(300);''' + H12M_STATE)
            # 4) 다음 받아 오기는 서버에 닿지 못해 원본을 받지 못한다(까닭이 바뀜)
            page_js(cdp, 'window.__toasts = []; window.__offlineModel = true;')
            h12m['offline'] = page_js(cdp, 'const p0 = window.__polls; await until(() => window.__polls > p0, 12000); await wait(1500);' + H12M_STATE)
            # 5) [코멘트]를 누르면 세션을 고르라거나 버전을 만들라고 하지 않고 같은 까닭을 알린다(받아 오기가 막 지난 때라 6) 까지 끼어들지 않는다)
            real_click(cdp, "document.getElementById('mode-comment')")
            h12m['comment'] = page_js(cdp, "await until(() => window.__toasts.some((t) => t.includes('코멘트')), 4000); await wait(200); return window.__toasts.slice();")
            real_click(cdp, "document.getElementById('mode-backend')")
            # 6) 원본을 받을 수 있게 되면 [다시 시도]로 연다
            page_js(cdp, "window.__toasts = []; window.__failModel = ''; window.__offlineModel = false; await wait(600);")
            h12m['clickedOpen'] = real_click(cdp, H_FK('bundle-none-retry'))
            h12m['opened'] = page_js(cdp, "await until(() => $('sel-version').value === 'work' && insp().querySelector('.bx-tabs'), 8000); await wait(300);" + H12M_STATE)
            check("(앞 조건) 원본 받기 실패 회귀 시험 프로젝트는 처음에 가운데·인스펙터 모두 '설계 검토를 열 수 없습니다'와 '아직 설계 원본이 없습니다'를 보임",
                  h12m['loadError']['noneTitle'] == h12m['loadError']['stageTitle'] == '설계 검토를 열 수 없습니다' and '아직 설계 원본이 없습니다' in h12m['loadError']['text'],
                  h12m['loadError'])
            check("읽기 실패 중 원본이 생겼지만 원본 받기가 503 이면, 받아 오기가 검토 기록을 읽은 뒤 가운데·인스펙터·무대 제목·오른쪽 칸이 같은 '설계 버전을 열지 못했습니다'와 까닭·고를 곳을 보이고 알림도 같은 글을 한 번 띄우며, 풀린 읽기 실패 안내를 남기지 않음",
                  h12m_same(h12m['polled'], '설계 원본을 잠시 읽지 못했습니다'), h12m['polled'])
            check("설계 폴더를 다시 뗀 뒤 [다시 시도]를 누르면 가운데·인스펙터가 함께 '설계 검토를 열 수 없습니다'와 서버의 까닭으로 돌아가고, 앞서 열지 못한 까닭과 옛 버전 목록(위의 [버전])을 남기지 않음",
                  h12m['clickedBack'] is True and h12m['back']['noneTitle'] == h12m['back']['stageTitle'] == h12m['back']['bar'] == '설계 검토를 열 수 없습니다'
                  and h12m['back']['noneLines'] == h12m['back']['stageLines'] and '아직 설계 원본이 없습니다' in h12m['back']['text']
                  and '잠시 읽지 못했습니다' not in h12m['back']['text'] and h12m['back']['options'] == 0 and h12m['back']['retryEnabled'] is True,
                  h12m['back'])
            check("읽기 실패 안내가 떠 있는 채 원본이 생겼지만 원본 받기가 503 일 때 [다시 시도]를 실제 마우스로 누르면, 가운데와 인스펙터의 제목이 같은 '설계 버전을 열지 못했습니다'이고 까닭·고를 곳·알림이 모두 같은 글이며, 옛 읽기 실패 카드('아직 설계 원본이 없습니다')가 남지 않음",
                  h12m['clickedRetry'] is True and h12m_same(h12m['retried'], '설계 원본을 잠시 읽지 못했습니다'), h12m['retried'])
            check("다음 받아 오기가 다른 까닭(서버에 닿지 못함)으로 버전을 열지 못하면 가운데·인스펙터·알림이 새 까닭 '서버에 연결하지 못했습니다'를 같은 글로 알리고 브라우저의 영어 글('Failed to fetch')을 보이지 않음",
                  h12m_same(h12m['offline'], '서버에 연결하지 못했습니다'), h12m['offline'])
            check("버전을 열지 못한 동안 [코멘트]를 누르면 세션을 고르라거나 버전을 만들라고 하지 않고 '설계 버전을 열지 못해 코멘트를 달 수 없습니다'와 가운데와 같은 까닭을 알림",
                  [t for t in h12m['comment'] if '코멘트' in t] == ['설계 버전을 열지 못해 코멘트를 달 수 없습니다. 서버에 연결하지 못했습니다'],
                  h12m['comment'])
            check("원본을 받을 수 있게 된 뒤 [다시 시도]를 누르면 작업본을 열어 '작업본을 열었습니다'로 알리고, 가운데·인스펙터의 열지 못한 안내가 사라지며 인스펙터가 그 버전의 API 를 보임",
                  h12m['clickedOpen'] is True and h12m['opened']['version'] == 'work' and h12m['opened']['tabs'] is True and h12m['opened']['stageTitle'] == '' and h12m['opened']['noneTitle'] == ''
                  and '작업본을 열었습니다' in h12m['opened']['toasts'] and not any('생겨' in t or '열지 못했습니다' in t for t in h12m['opened']['toasts']),
                  h12m['opened'])
            h_collect_errors()

            # H13) 볼 버전이 있는데 처음 열기에 실패하면(원본을 잠시 받지 못함) 한 번만 알리고, 받아 오기(10초)가 같은 까닭으로 또 실패해도 다시 알리지 않는다.
            #      받을 수 있게 되면 받아 오기가 그 버전을 다시 열며 '…을 다시 열었습니다'로 알린다(새 버전이 생긴 것이 아니므로 '생겨'라고 하지 않음).
            #      원본 받기는 화면이 뜨기 전부터 실패해야 하므로, 문서가 만들어질 때 fetch 를 감싸는 글을 넣고 끝에 뺀다.
            #      __holdModel 이면 다음 원본 요청 하나를 붙잡아 두었다가 시험이 __gate 로 놓는다(받아 오기와 [다시 시도]·[버전] 고르기의 겹침).
            #      앱 안(끼워 넣기)에서 앱에 보낸 알림(ready·toast)은 window.ipc 를 대신해 __ipc 에 모은다. 주소에 e2e-empty-first 가 있으면
            #      처음 받는 검토 기록의 버전 목록을 비운다(볼 버전이 없어 ready 를 이미 보낸 화면에 버전이 생긴 때)
            H13_SCRIPT = r'''
                if (window === window.top && location.pathname.startsWith('/p/notice-h/')) {
                  window.__failModel = '설계 원본을 잠시 읽지 못했습니다';
                  window.__polls = 0;
                  window.__toasts = [];
                  window.__modelReqs = 0;
                  window.__holdModel = false;
                  window.__gate = [];
                  window.__ipc = [];
                  window.ipc = { postMessage: (m) => { try { window.__ipc.push(JSON.parse(m)); } catch (e) {} } };
                  let emptyFirst = new URLSearchParams(location.search).has('e2e-empty-first');
                  const orig = window.fetch.bind(window);
                  window.fetch = async (url, opts) => {
                    const u = String(url);
                    if (u.includes('/api/state')) {
                      window.__polls++;
                      if (emptyFirst) {
                        emptyFirst = false;
                        const state = await (await orig(url, opts)).json();
                        return new Response(JSON.stringify({ ...state, versions: [], sessions: [] }), { status: 200, headers: { 'content-type': 'application/json' } });
                      }
                    }
                    if (/\/api\/versions\/[^/]+\/model\?/.test(u)) {
                      window.__modelReqs++;
                      if (window.__holdModel) {
                        window.__holdModel = false;
                        await new Promise((r) => window.__gate.push(r));
                      }
                      if (window.__failModel) return new Response(JSON.stringify({ error: window.__failModel }), { status: 503, headers: { 'content-type': 'application/json' } });
                    }
                    return orig(url, opts);
                  };
                  document.addEventListener('DOMContentLoaded', () => {
                    const t = document.getElementById('toast');
                    new MutationObserver(() => { if (!t.hidden && t.textContent) window.__toasts.push(t.textContent); }).observe(t, { childList: true, subtree: true, characterData: true, attributes: true });
                  });
                }
            '''
            # 가운데 안내(제목·줄)·무대 제목·오른쪽 코멘트 칸
            H13_CENTER = '''
                const stageShown = !$('empty-stage').hidden;
                return { version: $('sel-version').value, toasts: window.__toasts.slice(), polls: window.__polls,
                         stageTitle: stageShown ? ($('empty-stage').querySelector('h2')?.textContent || '') : '', stageLines: stageShown ? [...$('empty-stage').querySelectorAll('p')].map((p) => p.textContent) : [],
                         bar: $('screen-title').textContent, composer: $('composer').textContent };
            '''
            H13_TOAST = '설계 버전을 열지 못했습니다: 설계 원본을 잠시 읽지 못했습니다. 위의 [버전]에서 고르십시오'
            H13_LINES = ['설계 원본을 잠시 읽지 못했습니다', '위의 [버전]에서 고르십시오.', '문제가 풀리면 이 화면이 저절로 다시 엽니다.']
            # 겹침 장면: 가운데(H13_CENTER)와 인스펙터의 빈 상태 안내·[다시 시도], 아직 붙잡혀 있는 원본 요청 수
            H13_RACE = '''
                const card = insp().querySelector('[data-fk="bundle-none"]');
                const btn = insp().querySelector('[data-fk="bundle-none-retry"]');
                const r = (() => {''' + H13_CENTER + '''})();
                return Object.assign(r, { noneTitle: card?.querySelector('strong')?.textContent || '', noneLines: [...(card?.querySelectorAll('p') || [])].map((p) => p.textContent),
                                          retryEnabled: Boolean(btn && !btn.disabled), held: window.__gate.length });
            '''
            # 앱 안(끼워 넣기): 가운데(H13_CENTER)와 가운데 [다시 시도], 앱에 보낸 ready(볼 버전 없음 여부), 띄운 화면
            H13_EMBED = '''
                const btn = document.querySelector('#empty-stage [data-fk="empty-retry"]');
                const r = (() => {''' + H13_CENTER + '''})();
                return Object.assign(r, { retry: Boolean(btn), retryEnabled: Boolean(btn && !btn.disabled), stageText: $('empty-stage').hidden ? '' : $('empty-stage').innerText,
                                          ready: window.__ipc.filter((m) => m.type === 'ready').map((m) => m.empty), screen: $('screen').contentDocument?.body?.dataset.screen || '' });
            '''
            H13_EMBED_RETRY = '''document.querySelector('#empty-stage [data-fk="empty-retry"]')'''
            h13_name = lambda v: '작업본' if v == 'work' else f'{v} 버전'
            h13_script = cdp.send('Page.addScriptToEvaluateOnNewDocument', {'source': H13_SCRIPT})['identifier']
            try:
                open_as(cdp, 'admin', '/p/notice-h/')
                h13 = {'first': page_js(cdp, "await until(() => window.__toasts.length > 0, 8000); await wait(200);" + H13_CENTER)}
                # [새 세션]을 누르면 버전을 만들라고 하지 않고 가운데와 같은 까닭을 알린다
                n0 = page_js(cdp, 'return window.__toasts.length;')
                h13['newSessionClicked'] = real_click(cdp, "document.getElementById('btn-new-session')")
                h13['newSession'] = page_js(cdp, f'await until(() => window.__toasts.length > {n0}, 4000); await wait(200); return window.__toasts.slice({n0});')
                # 같은 까닭으로 또 실패하는 받아 오기를 한 번 지나 보낸다
                h13['again'] = page_js(cdp, "await until(() => window.__polls >= 2, 14000); await wait(1500);" + H13_CENTER)
                # 위의 [버전]에서 다른 버전(작업본)을 골라도 열지 못하면 가운데 안내와 같은 글로 알린다(고른 사람에게는 같은 까닭이어도 알린다)
                h13['picked'] = page_js(cdp, '''
                    const n0 = window.__toasts.length;
                    const sel = $('sel-version');
                    sel.value = 'work';
                    sel.dispatchEvent(new Event('change'));
                    await until(() => window.__toasts.length > n0, 6000);
                    await wait(300);
                    const r = (() => {''' + H13_CENTER + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                # 겹침) 버전을 열지 못한 동안 받아 오기의 원본 받기가 끝나기 전에 인스펙터 [다시 시도](실제 마우스)나 위의 [버전] 고르기로 다시 열다 503 이면,
                #   앞지른 받아 오기의 버전 번호를 남기지 않고 가운데·인스펙터·알림이 같은 '설계 버전을 열지 못했습니다'로 남는다. 붙잡혔던 받기가 끝나도
                #   '…을 다시 열었습니다'라고 하지 않고, 원본 받기가 풀리면 다음 받아 오기가 그 버전을 연다(reopened)
                real_click(cdp, "document.getElementById('mode-backend')")
                page_js(cdp, '''await until(() => insp().querySelector('[data-fk="bundle-none-retry"]:not([disabled])'), 6000); await wait(300);''')
                h13['raceHeld'] = page_js(cdp, 'window.__holdModel = true; return Boolean(await until(() => window.__gate.length > 0, 14000));')
                n0 = page_js(cdp, 'return window.__toasts.length;')
                h13['raceClicked'] = real_click(cdp, H_FK('bundle-none-retry'))
                h13['raceRetry'] = page_js(cdp, '''
                    const n0 = ''' + str(n0) + ''';
                    await until(() => window.__toasts.length > n0 && insp().querySelector('[data-fk="bundle-none-retry"]:not([disabled])'), 6000);
                    await wait(300);
                    window.__gate.splice(0).forEach((f) => f());
                    await wait(1500);
                    const r = (() => {''' + H13_RACE + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                h13['pickHeld'] = page_js(cdp, 'window.__holdModel = true; return Boolean(await until(() => window.__gate.length > 0, 14000));')
                h13['racePick'] = page_js(cdp, '''
                    const n0 = window.__toasts.length;
                    const sel = $('sel-version');
                    sel.value = 'work';
                    sel.dispatchEvent(new Event('change'));
                    await until(() => window.__toasts.length > n0, 6000);
                    await wait(300);
                    window.__gate.splice(0).forEach((f) => f());
                    await wait(1500);
                    const r = (() => {''' + H13_RACE + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                h13['reopened'] = page_js(cdp, '''
                    window.__failModel = '';
                    const p0 = window.__polls;
                    await until(() => window.__polls > p0 && $('sel-version').value && $('screen').contentDocument?.body?.dataset.screen, 14000);
                    await wait(500);
                    const v = $('sel-version').value;
                    return { version: v, name: v === 'work' ? '작업본' : `${v} 버전`, toasts: window.__toasts.slice(), polls: window.__polls, stageShown: !$('empty-stage').hidden };
                ''')
                # 앱 안(끼워 넣기): 처음 열기에 실패하면 앱에 ready 를 보내지 않았으므로 앱의 명령(왼쪽 [버전]·모드)이 이 화면에 닿지 않는다.
                # 그동안 가운데 안내·알림은 왼쪽 [버전] 대신 가운데 [다시 시도]를 가리키고, [다시 시도]나 받아 오기로 열면 그때 ready 를 보낸다.
                # 앱의 명령을 흉내 내는 확인(__feedev.cmd)은 ready 뒤에 한다(새 문서라 원본 받기는 다시 처음부터 실패한다)
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?embed=1')
                h13['embed'] = page_js(cdp, "await until(() => window.__toasts.length > 0, 8000); await wait(200);" + H13_EMBED)
                # 문제가 풀리기 전에 가운데 [다시 시도]를 실제 마우스로 누르면 같은 안내로 남고 ready 를 보내지 않는다
                h13['embedRetryClicked'] = real_click(cdp, H13_EMBED_RETRY)
                h13['embedRetried'] = page_js(cdp, '''await until(() => window.__toasts.length > 1 && document.querySelector('#empty-stage [data-fk="empty-retry"]:not([disabled])'), 6000); await wait(300);''' + H13_EMBED)
                # 받아 오기가 막 지난 뒤(같은 까닭으로 또 실패해 알리지 않음) 원본 받기를 풀고 곧바로 가운데 [다시 시도]를 누른다(다음 받아 오기 전에 연다)
                page_js(cdp, "const p0 = window.__polls, m0 = window.__modelReqs; await until(() => window.__polls > p0 && window.__modelReqs > m0, 12000); await wait(400); window.__failModel = '';")
                h13['embedOpenClicked'] = real_click(cdp, H13_EMBED_RETRY)
                h13['embedOpened'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && $('screen').contentDocument?.body?.dataset.screen, 8000); await wait(400);" + H13_EMBED)
                # ready 뒤에는 앱의 명령이 닿는다: 앱이 왼쪽 [버전]에서 작업본을 고르면 연다
                h13['embedCmd'] = page_js(cdp, '''
                    const before = $('screen').contentDocument;
                    window.__feedev.cmd({ type: 'version', id: 'work' });
                    await untilVersion('work', before);
                    await wait(300);
                ''' + H13_EMBED)
                # ready 전에는 받아 오기도 브라우저처럼 저절로 다시 열고 ready 를 보낸다(문제가 풀린 뒤 아무것도 누르지 않음)
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?embed=1')
                h13['embedAuto0'] = page_js(cdp, "await until(() => window.__toasts.length > 0, 8000); await wait(200); window.__failModel = '';" + H13_EMBED)
                h13['embedAuto'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && $('screen').contentDocument?.body?.dataset.screen, 14000); await wait(400);" + H13_EMBED)
                # 볼 버전이 없어 ready 를 이미 보낸 화면(앱의 명령이 닿음)에 버전이 생긴 뒤 앱이 고른 버전을 열지 못하면, 가운데 안내·알림이 같은 글로
                # 앱의 왼쪽 [버전]을 가리키고 가운데 [다시 시도]는 두지 않는다(ready 뒤로 옮긴 기존 확인)
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?embed=1&e2e-empty-first=1')
                h13['embedNone'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready'), 8000); await wait(200);" + H13_EMBED)
                h13['embedAppeared'] = page_js(cdp, 'const p0 = window.__polls; await until(() => window.__polls > p0, 12000); await wait(1200);' + H13_EMBED)
                h13['embedPicked'] = page_js(cdp, '''
                    const n0 = window.__toasts.length;
                    window.__feedev.cmd({ type: 'version', id: 'work' });
                    await until(() => window.__toasts.length > n0, 6000);
                    await wait(300);
                    const r = (() => {''' + H13_EMBED + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
            finally:
                cdp.send('Page.removeScriptToEvaluateOnNewDocument', {'identifier': h13_script})
            h13_fails = lambda toasts: [t for t in toasts if '열지 못했습니다' in t]
            # 겹침 장면(아래 두 확인)의 [다시 시도]·[버전] 고르기도 같은 글을 한 번씩 알리므로, 다시 연 받아 오기가 실패를 알리지 않았는지는 그 장면 끝과 견준다
            check("볼 버전이 있는데 처음 열기에 실패하면 '설계 버전을 열지 못했습니다: …'를 한 번 알리고, 같은 까닭으로 또 실패한 받아 오기는 다시 알리지 않음(그 뒤 겹침 장면 전까지 늘어난 알림은 [버전]에서 직접 고른 한 번뿐이고 다시 연 받아 오기도 실패를 알리지 않음)",
                  h13['first']['version'] == '' and h13['again']['version'] == '' and h13['again']['polls'] >= 2
                  and h13_fails(h13['again']['toasts']) == [H13_TOAST] and h13_fails(h13['picked']['toasts']) == [H13_TOAST, H13_TOAST]
                  and h13_fails(h13['reopened']['toasts']) == h13_fails(h13['racePick']['toasts']),
                  h13)
            h13_race_ok = lambda st: (st['version'] == '' and st['stageTitle'] == st['noneTitle'] == st['bar'] == '설계 버전을 열지 못했습니다'
                                      and st['stageLines'] == st['noneLines'] == H13_LINES and st['newToasts'] == [H13_TOAST]
                                      and st['retryEnabled'] is True and st['held'] == 0)
            check("버전을 열지 못한 동안 받아 오기의 원본 받기가 끝나기 전에 인스펙터 [다시 시도]를 실제 마우스로 눌러 503 이면, 붙잡혔던 받기가 끝난 뒤에도 위의 [버전]이 빈 칸이고 가운데·인스펙터·알림이 같은 '설계 버전을 열지 못했습니다'이며 '…을 다시 열었습니다'를 알리지 않음",
                  h13['raceHeld'] is True and h13['raceClicked'] is True and h13_race_ok(h13['raceRetry']), h13['raceRetry'])
            check("같은 겹침을 위의 [버전] 고르기로 만들어도(받아 오기의 원본 받기를 붙잡은 사이 작업본을 골라 503) 위의 [버전]이 빈 칸이고 가운데·인스펙터·알림이 같은 '설계 버전을 열지 못했습니다'이며 '…을 다시 열었습니다'를 알리지 않음",
                  h13['pickHeld'] is True and h13_race_ok(h13['racePick']), h13['racePick'])
            check("처음 열기에 실패하면 가운데 안내·무대 제목·오른쪽 칸도 알림과 같은 '설계 버전을 열지 못했습니다'와 까닭·고를 곳을 보이고, 같은 까닭으로 실패한 받아 오기 뒤에도 그대로임",
                  all(st['stageTitle'] == st['bar'] == st['composer'] == '설계 버전을 열지 못했습니다' and st['stageLines'] == H13_LINES
                      and f"{st['stageTitle']}: {st['stageLines'][0]}. 위의 [버전]에서 고르십시오" == H13_TOAST for st in (h13['first'], h13['again'])),
                  {'first': h13['first'], 'again': h13['again']})
            check("버전을 열지 못한 동안 [새 세션]을 누르면 '버전을 먼저 만드십시오' 대신 '설계 버전을 열지 못해 세션을 시작할 수 없습니다'와 가운데와 같은 까닭을 알림",
                  h13['newSessionClicked'] is True and h13['newSession'] == ['설계 버전을 열지 못해 세션을 시작할 수 없습니다. 설계 원본을 잠시 읽지 못했습니다'],
                  h13['newSession'])
            check("버전을 열지 못한 동안 위의 [버전]에서 작업본을 골라도 열지 못하면 까닭만 띄우지 않고 가운데 안내와 같은 '설계 버전을 열지 못했습니다: …' 알림을 띄우며 가운데 안내는 그대로임",
                  h13['picked']['version'] == '' and h13['picked']['newToasts'] == [H13_TOAST]
                  and h13['picked']['stageTitle'] == '설계 버전을 열지 못했습니다' and h13['picked']['stageLines'] == H13_LINES,
                  h13['picked'])
            check("원본을 받을 수 있게 되면(겹침 장면 뒤에도) 받아 오기가 그 버전을 다시 열며 '…을 다시 열었습니다'로 알리고 '설계 버전이 생겨'라고 하지 않으며, 가운데의 열지 못한 안내가 사라짐",
                  h13['reopened']['version'] != '' and f"{h13['reopened']['name']}을 다시 열었습니다" in h13['reopened']['toasts']
                  and not any('생겨' in t for t in h13['reopened']['toasts']) and h13['reopened']['stageShown'] is False,
                  h13['reopened'])
            H13_EMBED_TOAST = '설계 버전을 열지 못했습니다: 설계 원본을 잠시 읽지 못했습니다. [다시 시도]를 누르십시오'
            H13_EMBED_LINES = ['설계 원본을 잠시 읽지 못했습니다', '[다시 시도]를 누르십시오.', '문제가 풀리면 이 화면이 저절로 다시 엽니다.']
            check("앱 안(끼워 넣기)에서 처음 열기에 실패하면 앱에 ready 를 보내지 않은 동안 가운데 안내·알림이 명령이 닿지 않는 앱의 왼쪽 [버전] 대신 같은 글로 가운데 [다시 시도]를 가리키고, 문제가 풀리기 전에 실제 마우스로 누르면 같은 안내로 남으며 ready 를 보내지 않음",
                  all(st['stageTitle'] == st['bar'] == '설계 버전을 열지 못했습니다' and st['stageLines'] == H13_EMBED_LINES and '왼쪽' not in st['stageText']
                      and st['retryEnabled'] is True and st['ready'] == [] for st in (h13['embed'], h13['embedRetried']))
                  and h13_fails(h13['embed']['toasts']) == [H13_EMBED_TOAST]
                  and h13['embedRetryClicked'] is True and h13_fails(h13['embedRetried']['toasts']) == [H13_EMBED_TOAST, H13_EMBED_TOAST],
                  {'embed': h13['embed'], 'embedRetried': h13['embedRetried']})
            check("원본을 받을 수 있게 된 뒤 가운데 [다시 시도]를 실제 마우스로 누르면 그 버전을 열어 '…을 열었습니다'로 알리고 앱에 ready(볼 버전 있음)를 한 번 보내며, 그 뒤 앱의 버전 명령(작업본)이 이 화면에 닿아 작업본을 엶",
                  h13['embedOpenClicked'] is True and h13['embedOpened']['version'] != '' and h13['embedOpened']['ready'] == [False]
                  and h13['embedOpened']['stageTitle'] == '' and h13['embedOpened']['screen'] != ''
                  and f"{h13_name(h13['embedOpened']['version'])}을 열었습니다" in h13['embedOpened']['toasts']
                  and h13['embedCmd']['version'] == 'work' and h13['embedCmd']['ready'] == [False] and h13['embedCmd']['screen'] != '',
                  {'embedOpened': h13['embedOpened'], 'embedCmd': h13['embedCmd']})
            check("앱 안에서 ready 를 보내기 전에는 원본 받기가 풀리면 받아 오기가 브라우저처럼 저절로 다시 열어 '…을 다시 열었습니다'로 알리고, 그때 앱에 ready(볼 버전 있음)를 보냄",
                  h13['embedAuto0']['ready'] == [] and h13['embedAuto0']['stageTitle'] == '설계 버전을 열지 못했습니다'
                  and h13['embedAuto']['ready'] == [False] and h13['embedAuto']['version'] != '' and h13['embedAuto']['stageTitle'] == '' and h13['embedAuto']['screen'] != ''
                  and f"{h13_name(h13['embedAuto']['version'])}을 다시 열었습니다" in h13['embedAuto']['toasts'] and not any('생겨' in t for t in h13['embedAuto']['toasts']),
                  {'embedAuto0': h13['embedAuto0'], 'embedAuto': h13['embedAuto']})
            H13_EMBED_PICK_TOAST = '설계 버전을 열지 못했습니다: 설계 원본을 잠시 읽지 못했습니다. 왼쪽 [버전]에서 고르십시오'
            check("볼 버전이 없어 앱에 ready 를 이미 보낸 화면(앱의 명령이 닿음)은 '저절로' 줄과 가운데 [다시 시도] 없이 앱의 왼쪽 [버전]을 가리키고, 버전이 생긴 뒤 앱이 고른 버전을 열지 못하면 까닭만 띄우지 않고 가운데 안내와 같은 글로 알림",
                  h13['embedNone']['ready'] == [True] and h13['embedNone']['stageTitle'] == '아직 설계 버전이 없습니다' and '저절로' not in h13['embedNone']['stageText']
                  and h13['embedAppeared']['stageTitle'] == '볼 설계 버전을 고르십시오' and h13['embedAppeared']['stageLines'] == ['왼쪽 [버전]에서 볼 버전을 고르면 화면과 문서를 볼 수 있습니다.']
                  and h13['embedAppeared']['ready'] == [True] and h13['embedAppeared']['retry'] is False
                  and h13['embedPicked']['newToasts'] == [H13_EMBED_PICK_TOAST] and h13['embedPicked']['stageTitle'] == '설계 버전을 열지 못했습니다'
                  and h13['embedPicked']['stageLines'] == ['설계 원본을 잠시 읽지 못했습니다', '왼쪽 [버전]에서 고르십시오.'] and h13['embedPicked']['retry'] is False
                  and h13['embedPicked']['ready'] == [True],
                  {'embedNone': h13['embedNone'], 'embedAppeared': h13['embedAppeared'], 'embedPicked': h13['embedPicked']})
            h_collect_errors()

            # H13b) 처음 열기의 원본 받기가 다른 받기에 앞질린 때와, 앱 안에서 주소의 세션을 고르지 못한 때.
            #  브라우저: 처음 원본 요청을 붙잡은 사이 [내부용]을 실제 마우스로 눌러 보기 받기가 같은 버전을 먼저 그려도, 처음 열기는 이어서 저장해 둔 세션(rv-prefs)을
            #  고르고 그사이 저장값의 세션을 지우지 않는다. 처음 받기가 먼저 끝나 버려지고 보기 받기가 아직 받는 중이어도 같다(보기 받기가 그린 뒤 고른다).
            #  회의 세션이 있으면 그 세션을 고른다(구성원 화면과 같은 줄). 앞지른 받기가 다른 버전을 그렸으면(위의 [버전]에서 고름) 고른 버전을 그대로 두고 세션을 고르지 않는다.
            #  앞지른 받기가 그린 화면에서 사람이 세션을 골랐으면 그 세션을 그대로 둔다(회의 세션으로 바꾸지 않음).
            #  앱 안(끼워 넣기): 앱이 다른 버전(v0.1)의 세션을 넘겨 연 화면에서 그 버전 원본을 받지 못해 세션을 고르지 못해도, 연 버전(작업본)으로 ready(볼 버전 있음)를
            #  보내 앱의 명령이 닿게 한다. 끝에는 세션 고르기의 '나중에 고른 것만 반영'(처음 열기와 사람의 고르기, 앱의 세션 명령 뒤 버전 명령)과
            #  ready 에 싣는 웹이 고른 세션을 본다. 주소의 e2e-* 는 아래 글이 읽는다: e2e-prefs(저장값을 넣고 엶), e2e-hold(원본 요청 n개를 붙잡음),
            #  e2e-fail(그 버전 원본만 503), e2e-no-meeting(검토 기록의 회의 세션을 비워 저장값의 세션으로 고르게 함),
            #  e2e-hold-session(그 세션의 첫 요청을 붙잡아 시험이 __sessGate 로 놓음), e2e-fail-session(그 세션 요청을 503 으로),
            #  e2e-manual-poll(받아 오기를 시험이 __poll 로 돌림), e2e-app(앱의 ready 처리 가운데 세션 판단을 흉내 냄), e2e-member(보는 사람을 구성원으로 바꿈).
            #  검토 기록 요청은 __holdState 로 하나 붙잡는다.
            #  맨 끝에는 세션을 받는 사이의 [버전] 고르기, 세션을 다시 받는 사이의 고르기(코멘트 등록 뒤·앱의 refresh 명령), 처음 열기 동안 세션을 골랐다 빼기,
            #  받는 중인 같은 버전을 다시 받기, 앱이 세션을 다시 보낸 뒤의 모드 명령, ready 의 첫 ready 표시를 본다.
            #  이어서 모드 명령 뒤 앱이 다른 세션을 보낸 때(진행 중·세션 빼기·받지 못함·폐기한 세션), 먼저 시작한 고르기가 다시 받는 사이 끝난 때(다시 받기의 성공·실패),
            #  세션을 받는 사이 인스펙터의 작업본 열기, 세션의 버전으로 옮기는 사이 다른 버전 고르기(고정 버전 셋이 있는 notice-hv 프로젝트를 따로 만듦)를 본다.
            #  마지막으로 다시 받는 사이 고른 세션을 받지 못한 때(등록·삭제 뒤, 받아 오기의 회의 세션 따라가기), 앞 고르기를 붙잡은 채 뒤 고르기가 실패한 때, 세션의 버전으로 옮기는 사이 세션을 빼고
            #  그 받기가 실패한 때(브라우저·앱 안), 처음 열기에 실패한 화면이 받아 오기와 [다시 시도]로 ready 를 두 번 보낼 때 앱이 다시 보낸 세션이 남는지,
            #  [버전]이나 앱의 버전 명령으로 고른 버전을 받는 사이 세션 고르기가 실패할 때 모드·코멘트 칸을 그 받기가 끝난 뒤의 버전으로 맞추는지(브라우저·앱 안)를 본다
            H13B_SCRIPT = r'''
                if (window === window.top && /^\/p\/notice-hv?\//.test(location.pathname)) {
                  const q = new URLSearchParams(location.search);
                  if (q.has('e2e-prefs')) { try { localStorage.setItem('rv-prefs', q.get('e2e-prefs')); } catch (e) {} }
                  const noMeeting = q.has('e2e-no-meeting');
                  // e2e-member: 검토 기록의 보는 사람을 구성원으로 바꿔 받아 오기가 회의 세션을 따라가게 한다(서버 권한은 그대로)
                  const asMember = q.has('e2e-member');
                  window.__hold = Number(q.get('e2e-hold') || 0);
                  window.__failFor = q.get('e2e-fail') || '';
                  window.__holdSession = q.get('e2e-hold-session') || '';
                  window.__failSession = q.get('e2e-fail-session') || '';
                  window.__gate = [];
                  window.__sessGate = [];
                  window.__modelReqs = [];
                  window.__toasts = [];
                  window.__ipc = [];
                  window.__holdState = false;
                  window.__stateGate = [];
                  // e2e-manual-poll: 받아 오기(10초)를 저절로 돌리지 않고 시험이 window.__poll() 로 한 차례씩 돌린다
                  if (q.has('e2e-manual-poll')) {
                    const every = window.setInterval.bind(window);
                    window.setInterval = (fn, ms, ...rest) => (ms === 10000 && !window.__poll ? ((window.__poll = fn), 0) : every(fn, ms, ...rest));
                  }
                  // e2e-app: 앱의 ready 처리 가운데 세션 판단을 흉내 낸다(앱이 주소에 적어 연 세션은 s, 앱이 지금 고른 세션은 이 값이고 빈 값이면 세션 없음.
                  // 화면을 새로 읽은 첫 ready 면 다시 보낸 기록을 비우고, 같은 세션은 한 번만 다시 보낸다). 다시 보낼 세션 명령은 조금 뒤에 보내고,
                  // window.__appHold 면 window.__appGate 에 두었다가 시험이 놓는다
                  const appNow = q.has('e2e-app') ? (q.get('e2e-app') || null) : undefined;
                  let appResent;
                  window.__appDecisions = [];
                  window.__appHold = false;
                  window.__appGate = [];
                  window.ipc = { postMessage: (m) => {
                    let msg;
                    try { msg = JSON.parse(m); } catch (e) { return; }
                    window.__ipc.push(msg);
                    if (appNow === undefined || msg.type !== 'ready') return;
                    if (msg.first === true) appResent = undefined;
                    if (msg.empty) return;
                    const needs = 'session' in msg ? msg.session !== appNow && appResent !== appNow : (q.get('s') || null) !== appNow;
                    window.__appDecisions.push({ session: msg.session, first: msg.first, sent: needs });
                    if (!needs) return;
                    appResent = appNow;
                    const send = () => window.__feedev.cmd({ type: 'session', id: appNow });
                    if (window.__appHold) window.__appGate.push(send); else setTimeout(send, 5);
                  } };
                  const orig = window.fetch.bind(window);
                  window.fetch = async (url, opts) => {
                    const u = String(url);
                    if (window.__holdState && u.includes('/api/state')) {
                      window.__holdState = false;
                      await new Promise((r) => window.__stateGate.push(r));
                    }
                    if ((noMeeting || asMember) && u.includes('/api/state')) {
                      const res = await orig(url, opts);
                      if (!res.ok) return res;
                      const state = await res.json();
                      if (noMeeting) state.meetingSession = null;
                      if (asMember && state.viewer) state.viewer = { ...state.viewer, role: 'member' };
                      return new Response(JSON.stringify(state), { status: 200, headers: { 'content-type': 'application/json' } });
                    }
                    const sm = (!opts || !opts.method) && u.match(/\/api\/sessions\/([^/?]+)$/);
                    if (sm) {
                      if (window.__holdSession === sm[1]) {
                        window.__holdSession = '';
                        await new Promise((r) => window.__sessGate.push(r));
                      }
                      if (window.__failSession === sm[1]) return new Response(JSON.stringify({ error: '세션을 잠시 읽지 못했습니다' }), { status: 503, headers: { 'content-type': 'application/json' } });
                    }
                    const m = u.match(/\/api\/versions\/([^/]+)\/model\?view=(\w+)/);
                    if (m) {
                      window.__modelReqs.push(`${m[1]}:${m[2]}`);
                      if (window.__hold > 0) {
                        window.__hold--;
                        await new Promise((r) => window.__gate.push(r));
                      }
                      if (window.__failFor === m[1]) return new Response(JSON.stringify({ error: '설계 원본을 잠시 읽지 못했습니다' }), { status: 503, headers: { 'content-type': 'application/json' } });
                    }
                    return orig(url, opts);
                  };
                  document.addEventListener('DOMContentLoaded', () => {
                    const t = document.getElementById('toast');
                    new MutationObserver(() => { if (!t.hidden && t.textContent) window.__toasts.push(t.textContent); }).observe(t, { childList: true, subtree: true, characterData: true, attributes: true });
                  });
                }
            '''
            # 고른 버전·세션·보기, 띄운 화면, 저장값(rv-prefs), 붙잡힌 원본 요청 수, 원본 요청(버전:보기), 알림, 앱에 보낸 ready(볼 버전 없음 여부),
            # ready 에 실린 웹이 고른 세션(칸이 없으면 '(칸 없음)'), 붙잡힌 세션 요청 수, 세션 칸의 글, ready 의 첫 ready 표시(칸이 없으면 '(칸 없음)'),
            # 눌린 모드, 코멘트 칸의 글, 앱에 마지막으로 알린 지금 세션(view 알림)
            H13B_STATE = '''
                return { version: $('sel-version').value, session: $('sel-session').value, internal: $('view-internal').getAttribute('aria-pressed') === 'true',
                         screen: $('screen').contentDocument?.body?.dataset.screen || '', prefs: JSON.parse(localStorage.getItem('rv-prefs') || 'null'),
                         held: window.__gate.length, modelReqs: window.__modelReqs.slice(), toasts: window.__toasts.slice(),
                         ready: window.__ipc.filter((m) => m.type === 'ready').map((m) => m.empty),
                         readySessions: window.__ipc.filter((m) => m.type === 'ready').map((m) => ('session' in m ? m.session : '(칸 없음)')),
                         sessHeld: window.__sessGate.length, sessionText: $('sel-session').selectedOptions[0]?.textContent || '',
                         readyFirsts: window.__ipc.filter((m) => m.type === 'ready').map((m) => ('first' in m ? m.first : '(칸 없음)')),
                         mode: ['demo', 'comment', 'backend'].find((m) => $('mode-' + m)?.getAttribute('aria-pressed') === 'true') || '',
                         composer: $('composer').innerText.slice(0, 240),
                         viewSession: (window.__ipc.filter((m) => m.type === 'view').at(-1) || { session: '(알림 없음)' }).session };
            '''
            H13B_VIEW = "document.getElementById('view-internal')"
            h13b_prefs = lambda sid: urllib.parse.quote(json.dumps({'versionId': 'v0.1', 'sessionId': sid, 'owner': ''}), safe='')
            h13b_meeting_sid = (c.call('admin', 'GET', '/p/notice-h/api/state')[1] or {}).get('meetingSession')
            # 되돌릴 저장값(아직 이 서버의 화면을 열지 않은 탭이면 읽을 저장소가 없어 없는 것으로 둔다)
            h13b_prefs_before = page_js(cdp, "try { return localStorage.getItem('rv-prefs'); } catch (e) { return null; }")
            h13b = {}
            h13b_script = cdp.send('Page.addScriptToEvaluateOnNewDocument', {'source': H13B_SCRIPT})['identifier']
            try:
                # 보기 받기가 처음 열기를 앞질러 같은 버전을 먼저 그린 뒤에 처음 받기를 놓는다(회의 세션 없이 저장값의 세션으로 고름)
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-hold=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['held'] = page_js(cdp, 'return Boolean(await until(() => window.__gate.length === 1, 8000));')
                h13b['viewClicked'] = real_click(cdp, H13B_VIEW)
                h13b['viewDrawn'] = page_js(cdp, "await until(() => $('screen').contentDocument?.body?.dataset.screen && $('view-internal').getAttribute('aria-pressed') === 'true', 8000); await wait(500);" + H13B_STATE)
                h13b['released'] = page_js(cdp, "window.__gate.splice(0).forEach((f) => f()); await until(() => $('sel-session').value, 6000); await wait(800);" + H13B_STATE)
                # 저장값을 넣지 않고 다시 열어도 남아 있는 저장값의 세션을 고른다
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?e2e-no-meeting=1')
                h13b['reopened'] = page_js(cdp, "await until(() => $('sel-session').value, 6000); await wait(300);" + H13B_STATE)
                # 처음 받기가 먼저 끝나 버려지고(보기 받기는 아직 받는 중) 그 뒤 보기 받기가 그린다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-hold=2&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['held2'] = page_js(cdp, 'return Boolean(await until(() => window.__gate.length === 1, 8000));')
                h13b['view2Clicked'] = real_click(cdp, H13B_VIEW)
                h13b['firstReleased'] = page_js(cdp, 'await until(() => window.__gate.length === 2, 6000); window.__gate.shift()(); await wait(1000);' + H13B_STATE)
                h13b['view2Released'] = page_js(cdp, "window.__gate.splice(0).forEach((f) => f()); await until(() => $('screen').contentDocument?.body?.dataset.screen && $('sel-session').value, 8000); await wait(800);" + H13B_STATE)
                # 회의 세션이 있으면(구성원 화면도 같은 줄) 앞질린 처음 열기도 회의 세션을 고른다(저장값에는 세션이 없음)
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-hold=1&e2e-prefs={h13b_prefs(None)}')
                h13b['held3'] = page_js(cdp, 'return Boolean(await until(() => window.__gate.length === 1, 8000));')
                h13b['view3Clicked'] = real_click(cdp, H13B_VIEW)
                page_js(cdp, "await until(() => $('screen').contentDocument?.body?.dataset.screen && $('view-internal').getAttribute('aria-pressed') === 'true', 8000); await wait(300);")
                h13b['meeting'] = page_js(cdp, "window.__gate.splice(0).forEach((f) => f()); await until(() => $('sel-session').value, 6000); await wait(800);" + H13B_STATE)
                # 버전을 열지 못한 뒤 받아 오기의 처음 열기(v0.1)가 붙잡힌 사이 위의 [버전]에서 작업본을 골라 열면, 붙잡힌 받기가 끝나도 고른 작업본을 그대로 두고
                # 회의 세션을 골라 그 세션의 버전(v0.1)으로 옮기지 않는다(앞지른 받기가 다른 버전을 그렸으면 처음 열기는 세션을 고르지 않음)
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-fail=v0.1&e2e-prefs={h13b_prefs(None)}')
                h13b['otherFailed'] = page_js(cdp, 'await until(() => window.__toasts.length > 0, 8000); await wait(300);' + H13B_STATE)
                h13b['otherHeld'] = page_js(cdp, "window.__hold = 1; window.__failFor = ''; return Boolean(await until(() => window.__gate.length === 1, 14000));")
                h13b['otherPicked'] = page_js(cdp, '''
                    const before = $('screen').contentDocument;
                    const sel = $('sel-version');
                    sel.value = 'work';
                    sel.dispatchEvent(new Event('change'));
                    await untilVersion('work', before);
                    await wait(300);
                ''' + H13B_STATE)
                h13b['otherReleased'] = page_js(cdp, 'window.__gate.splice(0).forEach((f) => f()); await wait(2500);' + H13B_STATE)
                # 앞지른 보기 받기가 그린 화면에서 사람이 세션을 고른 뒤 처음 받기가 끝나면, 처음 열기는 회의 세션으로 바꾸지 않는다
                # (v0.1 세션을 하나 더 열어 회의 세션이 되게 하고, 사람은 앞 세션을 고른다. 회의 세션은 이 장면 끝에 되돌린다)
                try:
                    expect('회귀 시험 v0.1 둘째 세션 열기(회의 세션이 됨)', 'admin', 'POST', '/p/notice-h/api/sessions', 201, {
                        'versionId': 'v0.1', 'title': '회귀 시험 둘째 세션', 'date': '2026-12-08', 'owner': '시험 관리자',
                    })
                    h13b['pickMeeting'] = (c.call('admin', 'GET', '/p/notice-h/api/state')[1] or {}).get('meetingSession')
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-h/?e2e-hold=1&e2e-prefs={h13b_prefs(None)}')
                    h13b['held4'] = page_js(cdp, 'return Boolean(await until(() => window.__gate.length === 1, 8000));')
                    h13b['view4Clicked'] = real_click(cdp, H13B_VIEW)
                    page_js(cdp, "await until(() => $('screen').contentDocument?.body?.dataset.screen && $('view-internal').getAttribute('aria-pressed') === 'true', 8000); await wait(300);")
                    h13b['picked'] = page_js(cdp, f'''
                        const ss = $('sel-session');
                        ss.value = {json.dumps(h_sid)};
                        ss.dispatchEvent(new Event('change'));
                        await until(() => JSON.parse(localStorage.getItem('rv-prefs') || 'null')?.sessionId === {json.dumps(h_sid)}, 6000);
                        await wait(300);
                    ''' + H13B_STATE)
                    h13b['pickReleased'] = page_js(cdp, 'window.__gate.splice(0).forEach((f) => f()); await wait(2000);' + H13B_STATE)
                finally:
                    if h13b_meeting_sid:
                        expect('회귀 시험 회의 세션 되돌리기', 'admin', 'POST', '/p/notice-h/api/meeting-session', 200, {'sessionId': h13b_meeting_sid})
                # 앱 안: 앱이 다른 버전(v0.1)의 세션을 넘겨 작업본으로 열고, v0.1 원본만 받지 못한다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=work&s={urllib.parse.quote(h_sid)}&e2e-fail=v0.1')
                h13b['embed'] = page_js(cdp, 'await until(() => window.__toasts.length > 0, 8000); await wait(600);' + H13B_STATE)
                # ready 뒤에는 앱의 명령이 닿는다: v0.1 원본을 받을 수 있게 된 뒤 앱이 왼쪽 [버전]에서 v0.1 을 고르면 연다
                h13b['embedCmd'] = page_js(cdp, '''
                    window.__failFor = '';
                    const before = $('screen').contentDocument;
                    window.__feedev.cmd({ type: 'version', id: 'v0.1' });
                    await untilVersion('v0.1', before);
                    await wait(300);
                ''' + H13B_STATE)
                # 세션 고르기는 나중에 고른 것만 반영한다. v0.1 세션 둘(앞 장면이 둘째 세션을 열었다)을 두고 저장값(rv-prefs)으로 첫 세션을 열게 한 뒤,
                # 처음 열기의 세션 요청을 붙잡은 사이 사람이 [피드백 세션]에서 둘째 세션을 고르고 놓는다. 헤드리스 크롬은 펼침 목록의 메뉴를 마우스로
                # 누를 수 없어, 실제 마우스로 펼침 목록을 누른 뒤 실제 키(앞 글자로 찾기)로 둘째 세션을 고른다(첫 글자에서 첫 세션을 잠깐 거친다)
                h13b_sid2 = next((s['id'] for s in reversed((c.call('admin', 'GET', '/p/notice-h/api/state')[1] or {}).get('sessions', []))
                                  if s.get('versionId') == 'v0.1' and s.get('id') != h_sid), '')
                H13B_HELD = f"return Boolean(await until(() => window.__sessGate.length === 1 && [...$('sel-session').options].some((o) => o.value === {json.dumps(h13b_sid2)}), 8000));"

                def h13b_pick_sid2():
                    """[피드백 세션]을 실제 마우스로 누르고 실제 키로 둘째 세션을 고른다. 고른 세션이 보이고 저장값에 남을 때까지 기다린다"""
                    clicked = real_click(cdp, "document.getElementById('sel-session')")
                    press_key(cdp, 'Escape', 'Escape', 27)
                    type_keys(cdp, h13b_sid2)
                    return clicked and bool(page_js(cdp, f"return Boolean(await until(() => $('sel-session').value === {json.dumps(h13b_sid2)} && JSON.parse(localStorage.getItem('rv-prefs') || 'null')?.sessionId === {json.dumps(h13b_sid2)}, 6000));"))

                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-hold-session={urllib.parse.quote(h_sid)}&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['raceHeld'] = page_js(cdp, H13B_HELD)
                h13b['racePicked'] = h13b_pick_sid2()
                h13b['racePickedState'] = page_js(cdp, 'await wait(300);' + H13B_STATE)
                h13b['raceReleased'] = page_js(cdp, 'window.__sessGate.splice(0).forEach((f) => f()); await wait(1500);' + H13B_STATE)
                # 같은 겹침에서 늦게 진 처음 열기의 세션 요청이 실패해도(503) 사람에게 실패를 알리지 않는다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-hold-session={urllib.parse.quote(h_sid)}&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['loseHeld'] = page_js(cdp, H13B_HELD)
                h13b['losePicked'] = h13b_pick_sid2()
                h13b['loseReleased'] = page_js(cdp, f'''
                    const n0 = window.__toasts.length;
                    window.__failSession = {json.dumps(h_sid)};
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(1500);
                    const r = (() => {{''' + H13B_STATE + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                # 앱 안: ready 뒤 앱이 다른 버전(v0.1)의 세션을 보내고 곧바로 지금 버전(작업본) 명령을 보내면(앱이 ready 뒤에 맞추는 차례),
                # 세션 요청이 늦게 끝나도 웹은 작업본에 남고 그 세션을 읽기 전용으로 고른다(나중에 온 버전 명령을 지킨다)
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?embed=1&v=work')
                h13b['orderReady'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && $('screen').contentDocument?.body?.dataset.screen, 8000); await wait(300);" + H13B_STATE)
                h13b['orderSent'] = page_js(cdp, f'''
                    window.__holdSession = {json.dumps(h_sid)};
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    window.__feedev.cmd({{ type: 'version', id: 'work' }});
                    await until(() => window.__sessGate.length === 1, 4000);
                    await wait(800);
                ''' + H13B_STATE)
                h13b['orderReleased'] = page_js(cdp, '''
                    const m0 = window.__modelReqs.length;
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(2000);
                    const r = (() => {''' + H13B_STATE + '''})();
                    r.newModelReqs = window.__modelReqs.slice(m0);
                    return r;
                ''')
                # 앱 안: ready 에 웹이 실제로 고른 세션을 싣는다. 주소의 세션(s)을 받지 못하면 null 이고, 앱이 다시 보낸 세션 명령이 닿으면 고른다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}&e2e-fail-session={urllib.parse.quote(h_sid)}')
                h13b['readyFail'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && window.__toasts.length > 0, 8000); await wait(400);" + H13B_STATE)
                h13b['readyResent'] = page_js(cdp, f'''
                    window.__failSession = '';
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 6000);
                    await wait(300);
                ''' + H13B_STATE)
                # 주소의 세션을 고르면 ready 에 그 번호를 싣는다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}')
                h13b['readyPicked'] = page_js(cdp, f"await until(() => window.__ipc.some((m) => m.type === 'ready') && $('sel-session').value === {json.dumps(h_sid)}, 8000); await wait(300);" + H13B_STATE)
                # 앞 장면이 [피드백 세션] 칸을 실제 마우스로 눌러 연 목록 때문에 탭이 가려진(hidden) 채로 남으면 페이지 타이머가 1초 단위로 늦어져,
                # 원본을 붙잡은 채 여는 장면에서 화면을 기다리는 동안 CDP 응답 시간(60초)을 넘긴다. 아래 장면은 탭을 앞으로 가져와 보이는 채로 연다
                def h13b_front():
                    cdp.send('Page.bringToFront')
                    return page_js(cdp, 'return document.visibilityState;')

                h13b['front'] = h13b_front()
                # 세션을 받는 사이 위의 [버전]에서 작업본을 고른 때: 세션 고르기는 작업본 받기가 끝난 뒤의 버전으로 모드·코멘트 칸·저장값을 정한다.
                # A1: 작업본 원본이 실패(503)해 v0.1 로 되돌아가면 둘째 세션(진행 중)과 코멘트 모드가 남고 저장값도 v0.1·둘째 세션이다.
                # A2: 작업본 원본을 받으면 작업본에 남고 둘째 세션은 읽기 전용이다
                for h13b_case, h13b_fail in (('A1', 'work'), ('A2', '')):
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                    h13b[h13b_case + 'opened'] = page_js(cdp, f"await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000); $('mode-comment').click(); await wait(400);" + H13B_STATE)
                    h13b[h13b_case + 'sessHeld'] = page_js(cdp, f'''
                        window.__holdSession = {json.dumps(h13b_sid2)};
                        const ss = $('sel-session'); ss.value = {json.dumps(h13b_sid2)}; ss.dispatchEvent(new Event('change'));
                        return Boolean(await until(() => window.__sessGate.length === 1, 4000));
                    ''')
                    h13b[h13b_case + 'verHeld'] = page_js(cdp, f'''
                        window.__hold = 1; window.__failFor = {json.dumps(h13b_fail)};
                        const sv = $('sel-version'); sv.value = 'work'; sv.dispatchEvent(new Event('change'));
                        return Boolean(await until(() => window.__gate.length === 1, 4000));
                    ''')
                    h13b[h13b_case + 'sessReleased'] = page_js(cdp, 'window.__sessGate.splice(0).forEach((f) => f()); await wait(800);' + H13B_STATE)
                    h13b[h13b_case + 'verReleased'] = page_js(cdp, "window.__gate.splice(0).forEach((f) => f()); await wait(1500); window.__failFor = '';" + H13B_STATE)
                # 코멘트를 등록한 뒤 세션을 다시 받는 사이 [피드백 세션]에서 다른 세션을 고르면, 늦게 온 옛 세션이 고른 세션을 덮지 않고 저장값(rv-prefs)과 맞는다.
                # 받아 오기(10초)가 같은 세션 요청을 먼저 붙잡히지 않게 이 장면 동안 받아 오기를 쉬게 한다(document.hidden)
                H13B_RELOAD_TEXT = '세션을 다시 받는 사이 다른 세션을 고르는 회귀 시험'
                H13B_POLL_OFF = "Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });"
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['reloadHeld'] = page_js(cdp, f'''
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    $('mode-comment').click();
                    const btn = (t) => [...$('composer').querySelectorAll('button')].find((b) => b.textContent === t);
                    await until(() => btn('전체 의견'), 4000);
                    btn('전체 의견').click();
                    const ta = await until(() => $('composer').querySelector('textarea'), 4000);
                    ta.value = {json.dumps(H13B_RELOAD_TEXT)};
                    ta.dispatchEvent(new Event('input'));
                    {H13B_POLL_OFF}
                    window.__holdSession = {json.dumps(h_sid)};
                    btn('등록').click();
                    return Boolean(await until(() => window.__sessGate.length === 1, 6000));
                ''')
                h13b['reloadPicked'] = page_js(cdp, f'''
                    const ss = $('sel-session'); ss.value = {json.dumps(h13b_sid2)}; ss.dispatchEvent(new Event('change'));
                    await until(() => JSON.parse(localStorage.getItem('rv-prefs') || 'null')?.sessionId === {json.dumps(h13b_sid2)}, 6000);
                    await wait(300);
                ''' + H13B_STATE)
                h13b['reloadReleased'] = page_js(cdp, '''
                    const n0 = window.__toasts.length;
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(1500);
                    const r = (() => {''' + H13B_STATE + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                h13b_posted = [cm for cm in ((c.call('admin', 'GET', f'/p/notice-h/api/sessions/{h_sid}')[1] or {}).get('comments') or []) if cm.get('text') == H13B_RELOAD_TEXT]
                h13b['reloadPosted'] = len(h13b_posted)
                # 이 장면이 단 코멘트는 지워 둔다(뒤 장면이 보는 세션 내용이 달라지지 않게)
                h13b['reloadCleaned'] = all(c.call('admin', 'DELETE', f"/p/notice-h/api/sessions/{h_sid}/comments/{cm['id']}")[0] == 200 for cm in h13b_posted)
                # 앱 안: 앱의 refresh 명령이 세션을 다시 받는 사이 앱이 다른 세션을 보내면, 늦게 온 옛 세션이 고른 세션을 덮지 않는다(앱에 알리는 지금 세션도 고른 세션)
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}')
                h13b['refreshHeld'] = page_js(cdp, f'''
                    await until(() => window.__ipc.some((m) => m.type === 'ready') && $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    {H13B_POLL_OFF}
                    window.__holdSession = {json.dumps(h_sid)};
                    window.__feedev.cmd({{ type: 'refresh' }});
                    return Boolean(await until(() => window.__sessGate.length === 1, 6000));
                ''')
                h13b['refreshReleased'] = page_js(cdp, f'''
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid2)}, 6000);
                    await wait(300);
                    const n0 = window.__toasts.length;
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(1500);
                    const r = (() => {{''' + H13B_STATE + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                # 처음 열기가 보기 받기에 앞질린 사이 사람이 세션을 골랐다가 다시 빼면(세션 고르기 칸을 비움), 처음 받기가 끝나도 저장해 둔 세션을 되살리지 않고
                # 세션 없이 두며 저장값(rv-prefs)의 세션도 비운다
                h_collect_errors()
                h13b['unpickFront'] = h13b_front()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-hold=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['unpickHeld'] = page_js(cdp, 'return Boolean(await until(() => window.__gate.length === 1, 8000));')
                h13b['unpickViewClicked'] = real_click(cdp, H13B_VIEW)
                h13b['unpicked'] = page_js(cdp, f'''
                    await until(() => $('screen').contentDocument?.body?.dataset.screen && $('view-internal').getAttribute('aria-pressed') === 'true', 8000);
                    await wait(300);
                    const ss = $('sel-session');
                    ss.value = {json.dumps(h13b_sid2)}; ss.dispatchEvent(new Event('change'));
                    await until(() => !$('session-status').hidden && $('sel-session').value === {json.dumps(h13b_sid2)}, 6000);
                    await wait(200);
                    ss.value = ''; ss.dispatchEvent(new Event('change'));
                    await until(() => $('session-status').hidden, 6000);
                    await wait(300);
                ''' + H13B_STATE)
                h13b['unpickReleased'] = page_js(cdp, 'window.__gate.splice(0).forEach((f) => f()); await wait(2000);' + H13B_STATE)
                # 앱 안: 작업본을 보는 중 앱이 v0.1 세션 둘을 잇달아 보내면, 앞 고르기가 시작해 아직 받는 중인 v0.1 원본을 뒤 고르기가 다시 받는다.
                # 앞 받기가 늦게 실패(503)해도 뒤 세션이 v0.1 에 진행 중으로 남고 실패를 알리지 않는다(다시 받지 않으면 작업본으로 되돌아가 세션이 읽기 전용으로 남는다)
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?embed=1&v=work')
                h13b['refetchReady'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && $('screen').contentDocument?.body?.dataset.screen, 8000); await wait(300);" + H13B_STATE)
                h13b['refetchHeld'] = page_js(cdp, f'''
                    window.__hold = 1; window.__failFor = '';
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    return Boolean(await until(() => window.__gate.length === 1, 6000));
                ''')
                h13b['refetchSecond'] = page_js(cdp, f'''
                    const before = $('screen').contentDocument;
                    const m0 = window.__modelReqs.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    await untilVersion('v0.1', before, 6000);
                    await wait(500);
                    const r = (() => {{''' + H13B_STATE + '''})();
                    r.newModelReqs = window.__modelReqs.slice(m0);
                    return r;
                ''')
                h13b['refetchReleased'] = page_js(cdp, '''
                    const n0 = window.__toasts.length;
                    window.__failFor = 'v0.1';
                    window.__gate.splice(0).forEach((f) => f());
                    await wait(1500);
                    window.__failFor = '';
                    const r = (() => {''' + H13B_STATE + '''})();
                    r.newToasts = window.__toasts.slice(n0);
                    return r;
                ''')
                # 앱 안: 앱이 코멘트 모드일 때 ready 뒤 주소의 세션을 고르지 못한 화면에 세션을 다시 보내고 곧바로 코멘트 모드를 보내면(앱이 ready 뒤에 맞추는 차례),
                # 모드 명령은 세션을 고른 뒤에 적용해 그 세션·코멘트 모드로 끝난다(세션이 없다는 안내를 띄우고 시연으로 바꾸지 않는다).
                # 이어서 다른 세션을 받는 사이 모드 명령이 둘 오면 나중 것만 적용한다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}&e2e-fail-session={urllib.parse.quote(h_sid)}')
                h13b['modeReady'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && window.__toasts.length > 0, 8000); await wait(400);" + H13B_STATE)
                H13B_SINCE = '''
                    r.newToasts = window.__toasts.slice(window.__n0);
                    r.newModes = window.__ipc.slice(window.__i0).filter((m) => m.type === 'mode').map((m) => m.mode);
                    return r;
                '''
                h13b['modeSent'] = page_js(cdp, f'''
                    window.__failSession = '';
                    window.__holdSession = {json.dumps(h_sid)};
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    await until(() => window.__sessGate.length === 1, 4000);
                    await wait(600);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE)
                h13b['modeReleased'] = page_js(cdp, '''
                    window.__sessGate.splice(0).forEach((f) => f());
                    await until(() => $('mode-comment').getAttribute('aria-pressed') === 'true', 4000);
                    await wait(600);
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_SINCE)
                h13b['modeLater'] = page_js(cdp, f'''
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'demo' }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    await until(() => window.__sessGate.length === 1, 4000);
                    await wait(300);
                    window.__sessGate.splice(0).forEach((f) => f());
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid2)}, 4000);
                    await wait(800);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE)
                # 앱 안: 세션을 받는 사이 모드 명령 뒤에 앱이 다른 세션을 보내면(앱은 나중에 고른 세션을 두고 모드를 정해 두었다) 모드 명령을 버리지 않고
                # 앱의 마지막 세션 고르기가 끝난 뒤 다시 판단한다. 나중 세션에서 코멘트를 달 수 있으면 적용하고(m1), 달 수 없으면(세션을 뺌 m2·세션을 받지 못함 m3·
                # 폐기한 세션 m4) 코멘트를 달 수 없다는 안내 없이 웹의 지금 모드를 앱에 알린다. m4 는 나중 고르기가 앞 고르기보다 늦게 끝나는 차례다.
                # 폐기한 셋째 세션을 하나 만든다(새 세션이 회의 세션이 되므로 회의 세션은 되돌린다)
                h13b_sid3 = expect('회귀 시험 v0.1 셋째 세션 열기(폐기할 세션)', 'admin', 'POST', '/p/notice-h/api/sessions', 201, {
                    'versionId': 'v0.1', 'title': '회귀 시험 폐기 세션', 'date': '2026-12-09', 'owner': '시험 관리자',
                })['id']
                try:
                    expect('회귀 시험 셋째 세션 폐기', 'admin', 'POST', f'/p/notice-h/api/sessions/{h13b_sid3}/discard', 200, {'reason': '모드 명령 회귀 시험'})
                finally:
                    if h13b_meeting_sid:
                        expect('회귀 시험 회의 세션 되돌리기(셋째 세션 뒤)', 'admin', 'POST', '/p/notice-h/api/meeting-session', 200, {'sessionId': h13b_meeting_sid})
                H13B_SINCE_TOLD = '''
                    r.newToasts = window.__toasts.slice(window.__n0);
                    r.newModes = window.__ipc.slice(window.__i0).filter((m) => m.type === 'mode').map((m) => m.mode);
                    r.newTold = window.__ipc.slice(window.__i0).filter((m) => m.type === 'toast').map((m) => m.text);
                    return r;
                '''
                h_collect_errors()
                h13b['mFront'] = h13b_front()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}')
                h13b['mReady'] = page_js(cdp, f"await until(() => window.__ipc.some((m) => m.type === 'ready') && $('sel-session').value === {json.dumps(h_sid)}, 8000); await wait(300);" + H13B_STATE)
                h13b['m1Sent'] = page_js(cdp, f'''
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    await until(() => window.__sessGate.length === 1, 4000);
                    await wait(600);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                h13b['m1Released'] = page_js(cdp, '''
                    window.__sessGate.splice(0).forEach((f) => f());
                    await until(() => $('mode-comment').getAttribute('aria-pressed') === 'true', 3000);
                    await wait(600);
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                h13b['m2'] = page_js(cdp, f'''
                    window.__feedev.cmd({{ type: 'mode', mode: 'demo' }});
                    await until(() => $('mode-demo').getAttribute('aria-pressed') === 'true', 3000);
                    await wait(200);
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    window.__feedev.cmd({{ type: 'session', id: null }});
                    await until(() => window.__sessGate.length === 1, 4000);
                    await wait(400);
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(1000);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                h13b['m3'] = page_js(cdp, f'''
                    window.__failSession = {json.dumps(h_sid)};
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    await until(() => window.__toasts.length > window.__n0, 4000);
                    await wait(800);
                    window.__failSession = '';
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                h13b['m4Sent'] = page_js(cdp, f'''
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 4000);
                    await wait(300);
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    window.__holdSession = {json.dumps(h13b_sid3)};
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid3)} }});
                    await until(() => window.__sessGate.length === 2, 4000);
                    await wait(300);
                    window.__sessGate.shift()();
                    await wait(800);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                h13b['m4Released'] = page_js(cdp, f'''
                    window.__sessGate.splice(0).forEach((f) => f());
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid3)}, 4000);
                    await wait(800);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                # 브라우저: 세션 고르기가 다시 받기보다 먼저 시작해 다시 받는 사이 끝난 때. 첫 세션에 코멘트를 쓰는 중 [피드백 세션]에서 둘째 세션을 고르고(요청을 붙잡음)
                # 아직 첫 세션의 코멘트 칸에서 [등록]을 누른 뒤(다시 받기의 세션 요청도 붙잡음) 고르기를 먼저 놓고 다시 받기를 놓는다. 다시 받기가 성공하든(pfOk)
                # 실패하든(pfFail) 고른 둘째 세션을 덮거나 옛 세션을 읽지 못했다고 알리지 않는다. rf 는 다시 받기가 먼저 시작하고 고르기가 끝나기 전에 실패하는 차례다
                H13B_RELOAD2_TEXT = '먼저 시작한 세션 고르기와 다시 받기가 겹치는 회귀 시험'
                H13B_COMPOSE = f'''
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    $('mode-comment').click();
                    const btn = (t) => [...$('composer').querySelectorAll('button')].find((b) => b.textContent === t);
                    await until(() => btn('전체 의견'), 4000);
                    btn('전체 의견').click();
                    const ta = await until(() => $('composer').querySelector('textarea'), 4000);
                    ta.value = {json.dumps(H13B_RELOAD2_TEXT)};
                    ta.dispatchEvent(new Event('input'));
                    {H13B_POLL_OFF}
                    window.__n0 = window.__toasts.length;
                '''
                H13B_PICK_SID2 = f"const ss = $('sel-session'); ss.value = {json.dumps(h13b_sid2)}; ss.dispatchEvent(new Event('change'));"
                H13B_SINCE_TOASTS = '''
                    r.newToasts = window.__toasts.slice(window.__n0);
                    return r;
                '''
                for h13b_case, h13b_fail in (('pfOk', ''), ('pfFail', h_sid)):
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                    h13b[h13b_case + 'Held'] = page_js(cdp, H13B_COMPOSE + f'''
                        window.__holdSession = {json.dumps(h13b_sid2)};
                        {H13B_PICK_SID2}
                        await until(() => window.__sessGate.length === 1, 4000);
                        window.__holdSession = {json.dumps(h_sid)};
                        btn('등록').click();
                        return Boolean(await until(() => window.__sessGate.length === 2, 6000));
                    ''')
                    h13b[h13b_case + 'Picked'] = page_js(cdp, f'''
                        window.__sessGate.shift()();
                        await until(() => JSON.parse(localStorage.getItem('rv-prefs') || 'null')?.sessionId === {json.dumps(h13b_sid2)}, 6000);
                        await wait(300);
                    ''' + H13B_STATE)
                    h13b[h13b_case + 'Released'] = page_js(cdp, f'''
                        window.__failSession = {json.dumps(h13b_fail)};
                        window.__sessGate.splice(0).forEach((f) => f());
                        await wait(1500);
                        window.__failSession = '';
                        const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOASTS)
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['rfHeld'] = page_js(cdp, H13B_COMPOSE + f'''
                    window.__holdSession = {json.dumps(h_sid)};
                    btn('등록').click();
                    await until(() => window.__sessGate.length === 1, 6000);
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    {H13B_PICK_SID2}
                    return Boolean(await until(() => window.__sessGate.length === 2, 4000));
                ''')
                h13b['rfReloadFailed'] = page_js(cdp, f'''
                    window.__failSession = {json.dumps(h_sid)};
                    window.__sessGate.shift()();
                    await wait(1000);
                    window.__failSession = '';
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOASTS)
                h13b['rfReleased'] = page_js(cdp, f'''
                    window.__sessGate.splice(0).forEach((f) => f());
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid2)}, 6000);
                    await wait(800);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOASTS)
                h13b_posted2 = [cm for cm in ((c.call('admin', 'GET', f'/p/notice-h/api/sessions/{h_sid}')[1] or {}).get('comments') or []) if cm.get('text') == H13B_RELOAD2_TEXT]
                h13b['reload2Posted'] = len(h13b_posted2)
                # 이 장면이 단 코멘트는 지워 둔다(뒤 장면이 보는 세션 내용이 달라지지 않게)
                h13b['reload2Cleaned'] = all(c.call('admin', 'DELETE', f"/p/notice-h/api/sessions/{h_sid}/comments/{cm['id']}")[0] == 200 for cm in h13b_posted2)
                # 브라우저: 세션을 받는 사이 백엔드 인스펙터의 [작업본 편집](작업본 열기)을 누르면 사람이 버전을 고른 것으로 세어, 세션 요청이 늦게 끝나도
                # 세션 고르기가 그 세션의 버전(v0.1)으로 되돌리지 않고 작업본에 남으며 세션은 읽기 전용이다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(None)}')
                h13b['workReady'] = page_js(cdp, '''
                    if ($('view-internal').getAttribute('aria-pressed') !== 'true') { $('view-internal').click(); await wait(700); }
                    if ($('mode-backend').getAttribute('aria-pressed') !== 'true') $('mode-backend').click();
                    return Boolean(await until(() => insp().querySelector('[data-fk="head-work"]'), 10000));
                ''')
                h13b['workHeld'] = page_js(cdp, f'''
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    {H13B_PICK_SID2}
                    return Boolean(await until(() => window.__sessGate.length === 1, 4000));
                ''')
                h13b['workOpened'] = page_js(cdp, '''
                    const before = $('screen').contentDocument;
                    insp().querySelector('[data-fk="head-work"]').click();
                    await untilVersion('work', before);
                    await wait(300);
                ''' + H13B_STATE)
                h13b['workReleased'] = page_js(cdp, '''
                    const m0 = window.__modelReqs.length;
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(2000);
                    const r = (() => {''' + H13B_STATE + '''})();
                    r.newModelReqs = window.__modelReqs.slice(m0);
                    return r;
                ''')
                # 브라우저: 세션의 버전으로 옮기는 사이 위의 [버전]에서 다른 버전을 고른 때(보던 v0.2 · 세션의 v0.1 · 고른 v0.3 이 모두 다름). 고정 버전 셋이 있는
                # 프로젝트를 따로 만들어, v0.2 에서 읽기 전용으로 보던 v0.1 세션의 [v0.1 버전으로 돌아가 코멘트 달기]를 누르고 v0.1 원본을 받는 사이 v0.3 을 고른다.
                # 세션 고르기는 고른 버전의 받기가 끝난 뒤의 버전으로 코멘트 칸·저장값을 정한다. B1: v0.3 원본이 실패(503)해 v0.2 로 되돌아가면 v0.2 다
                # (받는 동안에도 받는 중인 v0.3 을 저장하지 않는다). B2: v0.3 을 받으면 v0.3 이다
                hv_dir = os.path.join(WORK, 'notice-hv-design')
                os.makedirs(hv_dir, exist_ok=True)
                expect('버전 셋 회귀 시험 프로젝트 생성(고정 버전 셋)', 'admin', 'POST', '/api/projects', 201, {
                    'slug': 'notice-hv', 'name': '버전 셋 회귀 시험', 'rootPath': hv_dir, 'description': '고정 버전 셋을 오가는 세션 고르기 회귀 시험',
                })
                expect('버전 셋 회귀 시험 프로젝트에 템플릿 놓기', 'admin', 'POST', '/api/projects/notice-hv/design/init', 201, {})
                expect('버전 셋 회귀 시험 v0.1 발행', 'admin', 'POST', '/api/projects/notice-hv/design/versions', 201, {'id': 'v0.1', 'title': '버전 셋 시험 기준'})
                hv_model_path = os.path.join(hv_dir, 'design', 'model.json')
                hv_model = json.loads(read_text(hv_model_path))
                hv_model['interfaces'].append(H_SUB_IF)
                for hv_act in hv_model['actions']:
                    if hv_act['id'] == 'ACT-EX-02':
                        hv_act['interface'] = 'IF-EX-02'
                write_text(hv_model_path, json.dumps(hv_model, ensure_ascii=False, indent=2) + '\n')
                expect('버전 셋 회귀 시험 v0.2 발행(알림 구독 목록을 더함)', 'admin', 'POST', '/api/projects/notice-hv/design/versions', 201, {'id': 'v0.2', 'title': '버전 셋 시험 둘째'})
                for hv_if in hv_model['interfaces']:
                    if hv_if['id'] == 'IF-EX-02':
                        hv_if['name'] = '알림 구독자 목록'
                write_text(hv_model_path, json.dumps(hv_model, ensure_ascii=False, indent=2) + '\n')
                expect('버전 셋 회귀 시험 v0.3 발행(구독 목록 이름을 바꿈)', 'admin', 'POST', '/api/projects/notice-hv/design/versions', 201, {'id': 'v0.3', 'title': '버전 셋 시험 셋째'})
                hv_sid = expect('버전 셋 회귀 시험 v0.1 세션 열기', 'admin', 'POST', '/p/notice-hv/api/sessions', 201, {
                    'versionId': 'v0.1', 'title': '버전 셋 시험 세션', 'date': '2026-12-10', 'owner': '시험 관리자',
                })['id']
                for h13b_case, h13b_fail in (('B1', 'v0.3'), ('B2', '')):
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-hv/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(hv_sid)}')
                    h13b[h13b_case + 'opened'] = page_js(cdp, f'''
                        await until(() => $('sel-session').value === {json.dumps(hv_sid)}, 8000);
                        {H13B_POLL_OFF}
                        await selectVersion('v0.2');
                        await until(() => $('composer').querySelector('[data-fk="session-back"]'), 4000);
                        await wait(300);
                    ''' + H13B_STATE)
                    h13b[h13b_case + 'backHeld'] = page_js(cdp, f'''
                        window.__hold = 2; window.__failFor = {json.dumps(h13b_fail)};
                        $('composer').querySelector('[data-fk="session-back"]').click();
                        return Boolean(await until(() => window.__gate.length === 1, 6000));
                    ''')
                    h13b[h13b_case + 'verHeld'] = page_js(cdp, '''
                        const sv = $('sel-version'); sv.value = 'v0.3'; sv.dispatchEvent(new Event('change'));
                        return Boolean(await until(() => window.__gate.length === 2, 4000));
                    ''')
                    h13b[h13b_case + 'firstReleased'] = page_js(cdp, 'window.__gate.shift()(); await wait(1000);' + H13B_STATE)
                    h13b[h13b_case + 'verReleased'] = page_js(cdp, "window.__gate.splice(0).forEach((f) => f()); await wait(1500); window.__failFor = '';" + H13B_STATE)
                # 브라우저: 코멘트를 등록·삭제한 뒤 첫 세션을 다시 받는 사이(요청을 붙잡음) [피드백 세션]에서 고른 둘째 세션을 받지 못하면(503),
                # 세션 칸·코멘트 칸을 지금 세션(첫 세션)으로 맞추고, 다시 받기를 놓으면 받은 첫 세션을 반영해 등록한 코멘트가 보이거나 지운 코멘트가 빠진다
                H13B_W1_TEXT = '다시 받는 사이 고른 세션을 받지 못하는 회귀 시험'
                H13B_W1D_TEXT = '지운 뒤 다시 받는 사이 고른 세션을 받지 못하는 회귀 시험'
                H13B_LIST = '''
                    r.listTexts = [...$('comment-list').querySelectorAll('article .text')].map((e) => e.textContent);
                    r.selected = $('comment-list').querySelector('article.is-selected')?.dataset.target || '';
                    r.textarea = Boolean($('composer').querySelector('textarea'));
                    r.pill = $('session-status').hidden ? '' : $('session-status').textContent;
                    r.newToasts = window.__toasts.slice(window.__n0);
                    return r;
                '''
                H13B_W1_FAIL = f'''
                    window.__failSession = {json.dumps(h13b_sid2)};
                    {H13B_PICK_SID2}
                    await until(() => window.__toasts.length > window.__n0, 4000);
                    await wait(400);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_LIST
                H13B_W1_RELEASE = '''
                    window.__failSession = '';
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(1500);
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_LIST
                h13b['w1Front'] = h13b_front()
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['w1Held'] = page_js(cdp, f'''
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    $('mode-comment').click();
                    // 화면에 묶이지 않은 의견은 '전체' 범위에서 보인다
                    document.querySelector('[data-scope="all"]').click();
                    const btn = (t) => [...$('composer').querySelectorAll('button')].find((b) => b.textContent === t);
                    const general = await until(() => btn('전체 의견'), 4000);
                    if (!general) return false;
                    general.click();
                    const ta = await until(() => $('composer').querySelector('textarea'), 4000);
                    if (!ta) return false;
                    ta.value = {json.dumps(H13B_W1_TEXT)};
                    ta.dispatchEvent(new Event('input'));
                    {H13B_POLL_OFF}
                    window.__n0 = window.__toasts.length;
                    window.__holdSession = {json.dumps(h_sid)};
                    btn('등록').click();
                    return Boolean(await until(() => window.__sessGate.length === 1, 6000));
                ''')
                h13b['w1Failed'] = page_js(cdp, H13B_W1_FAIL)
                h13b['w1Released'] = page_js(cdp, H13B_W1_RELEASE)
                h13b_w1_posted = [cm for cm in ((c.call('admin', 'GET', f'/p/notice-h/api/sessions/{h_sid}')[1] or {}).get('comments') or []) if cm.get('text') == H13B_W1_TEXT]
                h13b['w1Posted'] = len(h13b_w1_posted)
                # 이 장면이 단 코멘트는 지워 둔다(뒤 장면이 보는 세션 내용이 달라지지 않게)
                h13b['w1Cleaned'] = all(c.call('admin', 'DELETE', f"/p/notice-h/api/sessions/{h_sid}/comments/{cm['id']}")[0] == 200 for cm in h13b_w1_posted)
                expect('회귀 시험 첫 세션에 지울 코멘트 등록', 'admin', 'POST', f'/p/notice-h/api/sessions/{h_sid}/comments', 201, {
                    'target': {'type': 'general', 'id': 'GENERAL', 'label': '화면에 속하지 않는 의견', 'screen': '', 'state': ''},
                    'kind': '의견', 'speaker': '우리', 'internal': False, 'text': H13B_W1D_TEXT,
                })
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['w1dHeld'] = page_js(cdp, f'''
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    // 화면에 묶이지 않은 의견은 '전체' 범위에서 보인다
                    document.querySelector('[data-scope="all"]').click();
                    const card = await until(() => [...$('comment-list').querySelectorAll('article')].find((a) => a.querySelector('.text')?.textContent === {json.dumps(H13B_W1D_TEXT)}), 8000);
                    const del = card && [...card.querySelectorAll('button')].find((b) => b.textContent === '삭제');
                    if (!del) return false;
                    {H13B_POLL_OFF}
                    window.__n0 = window.__toasts.length;
                    del.click();
                    await until(() => $('dlg-confirm').open, 3000);
                    window.__holdSession = {json.dumps(h_sid)};
                    $('cf-ok').click();
                    return Boolean(await until(() => window.__sessGate.length === 1, 6000));
                ''')
                h13b['w1dFailed'] = page_js(cdp, H13B_W1_FAIL)
                h13b['w1dReleased'] = page_js(cdp, H13B_W1_RELEASE)
                h13b['w1dLeft'] = len([cm for cm in ((c.call('admin', 'GET', f'/p/notice-h/api/sessions/{h_sid}')[1] or {}).get('comments') or []) if cm.get('text') == H13B_W1D_TEXT])
                # 브라우저(구성원): 회의 세션(첫 세션)에 코멘트를 등록한 뒤 다시 받는 사이(요청을 붙잡음) 담당자가 회의 세션을 둘째 세션으로 바꾸고, 받아 오기가 그 세션을
                # 따라가다 받지 못하면(503) 세션 칸·코멘트 칸을 지금 세션(첫 세션)으로 맞춘다. 받아 오기가 이어 받는 첫 세션 요청도 붙잡아 다시 받기만 목록을 맞추게 하고,
                # 놓으면 등록한 코멘트가 강조된 채 곧바로 보인다. 받아 오기는 시험이 한 차례 돌린다(e2e-manual-poll). 회의 세션은 이 장면 끝에 되돌린다
                H13B_W1P_TEXT = '다시 받는 사이 회의 세션 따라가기가 실패하는 회귀 시험'
                try:
                    expect('회귀 시험 회의 세션을 첫 세션으로(따라가기 장면)', 'admin', 'POST', '/p/notice-h/api/meeting-session', 200, {'sessionId': h_sid})
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-h/?e2e-member=1&e2e-manual-poll=1&e2e-prefs={h13b_prefs(None)}')
                    h13b['w1pHeld'] = page_js(cdp, f'''
                        await until(() => $('sel-session').value === {json.dumps(h_sid)} && $('screen').contentDocument?.body?.dataset.screen, 8000);
                        $('mode-comment').click();
                        document.querySelector('[data-scope="all"]').click();
                        const btn = (t) => [...$('composer').querySelectorAll('button')].find((b) => b.textContent === t);
                        const general = await until(() => btn('전체 의견'), 4000);
                        if (!general) return false;
                        general.click();
                        const ta = await until(() => $('composer').querySelector('textarea'), 4000);
                        if (!ta) return false;
                        ta.value = {json.dumps(H13B_W1P_TEXT)};
                        ta.dispatchEvent(new Event('input'));
                        window.__n0 = window.__toasts.length;
                        window.__holdSession = {json.dumps(h_sid)};
                        btn('등록').click();
                        const held = Boolean(await until(() => window.__sessGate.length === 1, 6000));
                        return held && typeof window.__poll === 'function' && $('viewer').hidden === false;
                    ''')
                    expect('회귀 시험 회의 세션을 둘째 세션으로(받아 오기가 따라감)', 'admin', 'POST', '/p/notice-h/api/meeting-session', 200, {'sessionId': h13b_sid2})
                    h13b['w1pFollowFailed'] = page_js(cdp, f'''
                        window.__failSession = {json.dumps(h13b_sid2)};
                        window.__holdSession = {json.dumps(h_sid)};
                        window.__poll();
                        await until(() => window.__sessGate.length === 2, 6000);
                        await wait(400);
                        const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_LIST)
                    h13b['w1pReleased'] = page_js(cdp, H13B_W1_RELEASE)
                finally:
                    if h13b_meeting_sid:
                        expect('회귀 시험 회의 세션 되돌리기(따라가기 장면 뒤)', 'admin', 'POST', '/p/notice-h/api/meeting-session', 200, {'sessionId': h13b_meeting_sid})
                h13b_w1p_posted = [cm for cm in ((c.call('admin', 'GET', f'/p/notice-h/api/sessions/{h_sid}')[1] or {}).get('comments') or []) if cm.get('text') == H13B_W1P_TEXT]
                h13b['w1pPosted'] = len(h13b_w1p_posted)
                # 이 장면이 단 코멘트는 지워 둔다(뒤 장면이 보는 세션 내용이 달라지지 않게)
                h13b['w1pCleaned'] = all(c.call('admin', 'DELETE', f"/p/notice-h/api/sessions/{h_sid}/comments/{cm['id']}")[0] == 200 for cm in h13b_w1p_posted)
                # 브라우저: [피드백 세션]에서 둘째 세션을 고르고(요청을 붙잡음) 이어 폐기 세션을 고르다 받지 못하면(503), 세션 칸·저장값을 지금 세션(첫 세션)으로 맞추고
                # 늦게 끝난 둘째 세션 요청은 버린다(앞질린 고르기를 되살리지 않는다)
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13b['w2Held'] = page_js(cdp, f'''
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    {H13B_POLL_OFF}
                    window.__n0 = window.__toasts.length;
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    {H13B_PICK_SID2}
                    return Boolean(await until(() => window.__sessGate.length === 1, 4000));
                ''')
                h13b['w2Failed'] = page_js(cdp, f'''
                    window.__failSession = {json.dumps(h13b_sid3)};
                    const ss = $('sel-session'); ss.value = {json.dumps(h13b_sid3)}; ss.dispatchEvent(new Event('change'));
                    await until(() => window.__toasts.length > window.__n0, 4000);
                    await wait(400);
                    const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_LIST)
                h13b['w2Released'] = page_js(cdp, '''
                    window.__sessGate.splice(0).forEach((f) => f());
                    await wait(1500);
                    window.__failSession = '';
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_LIST)
                # 브라우저: v0.2 에서 읽기 전용으로 보던 v0.1 세션의 [v0.1 버전으로 돌아가 코멘트 달기]로 v0.1 원본을 받는 사이(붙잡음) 세션을 빼면,
                # 이미 시작한 받기는 이어 간다. W3fail: 그 받기가 실패(503)하면 v0.2 로 되돌아가 세션 없이 두고 까닭을 알린다. W3ok: 받으면 v0.1 로 옮긴다
                for h13b_case, h13b_fail in (('W3fail', 'v0.1'), ('W3ok', '')):
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-hv/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(hv_sid)}')
                    h13b[h13b_case + 'opened'] = page_js(cdp, f'''
                        await until(() => $('sel-session').value === {json.dumps(hv_sid)}, 8000);
                        {H13B_POLL_OFF}
                        await selectVersion('v0.2');
                        await until(() => $('composer').querySelector('[data-fk="session-back"]'), 4000);
                        await wait(300);
                    ''' + H13B_STATE)
                    h13b[h13b_case + 'backHeld'] = page_js(cdp, f'''
                        const back = $('composer').querySelector('[data-fk="session-back"]');
                        if (!back) return false;
                        window.__hold = 1; window.__failFor = {json.dumps(h13b_fail)};
                        back.click();
                        return Boolean(await until(() => window.__gate.length === 1, 6000));
                    ''')
                    h13b[h13b_case + 'unpicked'] = page_js(cdp, '''
                        window.__n0 = window.__toasts.length;
                        const ss = $('sel-session'); ss.value = ''; ss.dispatchEvent(new Event('change'));
                        await until(() => $('session-status').hidden, 4000);
                        await wait(300);
                        const r = (() => {''' + H13B_STATE + '''})();
                        r.newToasts = window.__toasts.slice(window.__n0);
                        return r;
                    ''')
                    h13b[h13b_case + 'released'] = page_js(cdp, '''
                        window.__gate.splice(0).forEach((f) => f());
                        await wait(1500);
                        window.__failFor = '';
                        const r = (() => {''' + H13B_STATE + '''})();
                        r.newToasts = window.__toasts.slice(window.__n0);
                        return r;
                    ''')
                # 앱 안: 작업본을 보는 중 앱의 세션 명령이 그 세션의 버전(v0.1)으로 옮기는 사이(원본 요청을 붙잡음) 앱이 세션을 빼고 v0.1 원본이 실패(503)하면,
                # 작업본에 남아 세션 없이 두고 받지 못한 까닭을 알리며 앱에도 알린다
                h_collect_errors()
                open_as(cdp, 'admin', '/p/notice-h/?embed=1&v=work')
                h13b['w3eReady'] = page_js(cdp, "await until(() => window.__ipc.some((m) => m.type === 'ready') && $('screen').contentDocument?.body?.dataset.screen, 8000); await wait(300);" + H13B_STATE)
                h13b['w3eHeld'] = page_js(cdp, f'''
                    {H13B_POLL_OFF}
                    window.__hold = 1; window.__failFor = 'v0.1';
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    return Boolean(await until(() => window.__gate.length === 1, 6000));
                ''')
                h13b['w3eReleased'] = page_js(cdp, '''
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({ type: 'session', id: null });
                    await until(() => $('session-status').hidden, 4000);
                    await wait(300);
                    window.__gate.splice(0).forEach((f) => f());
                    await wait(1500);
                    window.__failFor = '';
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                # 앱 안: 앱이 첫 세션을 넘겨 연 화면(s)이 처음 열기에 실패한 뒤, 받아 오기의 다시 열기(원본 요청을 붙잡음)와 [다시 시도](검토 기록 요청을 붙잡음)가 겹친다.
                # 앱은 ready 전에 세션을 바꿨다(D2a·D2b: 둘째 세션, D2c: 세션 없음). 원본을 놓으면 첫 ready 에 앱이 그 세션을 다시 보내고, 그 뒤 [다시 시도]의 열기가
                # 둘째 ready 를 보낸다. D2a 는 앱 명령이 둘째 열기를 시작하기 전에 닿고, D2b 는 둘째 열기를 시작한 뒤(그 원본 요청을 붙잡은 사이) 닿는다
                h13b['d2Front'] = h13b_front()
                for h13b_case, h13b_now, h13b_late in (('D2a', h13b_sid2, False), ('D2b', h13b_sid2, True), ('D2c', '', False)):
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}&e2e-fail=v0.1&e2e-manual-poll=1&e2e-app={urllib.parse.quote(h13b_now)}')
                    h13b[h13b_case + 'failed'] = page_js(cdp, '''await until(() => document.querySelector('[data-fk="empty-retry"]'), 8000); await wait(300);''' + H13B_STATE)
                    h13b[h13b_case + 'held'] = page_js(cdp, '''
                        window.__failFor = ''; window.__hold = 1;
                        window.__poll();
                        const model = await until(() => window.__gate.length === 1, 6000);
                        const retry = document.querySelector('[data-fk="empty-retry"]');
                        if (!retry) return false;
                        window.__holdState = true;
                        retry.click();
                        const state = await until(() => window.__stateGate.length === 1, 6000);
                        return Boolean(model && state);
                    ''')
                    h13b[h13b_case + 'first'] = page_js(cdp, f'''
                        window.__appHold = {json.dumps(h13b_late)};
                        window.__gate.splice(0).forEach((f) => f());
                        await until(() => window.__ipc.some((m) => m.type === 'ready'), 6000);
                        if (!window.__appHold) await until(() => $('sel-session').value === {json.dumps(h13b_now)}, 6000);
                        await wait(300);
                        const r = (() => {{''' + H13B_STATE + '''})();
                        r.appQueued = window.__appGate.length;
                        return r;
                    ''')
                    h13b[h13b_case + 'second'] = page_js(cdp, f'''
                        const late = {json.dumps(h13b_late)};
                        let secondHeld = null;
                        if (late) window.__hold = 1;
                        window.__stateGate.splice(0).forEach((f) => f());
                        if (late) {{
                          secondHeld = Boolean(await until(() => window.__gate.length === 1, 6000));
                          window.__appGate.splice(0).forEach((f) => f());
                          await until(() => $('sel-session').value === {json.dumps(h13b_now)}, 6000);
                          await wait(300);
                          window.__gate.splice(0).forEach((f) => f());
                        }}
                        await until(() => window.__ipc.filter((m) => m.type === 'ready').length === 2, 6000);
                        await wait(1000);
                        const r = (() => {{''' + H13B_STATE + '''})();
                        r.secondHeld = secondHeld;
                        r.appDecisions = window.__appDecisions.slice();
                        return r;
                    ''')
                # 브라우저: 진행 중인 첫 세션(v0.1)의 코멘트 모드에서 위의 [버전]으로 고른 작업본을 받는 사이(원본 요청을 붙잡음) [피드백 세션]의 둘째 세션 고르기가
                # 실패(503)하면 세션 칸은 곧바로 지금 세션(첫 세션)으로 맞추고, 모드·코멘트 칸은 받는 중인 작업본이 아니라 그 받기가 끝난 뒤의 버전으로 맞춘다.
                # V1: [버전]을 먼저 고르고 둘째 세션을 고름. V2: 둘째 세션 요청을 붙잡은 채 [버전]을 고른 뒤 그 요청이 실패함. 둘 다 작업본 받기도 실패해 v0.1 로 되돌아간다.
                # V3: V1 과 같은 차례에서 작업본을 받으면 작업본에 남고 첫 세션은 읽기 전용이다
                h13b['vFront'] = h13b_front()
                for h13b_case, h13b_fail, h13b_sess_first in (('V1', 'work', False), ('V2', 'work', True), ('V3', '', False)):
                    h_collect_errors()
                    open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-prefs={h13b_prefs(h_sid)}')
                    h13b[h13b_case + 'opened'] = page_js(cdp, f'''
                        await until(() => $('sel-session').value === {json.dumps(h_sid)} && $('screen').contentDocument?.body?.dataset.screen, 8000);
                        {H13B_POLL_OFF}
                        $('mode-comment').click();
                        await wait(300);
                        window.__n0 = window.__toasts.length;
                    ''' + H13B_STATE)
                    h13b[h13b_case + 'held'] = page_js(cdp, f'''
                        const sessFirst = {json.dumps(h13b_sess_first)};
                        let sessHeld = null;
                        if (sessFirst) {{
                          window.__holdSession = {json.dumps(h13b_sid2)};
                          {H13B_PICK_SID2}
                          sessHeld = Boolean(await until(() => window.__sessGate.length === 1, 4000));
                        }}
                        window.__hold = 1; window.__failFor = {json.dumps(h13b_fail)};
                        const sv = $('sel-version'); sv.value = 'work'; sv.dispatchEvent(new Event('change'));
                        const modelHeld = Boolean(await until(() => window.__gate.length === 1, 6000));
                        window.__failSession = {json.dumps(h13b_sid2)};
                        if (sessFirst) window.__sessGate.splice(0).forEach((f) => f());
                        else {{ {H13B_PICK_SID2} }}
                        return {{ sessHeld, modelHeld }};
                    ''')
                    h13b[h13b_case + 'failed'] = page_js(cdp, f'''
                        await until(() => $('sel-session').value === {json.dumps(h_sid)}, 4000);
                        await wait(600);
                        window.__failSession = '';
                        const r = (() => {{''' + H13B_STATE + '''})();''' + H13B_SINCE_TOASTS)
                    h13b[h13b_case + 'released'] = page_js(cdp, '''
                        window.__gate.splice(0).forEach((f) => f());
                        await wait(1500);
                        window.__failFor = '';
                        const r = (() => {''' + H13B_STATE + '''})();''' + H13B_SINCE_TOASTS)
                # 앱 안: 앱이 코멘트 모드로 둔 진행 중 첫 세션(v0.1)에서 앱의 버전 명령(작업본)이 원본을 받는 사이(붙잡음) 앱의 세션 명령(둘째 세션)이 실패(503)하고
                # 작업본 받기도 실패해 v0.1 로 되돌아가면, 받는 중인 작업본으로 시연 모드를 정해 앱에 알리지 않고 코멘트 모드로 남으며 두 실패를 앱에 알린다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}')
                h13b['VeReady'] = page_js(cdp, f'''
                    await until(() => window.__ipc.some((m) => m.type === 'ready') && $('sel-session').value === {json.dumps(h_sid)} && $('screen').contentDocument?.body?.dataset.screen, 8000);
                    {H13B_POLL_OFF}
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    await until(() => $('mode-comment').getAttribute('aria-pressed') === 'true', 4000);
                    await wait(300);
                ''' + H13B_STATE)
                h13b['VeHeld'] = page_js(cdp, f'''
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__hold = 1; window.__failFor = 'work';
                    window.__feedev.cmd({{ type: 'version', id: 'work' }});
                    const modelHeld = Boolean(await until(() => window.__gate.length === 1, 6000));
                    window.__failSession = {json.dumps(h13b_sid2)};
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    await wait(800);
                    window.__failSession = '';
                    const r = (() => {{''' + H13B_STATE + '''})();
                    r.modelHeld = modelHeld;''' + H13B_SINCE_TOLD)
                h13b['VeReleased'] = page_js(cdp, '''
                    window.__gate.splice(0).forEach((f) => f());
                    await wait(1500);
                    window.__failFor = '';
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                # V4(앱 안): Ve 와 같은 차례에서 세션 명령이 실패해 작업본 받기가 끝나기를 기다리는 사이 앱이 둘째 세션을 다시 보내 받으면, 다시 고른 세션(v0.1)과
                # 코멘트 모드가 곧바로 반영되고, 앞질린 먼저 고르기는 작업본 받기가 끝난 뒤에도 화면·모드를 바꾸거나 실패를 알리지 않는다(알림은 다시 보낸 뒤부터 셈).
                # 브라우저의 [피드백 세션]은 받는 중인 작업본의 세션만 보여 이 차례를 만들 수 없다
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&v=v0.1&s={urllib.parse.quote(h_sid)}')
                h13b['V4ready'] = page_js(cdp, f'''
                    await until(() => window.__ipc.some((m) => m.type === 'ready') && $('sel-session').value === {json.dumps(h_sid)} && $('screen').contentDocument?.body?.dataset.screen, 8000);
                    {H13B_POLL_OFF}
                    window.__feedev.cmd({{ type: 'mode', mode: 'comment' }});
                    await until(() => $('mode-comment').getAttribute('aria-pressed') === 'true', 4000);
                    await wait(300);
                ''' + H13B_STATE)
                h13b['V4repicked'] = page_js(cdp, f'''
                    window.__hold = 1; window.__failFor = 'work';
                    window.__feedev.cmd({{ type: 'version', id: 'work' }});
                    const modelHeld = Boolean(await until(() => window.__gate.length === 1, 6000));
                    window.__failSession = {json.dumps(h13b_sid2)};
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    await wait(600);
                    window.__failSession = '';
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__feedev.cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid2)} && $('sel-version').value === 'v0.1', 6000);
                    await wait(600);
                    const r = (() => {{''' + H13B_STATE + '''})();
                    r.modelHeld = modelHeld;''' + H13B_SINCE_TOLD)
                h13b['V4released'] = page_js(cdp, '''
                    window.__gate.splice(0).forEach((f) => f());
                    await wait(1500);
                    window.__failFor = '';
                    const r = (() => {''' + H13B_STATE + '''})();''' + H13B_SINCE_TOLD)
                h_collect_errors()
            finally:
                cdp.send('Page.removeScriptToEvaluateOnNewDocument', {'identifier': h13b_script})
                # 이 장면이 바꾼 브라우저 저장값(rv-prefs)을 되돌린다(뒤 시험이 여는 버전·세션이 달라지지 않게)
                page_js(cdp, f"const v = {json.dumps(h13b_prefs_before)}; if (v === null) localStorage.removeItem('rv-prefs'); else localStorage.setItem('rv-prefs', v); return true;")
            h13b_no_fail = lambda st: not any('열지 못했습니다' in t or '읽지 못했습니다' in t for t in st['toasts'])
            check("브라우저에서 처음 열기의 원본 받기가 끝나기 전에 [내부용]을 실제 마우스로 눌러 보기 받기가 같은 버전을 먼저 그려도 그사이 저장값(rv-prefs)의 세션을 지우지 않고, "
                  "처음 받기가 끝나면 저장해 둔 세션을 골라 저장값에 남기며 고른 내부용 보기를 그대로 둠",
                  h13b['held'] is True and h13b['viewClicked'] is True
                  and h13b['viewDrawn']['held'] == 1 and h13b['viewDrawn']['screen'] != '' and (h13b['viewDrawn']['prefs'] or {}).get('sessionId') == h_sid
                  and h13b['released']['session'] == h_sid and h13b['released']['version'] == 'v0.1' and h13b['released']['internal'] is True
                  and h13b['released']['held'] == 0 and (h13b['released']['prefs'] or {}).get('sessionId') == h_sid and (h13b['released']['prefs'] or {}).get('versionId') == 'v0.1'
                  and h13b['released']['modelReqs'][:2] == ['v0.1:external', 'v0.1:internal'] and h13b_no_fail(h13b['released']),
                  {'viewDrawn': h13b['viewDrawn'], 'released': h13b['released']})
            check('그 뒤 저장값을 넣지 않고 다시 열어도 저장해 둔 세션을 고름',
                  h13b['reopened']['session'] == h_sid and h13b['reopened']['version'] == 'v0.1' and (h13b['reopened']['prefs'] or {}).get('sessionId') == h_sid,
                  h13b['reopened'])
            check('처음 받기가 먼저 끝나 버려지고 보기 받기가 아직 받는 중이어도, 보기 받기가 같은 버전을 그린 뒤 저장해 둔 세션을 골라 저장값에 남김',
                  h13b['held2'] is True and h13b['view2Clicked'] is True and h13b['firstReleased']['held'] == 1 and h13b['firstReleased']['screen'] == ''
                  and h13b['view2Released']['session'] == h_sid and h13b['view2Released']['version'] == 'v0.1' and h13b['view2Released']['internal'] is True
                  and h13b['view2Released']['held'] == 0 and (h13b['view2Released']['prefs'] or {}).get('sessionId') == h_sid and h13b_no_fail(h13b['view2Released']),
                  {'firstReleased': h13b['firstReleased'], 'view2Released': h13b['view2Released']})
            check('회의 세션이 있으면 보기 받기에 앞질린 처음 열기도 회의 세션을 고름(구성원 화면과 같은 줄)',
                  h13b_meeting_sid is not None and h13b['held3'] is True and h13b['view3Clicked'] is True
                  and h13b['meeting']['session'] == h13b_meeting_sid and h13b['meeting']['internal'] is True and h13b['meeting']['held'] == 0 and h13b_no_fail(h13b['meeting']),
                  {'meetingSession': h13b_meeting_sid, 'meeting': h13b['meeting']})
            check("버전을 열지 못한 뒤 받아 오기의 처음 열기가 원본 받기를 기다리는 사이 위의 [버전]에서 작업본을 열면, 그 받기가 끝나도 고른 작업본을 그대로 두고 회의 세션의 버전으로 옮기지 않으며 '다시 열었습니다'를 알리지 않음",
                  h13b['otherFailed']['version'] == '' and any('설계 버전을 열지 못했습니다' in t for t in h13b['otherFailed']['toasts'])
                  and h13b['otherHeld'] is True and h13b['otherPicked']['version'] == 'work' and h13b['otherPicked']['screen'] != ''
                  and h13b['otherReleased']['version'] == 'work' and h13b['otherReleased']['session'] == '' and h13b['otherReleased']['held'] == 0
                  and h13b['otherReleased']['modelReqs'][-1] == 'work:external' and h13b['otherReleased']['modelReqs'].count('work:external') == 1
                  and not any('다시 열었습니다' in t for t in h13b['otherReleased']['toasts']),
                  {'otherFailed': h13b['otherFailed'], 'otherPicked': h13b['otherPicked'], 'otherReleased': h13b['otherReleased']})
            check('앞지른 보기 받기가 그린 화면에서 사람이 세션을 고른 뒤 처음 받기가 끝나도, 처음 열기가 회의 세션으로 바꾸지 않고 고른 세션과 저장값을 그대로 둠',
                  h13b['pickMeeting'] not in (None, h_sid) and h13b['held4'] is True and h13b['view4Clicked'] is True and h13b['picked']['session'] == h_sid
                  and h13b['pickReleased']['session'] == h_sid and h13b['pickReleased']['version'] == 'v0.1' and h13b['pickReleased']['internal'] is True
                  and h13b['pickReleased']['held'] == 0 and (h13b['pickReleased']['prefs'] or {}).get('sessionId') == h_sid and h13b_no_fail(h13b['pickReleased']),
                  {'meetingSession': h13b['pickMeeting'], 'picked': h13b['picked'], 'pickReleased': h13b['pickReleased']})
            check("앱 안(끼워 넣기)에서 주소의 세션이 다른 버전(v0.1)의 세션이라 그 버전 원본을 받지 못해 세션을 고르지 못해도, 연 작업본으로 앱에 ready(볼 버전 있음)를 보내고 까닭을 알리며, "
                  "그 뒤 앱의 버전 명령(v0.1)이 이 화면에 닿아 v0.1 을 엶",
                  h13b['embed']['ready'] == [False] and h13b['embed']['version'] == 'work' and h13b['embed']['screen'] != ''
                  and '설계 원본을 잠시 읽지 못했습니다' in h13b['embed']['toasts'] and not any('열지 못했습니다' in t for t in h13b['embed']['toasts'])
                  and h13b['embedCmd']['version'] == 'v0.1' and h13b['embedCmd']['screen'] != '' and h13b['embedCmd']['ready'] == [False],
                  {'embed': h13b['embed'], 'embedCmd': h13b['embedCmd']})
            check("처음 열기가 저장해 둔 첫 세션을 받는 사이 [피드백 세션]에서 실제 마우스·키로 둘째 세션을 고르면, 처음 열기의 요청이 늦게 끝나도 둘째 세션이 골라져 남고 "
                  "저장값(rv-prefs)의 세션도 둘째 세션이며 실패를 알리지 않음",
                  h13b_sid2 != '' and h13b['raceHeld'] is True and h13b['racePicked'] is True
                  and h13b['racePickedState']['sessHeld'] == 1 and h13b['racePickedState']['session'] == h13b_sid2
                  and h13b['raceReleased']['sessHeld'] == 0 and h13b['raceReleased']['session'] == h13b_sid2 and h13b['raceReleased']['version'] == 'v0.1'
                  and (h13b['raceReleased']['prefs'] or {}).get('sessionId') == h13b_sid2 and (h13b['raceReleased']['prefs'] or {}).get('versionId') == 'v0.1'
                  and h13b_no_fail(h13b['raceReleased']),
                  {'sid2': h13b_sid2, 'racePickedState': h13b['racePickedState'], 'raceReleased': h13b['raceReleased']})
            check("같은 겹침에서 늦게 진 처음 열기의 세션 요청이 실패(503)해도 그 실패를 알리지 않고, 사람이 고른 둘째 세션과 저장값을 그대로 둠",
                  h13b_sid2 != '' and h13b['loseHeld'] is True and h13b['losePicked'] is True
                  and h13b['loseReleased']['newToasts'] == [] and h13b['loseReleased']['session'] == h13b_sid2 and h13b['loseReleased']['sessHeld'] == 0
                  and (h13b['loseReleased']['prefs'] or {}).get('sessionId') == h13b_sid2,
                  h13b['loseReleased'])
            check("앱 안에서 ready 뒤 앱이 다른 버전(v0.1)의 세션 명령을 보내고 곧바로 작업본 명령을 보내면, 세션 요청이 늦게 끝나도 웹은 작업본에 남고(v0.1 원본을 받지 않음) "
                  "그 세션을 읽기 전용으로 고름",
                  h13b['orderReady']['version'] == 'work' and h13b['orderSent']['sessHeld'] == 1
                  and h13b['orderReleased']['version'] == 'work' and h13b['orderReleased']['session'] == h_sid and '읽기 전용' in h13b['orderReleased']['sessionText']
                  and h13b['orderReleased']['screen'] != '' and h13b['orderReleased']['sessHeld'] == 0
                  and not any(r.startswith('v0.1:') for r in h13b['orderReleased']['newModelReqs']) and h13b_no_fail(h13b['orderReleased']),
                  {'orderSent': h13b['orderSent'], 'orderReleased': h13b['orderReleased']})
            check("앱 안에서 주소의 세션(s)을 받지 못하면(세션 요청 503) ready 의 세션이 null 이라 앱이 다시 보낼 수 있고, 다시 보낸 세션 명령이 닿으면 그 세션을 고름(ready 는 한 번)",
                  h13b['readyFail']['ready'] == [False] and h13b['readyFail']['readySessions'] == [None] and h13b['readyFail']['session'] == ''
                  and h13b['readyFail']['version'] == 'v0.1' and h13b['readyFail']['screen'] != '' and '세션을 잠시 읽지 못했습니다' in h13b['readyFail']['toasts']
                  and h13b['readyResent']['session'] == h_sid and h13b['readyResent']['readySessions'] == [None],
                  {'readyFail': h13b['readyFail'], 'readyResent': h13b['readyResent']})
            check("앱 안에서 주소의 세션을 고르면 ready 에 그 세션 번호를 싣고, 다른 버전 세션이라 그 원본을 받지 못해 읽기 전용으로 둔 때도 그 번호를 실음(앱과 같은 세션이라 다시 보내지 않음)",
                  h13b['readyPicked']['ready'] == [False] and h13b['readyPicked']['readySessions'] == [h_sid] and h13b['readyPicked']['session'] == h_sid
                  and h13b['embed']['readySessions'] == [h_sid] and h13b['embed']['session'] == h_sid and '읽기 전용' in h13b['embed']['sessionText'],
                  {'readyPicked': h13b['readyPicked'], 'embed': h13b['embed']})
            h13b_a1 = {k: h13b['A1' + k] for k in ('opened', 'sessHeld', 'verHeld', 'sessReleased', 'verReleased')}
            check("세션을 받는 사이 위의 [버전]에서 고른 작업본의 원본 받기가 실패(503)해 v0.1 로 되돌아가면, 고른 둘째 세션이 v0.1 에서 진행 중으로 남고 코멘트 모드와 코멘트 칸이 그대로이며 "
                  "저장값(rv-prefs)도 v0.1·둘째 세션임(작업본을 받는 동안에도 코멘트 모드를 풀거나 그 버전을 저장하지 않고, 받지 못한 까닭은 알림)",
                  h13b['front'] == 'visible' and h13b_sid2 != '' and h13b_a1['opened']['session'] == h_sid and h13b_a1['opened']['mode'] == 'comment'
                  and h13b_a1['sessHeld'] is True and h13b_a1['verHeld'] is True
                  and h13b_a1['sessReleased']['mode'] == 'comment' and (h13b_a1['sessReleased']['prefs'] or {}).get('sessionId') == h_sid
                  and h13b_a1['verReleased']['version'] == 'v0.1' and h13b_a1['verReleased']['session'] == h13b_sid2
                  and '진행 중' in h13b_a1['verReleased']['sessionText'] and '읽기 전용' not in h13b_a1['verReleased']['sessionText']
                  and h13b_a1['verReleased']['mode'] == 'comment' and '읽기만' not in h13b_a1['verReleased']['composer']
                  and '읽기 전용' not in h13b_a1['verReleased']['composer']
                  and '코멘트 모드에서 의견을 남길 요소를 선택하세요' in h13b_a1['verReleased']['composer']
                  and (h13b_a1['verReleased']['prefs'] or {}).get('versionId') == 'v0.1' and (h13b_a1['verReleased']['prefs'] or {}).get('sessionId') == h13b_sid2
                  and h13b_a1['verReleased']['held'] == 0 and h13b_a1['verReleased']['sessHeld'] == 0
                  and '설계 원본을 잠시 읽지 못했습니다' in h13b_a1['verReleased']['toasts'],
                  h13b_a1)
            h13b_a2 = {k: h13b['A2' + k] for k in ('sessHeld', 'verHeld', 'verReleased')}
            check("같은 겹침에서 작업본 원본을 받으면 작업본에 남고 고른 둘째 세션은 읽기 전용(시연 모드)이며 저장값(rv-prefs)도 작업본·둘째 세션임",
                  h13b_a2['sessHeld'] is True and h13b_a2['verHeld'] is True
                  and h13b_a2['verReleased']['version'] == 'work' and h13b_a2['verReleased']['session'] == h13b_sid2 and '읽기 전용' in h13b_a2['verReleased']['sessionText']
                  and h13b_a2['verReleased']['mode'] == 'demo' and h13b_a2['verReleased']['screen'] != ''
                  and (h13b_a2['verReleased']['prefs'] or {}).get('versionId') == 'work' and (h13b_a2['verReleased']['prefs'] or {}).get('sessionId') == h13b_sid2
                  and h13b_a2['verReleased']['held'] == 0 and h13b_no_fail(h13b_a2['verReleased']),
                  h13b_a2)
            check("코멘트를 등록한 뒤 세션을 다시 받는 사이 [피드백 세션]에서 둘째 세션을 고르면, 늦게 온 첫 세션이 고른 세션을 덮지 않고 둘째 세션과 저장값(rv-prefs)이 맞으며 실패를 알리지 않음"
                  "(코멘트는 첫 세션에 등록됨)",
                  h13b['reloadHeld'] is True and h13b['reloadPosted'] == 1 and h13b['reloadCleaned'] is True
                  and h13b['reloadPicked']['session'] == h13b_sid2 and h13b['reloadPicked']['sessHeld'] == 1
                  and h13b['reloadReleased']['session'] == h13b_sid2 and (h13b['reloadReleased']['prefs'] or {}).get('sessionId') == h13b_sid2
                  and h13b['reloadReleased']['sessHeld'] == 0 and h13b['reloadReleased']['newToasts'] == [],
                  {'posted': h13b['reloadPosted'], 'cleaned': h13b['reloadCleaned'], 'reloadPicked': h13b['reloadPicked'], 'reloadReleased': h13b['reloadReleased']})
            check("앱 안에서 앱의 refresh 명령이 세션을 다시 받는 사이 앱이 둘째 세션을 보내면, 늦게 온 첫 세션이 고른 세션을 덮지 않고 앱에 알리는 지금 세션도 둘째 세션임",
                  h13b['refreshHeld'] is True and h13b['refreshReleased']['session'] == h13b_sid2 and h13b['refreshReleased']['viewSession'] == h13b_sid2
                  and h13b['refreshReleased']['sessHeld'] == 0 and h13b['refreshReleased']['newToasts'] == [],
                  h13b['refreshReleased'])
            check("처음 열기가 보기 받기에 앞질린 사이 사람이 세션을 골랐다가 다시 빼면, 처음 받기가 끝나도 저장해 둔 세션을 되살리지 않고 세션 없이 두며 저장값(rv-prefs)의 세션도 비움",
                  h13b['unpickFront'] == 'visible' and h13b['unpickHeld'] is True and h13b['unpickViewClicked'] is True
                  and h13b['unpicked']['held'] == 1 and h13b['unpicked']['session'] == '' and h13b['unpicked']['screen'] != ''
                  and h13b['unpickReleased']['session'] == '' and h13b['unpickReleased']['version'] == 'v0.1' and h13b['unpickReleased']['internal'] is True
                  and h13b['unpickReleased']['held'] == 0 and (h13b['unpickReleased']['prefs'] or {}).get('versionId') == 'v0.1'
                  and (h13b['unpickReleased']['prefs'] or {}).get('sessionId') is None and h13b_no_fail(h13b['unpickReleased']),
                  {'unpicked': h13b['unpicked'], 'unpickReleased': h13b['unpickReleased']})
            check("앱 안에서 작업본을 보는 중 앱이 v0.1 세션 둘을 잇달아 보내면 뒤 고르기가 아직 받는 중인 v0.1 원본을 다시 받아, 앞 받기가 늦게 실패(503)해도 "
                  "뒤 세션이 v0.1 에서 진행 중으로 남고(작업본으로 되돌아가 읽기 전용으로 남지 않음) 실패를 알리지 않음",
                  h13b['refetchReady']['version'] == 'work' and h13b['refetchHeld'] is True
                  and h13b['refetchSecond']['newModelReqs'] == ['v0.1:external'] and h13b['refetchSecond']['held'] == 1
                  and h13b['refetchReleased']['version'] == 'v0.1' and h13b['refetchReleased']['session'] == h13b_sid2
                  and '진행 중' in h13b['refetchReleased']['sessionText'] and '읽기 전용' not in h13b['refetchReleased']['sessionText']
                  and h13b['refetchReleased']['held'] == 0 and h13b['refetchReleased']['screen'] != '' and h13b['refetchReleased']['newToasts'] == [],
                  {'refetchSecond': h13b['refetchSecond'], 'refetchReleased': h13b['refetchReleased']})
            check("앱 안에서 주소의 세션을 고르지 못한 화면에 앱이 세션을 다시 보내고 곧바로 코멘트 모드를 보내면, 세션을 받는 동안 모드 명령을 미뤄 세션이 없다는 안내를 띄우지 않고 "
                  "세션을 고른 뒤 그 세션·코멘트 모드로 끝나며 앱에도 코멘트 모드만 알림",
                  h13b['modeReady']['readySessions'] == [None] and h13b['modeReady']['session'] == '' and h13b['modeReady']['mode'] == 'demo'
                  and h13b['modeSent']['sessHeld'] == 1 and h13b['modeSent']['newToasts'] == [] and h13b['modeSent']['newModes'] == [] and h13b['modeSent']['mode'] == 'demo'
                  and h13b['modeReleased']['session'] == h_sid and h13b['modeReleased']['mode'] == 'comment' and h13b['modeReleased']['sessHeld'] == 0
                  and h13b['modeReleased']['newModes'] == ['comment'] and h13b['modeReleased']['newToasts'] == [],
                  {'modeReady': h13b['modeReady'], 'modeSent': h13b['modeSent'], 'modeReleased': h13b['modeReleased']})
            check("앱 안에서 다른 세션을 받는 사이 앱의 모드 명령이 둘(시연 → 코멘트) 오면 세션을 고른 뒤 나중 명령(코멘트)만 적용함",
                  h13b['modeLater']['session'] == h13b_sid2 and h13b['modeLater']['mode'] == 'comment' and h13b['modeLater']['newModes'] == ['comment']
                  and h13b['modeLater']['sessHeld'] == 0 and h13b['modeLater']['newToasts'] == [],
                  h13b['modeLater'])
            check("앱 안에서 ready 에 이 화면을 읽은 뒤 처음 보내는 ready 임을 실음(first: true. 한 번 읽은 화면의 ready 는 한 번이라 앱이 화면을 읽을 때마다 세션을 한 번 다시 보낼 수 있음)",
                  all(h13b[k]['readyFirsts'] == [True] and len(h13b[k]['ready']) == 1 for k in ('readyFail', 'readyPicked', 'modeReady', 'refetchReady')),
                  {k: h13b[k]['readyFirsts'] for k in ('readyFail', 'readyPicked', 'modeReady', 'refetchReady')})
            check("앱 안에서 세션을 받는 사이 코멘트 모드 명령 뒤에 앱이 진행 중인 다른 세션을 보내면(앱은 그 세션으로 코멘트 모드) 모드 명령을 버리지 않고, "
                  "앱의 마지막 세션 고르기가 끝난 뒤 그 세션·코멘트 모드로 끝나며 앱에도 코멘트 모드를 알림",
                  h13b['mFront'] == 'visible' and h13b['mReady']['session'] == h_sid and h13b['mReady']['mode'] == 'demo'
                  and h13b['m1Sent']['sessHeld'] == 1 and h13b['m1Sent']['session'] == h_sid and h13b['m1Sent']['mode'] == 'demo'
                  and h13b['m1Sent']['newModes'] == [] and h13b['m1Sent']['newTold'] == []
                  and h13b['m1Released']['session'] == h_sid and h13b['m1Released']['mode'] == 'comment' and h13b['m1Released']['sessHeld'] == 0
                  and h13b['m1Released']['newModes'] == ['comment'] and h13b['m1Released']['newTold'] == [] and h13b['m1Released']['newToasts'] == [],
                  {'mReady': h13b['mReady'], 'm1Sent': h13b['m1Sent'], 'm1Released': h13b['m1Released']})
            check("앱 안에서 세션을 받는 사이 코멘트 모드 명령 뒤에 앱이 세션을 빼면, 코멘트를 달 수 없다는 안내를 띄우지 않고 지금 모드(시연)를 앱에 알려 맞춤",
                  h13b['m2']['session'] == '' and h13b['m2']['mode'] == 'demo' and h13b['m2']['sessHeld'] == 0
                  and h13b['m2']['newModes'] == ['demo'] and h13b['m2']['newTold'] == [] and h13b['m2']['newToasts'] == [],
                  h13b['m2'])
            check("앱 안에서 앱의 세션 고르기가 실패하면 미룬 코멘트 모드 명령은 세션이 없다는 안내로 실패 알림을 덮지 않고, 실패 알림만 남긴 채 지금 모드(시연)를 앱에 알림",
                  h13b['m3']['session'] == '' and h13b['m3']['mode'] == 'demo'
                  and h13b['m3']['newTold'] == ['세션을 잠시 읽지 못했습니다'] and h13b['m3']['newToasts'] == ['세션을 잠시 읽지 못했습니다']
                  and h13b['m3']['newModes'] == ['demo'],
                  h13b['m3'])
            check("앱 안에서 코멘트 모드 명령 뒤 앱이 다른 세션을 둘 보내 마지막이 폐기한 세션이면, 앞 고르기가 먼저 끝나도 마지막 고르기를 기다렸다가 "
                  "안내 없이 지금 모드(시연)를 앱에 알림(코멘트 모드로 바꿨다가 되돌리지 않음)",
                  h13b['m4Sent']['sessHeld'] == 1 and h13b['m4Sent']['session'] == h_sid and h13b['m4Sent']['mode'] == 'demo'
                  and h13b['m4Sent']['newModes'] == [] and h13b['m4Sent']['newTold'] == []
                  and h13b['m4Released']['session'] == h13b_sid3 and '폐기' in h13b['m4Released']['sessionText'] and h13b['m4Released']['mode'] == 'demo'
                  and h13b['m4Released']['sessHeld'] == 0 and h13b['m4Released']['newModes'] == ['demo']
                  and h13b['m4Released']['newTold'] == [] and h13b['m4Released']['newToasts'] == [],
                  {'m4Sent': h13b['m4Sent'], 'm4Released': h13b['m4Released']})
            for h13b_case, h13b_what in (('pfOk', '성공'), ('pfFail', '실패(503)')):
                check(f"[피드백 세션]에서 고른 둘째 세션을 받는 사이 첫 세션의 코멘트 칸에서 [등록]을 눌러 다시 받기가 뒤에 시작하고 고르기가 먼저 끝나면, 다시 받기가 {h13b_what}해도 "
                      "둘째 세션과 저장값(rv-prefs)을 그대로 두고 옛 세션으로 덮거나 읽지 못했다고 알리지 않음",
                      h13b[h13b_case + 'Held'] is True and h13b[h13b_case + 'Picked']['session'] == h13b_sid2 and h13b[h13b_case + 'Picked']['sessHeld'] == 1
                      and h13b[h13b_case + 'Released']['session'] == h13b_sid2 and (h13b[h13b_case + 'Released']['prefs'] or {}).get('sessionId') == h13b_sid2
                      and h13b[h13b_case + 'Released']['sessHeld'] == 0 and h13b[h13b_case + 'Released']['newToasts'] == [],
                      {'picked': h13b[h13b_case + 'Picked'], 'released': h13b[h13b_case + 'Released']})
            check("코멘트를 등록한 뒤 다시 받기가 먼저 시작하고 [피드백 세션]에서 둘째 세션을 고른 사이 다시 받기가 먼저 실패(503)해도 그 실패를 알리지 않고, "
                  "둘째 세션을 고른 뒤 저장값(rv-prefs)과 맞음(코멘트는 세 장면 모두 첫 세션에 등록됨)",
                  h13b['rfHeld'] is True and h13b['rfReloadFailed']['newToasts'] == [] and h13b['rfReloadFailed']['sessHeld'] == 1
                  and h13b['rfReleased']['session'] == h13b_sid2 and (h13b['rfReleased']['prefs'] or {}).get('sessionId') == h13b_sid2
                  and h13b['rfReleased']['sessHeld'] == 0 and h13b['rfReleased']['newToasts'] == []
                  and h13b['reload2Posted'] == 3 and h13b['reload2Cleaned'] is True,
                  {'posted': h13b['reload2Posted'], 'cleaned': h13b['reload2Cleaned'], 'rfReloadFailed': h13b['rfReloadFailed'], 'rfReleased': h13b['rfReleased']})
            check("세션을 받는 사이 백엔드 인스펙터의 [작업본 편집]을 누르면 사람이 고른 버전으로 세어, 세션 요청이 늦게 끝나도 작업본에 남고(v0.1 원본을 다시 받지 않음) "
                  "세션은 읽기 전용이며 저장값(rv-prefs)도 작업본·그 세션임",
                  h13b['workReady'] is True and h13b['workHeld'] is True and h13b['workOpened']['version'] == 'work' and h13b['workOpened']['screen'] != ''
                  and h13b['workOpened']['sessHeld'] == 1
                  and h13b['workReleased']['version'] == 'work' and h13b['workReleased']['session'] == h13b_sid2 and '읽기 전용' in h13b['workReleased']['sessionText']
                  and not any(r.startswith('v0.1:') for r in h13b['workReleased']['newModelReqs'])
                  and (h13b['workReleased']['prefs'] or {}).get('versionId') == 'work' and (h13b['workReleased']['prefs'] or {}).get('sessionId') == h13b_sid2
                  and h13b['workReleased']['sessHeld'] == 0 and h13b['workReleased']['mode'] == 'backend' and h13b_no_fail(h13b['workReleased']),
                  {'workOpened': h13b['workOpened'], 'workReleased': h13b['workReleased']})
            h13b_b1 = {k: h13b['B1' + k] for k in ('opened', 'backHeld', 'verHeld', 'firstReleased', 'verReleased')}
            check("세션의 버전(v0.1)으로 옮기는 사이 위의 [버전]에서 고른 v0.3 의 원본 받기가 실패(503)해 보던 v0.2 로 되돌아가면, 받는 동안 v0.3 을 저장하지 않고 "
                  "코멘트 칸('지금 보는 v0.2 버전')과 저장값(rv-prefs)을 v0.2·그 세션으로 둠(보던 버전·세션의 버전·고른 버전이 모두 다름. 받지 못한 까닭은 알림)",
                  h13b_b1['opened']['version'] == 'v0.2' and h13b_b1['opened']['session'] == hv_sid and '읽기 전용' in h13b_b1['opened']['sessionText']
                  and '지금 보는 v0.2 버전에서는' in h13b_b1['opened']['composer']
                  and h13b_b1['backHeld'] is True and h13b_b1['verHeld'] is True
                  and h13b_b1['firstReleased']['held'] == 1 and (h13b_b1['firstReleased']['prefs'] or {}).get('versionId') == 'v0.2'
                  and h13b_b1['verReleased']['version'] == 'v0.2' and h13b_b1['verReleased']['session'] == hv_sid and '읽기 전용' in h13b_b1['verReleased']['sessionText']
                  and '지금 보는 v0.2 버전에서는' in h13b_b1['verReleased']['composer'] and 'v0.3' not in h13b_b1['verReleased']['composer']
                  and (h13b_b1['verReleased']['prefs'] or {}).get('versionId') == 'v0.2' and (h13b_b1['verReleased']['prefs'] or {}).get('sessionId') == hv_sid
                  and h13b_b1['verReleased']['held'] == 0 and '설계 원본을 잠시 읽지 못했습니다' in h13b_b1['verReleased']['toasts'],
                  h13b_b1)
            h13b_b2 = {k: h13b['B2' + k] for k in ('backHeld', 'verHeld', 'verReleased')}
            check("같은 겹침에서 v0.3 원본을 받으면 v0.3 에 남고 세션은 읽기 전용이며 코멘트 칸('지금 보는 v0.3 버전')과 저장값(rv-prefs)도 v0.3·그 세션임",
                  h13b_b2['backHeld'] is True and h13b_b2['verHeld'] is True
                  and h13b_b2['verReleased']['version'] == 'v0.3' and h13b_b2['verReleased']['session'] == hv_sid and '읽기 전용' in h13b_b2['verReleased']['sessionText']
                  and '지금 보는 v0.3 버전에서는' in h13b_b2['verReleased']['composer'] and h13b_b2['verReleased']['screen'] != ''
                  and (h13b_b2['verReleased']['prefs'] or {}).get('versionId') == 'v0.3' and (h13b_b2['verReleased']['prefs'] or {}).get('sessionId') == hv_sid
                  and h13b_b2['verReleased']['held'] == 0 and h13b_no_fail(h13b_b2['verReleased']),
                  h13b_b2)
            H13B_SESS_FAIL = ['세션을 잠시 읽지 못했습니다']
            h13b_w1 = {k: h13b['w1' + k] for k in ('Front', 'Held', 'Failed', 'Released', 'Posted', 'Cleaned')}
            check("코멘트를 등록한 뒤 세션을 다시 받는 사이 [피드백 세션]에서 고른 둘째 세션을 받지 못하면(503), 세션 칸과 코멘트 칸을 지금 세션(첫 세션)으로 맞춰 "
                  "등록한 글이 칸에 남지 않고 실패를 한 번 알리며, 다시 받기를 놓으면 첫 세션을 반영해 등록한 코멘트가 강조된 채 곧바로 보이고 저장값(rv-prefs)도 첫 세션임",
                  h13b_w1['Front'] == 'visible' and h13b_w1['Held'] is True and h13b_w1['Posted'] == 1 and h13b_w1['Cleaned'] is True
                  and h13b_w1['Failed']['session'] == h_sid and h13b_w1['Failed']['sessHeld'] == 1 and h13b_w1['Failed']['textarea'] is False
                  and '코멘트 모드에서 의견을 남길 요소를 선택하세요' in h13b_w1['Failed']['composer'] and h13b_w1['Failed']['mode'] == 'comment'
                  and h13b_w1['Failed']['newToasts'] == H13B_SESS_FAIL
                  and h13b_w1['Released']['session'] == h_sid and h13b_w1['Released']['sessHeld'] == 0 and H13B_W1_TEXT in h13b_w1['Released']['listTexts']
                  and h13b_w1['Released']['selected'] == 'GENERAL' and h13b_w1['Released']['textarea'] is False
                  and '코멘트 모드에서 의견을 남길 요소를 선택하세요' in h13b_w1['Released']['composer']
                  and (h13b_w1['Released']['prefs'] or {}).get('sessionId') == h_sid and h13b_w1['Released']['newToasts'] == H13B_SESS_FAIL,
                  h13b_w1)
            h13b_w1d = {k: h13b['w1d' + k] for k in ('Held', 'Failed', 'Released', 'Left')}
            check("코멘트를 지운 뒤 세션을 다시 받는 사이 [피드백 세션]에서 고른 둘째 세션을 받지 못하면(503), 세션 칸을 지금 세션(첫 세션)으로 맞추고 실패를 한 번 알리며, "
                  "다시 받기를 놓으면 첫 세션을 반영해 지운 코멘트가 곧바로 목록에서 빠짐",
                  h13b_w1d['Held'] is True and h13b_w1d['Left'] == 0
                  and h13b_w1d['Failed']['session'] == h_sid and h13b_w1d['Failed']['sessHeld'] == 1 and h13b_w1d['Failed']['newToasts'] == H13B_SESS_FAIL
                  and h13b_w1d['Released']['session'] == h_sid and h13b_w1d['Released']['sessHeld'] == 0 and H13B_W1D_TEXT not in h13b_w1d['Released']['listTexts']
                  and (h13b_w1d['Released']['prefs'] or {}).get('sessionId') == h_sid and h13b_w1d['Released']['newToasts'] == H13B_SESS_FAIL,
                  h13b_w1d)
            h13b_w1p = {k: h13b['w1p' + k] for k in ('Held', 'FollowFailed', 'Released', 'Posted', 'Cleaned')}
            check("구성원이 회의 세션(첫 세션)에 코멘트를 등록한 뒤 다시 받는 사이 받아 오기가 바뀐 회의 세션(둘째 세션)을 따라가다 받지 못하면(503), 세션 칸과 코멘트 칸을 "
                  "지금 세션(첫 세션)으로 맞춰 등록한 글이 칸에 남지 않고, 다시 받기를 놓으면 첫 세션을 반영해 등록한 코멘트가 강조된 채 곧바로 보임",
                  h13b_w1p['Held'] is True and h13b_w1p['Posted'] == 1 and h13b_w1p['Cleaned'] is True
                  and h13b_w1p['FollowFailed']['session'] == h_sid and h13b_w1p['FollowFailed']['sessHeld'] == 2 and h13b_w1p['FollowFailed']['textarea'] is False
                  and '코멘트 모드에서 의견을 남길 요소를 선택하세요' in h13b_w1p['FollowFailed']['composer'] and h13b_w1p['FollowFailed']['mode'] == 'comment'
                  and h13b_w1p['Released']['session'] == h_sid and h13b_w1p['Released']['sessHeld'] == 0 and H13B_W1P_TEXT in h13b_w1p['Released']['listTexts']
                  and h13b_w1p['Released']['selected'] == 'GENERAL' and h13b_w1p['Released']['textarea'] is False,
                  h13b_w1p)
            h13b_w2 = {k: h13b['w2' + k] for k in ('Held', 'Failed', 'Released')}
            check("[피드백 세션]에서 둘째 세션을 고르고(요청을 붙잡음) 이어 고른 폐기 세션을 받지 못하면(503), 세션 칸을 지금 세션(첫 세션)으로 맞추고 실패를 한 번 알리며, "
                  "늦게 끝난 둘째 세션 요청이 덮지 않아 세션 칸·저장값(rv-prefs)이 첫 세션으로 남음",
                  h13b_w2['Held'] is True and h13b_sid3 not in ('', h_sid)
                  and h13b_w2['Failed']['session'] == h_sid and h13b_w2['Failed']['sessHeld'] == 1 and h13b_w2['Failed']['newToasts'] == H13B_SESS_FAIL
                  and '진행 중' in h13b_w2['Failed']['pill']
                  and h13b_w2['Released']['session'] == h_sid and h13b_w2['Released']['sessHeld'] == 0 and '진행 중' in h13b_w2['Released']['pill']
                  and (h13b_w2['Released']['prefs'] or {}).get('sessionId') == h_sid and h13b_w2['Released']['newToasts'] == H13B_SESS_FAIL,
                  h13b_w2)
            h13b_w3 = {k: h13b['W3fail' + k] for k in ('opened', 'backHeld', 'unpicked', 'released')}
            check("v0.2 에서 읽기 전용으로 보던 v0.1 세션의 [v0.1 버전으로 돌아가 코멘트 달기]로 v0.1 원본을 받는 사이 세션을 빼고 그 받기가 실패(503)하면, "
                  "보던 v0.2 로 되돌아가 세션 없이 두고 받지 못한 까닭을 알림",
                  h13b_w3['opened']['version'] == 'v0.2' and h13b_w3['opened']['session'] == hv_sid and h13b_w3['backHeld'] is True
                  and h13b_w3['unpicked']['session'] == '' and h13b_w3['unpicked']['held'] == 1 and h13b_w3['unpicked']['newToasts'] == []
                  and h13b_w3['released']['version'] == 'v0.2' and h13b_w3['released']['session'] == '' and h13b_w3['released']['held'] == 0
                  and h13b_w3['released']['newToasts'] == ['설계 원본을 잠시 읽지 못했습니다'],
                  h13b_w3)
            h13b_w3ok = {k: h13b['W3ok' + k] for k in ('backHeld', 'unpicked', 'released')}
            check("같은 차례에서 v0.1 원본을 받으면 이미 시작한 받기를 이어 가 v0.1 로 옮기고 세션 없이 두며 실패를 알리지 않음",
                  h13b_w3ok['backHeld'] is True and h13b_w3ok['unpicked']['session'] == '' and h13b_w3ok['unpicked']['held'] == 1
                  and h13b_w3ok['released']['version'] == 'v0.1' and h13b_w3ok['released']['session'] == '' and h13b_w3ok['released']['screen'] != ''
                  and h13b_w3ok['released']['held'] == 0 and h13b_w3ok['released']['newToasts'] == [],
                  h13b_w3ok)
            check("앱 안에서 앱의 세션 명령이 그 세션의 버전(v0.1)으로 옮기는 사이 앱이 세션을 빼고 v0.1 원본 받기가 실패(503)하면, 작업본에 남아 세션 없이 두고 "
                  "받지 못한 까닭을 알리며 앱에도 알림",
                  h13b['w3eReady']['version'] == 'work' and h13b['w3eHeld'] is True
                  and h13b['w3eReleased']['version'] == 'work' and h13b['w3eReleased']['session'] == '' and h13b['w3eReleased']['held'] == 0
                  and h13b['w3eReleased']['newToasts'] == ['설계 원본을 잠시 읽지 못했습니다'] and h13b['w3eReleased']['newTold'] == ['설계 원본을 잠시 읽지 못했습니다'],
                  {'w3eReady': h13b['w3eReady'], 'w3eReleased': h13b['w3eReleased']})
            for h13b_case, h13b_now, h13b_what in (('D2a', h13b_sid2, '앱 명령이 둘째 열기를 시작하기 전에 닿음'), ('D2b', h13b_sid2, '앱 명령이 둘째 열기를 시작한 뒤 닿음'),
                                                   ('D2c', '', '앱이 세션을 뺌')):
                h13b_d2 = {k: h13b[h13b_case + k] for k in ('failed', 'held', 'first', 'second')}
                h13b_want = h13b_now or None
                check(f"앱 안에서 처음 열기에 실패한 화면을 받아 오기와 [다시 시도]가 겹쳐 다시 열어 ready 를 두 번 보낼 때, 앱이 ready 전에 바꾼 세션을 첫 ready 뒤 다시 보내면 "
                      f"둘째 ready 는 주소의 세션을 다시 고르지 않고 지금 세션을 실어 웹과 앱이 같은 세션으로 끝남({h13b_what})",
                      h13b['d2Front'] == 'visible' and h13b_d2['failed']['ready'] == [] and h13b_d2['failed']['version'] == '' and h13b_d2['held'] is True
                      and h13b_d2['first']['readySessions'] == [h_sid] and h13b_d2['first']['readyFirsts'] == [True]
                      and h13b_d2['first']['session'] == (h_sid if h13b_case == 'D2b' else h13b_now) and h13b_d2['first']['appQueued'] == (1 if h13b_case == 'D2b' else 0)
                      and (h13b_d2['second']['secondHeld'] is True if h13b_case == 'D2b' else h13b_d2['second']['secondHeld'] is None)
                      and h13b_d2['second']['ready'] == [False, False] and h13b_d2['second']['readyFirsts'] == [True, False]
                      and h13b_d2['second']['readySessions'] == [h_sid, h13b_want] and h13b_d2['second']['session'] == h13b_now
                      and h13b_d2['second']['viewSession'] == h13b_want and h13b_d2['second']['version'] == 'v0.1' and h13b_d2['second']['screen'] != ''
                      and h13b_d2['second']['appDecisions'] == [{'session': h_sid, 'first': True, 'sent': True}, {'session': h13b_want, 'first': False, 'sent': False}],
                      h13b_d2)
            for h13b_case, h13b_what in (('V1', '[버전]을 먼저 고르고 둘째 세션을 고름'), ('V2', '둘째 세션 요청을 붙잡은 채 [버전]을 고른 뒤 그 요청이 실패함')):
                h13b_v = {k: h13b[h13b_case + k] for k in ('opened', 'held', 'failed', 'released')}
                check(f"코멘트 모드의 진행 중 첫 세션(v0.1)에서 위의 [버전]으로 고른 작업본을 받는 사이 둘째 세션 고르기가 실패(503)하면, 세션 칸은 곧바로 첫 세션으로 맞추되 "
                      f"받는 중인 작업본으로 모드·코멘트 칸을 정하지 않고, 작업본 받기도 실패해 v0.1 로 되돌아가면 코멘트 모드와 코멘트 칸이 v0.1 의 첫 세션에 맞으며 "
                      f"두 실패를 알림({h13b_what})",
                      h13b['vFront'] == 'visible' and h13b_v['opened']['session'] == h_sid and h13b_v['opened']['mode'] == 'comment'
                      and h13b_v['held']['modelHeld'] is True and (h13b_case != 'V2' or h13b_v['held']['sessHeld'] is True)
                      and h13b_v['failed']['session'] == h_sid and h13b_v['failed']['held'] == 1 and h13b_v['failed']['mode'] == 'comment'
                      and '읽기만' not in h13b_v['failed']['composer']
                      and h13b_v['released']['version'] == 'v0.1' and h13b_v['released']['session'] == h_sid
                      and '진행 중' in h13b_v['released']['sessionText'] and '읽기 전용' not in h13b_v['released']['sessionText']
                      and h13b_v['released']['mode'] == 'comment' and '읽기만' not in h13b_v['released']['composer']
                      and '코멘트 모드에서 의견을 남길 요소를 선택하세요' in h13b_v['released']['composer']
                      and (h13b_v['released']['prefs'] or {}).get('versionId') == 'v0.1' and (h13b_v['released']['prefs'] or {}).get('sessionId') == h_sid
                      and h13b_v['released']['held'] == 0 and h13b_v['released']['newToasts'].count('세션을 잠시 읽지 못했습니다') == 1
                      and '설계 원본을 잠시 읽지 못했습니다' in h13b_v['released']['newToasts'],
                      h13b_v)
            h13b_v3 = {k: h13b['V3' + k] for k in ('held', 'released')}
            check("같은 차례에서 작업본을 받으면 작업본에 남고 첫 세션은 읽기 전용(시연 모드)이며, 코멘트 칸과 저장값(rv-prefs)도 작업본에 맞고 세션 고르기의 실패만 알림",
                  h13b_v3['held']['modelHeld'] is True
                  and h13b_v3['released']['version'] == 'work' and h13b_v3['released']['session'] == h_sid and '읽기 전용' in h13b_v3['released']['sessionText']
                  and h13b_v3['released']['mode'] == 'demo' and '지금 보는 작업본에서는 코멘트를 읽기만' in h13b_v3['released']['composer']
                  and h13b_v3['released']['screen'] != '' and h13b_v3['released']['held'] == 0
                  and (h13b_v3['released']['prefs'] or {}).get('versionId') == 'work' and (h13b_v3['released']['prefs'] or {}).get('sessionId') == h_sid
                  and h13b_v3['released']['newToasts'] == ['세션을 잠시 읽지 못했습니다'],
                  h13b_v3)
            check("앱 안에서 앱이 코멘트 모드로 둔 진행 중 첫 세션(v0.1)에서 앱의 버전 명령(작업본)이 원본을 받는 사이 앱의 세션 명령(둘째 세션)이 실패(503)하고 작업본 받기도 "
                  "실패하면, 받는 중인 작업본으로 시연 모드를 정해 앱에 알리지 않고 v0.1 의 첫 세션·코멘트 모드로 끝나며 두 실패를 앱에 알림",
                  h13b['VeReady']['session'] == h_sid and h13b['VeReady']['mode'] == 'comment' and h13b['VeReady']['version'] == 'v0.1'
                  and h13b['VeHeld']['modelHeld'] is True and h13b['VeHeld']['session'] == h_sid and h13b['VeHeld']['mode'] == 'comment'
                  and h13b['VeHeld']['newModes'] == []
                  and h13b['VeReleased']['version'] == 'v0.1' and h13b['VeReleased']['session'] == h_sid and h13b['VeReleased']['mode'] == 'comment'
                  and h13b['VeReleased']['newModes'] == [] and h13b['VeReleased']['viewSession'] == h_sid and h13b['VeReleased']['held'] == 0
                  and sorted(h13b['VeReleased']['newTold']) == sorted(['세션을 잠시 읽지 못했습니다', '설계 원본을 잠시 읽지 못했습니다']),
                  {'VeReady': h13b['VeReady'], 'VeHeld': h13b['VeHeld'], 'VeReleased': h13b['VeReleased']})
            h13b_v4 = {k: h13b['V4' + k] for k in ('ready', 'repicked', 'released')}
            check("앱 안에서 세션 명령이 실패해 작업본 받기가 끝나기를 기다리는 사이 앱이 둘째 세션을 다시 보내 받으면 다시 고른 세션(v0.1)과 코멘트 모드가 곧바로 반영되고, "
                  "앞질린 먼저 고르기는 작업본 받기가 끝난 뒤에도 화면·모드를 바꾸거나 실패를 알리지 않음",
                  h13b_v4['ready']['session'] == h_sid and h13b_v4['ready']['mode'] == 'comment' and h13b_v4['repicked']['modelHeld'] is True
                  and h13b_v4['repicked']['version'] == 'v0.1' and h13b_v4['repicked']['session'] == h13b_sid2 and h13b_v4['repicked']['held'] == 1
                  and h13b_v4['repicked']['mode'] == 'comment' and '읽기만' not in h13b_v4['repicked']['composer']
                  and h13b_v4['released']['version'] == 'v0.1' and h13b_v4['released']['session'] == h13b_sid2 and h13b_v4['released']['held'] == 0
                  and '진행 중' in h13b_v4['released']['sessionText'] and h13b_v4['released']['mode'] == 'comment'
                  and '코멘트 모드에서 의견을 남길 요소를 선택하세요' in h13b_v4['released']['composer']
                  and h13b_v4['released']['viewSession'] == h13b_sid2 and h13b_v4['released']['newModes'] == []
                  and '세션을 잠시 읽지 못했습니다' not in h13b_v4['released']['newTold'] and '세션을 잠시 읽지 못했습니다' not in h13b_v4['released']['newToasts'],
                  h13b_v4)

            # H13c) 앱에서 작업 탭에 다녀온 때(앱의 resume 명령)와, 세션을 받는 사이 앱이 이어 보낸 명령.
            #  작업본을 보던 화면은 첫 번째 돌아오기에 새 HTML(화면 안 제목)과 새 화면 이름으로 바뀌고 보던 화면·상태를 지킨다(처음 연 그대로, 상태를 바꾼 뒤,
            #  왼쪽 목록에서 화면을 고른 뒤, [버전]에서 작업본을 고른 뒤, 그 화면의 파일 이름이 바뀐 때). 고정 버전은 보던 문서를 그대로 두고 원본도 다시 받지 않는다.
            #  새 원본을 받는 사이 누른 것(상태, 화면, 받지 못한 버전, 보기, 시연 모드)을 지키면서도 새 작업본이 보이고, 문서를 연 채 돌아와도 화면으로 갈 때 새 HTML 이 보인다.
            #  이때 셸이 다시 읽은 화면이 열리며 저절로 낸 동작(공지 목록은 읽는 동안, 공지 보관함은 다 읽은 때 ACT-EX-01 을 냄)은 앱에 알리지 않는다
            #  (문서·시스템 단계에 가려진 화면도).
            #  사람이 화면을 열 때와 돌아온 뒤 누른 동작은 알린다.
            #  앱이 세션 명령 바로 뒤에 보낸 [백엔드 API] → API 대상, [시연] → [디자인 린트]는 세션을 받는 중이어도 그 모드에서 받는다.
            #  [시연] 뒤 실제 마우스로 누른 화면도 시연으로 움직이고, [코멘트]로 되돌렸으면 코멘트 대상이 된다. 앱에는 세션을 받은 뒤 마지막 모드만 알린다.
            #  브라우저에서는 늦게 온 받아 오기 응답이 그사이 등록한 코멘트를 지우지 않는다. 요청 고리는 H13B_SCRIPT 를 함께 쓰고, 답만 붙잡기(__lateSession:
            #  그 세션의 다음 요청을 곧바로 보내고 답은 시험이 __lateGate 로 놓음)와 작업본 API 내용 요청 수(__bundleReqs)를 더한다
            H13C_SCRIPT = r'''
                if (window === window.top && /^\/p\/notice-h\//.test(location.pathname)) {
                  window.__lateSession = '';
                  window.__lateGate = [];
                  window.__bundleReqs = 0;
                  const orig = window.fetch.bind(window);
                  window.fetch = async (url, opts) => {
                    const u = String(url);
                    if (/\/api\/versions\/work\/backend\b/.test(u)) window.__bundleReqs += 1;
                    const sm = (!opts || !opts.method) && u.match(/\/api\/sessions\/([^/?]+)$/);
                    if (!sm || window.__lateSession !== sm[1]) return orig(url, opts);
                    window.__lateSession = '';
                    const res = await orig(url, opts);
                    const body = await res.text();
                    await new Promise((r) => window.__lateGate.push(r));
                    return new Response(body, { status: res.status, headers: { 'content-type': 'application/json' } });
                  };
                }
            '''
            # look: 화면 안 제목(새 HTML 인지)·무대 막대의 화면 이름(새 원본인지)·화면·상태·파일, 고른 버전·세션, 앱에 알린 보기, 모드, __n0 뒤의 알림
            H13C_JS = r'''
                const cmd = (c) => window.__feedev.cmd(c);
                const fdoc = () => $('screen').contentDocument;
                const line = (el) => (el?.textContent || '').replace(/\s+/g, ' ').trim();
                const look = () => ({ h1: line(fdoc()?.querySelector('h1')), title: line($('screen-title')), screen: fdoc()?.body?.dataset.screen || '',
                                      state: fdoc()?.querySelector('.state[data-state]:not([hidden])')?.dataset.state || '', file: (fdoc()?.location.pathname || '').split('/v/')[1] || '',
                                      version: $('sel-version').value, session: $('sel-session').value, view: window.__ipc.filter((m) => m.type === 'view').at(-1)?.view ?? '',
                                      mode: ['demo', 'comment', 'backend'].find((m) => $('mode-' + m).getAttribute('aria-pressed') === 'true') || '', toasts: window.__toasts.slice(window.__n0 || 0) });
                const untilH1 = async (want) => { await until(() => look().h1 === want && fdoc().readyState === 'complete', 4000); await wait(300); };
                const heldOne = async (gate) => Boolean(await until(() => window[gate].length === 1, 6000));
                const free = (gate) => window[gate].splice(0).forEach((f) => f());
                const lastDoc = () => window.__ipc.filter((m) => m.type === 'view').at(-1)?.doc ?? null;
                // acts: 그 뒤 앱에 알린 동작(어느 화면의 것인지)
                const acts = (from) => window.__ipc.slice(from).filter((m) => m.type === 'action').map((m) => m.screen);
                const apiShown = () => insp()?.querySelector('.bx-body [data-fk="api-id"]')?.textContent || '';
            '''
            H13C_H1 = '<h1 class="page-title">공지</h1>'
            H13C_EMIT = "      draw();\n      Demo.emit('ACT-EX-01');\n"
            h13c_html_path = os.path.join(h_dir, 'design', 'screens', 'ex-010.html')
            h13c_model_before, h13c_html_before = read_text(h_model_path), read_text(h13c_html_path)
            h13c_added = set()

            def h13c_edit(tag, second_file='ex-020.html'):
                """작업 탭에서 작업본을 고친 셈: 두 화면(공지 목록·공지 보관함)의 HTML 제목과 화면 이름, 공지 목록 API 를 부르는 사람(백엔드 모드가 API 내용으로 받아 보임) 끝에 tag 를 붙인다.
                공지 보관함은 열릴 때의 동작을 문서를 다 읽은 때(load) 낸다"""
                m = json.loads(h13c_model_before)
                first = m['screens'][0]
                second = json.loads(json.dumps(first, ensure_ascii=False).replace('UI-EX-010', 'UI-EX-020').replace('ex-010.html', second_file))
                first['title'], second['title'] = f'공지 목록 {tag}', f'공지 보관함 {tag}'
                m['screens'].append(second)
                next(a for a in m['actions'] if a['id'] == 'ACT-EX-01')['access'] = f'로그인한 사용자 {tag}'
                second_path = os.path.join(h_dir, 'design', 'screens', second_file)
                h13c_added.add(second_path)
                write_text(h13c_html_path, h13c_html_before.replace(H13C_H1, f'<h1 class="page-title">공지 {tag}</h1>'))
                write_text(second_path, h13c_html_before.replace('UI-EX-010', 'UI-EX-020').replace(H13C_H1, f'<h1 class="page-title">보관한 공지 {tag}</h1>')
                           .replace(H13C_EMIT, "      draw();\n      window.addEventListener('load', () => Demo.emit('ACT-EX-01'));\n"))
                write_text(h_model_path, json.dumps(m, ensure_ascii=False, indent=2) + '\n')

            def h13c_open(query, h1):
                """앱 안처럼 열고 첫 화면이 뜰 때까지 기다린다. 10초 받아 오기는 시험이 시킬 때만 돌게 한다"""
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?embed=1&view=internal&{query}')
                return page_js(cdp, H13C_JS + f"await until(() => window.__ipc.some((m) => m.type === 'ready'), 8000); await untilH1({json.dumps(h1)}); {H13B_POLL_OFF} return look();")

            def h13c_resume(h1):
                """앱이 작업 탭에서 돌아와 resume 을 한 번 보낸다. 새 제목(h1)이 보일 때까지(보이지 않으면 4초) 기다린 뒤의 모습과 그사이 앱에 알린 동작"""
                return page_js(cdp, H13C_JS + f"window.__n0 = window.__toasts.length; const i0 = window.__ipc.length; await cmd({{ type: 'resume' }}); await untilH1({json.dumps(h1)}); return {{ acts: acts(i0), ...look() }};")

            def h13c_press_held(*modes):
                """코멘트 모드에서 앱이 둘째 세션을 보내고(요청을 붙잡음) 모드 명령(modes)을 이어 보낸 뒤, 화면의 [더 보기]를 실제 마우스로 누른다. 누른 뒤와 세션을 받은 뒤의 모습"""
                h13c_open(f'v=v0.1&s={urllib.parse.quote(h_sid)}', '공지')
                at = page_js(cdp, H13C_JS + f'''
                    await cmd({{ type: 'mode', mode: 'comment' }});
                    window.__n0 = window.__toasts.length; window.__i0 = window.__ipc.length;
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    void cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    if (!await heldOne('__sessGate')) return null;
                    for (const mode of {json.dumps(modes)}) void cmd({{ type: 'mode', mode }});
                    await wait(300);
                    const f = $('screen'), r = f.getBoundingClientRect(), k = r.width / f.offsetWidth, e = fdoc().getElementById('more').getBoundingClientRect();
                    return [r.left + (e.left + e.width / 2) * k, r.top + (e.top + e.height / 2) * k];
                ''')
                if not at:
                    return None
                click_at(cdp, at[0], at[1])
                return page_js(cdp, H13C_JS + f'''
                    const told = (type, pick) => window.__ipc.slice(window.__i0).filter((m) => m.type === type).map(pick);
                    const seen = () => ({{ rows: fdoc().querySelectorAll('#notices li').length, acts: acts(window.__i0), targets: told('target', (m) => m.target?.id ?? null), modes: told('mode', (m) => m.mode), ...look() }});
                    await wait(400);
                    const during = seen();
                    free('__sessGate');
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid2)}, 4000);
                    await wait(800);
                    const after = seen();
                    fdoc().defaultView.Demo.reset(); // 더 본 공지 수를 뒤 장면에 남기지 않는다
                    return {{ during, after }};
                ''')

            # 새 원본 요청을 붙잡은 채 돌아온다(act: 그사이 앱에서 누른 것). 놓은 뒤 새 제목이 보일 때까지 기다린다
            h13c_during = lambda h1, act: page_js(cdp, H13C_JS + f'''
                window.__n0 = window.__toasts.length;
                window.__hold = 1;
                const back = cmd({{ type: 'resume' }});
                const held = await heldOne('__gate');
                {act}
                const during = look();
                free('__gate');
                await back;
                window.__failFor = '';
                await untilH1({json.dumps(h1)});
                return {{ held, during, ...look() }};
            ''')
            h13c_prefs_before = page_js(cdp, "try { return localStorage.getItem('rv-prefs'); } catch (e) { return null; }")
            h13c = {'h1Count': h13c_html_before.count(H13C_H1), 'emitCount': h13c_html_before.count(H13C_EMIT)}
            h13c_scripts = [cdp.send('Page.addScriptToEvaluateOnNewDocument', {'source': s})['identifier'] for s in (H13B_SCRIPT, H13C_SCRIPT)]
            try:
                h13c['front'] = h13b_front()
                # 첫 번째 돌아오기에 새 HTML: 처음 연 그대로 → 상태를 바꾼 뒤 → 왼쪽 목록에서 화면을 고른 뒤 → 그 화면의 파일 이름이 바뀜 → [버전]에서 작업본을 고른 뒤
                h13c_edit('0')
                h13c['opened'] = h13c_open('v=work', '공지 0')
                h13c_edit('1')
                h13c['asOpened'] = h13c_resume('공지 1')
                h13c['pressed'] = page_js(cdp, H13C_JS + "const i0 = window.__ipc.length; fdoc().getElementById('more').click(); await wait(300); fdoc().defaultView.Demo.reset(); return acts(i0);")
                page_js(cdp, H13C_JS + "await cmd({ type: 'state', state: 'empty' }); await until(() => look().state === 'empty', 3000);")
                h13c_edit('2')
                h13c['afterState'] = h13c_resume('공지 2')
                h13c['screenOpened'] = page_js(cdp, H13C_JS + "const i0 = window.__ipc.length; await cmd({ type: 'screen', id: 'UI-EX-020' }); await untilH1('보관한 공지 2'); return acts(i0);")
                h13c_edit('3')
                h13c['afterScreen'] = h13c_resume('보관한 공지 3')
                h13c_edit('4', second_file='ex-021.html')
                h13c['afterRename'] = h13c_resume('보관한 공지 4')
                h13c_open('v=v0.1', '공지')
                page_js(cdp, H13C_JS + "await cmd({ type: 'version', id: 'work' }); await untilH1('공지 4');")
                h13c_edit('5')
                h13c['afterVersion'] = h13c_resume('공지 5')
                # 고정 버전: 보던 문서와 상태를 그대로 두고 원본을 다시 받지 않는다
                h13c_open('v=v0.1', '공지')
                h13c_edit('6')
                h13c['fixed'] = page_js(cdp, H13C_JS + '''
                    await cmd({ type: 'state', state: 'empty' });
                    await until(() => look().state === 'empty', 3000);
                    const doc = fdoc(), reqs = window.__modelReqs.length;
                    await cmd({ type: 'resume' });
                    await wait(900);
                    return { sameDoc: fdoc() === doc, modelReqs: window.__modelReqs.length - reqs, ...look() };
                ''')
                # 새 원본을 받는 사이 상태를 바꿈, 다른 화면으로 옮겨 상태를 바꿈
                h13c_open('v=work', '공지 6')
                h13c_edit('7')
                h13c['stateDuring'] = h13c_during('공지 7', "await cmd({ type: 'state', state: 'error' }); await until(() => look().state === 'error', 3000);")
                h13c_edit('8')
                h13c['screenDuring'] = h13c_during('보관한 공지 8', '''
                    await cmd({ type: 'screen', id: 'UI-EX-020' });
                    await untilH1('보관한 공지 8');
                    await cmd({ type: 'state', state: 'empty' });
                    await until(() => look().state === 'empty', 3000);
                ''')
                # 새 원본을 받는 사이 고른 버전(v0.1)을 받지 못함(503), 보기를 회의용으로 바꿈
                h13c_open('v=work', '공지 8')
                h13c_edit('9')
                h13c['versionFailed'] = h13c_during('공지 9', '''
                    window.__failFor = 'v0.1';
                    await cmd({ type: 'version', id: 'v0.1' });
                    await until(() => window.__toasts.length > window.__n0, 4000);
                ''')
                h13c_edit('10')
                h13c['viewDuring'] = h13c_during('공지 10', "await cmd({ type: 'view', view: 'external' }); await until(() => look().title === '공지 목록 10', 4000);")
                # 세션을 골라 그 세션의 버전(v0.1)을 받는 사이 작업 탭에 다녀왔고, 그 버전을 받지 못해(503) 작업본으로 되돌아온다
                h13c_open('v=work', '공지 10')
                h13c_edit('11')
                h13c['leaveFailed'] = page_js(cdp, H13C_JS + f'''
                    window.__n0 = window.__toasts.length;
                    window.__hold = 1; window.__failFor = 'v0.1';
                    const pick = cmd({{ type: 'session', id: {json.dumps(h_sid)} }});
                    const held = await heldOne('__gate');
                    const back = cmd({{ type: 'resume' }});
                    await wait(500);
                    free('__gate');
                    await pick;
                    await back;
                    window.__failFor = '';
                    await untilH1('공지 11');
                    return {{ held, ...look() }};
                ''')
                # 문서를 연 채 돌아온 뒤 보던 화면으로 감
                h13c_open('v=work', '공지 11')
                h13c['docOpened'] = page_js(cdp, H13C_JS + '''
                    await cmd({ type: 'screen', id: 'UI-EX-010', state: 'normal' });
                    await wait(400);
                    await cmd({ type: 'doc', id: window.__ipc.filter((m) => m.type === 'docs').at(-1).docs[0].id });
                    return Boolean(await until(lastDoc, 3000));
                ''')
                h13c_edit('12')
                h13c['docResumed'] = page_js(cdp, H13C_JS + '''
                    const i0 = window.__ipc.length;
                    await cmd({ type: 'resume' });
                    await wait(900);
                    const doc = lastDoc(), told = acts(i0);
                    await cmd({ type: 'screen', id: 'UI-EX-010', state: 'normal' });
                    await untilH1('공지 12');
                    return { doc, ...look(), acts: told };
                ''')
                # 화면이 없는 시스템 단계를 연 채 돌아옴
                h13c['stepResumed'] = page_js(cdp, H13C_JS + '''
                    const lastStep = () => window.__ipc.filter((m) => m.type === 'view').at(-1)?.step ?? null;
                    await cmd({ type: 'step', id: 'PR-EX-01-02' });
                    await until(lastStep, 3000);
                    const old = fdoc(), i0 = window.__ipc.length;
                    await cmd({ type: 'resume' });
                    const reread = Boolean(await until(() => fdoc() !== old && fdoc().readyState === 'complete', 4000));
                    await wait(500);
                    return { step: lastStep(), reread, acts: acts(i0) };
                ''')
                # 백엔드 모드로 돌아와 새 원본을 받는 사이 시연으로 나갔다가 다시 백엔드 모드로
                h13c_open('v=work', '공지 12')
                H13C_CARD = '''const card = () => line(insp()?.querySelector('.bx-api-card[data-if="IF-EX-01"]'));'''
                h13c['apiBefore'] = page_js(cdp, H13C_JS + H13C_CARD + "await cmd({ type: 'mode', mode: 'backend' }); await until(() => card().includes('로그인한 사용자 12'), 9000); await wait(300); return card();")
                h13c_edit('13')
                h13c['backendLeft'] = h13c_during('공지 13', "await cmd({ type: 'mode', mode: 'demo' }); await wait(200);")
                h13c['backendAgain'] = page_js(cdp, H13C_JS + H13C_CARD + '''
                    const reqs = window.__bundleReqs;
                    await cmd({ type: 'mode', mode: 'backend' });
                    await until(() => card().includes('로그인한 사용자 13'), 4000);
                    return { card: card(), bundleReqs: window.__bundleReqs - reqs, ...look() };
                ''')
                # 앱이 둘째 세션을 보내고(요청을 붙잡음) 이어서 [백엔드 API]와 API 코멘트의 대상을 보낸다
                H13C_HOLD_SID2 = f'''
                    window.__n0 = window.__toasts.length;
                    const i0 = window.__ipc.length;
                    window.__holdSession = {json.dumps(h13b_sid2)};
                    const pick = cmd({{ type: 'session', id: {json.dumps(h13b_sid2)} }});
                    const held = await heldOne('__sessGate');
                '''
                H13C_FREE_SID2 = f'''
                    free('__sessGate');
                    await pick;
                    await until(() => $('sel-session').value === {json.dumps(h13b_sid2)}, 4000);
                    await wait(1000);
                '''
                h13c_open(f'v=v0.1&s={urllib.parse.quote(h_sid)}', '공지')
                h13c['focusHeld'] = page_js(cdp, H13C_JS + H13C_HOLD_SID2 + '''
                    void cmd({ type: 'mode', mode: 'backend' });
                    void cmd({ type: 'focus', target: { type: 'interface', id: 'IF-EX-02', label: '알림 구독 목록', screen: '', state: '' } });
                    await until(() => apiShown() === 'IF-EX-02', 4000);
                    const during = { api: apiShown(), ...look() };
                ''' + H13C_FREE_SID2 + 'return { held, during, api: apiShown(), doc: lastDoc(), ...look() };')
                # 코멘트 모드에서 앱이 둘째 세션을 보내고(요청을 붙잡음) 이어서 [시연]과 [디자인 린트]를 보낸다
                h13c_open(f'v=v0.1&s={urllib.parse.quote(h_sid)}', '공지')
                h13c['lintHeld'] = page_js(cdp, H13C_JS + '''
                    const lintOn = () => Boolean(document.querySelector('.is-lint'));
                    await cmd({ type: 'mode', mode: 'comment' });
                    const before = look();
                ''' + H13C_HOLD_SID2 + '''
                    void cmd({ type: 'mode', mode: 'demo' });
                    void cmd({ type: 'lint' });
                    await until(lintOn, 3000);
                    const during = { lint: lintOn(), ...look() };
                ''' + H13C_FREE_SID2 + '''
                    return { before, held, during, lint: lintOn(), told: window.__ipc.slice(i0).filter((m) => m.type === 'lint').map((m) => m.active), ...look() };
                ''')
                # 이어서 [시연]만, 또는 [시연] 뒤 다시 [코멘트]를 보내고 화면의 [더 보기]를 누른다
                h13c['pressDemo'] = h13c_press_held('demo')
                h13c['pressBack'] = h13c_press_held('demo', 'comment')
                # 브라우저: 받아 오기의 세션 답이 늦는 사이 코멘트를 등록한다
                H13C_TEXT = '받아 오기 답이 늦는 사이 등록하는 회귀 시험'
                h_collect_errors()
                open_as(cdp, 'admin', f'/p/notice-h/?e2e-no-meeting=1&e2e-manual-poll=1&e2e-prefs={h13b_prefs(h_sid)}')
                h13c['latePoll'] = page_js(cdp, H13C_JS + f'''
                    await until(() => $('sel-session').value === {json.dumps(h_sid)}, 8000);
                    $('mode-comment').click();
                    // 화면에 묶이지 않은 의견은 '전체' 범위에서 보인다
                    document.querySelector('[data-scope="all"]').click();
                    const btn = (t) => [...$('composer').querySelectorAll('button')].find((b) => b.textContent === t);
                    const listed = () => [...$('comment-list').querySelectorAll('article .text')].some((e) => e.textContent === {json.dumps(H13C_TEXT)});
                    (await until(() => btn('전체 의견'), 4000)).click();
                    const ta = await until(() => $('composer').querySelector('textarea'), 4000);
                    ta.value = {json.dumps(H13C_TEXT)};
                    ta.dispatchEvent(new Event('input'));
                    window.__lateSession = {json.dumps(h_sid)};
                    window.__poll();
                    const held = await heldOne('__lateGate');
                    btn('등록').click();
                    await until(listed, 6000);
                    await wait(300);
                    const posted = listed();
                    free('__lateGate');
                    await wait(800);
                    const afterLate = listed();
                    window.__poll();
                    await wait(800);
                    return {{ held, posted, afterLate, afterNext: listed() }};
                ''')
                # 이 장면이 단 코멘트는 지워 둔다(뒤 장면이 보는 세션 내용이 달라지지 않게)
                h13c_posted = [cm for cm in ((c.call('admin', 'GET', f'/p/notice-h/api/sessions/{h_sid}')[1] or {}).get('comments') or []) if cm.get('text') == H13C_TEXT]
                h13c['cleaned'] = len(h13c_posted) == 1 and all(c.call('admin', 'DELETE', f"/p/notice-h/api/sessions/{h_sid}/comments/{cm['id']}")[0] == 200 for cm in h13c_posted)
                h_collect_errors()
            finally:
                for h13c_script in h13c_scripts:
                    cdp.send('Page.removeScriptToEvaluateOnNewDocument', {'identifier': h13c_script})
                # 이 장면이 바꾼 작업본과 브라우저 저장값(rv-prefs)을 되돌린다
                write_text(h_model_path, h13c_model_before)
                write_text(h13c_html_path, h13c_html_before)
                for h13c_path in h13c_added:
                    if os.path.exists(h13c_path):
                        os.remove(h13c_path)
                page_js(cdp, f"const v = {json.dumps(h13c_prefs_before)}; if (v === null) localStorage.removeItem('rv-prefs'); else localStorage.setItem('rv-prefs', v); return true;")
            h13c_seen = lambda st: (st['h1'], st['title'], st['screen'], st['state'])
            H13C_MODEL_FAIL = '설계 원본을 잠시 읽지 못했습니다'
            h13c_first = {k: h13c[k] for k in ('h1Count', 'opened', 'asOpened', 'afterState', 'afterScreen', 'afterRename', 'afterVersion')}
            check("앱에서 작업본을 보다가 작업 탭에서 고치고 돌아오면 첫 번째에 새 HTML 과 새 화면 이름이 보이고 보던 화면·상태를 지킴(처음 연 그대로 · 상태를 바꾼 뒤 · "
                  "왼쪽 목록에서 화면을 고른 뒤 · 그 화면의 파일 이름이 바뀐 때 · [버전]에서 작업본을 고른 뒤)",
                  h13c['h1Count'] == 1 and h13c['front'] == 'visible' and h13c_seen(h13c['opened']) == ('공지 0', '공지 목록 0', 'UI-EX-010', 'normal')
                  and h13c_seen(h13c['asOpened']) == ('공지 1', '공지 목록 1', 'UI-EX-010', 'normal') and h13c_seen(h13c['afterState']) == ('공지 2', '공지 목록 2', 'UI-EX-010', 'empty')
                  and h13c_seen(h13c['afterScreen']) == ('보관한 공지 3', '공지 보관함 3', 'UI-EX-020', 'normal')
                  and h13c_seen(h13c['afterRename']) == ('보관한 공지 4', '공지 보관함 4', 'UI-EX-020', 'normal') and h13c['afterRename']['file'] == 'work/screens/ex-021.html'
                  and h13c_seen(h13c['afterVersion']) == ('공지 5', '공지 목록 5', 'UI-EX-010', 'normal')
                  and all(h13c[k]['version'] == 'work' and h13c[k]['toasts'] == [] for k in ('asOpened', 'afterState', 'afterScreen', 'afterRename', 'afterVersion')),
                  h13c_first)
            check('고정 버전(v0.1)을 보다가 작업 탭에 다녀오면 보던 화면 문서와 상태를 그대로 두고 원본을 다시 받지 않음',
                  h13c['fixed']['sameDoc'] is True and h13c['fixed']['modelReqs'] == 0 and h13c['fixed']['version'] == 'v0.1'
                  and h13c_seen(h13c['fixed']) == ('공지', '공지 목록', 'UI-EX-010', 'empty') and h13c['fixed']['toasts'] == [],
                  h13c['fixed'])
            check('작업 탭에서 돌아와 새 원본을 받는 사이 상태를 바꾸거나 다른 화면으로 옮겨 상태를 바꾸면, 새 HTML 로 바뀐 뒤에도 바꾼 화면·상태가 남음',
                  h13c['stateDuring']['held'] is True and h13c['stateDuring']['during']['state'] == 'error' and h13c_seen(h13c['stateDuring']) == ('공지 7', '공지 목록 7', 'UI-EX-010', 'error')
                  and h13c['screenDuring']['held'] is True and h13c['screenDuring']['during']['state'] == 'empty'
                  and h13c_seen(h13c['screenDuring']) == ('보관한 공지 8', '공지 보관함 8', 'UI-EX-020', 'empty'),
                  {k: h13c[k] for k in ('stateDuring', 'screenDuring')})
            check('작업 탭에서 돌아와 새 원본을 받는 사이 고른 버전(v0.1)을 받지 못하면(503) 그 까닭만 알리고 새 작업본이 보임',
                  h13c['versionFailed']['held'] is True and h13c_seen(h13c['versionFailed']) == ('공지 9', '공지 목록 9', 'UI-EX-010', 'normal')
                  and h13c['versionFailed']['version'] == 'work' and h13c['versionFailed']['toasts'] == [H13C_MODEL_FAIL],
                  h13c['versionFailed'])
            check('작업 탭에서 돌아와 새 원본을 받는 사이 보기를 회의용으로 바꾸면 고른 보기를 지키면서 새 HTML 이 보임',
                  h13c['viewDuring']['held'] is True and h13c['viewDuring']['view'] == 'external' and h13c['viewDuring']['version'] == 'work'
                  and h13c_seen(h13c['viewDuring']) == ('공지 10', '공지 목록 10', 'UI-EX-010', 'normal') and h13c['viewDuring']['toasts'] == [],
                  h13c['viewDuring'])
            check('작업본에서 고른 세션의 버전(v0.1)을 받는 사이 작업 탭에 다녀왔고 그 버전을 받지 못해(503) 작업본으로 되돌아와도, 고른 세션을 두고 새 작업본이 보임',
                  h13c['leaveFailed']['held'] is True and h13c['leaveFailed']['version'] == 'work' and h13c['leaveFailed']['session'] == h_sid
                  and h13c_seen(h13c['leaveFailed']) == ('공지 11', '공지 목록 11', 'UI-EX-010', 'normal') and h13c['leaveFailed']['toasts'] == [H13C_MODEL_FAIL],
                  h13c['leaveFailed'])
            check('문서를 연 채 작업 탭에 다녀오면 문서를 그대로 두고, 보던 화면으로 갈 때 새 HTML 이 보임',
                  h13c['docOpened'] is True and h13c['docResumed']['doc'] is not None and h13c_seen(h13c['docResumed']) == ('공지 12', '공지 목록 12', 'UI-EX-010', 'normal'),
                  h13c['docResumed'])
            h13c_quiet = ('asOpened', 'afterState', 'afterScreen', 'afterRename', 'afterVersion', 'docResumed', 'stepResumed')
            check('작업 탭에서 돌아와 다시 읽은 화면이 열리며 저절로 낸 동작은 앱에 알리지 않음(보던 화면 · 파일 이름이 바뀐 화면 · 문서나 시스템 단계에 가려진 화면). '
                  '사람이 화면을 열 때와 돌아온 뒤 [더 보기]를 누를 때의 동작은 한 번씩 알림',
                  h13c['emitCount'] == 1 and all(h13c[k]['acts'] == [] for k in h13c_quiet) and h13c['stepResumed']['step'] == 'PR-EX-01-02' and h13c['stepResumed']['reread'] is True
                  and h13c['screenOpened'] == ['UI-EX-020'] and h13c['pressed'] == ['UI-EX-010'],
                  {**{k: h13c[k]['acts'] for k in h13c_quiet}, **{k: h13c[k] for k in ('emitCount', 'stepResumed', 'screenOpened', 'pressed')}})
            check('백엔드 모드로 작업 탭에서 돌아와 새 원본을 받는 사이 시연으로 나갔다가 다시 백엔드 모드로 가면 API 내용을 새로 받아 고친 내용(부르는 사람)이 보임',
                  '로그인한 사용자 12' in h13c['apiBefore'] and h13c['backendLeft']['held'] is True and h13c['backendLeft']['mode'] == 'demo' and h13c['backendLeft']['h1'] == '공지 13'
                  and h13c['backendAgain']['mode'] == 'backend' and '로그인한 사용자 13' in h13c['backendAgain']['card'] and h13c['backendAgain']['bundleReqs'] >= 1,
                  {k: h13c[k] for k in ('apiBefore', 'backendLeft', 'backendAgain')})
            check('앱이 세션을 바꾸고 그 세션을 받는 사이 [백엔드 API]와 API 코멘트를 누르면, 문서로 가지 않고 백엔드 모드에서 누른 API 를 골라 세션을 받은 뒤에도 그대로 둠',
                  h13c['focusHeld']['held'] is True and h13c['focusHeld']['during']['mode'] == 'backend' and h13c['focusHeld']['during']['api'] == 'IF-EX-02'
                  and h13c['focusHeld']['during']['session'] == h_sid and h13c['focusHeld']['session'] == h13b_sid2 and h13c['focusHeld']['mode'] == 'backend'
                  and h13c['focusHeld']['api'] == 'IF-EX-02' and h13c['focusHeld']['doc'] is None and h13c['focusHeld']['toasts'] == [],
                  h13c['focusHeld'])
            check('코멘트 모드에서 앱이 세션을 바꾸고 그 세션을 받는 사이 [시연]과 [디자인 린트]를 누르면, 거절하지 않고 린트를 열어 세션을 받은 뒤에도 그대로 둠',
                  h13c['lintHeld']['before']['mode'] == 'comment' and h13c['lintHeld']['held'] is True
                  and h13c['lintHeld']['during']['lint'] is True and h13c['lintHeld']['during']['mode'] == 'demo' and h13c['lintHeld']['during']['session'] == h_sid
                  and h13c['lintHeld']['lint'] is True and h13c['lintHeld']['mode'] == 'demo' and h13c['lintHeld']['session'] == h13b_sid2
                  and h13c['lintHeld']['told'] == [True] and h13c['lintHeld']['toasts'] == [],
                  h13c['lintHeld'])
            # 누른 뒤와 세션을 받은 뒤: 보이는 공지 수, 앱에 알린 동작·코멘트 대상·모드, 모드, 세션
            h13c_pressed = lambda st: [(v['rows'], v['acts'], v['targets'], v['modes'], v['mode'], v['session'], v['toasts']) for v in (st['during'], st['after'])] if st else None
            check('코멘트 모드에서 앱이 세션을 바꾸고 그 세션을 받는 사이 [시연]을 누른 뒤 화면의 [더 보기]를 누르면, 코멘트 대상으로 잡지 않고 시연대로 공지를 더 보이며 '
                  '앱에는 세션을 받은 뒤 시연 모드를 한 번 알림',
                  h13c_pressed(h13c['pressDemo']) == [(6, ['UI-EX-010'], [], [], 'demo', h_sid, []), (6, ['UI-EX-010'], [], ['demo'], 'demo', h13b_sid2, [])],
                  h13c['pressDemo'])
            check('코멘트 모드에서 앱이 세션을 바꾸고 그 세션을 받는 사이 [시연]을 눌렀다가 [코멘트]로 되돌린 뒤 화면의 [더 보기]를 누르면, 그 요소가 코멘트 대상이 되고 '
                  '앱에는 세션을 받은 뒤 코멘트 모드만 알림',
                  h13c_pressed(h13c['pressBack']) == [(3, [], ['UI-EX-010-02'], [], 'comment', h_sid, []), (3, [], ['UI-EX-010-02'], ['comment'], 'comment', h13b_sid2, [])],
                  h13c['pressBack'])
            check('브라우저에서 받아 오기의 세션 답이 늦는 사이 코멘트를 등록하면, 늦게 온 옛 답이 방금 등록한 코멘트를 목록에서 지우지 않음',
                  h13c['latePoll'] == {'held': True, 'posted': True, 'afterLate': True, 'afterNext': True} and h13c['cleaned'] is True,
                  {'latePoll': h13c['latePoll'], 'cleaned': h13c['cleaned']})

            # H14) 실행(simulate) 응답을 기다리는 사이 다른 API 로 옮기면, 늦게 온 앞 API 의 응답은 결과뿐 아니라 호출 흐름도 다시 재생하지 않는다
            #      (호출 흐름 카드·흐름 기록이 지금 고른 API 와 어긋나지 않게). 기다리지 않은 실행은 그 API 의 동작 흐름을 재생한다
            h_open('work', 'IF-EX-02', '실행')
            h14 = page_js(cdp, '''
                window.__holdSim = false; window.__simGate = [];
                const orig = window.fetch;
                window.fetch = async (url, opts) => {
                  const res = await orig(url, opts);
                  if (String(url).includes('/api/backend/simulate') && window.__holdSim) await new Promise((r) => window.__simGate.push(r));
                  return res;
                };
                const flowText = () => $('flow-current').textContent;
                const idle = () => insp().querySelector('[data-fk="rn-run"]') && !insp().querySelector('[data-fk="rn-run"]').disabled;
                insp().querySelector('[data-fk="rn-run"]').click();
                await until(() => flowText().includes('새 공지 알림 메일 발송') && idle(), 8000);
                const played = flowText();
                // 공지 목록(IF-EX-01)을 실행하고, 응답을 잡아 둔 채 알림 구독 목록(IF-EX-02)으로 옮긴다
                await pickApi('IF-EX-01');
                tabBtn('실행').click();
                await wait(200);
                window.__holdSim = true;
                insp().querySelector('[data-fk="rn-run"]').click();
                const held = await until(() => window.__simGate.length > 0, 8000);
                await pickApi('IF-EX-02');
                const before = flowText();
                let changed = 0;
                const obs = new MutationObserver(() => changed++);
                obs.observe($('flow-current'), { childList: true, subtree: true });
                window.__holdSim = false;
                window.__simGate.splice(0).forEach((r) => r());
                await until(idle, 8000);
                await wait(600);
                obs.disconnect();
                return { played, held: Boolean(held), before, after: flowText(), changed, shown: shownIf() };
            ''')
            check("실행 응답을 기다리는 사이 다른 API 로 옮기면 늦게 온 앞 API(공지 목록)의 응답은 호출 흐름을 다시 재생하지 않음(흐름 카드가 지금 고른 API 와 어긋나지 않음) · 기다리지 않은 실행은 그 API 의 흐름을 재생",
                  '새 공지 알림 메일 발송' in h14.get('played', '') and h14.get('held') is True and h14.get('changed') == 0 and h14.get('after') == h14.get('before')
                  and '공지 목록 조회' not in h14.get('after', '') and h14.get('shown') == 'IF-EX-02',
                  h14)
            h_collect_errors()
            check('인스펙터 회귀 시험(H) 동안 JS 오류 0건', h_js_errors == [], h_js_errors)

            # P1) 브라우저 로그인 화면(포털): 상태마다 맞는 폼 하나만 보인다(숨긴 폼이 폼 배치(grid)에 밀려 보이지 않음).
            #     처음 비밀번호를 바꾼 직후 내 정보를 받지 못하면(서버에 닿지 못함) 비밀번호 바꾸기 폼을 숨기고, 바뀌었다는 안내와 로그인 폼만 남긴다.
            #     서버에 닿지 못한 오류는 브라우저의 영어 글 대신 알린다
            P1_STATE = '''
                const shown = (id) => Boolean($(id)) && getComputedStyle($(id)).display !== 'none';
                return { login: shown('login'), first: shown('first-password'), home: shown('home'), error: shown('error') ? $('error').textContent : '',
                         notice: shown('notice') ? $('notice').textContent : '', errors: window.__p1Errors || [] };
            '''
            P1_ERRORS = "window.__p1Errors = []; window.addEventListener('error', (e) => window.__p1Errors.push(String(e.message))); window.addEventListener('unhandledrejection', (e) => window.__p1Errors.push(String(e.reason)));"
            p1_user = expect('포털 시험 계정 생성(처음 비밀번호)', 'admin', 'POST', '/api/users', 201, {'email': 'portal-first@test.example', 'name': '포털 시험', 'password': 'portal-first-pass-01'})
            cdp.send('Network.clearBrowserCookies')
            cdp.send('Page.navigate', {'url': f'{SERVER_URL}/'})
            p1 = {'start': page_js(cdp, "await until(() => document.readyState === 'complete' && $('login') && !$('login').hidden, 8000); await wait(300);" + P1_ERRORS + P1_STATE)}
            page_js(cdp, "$('email').value = 'portal-first@test.example'; $('password').value = 'portal-first-pass-01'; $('login').requestSubmit();")
            p1['first'] = page_js(cdp, "await until(() => !$('first-password').hidden, 8000); await wait(300);" + P1_STATE)
            # 비밀번호를 바꾸는 요청은 보내고, 바로 뒤의 내 정보 요청만 서버에 닿지 못한 것처럼 한다(서버를 다시 띄우는 중)
            page_js(cdp, '''
                window.__origFetch = window.fetch.bind(window);
                window.fetch = (url, opts) => (String(url) === '/api/me' ? Promise.reject(new TypeError('Failed to fetch')) : window.__origFetch(url, opts));
                $('new-password').value = 'portal-own-pass-0001'; $('new-password-again').value = 'portal-own-pass-0001';
                $('first-password').requestSubmit();
            ''')
            p1['changed'] = page_js(cdp, "await until(() => !$('login').hidden, 8000); await wait(300);" + P1_STATE)
            # 로그인 요청도 서버에 닿지 못하면 영어 글 대신 알린다
            p1['offline'] = page_js(cdp, '''
                window.fetch = () => Promise.reject(new TypeError('Failed to fetch'));
                $('email').value = 'portal-first@test.example'; $('password').value = 'portal-own-pass-0001';
                $('login').requestSubmit();
                await until(() => !$('error').hidden, 6000);
                await wait(200);
            ''' + P1_STATE)
            # 안내대로 새 비밀번호로 로그인하면 프로젝트 목록만 보인다
            p1['home'] = page_js(cdp, '''
                window.fetch = window.__origFetch;
                $('email').value = 'portal-first@test.example'; $('password').value = 'portal-own-pass-0001';
                $('login').requestSubmit();
                await until(() => !$('home').hidden, 8000);
                await wait(300);
            ''' + P1_STATE)
            expect('포털 시험 계정을 멈춤(뒤 시험에 남지 않게)', 'admin', 'PATCH', f'/api/users/{p1_user["id"]}', 200, {'active': False})
            check('브라우저 로그인 화면을 처음 열면 로그인 폼만 보이고 처음 비밀번호 폼·프로젝트 목록은 숨겨짐',
                  p1['start'].get('login') is True and p1['start'].get('first') is False and p1['start'].get('home') is False, p1['start'])
            check('처음 비밀번호로 로그인하면 비밀번호 바꾸기 폼만 보이고 로그인 폼은 숨겨짐',
                  p1['first'].get('first') is True and p1['first'].get('login') is False and p1['first'].get('home') is False, p1['first'])
            check("처음 비밀번호를 바꾼 직후 내 정보를 받지 못하면 바꾸기 폼을 숨기고 '비밀번호를 바꿨습니다. 새 비밀번호로 다시 로그인하십시오.'와 로그인 폼만 남김(영어 오류 글 없음)",
                  p1['changed'].get('login') is True and p1['changed'].get('first') is False and p1['changed'].get('home') is False
                  and p1['changed'].get('notice') == '비밀번호를 바꿨습니다. 새 비밀번호로 다시 로그인하십시오.' and p1['changed'].get('error') == '',
                  p1['changed'])
            check("서버에 닿지 못한 로그인은 브라우저의 영어 글('Failed to fetch') 대신 '서버에 연결하지 못했습니다. 잠시 뒤 다시 시도하십시오'로 알림",
                  p1['offline'].get('error') == '서버에 연결하지 못했습니다. 잠시 뒤 다시 시도하십시오' and p1['offline'].get('first') is False, p1['offline'])
            check('새 비밀번호로 로그인하면 프로젝트 목록만 보이고 두 폼은 숨겨짐 · 로그인 화면 시험 동안 JS 오류 0건',
                  p1['home'].get('home') is True and p1['home'].get('login') is False and p1['home'].get('first') is False and p1['home'].get('errors') == [],
                  p1['home'])

            # F12) 고객: 회의용 보기의 인스펙터에는 코드 에이전트 지시문 탭과 작업 방식·도구 표기가 없음
            open_as(cdp, 'cust', '/p/conduit-ade/')
            cust_ui = page_js(cdp, f'''
                $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'));
                await wait(300);
                const tabs = [...insp().querySelectorAll('.bx-tabs button')].map((b) => b.textContent.trim());
                // 백엔드 API 목록 카드: 기존 API 대응(AS-IS) 표시는 내부용 보기에서만 있다(UX-33)
                const allApis = btnIn(insp().querySelector('.bx-toolbar'), '전체 API');
                const wasAll = allApis?.getAttribute('aria-pressed') === 'true';
                if (allApis && !wasAll) {{ allApis.click(); await wait(200); }}
                const apiCards = insp().querySelectorAll('.bx-api-card').length;
                const asIsApiChips = insp().querySelectorAll('.bx-api-card .chip.as-is').length;
                // 뒤의 검사는 처음 범위(이 화면 API)로 본다
                if (!wasAll) {{ insp().querySelector('[data-fk="scope-screen"]')?.click(); await wait(200); }}
                const texts = await shownTexts();
                const leakWords = leaksIn(texts, ['작업본']);
                // '응답 확인' 탭의 응답 상태 목록은 '페이로드' 탭과 같은 한국어 이름
                tabBtn('페이로드').click(); await wait(150);
                const payloadChips = [...insp().querySelectorAll('[data-fk="scenario"] option')].map((b) => b.textContent.trim());
                tabBtn('응답 확인').click(); await wait(150);
                const runnerChips = [...insp().querySelectorAll('[data-fk="scenario"] option')].map((b) => b.textContent.trim());
                // POST 의 요청 본문이 JSON 이 아니면 한국어 칸 이름 그대로 알린다
                await pickApi({json.dumps(post_art_if['id'])});
                tabBtn('응답 확인').click();
                const body = await until(() => insp().querySelector('[data-fk="rn-body"]'));
                const toasts = [];
                const tobs = new MutationObserver(() => {{ if (!$('toast').hidden && $('toast').textContent) toasts.push($('toast').textContent); }});
                tobs.observe($('toast'), {{ childList: true, subtree: true, characterData: true, attributes: true }});
                body.value = '{{ 잘못된 JSON'; body.dispatchEvent(new Event('input'));
                insp().querySelector('[data-fk="rn-run"]').click();
                await wait(400);
                tobs.disconnect();
                return {{ tabs, leakWords, leakLines: leakWords.map((p) => texts.flatMap((t) => t.split('\\n')).find((l) => new RegExp(p).test(l))),
                         hasFeedev: texts.some((t) => t.includes('FEEDEV')), hasAgent: texts.some((t) => t.includes('에이전트')), hint: $('mode-hint').textContent,
                         backendTitle: $('mode-backend').title, payloadChips, runnerChips, toasts, apiCards, asIsApiChips, errors: window.__e2eErrors || [] }};
            ''')
            check('고객 화면: 백엔드 API 목록 카드에 기존 API 대응(AS-IS) 표시가 없음(내부용 보기에서만 보임)',
                  cust_ui.get('apiCards', 0) > 0 and cust_ui.get('asIsApiChips') == 0,
                  {k: cust_ui.get(k) for k in ('apiCards', 'asIsApiChips')})
            check('고객 화면의 인스펙터에는 코멘트 · 에이전트 탭이 없고 FEEDEV·에이전트 표기가 없음',
                  '코멘트 · 에이전트' not in cust_ui['tabs'] and len(cust_ui['tabs']) == 3 and cust_ui['hasFeedev'] is False and cust_ui['hasAgent'] is False
                  and cust_ui['errors'] == [],
                  cust_ui)
            check('고객 화면의 인스펙터·화면 배지·안내문과 툴팁(title)에 도구 표기(X-Ray·Mock·Drift·SYS://·onLoad·매트릭스)와 작업본·실호출·권한 안내·계약 수정·영어 덧말(OK·EMPTY·(Rules)·Request)이 없음',
                  cust_ui['leakWords'] == [] and cust_ui['hint'] == '화면 요소를 눌러 API 확인'
                  and cust_ui['backendTitle'] == '백엔드 API · 화면에 연동된 API 와 데이터 보기 (단축키 3 또는 B)',
                  cust_ui)
            check("'응답 확인' 탭의 응답 상태 목록은 '페이로드' 탭과 같은 한국어 이름이고, 요청 본문 오류 알림은 '요청 본문(JSON)이 올바른 JSON 형식이 아닙니다'",
                  len(cust_ui['runnerChips']) == 6 and cust_ui['runnerChips'] == cust_ui['payloadChips'] and cust_ui['runnerChips'][1:] == ['200 빈 데이터', '400 입력오류', '401 미인증', '403 권한없음', '500 서버오류']
                  and '요청 본문(JSON)이 올바른 JSON 형식이 아닙니다' in cust_ui['toasts'],
                  {k: cust_ui.get(k) for k in ('payloadChips', 'runnerChips', 'toasts')})
            # F12b) 고객: 확정 세션의 공유에서 뺀 코멘트는 목록·건수에 없고(UX-17), 화면 항목·호출 흐름 카드에 AS-IS 칩과 소스 경로가 없음(UX-33)
            cust_more = page_js(cdp, f'''
                $('mode-demo').click();
                await wait(400);
                if ($('sel-version').value !== 'v0.2') await selectVersion('v0.2');
                const ss = $('sel-session');
                ss.value = {json.dumps(bsid)}; ss.dispatchEvent(new Event('change'));
                await until(() => $('sel-session').value === {json.dumps(bsid)});
                document.querySelector('[data-scope="all"]')?.click();
                const listed = () => [...document.querySelectorAll('#comment-list article')].map((a) => a.querySelector('.mono')?.textContent || '');
                await until(() => listed().includes({json.dumps(basis_comment['id'])}), 6000);
                await wait(300);
                const ids = listed();
                // 원본 경로가 있는 화면(내부용 원본 기준)으로 가서 화면 항목과, 기존 API 를 부르는 동작의 호출 흐름 카드를 본다
                const openScreen = async (id) => {{
                  if (!id) return;
                  document.querySelector('[data-left="screens"]').click();
                  await wait(100);
                  [...document.querySelectorAll('#nav-screens .nav-item')].find((b) => b.querySelector('.s')?.textContent === id)?.click();
                  await until(() => $('screen').contentDocument?.body?.dataset.screen === id, 6000);
                  await wait(300);
                }};
                await openScreen({json.dumps((asis_pick or {}).get('screen', ''))});
                document.querySelector('[data-right="items"]').click();
                await wait(150);
                const play = [...document.querySelectorAll('#items button')].find((b) => b.textContent === '▶ ' + {json.dumps((asis_pick or {}).get('action', ''))})
                  || [...document.querySelectorAll('#items button')].find((b) => b.textContent.startsWith('▶ '));
                play?.click();
                await until(() => document.querySelector('#flow-current .card'), 4000);
                await wait(300);
                const flowText = document.querySelector('#flow-current')?.textContent || '';
                await openScreen({json.dumps((asis_screen or {}).get('id', ''))});
                document.querySelector('[data-right="items"]').click();
                await wait(150);
                return {{ ids, count: $('n-comments').textContent, pill: $('session-status').textContent,
                         asIsChips: document.querySelectorAll('#items .chip.as-is, #flow-current .chip.as-is').length, flow: flowText,
                         items: document.querySelector('#items')?.textContent || '', errors: window.__e2eErrors || [] }};
            ''')
            check('고객 화면: 확정 세션에서 공유에서 뺀 코멘트는 목록·건수·상태 표시에 없고 공유 대상 코멘트만 보임',
                  dropped_comment['id'] not in cust_more['ids'] and basis_comment['id'] in cust_more['ids'] and cust_more['count'] == str(len(cust_more['ids']))
                  and f"코멘트 {len(cust_more['ids'])}" in cust_more['pill'] and '철회한 요청' not in json.dumps(cust_more, ensure_ascii=False),
                  cust_more)
            cust_paths = [p for p in ((asis_pick or {}).get('file'), ((asis_screen or {}).get('internal') or {}).get('asIsSource')) if p]
            check('고객 화면: 화면 항목·호출 흐름 카드에 AS-IS 칩과 소스 경로가 없음',
                  cust_more['asIsChips'] == 0 and cust_more['flow'] != '' and bool(cust_paths)
                  and not any(p in cust_more['flow'] + cust_more['items'] for p in cust_paths) and cust_more['errors'] == [],
                  {**{k: cust_more.get(k) for k in ('asIsChips', 'flow', 'items', 'errors')}, 'paths': cust_paths})

            # F23) 계약 필드가 없는 API(실제 설계 저장소의 사본, 모든 API 가 그렇다): 고객에게는 '추가하거나'를 말하지 않고, 세션이 없으면 코멘트도 말하지 않음
            open_as(cdp, 'cust', '/p/isos/')
            isos_ui = page_js(cdp, '''
                $('mode-backend').click();
                await until(() => insp().querySelector('.bx-api-pick') && insp().querySelector('.bx-tabs'), 12000);
                await wait(300);
                tabBtn('페이로드').click(); await wait(200);
                const empty = insp().querySelector('[data-fk="fields-empty"]')?.textContent || '';
                const forms = insp().querySelectorAll('.bx-form').length;
                const texts = await shownTexts();
                return { empty, forms, session: $('sel-session').value, leakWords: leaksIn(texts, ['작업본']), errors: window.__e2eErrors || [] };
            ''')
            check("계약 필드가 없는 API 의 빈 안내는 고객에게 편집 칸이 없으니 '추가하거나'를 말하지 않고(세션이 없으면 코멘트도 말하지 않음), 툴팁까지 내부 표기가 없음",
                  isos_ui.get('forms') == 0 and isos_ui.get('empty', '').startswith('정의된 세부 필드가 없습니다.') and '추가하거나' not in isos_ui.get('empty', '')
                  and (isos_ui.get('session') or '코멘트' not in isos_ui.get('empty', '')) and isos_ui.get('leakWords') == [] and isos_ui.get('errors') == [],
                  isos_ui)
            cdp.close()
    else:
        # 크롬이 없으면 브라우저 단계(Phase E·F)를 돌리지 못한다. 알리고, 다 돌린 것으로 읽히지 않게 끝에 3으로 끝낸다
        print('건너뜀 · 브라우저 UI 시험(Phase E·F): 크롬을 찾지 못함. CHROME_PATH 에 크롬(또는 Chromium) 경로를 주십시오')
        if os.environ.get('FEEDEV_REQUIRE_CHROME') == '1':
            check('브라우저 UI 시험에 쓸 크롬이 있음(FEEDEV_REQUIRE_CHROME=1)', False, os.environ.get('CHROME_PATH', ''))
finally:
    if chrome_proc:
        chrome_proc.terminate()
        try:
            chrome_proc.wait(timeout=3)
        except Exception:
            chrome_proc.kill()
    if conduit_srv:
        conduit_srv.stop()
    for srv in (notice_srv, html_srv, big_srv, slow_srv, wrong_srv, *extra_srvs):
        if srv:
            srv.stop()
    if fake_git:
        fake_git.stop()
    shutil.rmtree(WORK, ignore_errors=True)

TITLE = '매트릭스 백엔드 ADE · RealWorld 오픈소스 실호출 · Chrome UI E2E'
if not chrome_bin and all(c.results):
    # 브라우저 단계를 건너뛰었으면 돌린 시험이 모두 통과했어도 3으로 끝낸다(run.sh 가 이어받는다)
    print(f'\n{TITLE} {len(c.results)}건 · 통과 {sum(c.results)} · 실패 0 · 건너뜀 브라우저 UI 시험(크롬 없음)')
    sys.exit(3)
c.finish(TITLE)
