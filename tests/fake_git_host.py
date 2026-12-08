#!/usr/bin/env python3
"""시험용 Git 호스트. GitHub, GitLab, Bitbucket 흉내를 한 포트에서 낸다.

- 저장소를 받고 올리는 길: `/<호스트>/<소유자>/<이름>.git/…` — 이 컴퓨터의 `git http-backend` 를 그대로 쓴다.
  토큰을 비밀번호로 받고, 호스트마다 정해진 사용자 이름 규칙을 지킨다.
- REST API: `/api/<호스트>/…` — 계정 확인, 저장소 목록, 병합 요청 만들기와 목록. 주소와 본문의 모양은 각 호스트의 공개 문서를 따른다.
  실제 호스트처럼 같은 가지에서 같은 기준 가지로 가는 열린 요청이 있으면 새로 만들지 않고 거절한다(GitHub 422, GitLab 409, Bitbucket 400).
  요청의 상태는 저장소에 맞춘다: 가지가 지워지면 닫히고(GitHub 처럼), 가지 머리가 기준 가지에 들어가면 병합된 것으로 본다.

실제 호스트를 대신하는 것이 아니다. FEEDEV 서버가 보내는 요청의 모양(주소, 인증, 본문)을 확인하는 데 쓴다.
토큰은 모두 이 파일에 적힌 가짜 값이다.
"""
import base64
import json
import os
import re
import subprocess
import threading
import urllib.parse
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# 호스트 → {토큰: 종류}. 종류: full(읽고 쓰고 API), readonly(받기만, API는 권한 없음), access(Bitbucket 저장소 접근 토큰: 계정 없음)
TOKENS = {
    'github': {'ghp_fakeGithubToken000000000001': 'full'},
    'gitlab': {'glpat-fakeGitlabToken00000001': 'full', 'glpat-fakeGitlabReadOnly0002': 'readonly', 'glpat-fakeGitlabRenewed00003': 'full'},
    'bitbucket': {'ATBBfakeBitbucketApiToken0001': 'full', 'ATCTfakeBitbucketAccess00002': 'access'},
}
BITBUCKET_EMAIL = 'tester@example.com'
ACCOUNTS = {'github': 'fake-octocat', 'gitlab': 'fake-gitlab-user', 'bitbucket': 'fake-bb-user'}


class FakeHost:
    def __init__(self, root):
        self.root = root  # <root>/<호스트>/<소유자>/<이름>.git
        self.log = []  # REST 요청 기록
        self.git_users = []  # (호스트, git 사용자 이름, 서비스)
        self.changes = {}  # 호스트 → 만든 병합 요청 수(번호로 쓴다)
        self.prs = {}  # 호스트 → 만든 병합 요청 [{number, repo, source, target, title, state(open·closed·merged), page}]
        self.pr_lock = threading.RLock()  # 병합 요청 목록과 그 상태를 맞추는 일
        self.fail_changes = {}  # 호스트 → 다음 몇 번의 병합 요청을 실패시킬지
        self.revoked = set()  # 못 쓰게 된 토큰
        self.lock = threading.Lock()
        self.server = None
        self.base = None

    def start(self):
        host = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def log_message(self, *args):
                pass

            def do_GET(self):
                host.handle(self)

            def do_POST(self):
                host.handle(self)

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.base = f'http://127.0.0.1:{self.server.server_address[1]}'
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self.base

    def stop(self):
        if self.server:
            self.server.shutdown()

    # ---- 공통 ---------------------------------------------------------------

    def kind(self, provider, token):
        return None if token in self.revoked else TOKENS.get(provider, {}).get(token)

    @staticmethod
    def read_body(req):
        if req.headers.get('Transfer-Encoding', '').lower() == 'chunked':
            out = b''
            while True:
                size = int(req.rfile.readline().split(b';')[0].strip() or b'0', 16)
                if size == 0:
                    req.rfile.readline()
                    return out
                out += req.rfile.read(size)
                req.rfile.readline()
        return req.rfile.read(int(req.headers.get('Content-Length') or 0))

    @staticmethod
    def send(req, status, body=b'', headers=None):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
            headers = {'Content-Type': 'application/json', **(headers or {})}
        req.send_response(status)
        for key, value in (headers or {}).items():
            req.send_header(key, value)
        req.send_header('Content-Length', str(len(body)))
        req.send_header('Connection', 'close')
        req.end_headers()
        req.wfile.write(body)
        req.close_connection = True

    def handle(self, req):
        parsed = urllib.parse.urlsplit(req.path)
        raw = [p for p in parsed.path.split('/') if p]
        try:
            if raw and raw[0] == 'api' and len(raw) >= 2:
                return self.rest(req, raw[1], raw[2:], parsed.query)
            if raw and raw[0] in TOKENS:
                return self.git(req, raw[0], '/' + '/'.join(raw[1:]), parsed.query)
            self.send(req, 404, {'message': 'Not Found'})
        except Exception as err:  # 시험 도중의 실수를 조용히 넘기지 않는다
            self.send(req, 500, {'message': f'fake host error: {err!r}'})

    # ---- git (smart HTTP) --------------------------------------------------

    def git(self, req, provider, path_info, query):
        body = self.read_body(req)
        header = req.headers.get('Authorization', '')
        if not header.startswith('Basic '):
            return self.send(req, 401, b'auth required', {'WWW-Authenticate': 'Basic realm="fake"'})
        user, _, token = base64.b64decode(header[6:]).decode().partition(':')
        kind = self.kind(provider, token)
        allowed = bool(kind) and bool(user)
        if provider == 'bitbucket' and kind:
            # API 토큰: 정해진 이름 둘 가운데 하나. 접근 토큰: x-token-auth 만
            allowed = user in ('x-bitbucket-api-token-auth', 'x-token-auth') if kind == 'full' else user == 'x-token-auth'
        if not allowed:
            return self.send(req, 401, b'bad credentials', {'WWW-Authenticate': 'Basic realm="fake"'})
        service = 'receive' if 'git-receive-pack' in path_info + query else 'upload'
        if service == 'receive' and kind == 'readonly':
            return self.send(req, 403, b'read only token')
        # 시험이 호스트 저장소를 바로 고친 것(병합·가지 지우기)을 다음 요청 전에 병합 요청의 상태에 맞춘다
        named = re.match(r'^/(.+?)\.git(?:/|$)', urllib.parse.unquote(path_info))
        if named:
            self.refresh(provider, named.group(1))
        with self.lock:
            self.git_users.append((provider, user, service))
        env = {
            'PATH': os.environ.get('PATH', ''),
            'GIT_PROJECT_ROOT': os.path.join(self.root, provider),
            'GIT_HTTP_EXPORT_ALL': '1',
            'REQUEST_METHOD': req.command,
            'PATH_INFO': urllib.parse.unquote(path_info),
            'QUERY_STRING': query,
            'CONTENT_TYPE': req.headers.get('Content-Type', ''),
            'CONTENT_LENGTH': str(len(body)),
            'REMOTE_USER': user,
            'REMOTE_ADDR': '127.0.0.1',
        }
        if req.headers.get('Content-Encoding'):
            env['HTTP_CONTENT_ENCODING'] = req.headers['Content-Encoding']
        if req.headers.get('Git-Protocol'):
            env['GIT_PROTOCOL'] = req.headers['Git-Protocol']
        out = subprocess.run(['git', 'http-backend'], input=body, env=env, capture_output=True).stdout
        head, _, payload = out.partition(b'\r\n\r\n')
        status, headers = 200, {}
        for line in head.decode('latin-1').split('\r\n'):
            key, _, value = line.partition(':')
            if key.lower() == 'status':
                status = int(value.strip().split()[0])
            elif key:
                headers[key] = value.strip()
        self.send(req, status, payload, headers)

    # ---- REST --------------------------------------------------------------

    def repos(self, provider):
        base = os.path.join(self.root, provider)
        out = []
        for folder, dirs, _ in os.walk(base):
            for d in list(dirs):
                if d.endswith('.git'):
                    out.append(os.path.relpath(os.path.join(folder, d), base)[:-4])
                    dirs.remove(d)
        return sorted(out)

    def has_branch(self, provider, repo, branch):
        git_dir = os.path.join(self.root, provider, repo + '.git')
        return subprocess.run(['git', '--git-dir', git_dir, 'rev-parse', '--verify', '--quiet', f'refs/heads/{branch}'], capture_output=True).returncode == 0

    # ---- 병합 요청 --------------------------------------------------------

    def tips(self, provider, repo):
        """저장소의 가지 → 머리 커밋. 저장소가 없으면 None"""
        git_dir = os.path.join(self.root, provider, repo + '.git')
        if not os.path.isdir(git_dir):
            return None
        out = subprocess.run(['git', '--git-dir', git_dir, 'for-each-ref', '--format=%(refname) %(objectname)', 'refs/heads'], capture_output=True, text=True).stdout
        return {ref[len('refs/heads/'):]: sha for ref, _, sha in (line.partition(' ') for line in out.splitlines())}

    def refresh(self, provider, repo):
        """열린 요청의 상태를 저장소에 맞춘다: 가지가 지워졌으면 닫힘, 가지 머리가 기준 가지에 들어갔으면 병합됨"""
        with self.pr_lock:
            live = [pr for pr in self.prs.get(provider, []) if pr['repo'] == repo and pr['state'] == 'open']
            tips = self.tips(provider, repo) if live else None
            if tips is None:
                return
            git_dir = os.path.join(self.root, provider, repo + '.git')
            for pr in live:
                source, target = tips.get(pr['source']), tips.get(pr['target'])
                if source is None:
                    pr['state'] = 'closed'
                elif target and pr.get('checked') != (source, target):
                    pr['checked'] = (source, target)
                    if subprocess.run(['git', '--git-dir', git_dir, 'merge-base', '--is-ancestor', source, target], capture_output=True).returncode == 0:
                        pr['state'] = 'merged'

    def open_pr(self, provider, repo, source, target):
        with self.pr_lock:
            return next((pr for pr in self.prs.get(provider, []) if pr['repo'] == repo and pr['source'] == source and pr['target'] == target and pr['state'] == 'open'), None)

    def add_pr(self, provider, repo, source, target, title):
        with self.pr_lock:
            number = self.changes[provider] = self.changes.get(provider, 0) + 1
            page = {'github': f'{self.base}/github/{repo}/pull/{number}', 'gitlab': f'{self.base}/gitlab/{repo}/-/merge_requests/{number}', 'bitbucket': f'{self.base}/bitbucket/{repo}/pull-requests/{number}'}[provider]
            pr = {'number': number, 'repo': repo, 'source': source, 'target': target, 'title': title, 'state': 'open', 'page': page}
            self.prs.setdefault(provider, []).append(pr)
            return pr

    def open_on_host(self, provider, repo, source, target, title='호스트에서 직접 만든 요청'):
        """사람이 호스트 화면에서 병합 요청을 직접 만든 것처럼 요청을 연다(REST 기록에는 남지 않는다). (주소, 번호)를 돌려준다"""
        assert self.has_branch(provider, repo, source) and self.has_branch(provider, repo, target), (provider, repo, source, target)
        self.refresh(provider, repo)
        assert self.open_pr(provider, repo, source, target) is None, '이미 열린 요청이 있음'
        pr = self.add_pr(provider, repo, source, target, title)
        return pr['page'], str(pr['number'])

    @staticmethod
    def pr_json(provider, pr):
        """각 호스트 문서의 병합 요청 모양(목록과 만들기 응답에 같은 모양을 쓴다)"""
        owner = pr['repo'].split('/')[0]
        if provider == 'github':
            return {'number': pr['number'], 'state': 'open' if pr['state'] == 'open' else 'closed', 'merged_at': '2026-12-08T00:00:00Z' if pr['state'] == 'merged' else None,
                    'title': pr['title'], 'html_url': pr['page'], 'head': {'ref': pr['source'], 'label': f"{owner}:{pr['source']}"}, 'base': {'ref': pr['target'], 'label': f"{owner}:{pr['target']}"}}
        if provider == 'gitlab':
            project = zlib.crc32(pr['repo'].encode())
            return {'iid': pr['number'], 'state': {'open': 'opened'}.get(pr['state'], pr['state']), 'title': pr['title'], 'web_url': pr['page'],
                    'source_branch': pr['source'], 'target_branch': pr['target'], 'source_project_id': project, 'target_project_id': project}
        repo = {'full_name': pr['repo']}
        return {'id': pr['number'], 'state': {'open': 'OPEN', 'closed': 'DECLINED', 'merged': 'MERGED'}[pr['state']], 'title': pr['title'], 'links': {'html': {'href': pr['page']}},
                'source': {'branch': {'name': pr['source']}, 'repository': repo}, 'destination': {'branch': {'name': pr['target']}, 'repository': repo}}

    @staticmethod
    def bitbucket_query(q):
        """Bitbucket 의 q 거르기 가운데 `칸 = "값"` 을 AND 로 이은 꼴만 읽는다. 읽지 못하면 None"""
        out = {}
        for clause in (q or '').split(' AND '):
            m = re.fullmatch(r'\s*([a-z_.]+)\s*=\s*"((?:[^"\\]|\\.)*)"\s*', clause)
            if not m or m.group(1) not in ('source.branch.name', 'destination.branch.name', 'source.repository.full_name', 'destination.repository.full_name'):
                return None
            out[m.group(1)] = re.sub(r'\\(.)', r'\1', m.group(2))
        return out

    def rest(self, req, provider, raw, query):
        body_bytes = self.read_body(req)
        body = json.loads(body_bytes) if body_bytes else None
        header = req.headers.get('Authorization', '')
        token, basic_user = '', None
        if header.startswith('Bearer '):
            token = header[7:]
        elif header.startswith('Basic '):
            basic_user, _, token = base64.b64decode(header[6:]).decode().partition(':')
        kind = self.kind(provider, token)
        segments = [urllib.parse.unquote(s) for s in raw]  # 조각마다 한 번만 푼다(GitLab은 저장소 경로를 한 조각에 싣는다)
        with self.lock:
            self.log.append({'provider': provider, 'method': req.command, 'path': '/' + '/'.join(segments), 'query': query, 'body': body, 'auth': 'basic' if basic_user is not None else 'bearer' if header else 'none'})

        if not req.headers.get('User-Agent'):
            return self.send(req, 403, {'message': 'User-Agent required'})
        if provider == 'github' and ('vnd.github' not in req.headers.get('Accept', '') or not req.headers.get('X-GitHub-Api-Version')):
            return self.send(req, 400, {'message': 'missing GitHub API headers'})
        # Bitbucket: API 토큰은 계정 이메일과 함께 Basic 으로, 접근 토큰은 Bearer 로 온다
        if provider == 'bitbucket' and kind == 'full' and basic_user != BITBUCKET_EMAIL:
            kind = None
        if provider == 'bitbucket' and kind == 'access' and basic_user is not None:
            kind = None
        if provider != 'bitbucket' and basic_user is not None:
            kind = None
        if not kind:
            bad = {'github': {'message': 'Bad credentials'}, 'gitlab': {'message': '401 Unauthorized'}, 'bitbucket': {'type': 'error', 'error': {'message': 'Token is invalid, expired, or not supported for this endpoint.'}}}
            return self.send(req, 401, bad[provider])
        forbidden = {'github': {'message': 'Resource not accessible by personal access token'}, 'gitlab': {'error': 'insufficient_scope', 'error_description': 'The request requires higher privileges than provided by the access token.'}, 'bitbucket': {'type': 'error', 'error': {'message': 'This API is not accessible by this authentication mechanism'}}}

        if req.command == 'GET' and segments == ['user']:
            if kind != 'full':
                return self.send(req, 403, forbidden[provider])
            account = ACCOUNTS[provider]
            return self.send(req, 200, {'github': {'login': account}, 'gitlab': {'username': account}, 'bitbucket': {'username': account, 'display_name': 'Fake BB'}}[provider])

        repos = self.repos(provider)
        if req.command == 'GET' and provider == 'github' and segments == ['user', 'repos']:
            return self.send(req, 200, [{'full_name': r, 'private': True} for r in repos])
        if req.command == 'GET' and provider == 'gitlab' and segments == ['projects']:
            if kind != 'full':
                return self.send(req, 403, forbidden[provider])
            return self.send(req, 200, [{'path_with_namespace': r, 'visibility': 'private'} for r in repos])
        if req.command == 'GET' and provider == 'bitbucket' and segments == ['repositories']:
            return self.send(req, 200, {'values': [{'full_name': r, 'is_private': True} for r in repos]})

        # 병합 요청 목록(각 호스트 문서의 거르기: 상태, 가지, 기준 가지)
        listing = None
        params = urllib.parse.parse_qs(query, keep_blank_values=True)
        one = lambda key: (params.get(key) or [None])[0]
        if req.command == 'GET' and provider == 'github' and len(segments) == 4 and segments[0] == 'repos' and segments[3] == 'pulls':
            listing = '/'.join(segments[1:3])
        if req.command == 'GET' and provider == 'gitlab' and len(segments) == 3 and segments[0] == 'projects' and segments[2] == 'merge_requests':
            listing = segments[1]
        if req.command == 'GET' and provider == 'bitbucket' and len(segments) == 4 and segments[0] == 'repositories' and segments[3] == 'pullrequests':
            listing = '/'.join(segments[1:3])
        if listing is not None:
            if listing not in repos:
                return self.send(req, 404, {'message': 'Not Found'})
            self.refresh(provider, listing)
            with self.pr_lock:
                items = [self.pr_json(provider, pr) for pr in self.prs.get(provider, []) if pr['repo'] == listing]
            if provider == 'github':
                state, head, base = one('state') or 'open', one('head'), one('base')
                items = [i for i in items if (state == 'all' or i['state'] == state) and (head is None or head == (i['head']['label'] if ':' in head else i['head']['ref'])) and (base is None or i['base']['ref'] == base)]
                return self.send(req, 200, items)
            if provider == 'gitlab':
                state, source, target = one('state') or 'all', one('source_branch'), one('target_branch')
                items = [i for i in items if (state == 'all' or i['state'] == state) and (source is None or i['source_branch'] == source) and (target is None or i['target_branch'] == target)]
                return self.send(req, 200, items)
            states = params.get('state') or ['OPEN']
            wanted = self.bitbucket_query(one('q')) if one('q') is not None else {}
            if wanted is None:
                return self.send(req, 400, {'type': 'error', 'error': {'message': 'Invalid query'}})
            field = lambda i, name: {'source.branch.name': i['source']['branch']['name'], 'destination.branch.name': i['destination']['branch']['name'],
                                     'source.repository.full_name': i['source']['repository']['full_name'], 'destination.repository.full_name': i['destination']['repository']['full_name']}[name]
            items = [i for i in items if i['state'] in states and all(field(i, name) == value for name, value in wanted.items())]
            return self.send(req, 200, {'values': items, 'pagelen': 50, 'size': len(items), 'page': 1})

        # 병합 요청 만들기
        change = None
        if req.command == 'POST' and provider == 'github' and len(segments) == 4 and segments[0] == 'repos' and segments[3] == 'pulls':
            change = ('/'.join(segments[1:3]), body.get('head'), body.get('base'), body.get('title'))
        if req.command == 'POST' and provider == 'gitlab' and len(segments) == 3 and segments[0] == 'projects' and segments[2] == 'merge_requests':
            change = (segments[1], body.get('source_branch'), body.get('target_branch'), body.get('title'))
        if req.command == 'POST' and provider == 'bitbucket' and len(segments) == 4 and segments[0] == 'repositories' and segments[3] == 'pullrequests':
            change = ('/'.join(segments[1:3]), body.get('source', {}).get('branch', {}).get('name'), body.get('destination', {}).get('branch', {}).get('name'), body.get('title'))
        if change:
            repo, source, target, title = change
            if kind != 'full':
                return self.send(req, 403, forbidden[provider])
            if repo not in repos:
                return self.send(req, 404, {'message': 'Not Found'})
            with self.lock:
                if self.fail_changes.get(provider, 0) > 0:
                    self.fail_changes[provider] -= 1
                    return self.send(req, 500, {'message': 'temporary failure'})
            if not title or not source or not target or not self.has_branch(provider, repo, source) or not self.has_branch(provider, repo, target):
                return self.send(req, 422, {'message': 'Validation Failed: branch not found'})
            with self.pr_lock:
                # 같은 가지에서 같은 기준 가지로 가는 열린 요청이 있으면 새로 만들지 않는다(실제 호스트처럼)
                self.refresh(provider, repo)
                twin = self.open_pr(provider, repo, source, target)
                if twin:
                    owner = repo.split('/')[0]
                    refused = {
                        'github': (422, {'message': 'Validation Failed', 'errors': [{'resource': 'PullRequest', 'code': 'custom', 'message': f'A pull request already exists for {owner}:{source}.'}]}),
                        'gitlab': (409, {'message': [f"Another open merge request already exists for this source branch: !{twin['number']}"]}),
                        'bitbucket': (400, {'type': 'error', 'error': {'message': 'Only one pull request may be open for a given source and target branch'}}),
                    }[provider]
                    return self.send(req, *refused)
                pr = self.add_pr(provider, repo, source, target, title)
            return self.send(req, 201, self.pr_json(provider, pr))

        self.send(req, 404, {'message': 'Not Found'})


if __name__ == '__main__':
    import sys
    import time

    host = FakeHost(sys.argv[1])
    print(host.start(), flush=True)
    while True:
        time.sleep(3600)
