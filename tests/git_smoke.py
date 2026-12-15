#!/usr/bin/env python3
"""Git 호스트 연동을 끝에서 끝까지 확인한다: 연결, 저장소 받기, 받은 저장소로 검토, 확정본을 저장소에 올리기.

실제 호스트 대신 이 컴퓨터에 띄운 시험용 호스트(`fake_git_host.py`)에 붙는다. 토큰은 모두 가짜 값이다.
준비는 `run.sh` 가 한다(시험용 DB, 계정 admin@/dev@/cust@/other@test.example, 서버).
시험용 저장소에 넣을 본(두 버전과 예전 세션 기록)은 `FEEDEV_LEGACY_REPO` 가 가리키는 설계 저장소에서 가져온다(없으면 이 저장소의 윗폴더).

쓰는 법: python3 tests/git_smoke.py http://127.0.0.1:4329 [--data-dir <서버 자료 폴더>] [--db <DB 이름>]
  --data-dir 를 주면 서버가 받아 둔 사본을 직접 들여다보는 확인을 더 한다. --db 를 주면 DB에 토큰이 그대로 들어가지 않았는지 본다.
"""
import argparse
import base64
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor

from fake_git_host import ACCOUNTS, BITBUCKET_EMAIL, TOKENS, FakeHost
from helpers import Client

parser = argparse.ArgumentParser()
parser.add_argument('server')
parser.add_argument('--data-dir')
parser.add_argument('--db')
args = parser.parse_args()

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.environ.get('FEEDEV_LEGACY_REPO') or os.path.dirname(os.path.dirname(HERE))  # 설계 저장소(버전과 세션 기록의 본을 여기서 가져온다)
if not os.path.isdir(os.path.join(REPO, 'versions', 'v0.25')):
    sys.exit(f'시험 재료가 없습니다: {REPO} 에 versions/v0.25 가 없습니다. FEEDEV_LEGACY_REPO 로 설계 저장소를 알려 주십시오.')
WORK = tempfile.mkdtemp(prefix='feedev-git-')
GIT_ENV = {'PATH': os.environ['PATH'], 'HOME': WORK, 'GIT_CONFIG_GLOBAL': '/dev/null', 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_AUTHOR_NAME': 'seed', 'GIT_AUTHOR_EMAIL': 'seed@test.example', 'GIT_COMMITTER_NAME': 'seed', 'GIT_COMMITTER_EMAIL': 'seed@test.example'}

c = Client(args.server)
c.login_all()
call, check, expect = c.call, c.check, c.expect


def git(*argv, cwd=None):
    return subprocess.run(['git', *argv], cwd=cwd, env=GIT_ENV, check=True, capture_output=True, text=True).stdout.strip()


def bare(provider, repo):
    return os.path.join(WORK, 'hosts', provider, repo + '.git')


def make_design_repo(provider, repo, subdir=''):
    """설계 저장소의 본: 두 버전과 예전 세션 기록. 밖을 가리키는 링크도 하나 넣어 둔다."""
    src = os.path.join(WORK, 'seed', provider, repo.replace('/', '_'))
    top = os.path.join(src, subdir)
    os.makedirs(os.path.join(top, 'versions'))
    for version in ('v0.1', 'v0.25'):
        shutil.copytree(os.path.join(REPO, 'versions', version), os.path.join(top, 'versions', version))
    for folder in ('sessions', 'inbox', 'responses'):
        shutil.copytree(os.path.join(REPO, 'data', folder), os.path.join(top, 'data', folder))
    # 서버의 다른 파일을 가리키는 링크. 받은 쪽에서 링크로 살아나면 안 된다
    os.symlink('/etc/hosts', os.path.join(top, 'versions', 'v0.25', 'docs', '98-link.md'))
    os.symlink('/etc/hosts', os.path.join(top, 'data', 'sessions', 'S-29990101-01.json'))
    git('init', '-q', '-b', 'main', cwd=src)
    git('add', '-A', cwd=src)
    git('commit', '-q', '-m', 'seed', cwd=src)
    os.makedirs(os.path.dirname(bare(provider, repo)), exist_ok=True)
    git('clone', '-q', '--bare', src, bare(provider, repo))
    return src


def remote_head(provider, repo, ref='refs/heads/main'):
    return git('--git-dir', bare(provider, repo), 'rev-parse', ref)


def has_ref(provider, repo, ref):
    return subprocess.run(['git', '--git-dir', bare(provider, repo), 'rev-parse', '--verify', '--quiet', ref], env=GIT_ENV, capture_output=True).returncode == 0


def b64(text):
    return base64.b64encode(text.encode()).decode()


def remote_show(provider, repo, ref, path):
    done = subprocess.run(['git', '--git-dir', bare(provider, repo), 'show', f'{ref}:{path}'], env=GIT_ENV, capture_output=True, text=True)
    return done.stdout if done.returncode == 0 else None


def host_api(provider, method, path, body, token, user=None):
    """시험용 호스트의 REST API 를 바로 부른다(사람이 호스트에서 하는 일). (상태, 본문)"""
    headers = {'User-Agent': 'git-smoke', 'Content-Type': 'application/json', 'Accept': 'application/vnd.github+json' if provider == 'github' else 'application/json'}
    if provider == 'github':
        headers['X-GitHub-Api-Version'] = '2022-11-28'
    headers['Authorization'] = f'Basic {b64(f"{user}:{token}")}' if user else f'Bearer {token}'
    req = urllib.request.Request(f'{BASE}/api/{provider}{path}', data=json.dumps(body).encode(), headers=headers, method=method)
    try:
        with urllib.request.urlopen(req) as res:
            return res.status, json.loads(res.read() or b'null')
    except urllib.error.HTTPError as err:
        return err.code, json.loads(err.read() or b'null')


def infra_pr_path(path):
    """인프라 PR 에 담는 경로(서버 feedev_core::design::infra_pr_path 와 같은 기준): infra/ 아래, 맨 위의 Dockerfile 과 docker-compose*.yml"""
    top = '/' not in path
    return (path.startswith('infra/') and len(path) > len('infra/')) or (top and path == 'Dockerfile') or (top and path.startswith('docker-compose') and path.endswith(('.yml', '.yaml')))


def infra_files_hash(slug, ver, who='dev'):
    """인프라 PR 에 올라갈 파일들의 내용 해시(서버 gitapi::infra_files_hash 와 같은 셈). 인프라 묶음 → 로컬 AWS → 개발환경 차례로
    infra_pr_path 인 파일을 모으고(같은 경로는 앞의 것), 경로 차례로 '경로 \\0 \\1 길이(8바이트) 내용'을 잇대어 SHA-256"""
    bundle = call(who, 'GET', f'/api/projects/{slug}/versions/{ver}/infra')[1]
    dev_files = call(who, 'GET', f'/api/projects/{slug}/versions/{ver}/devenv')[1]['files']
    seen, files = set(), []
    for f in bundle['files'] + bundle['localAws']['files'] + dev_files:
        if infra_pr_path(f['path']) and f['path'] not in seen:
            seen.add(f['path'])
            files.append((f['path'], f['content'].encode()))
    h = hashlib.sha256()
    for path, data in sorted(files):
        h.update(path.encode() + b'\0' + b'\1' + len(data).to_bytes(8, 'big') + data)
    return h.hexdigest()


def wait_ready(slug, repo_id, who='admin'):
    for _ in range(240):
        repos = [r for r in call(who, 'GET', f'/api/projects/{slug}/git')[1]['repos'] if r['id'] == repo_id]
        if repos and repos[0]['state'] != 'syncing':
            return repos[0]
        time.sleep(0.25)
    return {'state': 'timeout', 'error': '시간 안에 끝나지 않음'}


def clone_dir(slug, repo_id):
    project = call('admin', 'GET', f'/api/projects/{slug}')[1]['id']
    return os.path.join(args.data_dir, 'repos', project, repo_id)


fake = FakeHost(os.path.join(WORK, 'hosts'))
BASE = fake.start()
GL, GH, BB = 'acme/sub/design', 'acme/design', 'acme/mono'
make_design_repo('gitlab', GL)
make_design_repo('github', GH)
make_design_repo('bitbucket', BB, subdir='design-review')  # 큰 저장소 안의 한 폴더에 설계가 있는 경우
legacy = os.path.join(WORK, 'seed', 'legacy')
os.makedirs(legacy)
git('init', '-q', '-b', 'develop', cwd=legacy)  # 기본 가지가 main 이 아닌 저장소
for i in range(3):
    open(os.path.join(legacy, f'Legacy{i}.java'), 'w').write(f'class Legacy{i} {{}}\n')
    git('add', '-A', cwd=legacy)
    git('commit', '-q', '-m', f'legacy {i}', cwd=legacy)
os.makedirs(os.path.dirname(bare('github', 'acme/legacy-app')), exist_ok=True)
git('clone', '-q', '--bare', legacy, bare('github', 'acme/legacy-app'))

# ---- 호스트(시스템 관리자) ------------------------------------------------------
hosts = expect('호스트 목록에 널리 쓰는 세 곳이 처음부터 있음', 'dev', 'GET', '/api/git/hosts', 200)
check('GitHub, GitLab, Bitbucket의 주소와 API 주소', {h['baseUrl']: h['apiUrl'] for h in hosts if h['builtin']} == {'https://github.com': 'https://api.github.com', 'https://gitlab.com': 'https://gitlab.com/api/v4', 'https://bitbucket.org': 'https://api.bitbucket.org/2.0'}, hosts)
expect('일반 계정은 호스트를 넣을 수 없음', 'dev', 'POST', '/api/git/hosts', 403, {'provider': 'gitlab', 'name': 'x', 'baseUrl': f'{BASE}/gitlab'})
expect('이 컴퓨터가 아닌 http 주소는 호스트로 받지 않음', 'admin', 'POST', '/api/git/hosts', 400, {'provider': 'gitlab', 'name': '사내', 'baseUrl': 'http://gitlab.internal.example'})
expect('클라우드의 안쪽 주소는 호스트로 받지 않음', 'admin', 'POST', '/api/git/hosts', 400, {'provider': 'gitlab', 'name': '안쪽', 'baseUrl': 'http://169.254.169.254/latest'})
expect('직접 운영하는 Bitbucket은 API 주소 없이 받지 않음', 'admin', 'POST', '/api/git/hosts', 400, {'provider': 'bitbucket', 'name': '사내 BB', 'baseUrl': 'https://bitbucket.corp.example'})
HOST = {}
for provider in ('gitlab', 'github', 'bitbucket'):
    made = expect(f'시스템 관리자가 시험용 {provider} 호스트를 넣음', 'admin', 'POST', '/api/git/hosts', 201, {'provider': provider, 'name': f'시험 {provider}', 'baseUrl': f'{BASE}/{provider}', 'apiUrl': f'{BASE}/api/{provider}'})
    HOST[provider] = made['id']
builtin_gitlab = [h['id'] for h in hosts if h['baseUrl'] == 'https://gitlab.com'][0]
expect('처음부터 있는 호스트는 지울 수 없음', 'admin', 'DELETE', f'/api/git/hosts/{builtin_gitlab}', 409)

# ---- 폴더 없는 프로젝트 --------------------------------------------------------
for slug, name in (('git-gl', 'GitLab 시험'), ('git-gh', 'GitHub 시험'), ('git-bb', 'Bitbucket 시험')):
    expect(f'폴더 없이 프로젝트 {slug} 를 만듦', 'admin', 'POST', '/api/projects', 201, {'slug': slug, 'name': name})
for email, role in (('dev@test.example', 'developer'), ('cust@test.example', 'customer')):
    expect(f'{email} 을 {role} 로 넣음', 'admin', 'POST', '/api/projects/git-gl/members', 200, {'email': email, 'roleId': role})
detail = expect('프로젝트 정보', 'admin', 'GET', '/api/projects/git-gl', 200)
check('설계 원본이 아직 없음', detail['designSource'] == 'none' and detail['designReady'] is False, detail)
check('관리자와 개발자 메뉴에 저장소가 있고 고객 메뉴에는 없음', 'repos' in [m['id'] for m in detail['menu']] and 'repos' in [m['id'] for m in call('dev', 'GET', '/api/projects/git-gl')[1]['menu']] and 'repos' not in [m['id'] for m in call('cust', 'GET', '/api/projects/git-gl')[1]['menu']])
state = expect('설계 원본이 없으면 검토를 열 수 없고 까닭을 알림', 'cust', 'GET', '/p/git-gl/api/state', 409)
check('까닭에 저장소 연결을 안내함', '저장소' in state.get('error', ''), state)
check('검토 화면 자체는 열림', call('cust', 'GET', '/p/git-gl/')[0] == 200)

# ---- 연결 -----------------------------------------------------------------
G = '/api/projects/git-gl/git'
token = next(t for t, k in TOKENS['gitlab'].items() if k == 'full')
readonly = next(t for t, k in TOKENS['gitlab'].items() if k == 'readonly')
expect('고객은 저장소 메뉴를 쓸 수 없음', 'cust', 'GET', G, 403)
expect('구성원이 아니면 없는 프로젝트로 답함', 'other', 'GET', G, 404)
expect('개발자는 연결을 넣을 수 없음', 'dev', 'POST', f'{G}/connections', 403, {'hostId': HOST['gitlab'], 'label': 'x', 'token': token})
bad = expect('틀린 토큰은 넣지 않음', 'admin', 'POST', f'{G}/connections', 400, {'hostId': HOST['gitlab'], 'label': '틀림', 'token': 'glpat-wrongwrongwrong0000'})
check('틀린 까닭을 알리고 토큰을 되돌려 보내지 않음', '토큰' in bad.get('error', '') and 'glpat-wrong' not in json.dumps(bad, ensure_ascii=False), bad)
expect('줄을 바꾸는 글자가 든 토큰은 받지 않음', 'admin', 'POST', f'{G}/connections', 400, {'hostId': HOST['gitlab'], 'label': '줄바꿈', 'token': token + '\nusername=evil'})
expect('GitLab 연결에 계정 이메일을 적으면 받지 않음', 'admin', 'POST', f'{G}/connections', 400, {'hostId': HOST['gitlab'], 'label': '이메일', 'username': 'a@b.example', 'token': token})
made = expect('관리자가 GitLab 연결을 넣음', 'admin', 'POST', f'{G}/connections', 201, {'hostId': HOST['gitlab'], 'label': '설계 저장소 토큰', 'token': token})
CONN = made['id']
check('호스트가 알려 준 계정 이름이 남음', made['account'] == ACCOUNTS['gitlab'], made)
ro = expect('받기만 되는 토큰도 연결로 받음(계정은 모름)', 'admin', 'POST', f'{G}/connections', 201, {'hostId': HOST['gitlab'], 'label': '읽기 전용', 'token': readonly})
check('계정을 확인하지 못한 연결은 계정이 비어 있음', ro['account'] == '', ro)
listing = expect('관리자가 연결 목록을 봄', 'admin', 'GET', G, 200)
check('어느 응답에도 토큰이 없고 끝 네 글자만 있음', token not in json.dumps(listing) and readonly not in json.dumps(listing) and [x['tokenHint'] for x in listing['connections']] == [token[-4:], readonly[-4:]], listing['connections'])
seen = expect('개발자가 저장소 목록을 봄', 'dev', 'GET', G, 200)
check('연결을 관리하지 않는 사람에게는 토큰의 끝 글자와 계정도 보이지 않음', all(x['tokenHint'] == '' and x['account'] == '' for x in seen['connections']), seen['connections'])
if args.db:
    sealed = subprocess.run(['psql', '-d', args.db, '-Atc', 'select token_sealed from git_connections'], capture_output=True, text=True).stdout.split()
    check('DB에는 암호화한 토큰만 있음', len(sealed) == 2 and all(v.startswith('v1.') and token not in v and readonly not in v for v in sealed), sealed)
picked = expect('연결의 토큰으로 볼 수 있는 저장소를 받음', 'admin', 'GET', f'{G}/connections/{CONN}/repos', 200)
check('묶음 아래의 저장소도 경로 그대로 옴', {'path': GL, 'private': True} in picked, picked)
expect('개발자는 저장소 고르기 목록을 볼 수 없음', 'dev', 'GET', f'{G}/connections/{CONN}/repos', 403)

# ---- 저장소 넣기와 받기 -------------------------------------------------------
add = lambda who, status, name, **body: expect(name, who, 'POST', f'{G}/repos', status, {'connectionId': CONN, 'role': 'design', **body})
add('dev', 403, '개발자는 저장소를 넣을 수 없음', path=GL)
add('admin', 400, '다른 호스트의 주소는 받지 않음', path='https://evil.example/acme/design.git')
add('admin', 400, '위 폴더로 나가는 경로는 받지 않음', path='acme/../../etc')
add('admin', 400, '선택지처럼 읽히는 가지 이름은 받지 않음', path=GL, branch='--upload-pack=touch /tmp/x')
add('admin', 400, '저장소 안의 폴더가 밖을 가리키면 받지 않음', path=GL, subdir='../..')
missing = add('admin', 400, '없는 저장소는 넣지 않음', path='acme/nope')
check('없는 저장소라고 알림', '찾지 못했습니다' in missing.get('error', ''), missing)
nobranch = add('admin', 400, '없는 가지는 넣지 않음', path=GL, branch='no-such-branch')
check('없는 가지라고 알림', '가지' in nobranch.get('error', ''), nobranch)
expect('다른 프로젝트의 연결로는 저장소를 넣을 수 없음', 'admin', 'POST', '/api/projects/git-gh/git/repos', 404, {'connectionId': CONN, 'role': 'design', 'path': GL})
repo = add('admin', 201, '관리자가 설계 저장소를 넣음(주소를 통째로 붙여 넣어도 됨)', path=f'{BASE}/gitlab/{GL}.git')
REPO_ID = repo['id']
check('경로를 다듬고 기본 가지를 알아냄', repo['path'] == GL and repo['branch'] == 'main' and repo['state'] == 'syncing' and repo['webUrl'] == f'{BASE}/gitlab/{GL}', repo)
ready = wait_ready('git-gl', REPO_ID)
check('받아 온 뒤 준비 상태가 되고 맨 끝 커밋이 저장소와 같음', ready['state'] == 'ready' and ready['headCommit'] == remote_head('gitlab', GL) and ready['headSubject'] == 'seed', ready)
check('git 은 GitLab이 정한 사용자 이름(oauth2)으로 붙음', ('gitlab', 'oauth2', 'upload') in fake.git_users and all(u == 'oauth2' for p, u, _ in fake.git_users if p == 'gitlab'), fake.git_users)
add('admin', 409, '같은 저장소를 두 번 넣을 수 없음', path=GL)
detail = expect('프로젝트 정보', 'cust', 'GET', '/api/projects/git-gl', 200)
check('설계 원본이 Git 저장소에서 오고 준비됨', detail['designSource'] == 'git' and detail['designReady'] is True, detail)

# ---- 받아 온 저장소로 검토 ----------------------------------------------------
P = '/p/git-gl/api'
state = expect('고객이 검토 상태를 봄', 'cust', 'GET', f'{P}/state', 200)
check('저장소의 버전이 보임', [v['id'] for v in state['versions']] == ['v0.1', 'v0.25'], state['versions'])
old = [s for s in state['sessions'] if s['id'] == 'S-20261117-01']
check('저장소에 올라와 있던 세션과 그 처리 결과가 보임', len(old) == 1 and old[0]['status'] == 'shared' and old[0]['hasResponse'] is True, state['sessions'])
check('읽을 수 없는 세션 파일(밖을 가리키던 링크)은 건너뜀', all(s['id'] != 'S-29990101-01' for s in state['sessions']), state['sessions'])
check('화면 파일이 열림', call('cust', 'GET', '/p/git-gl/v/v0.25/screens/pt-210.html')[0] == 200)
prose = expect('글 문서', 'dev', 'GET', f'{P}/versions/v0.25/prose?view=internal', 200)
link = [d for d in prose if d['file'] == '98-link.md']
check('밖을 가리키던 링크는 그 파일의 내용을 내보내지 않음', len(link) == 1 and link[0]['text'].strip() == '/etc/hosts' and 'localhost' not in link[0]['text'], link)
inbox = expect('개발자가 확정된 피드백을 봄', 'dev', 'GET', '/api/projects/git-gl/inbox', 200)
check('저장소의 확정본이 보임', [i['sessionId'] for i in inbox] == ['S-20261117-01'] and inbox[0]['hasResponse'], inbox)

new = {'versionId': 'v0.25', 'title': '저장소 연동 시험', 'date': '2026-11-17', 'attendees': '시험', 'owner': '시험 관리자'}
SID = expect('관리자가 세션을 만듦', 'admin', 'POST', f'{P}/sessions', 201, new)['id']
check('저장소에 있는 세션과 번호가 겹치지 않음', SID == 'S-20261117-02', SID)
target = {'type': 'element', 'id': 'UI-PT-210-03', 'label': '기관 목록', 'screen': 'UI-PT-210', 'state': 'normal'}
expect('고객이 코멘트를 닮', 'cust', 'POST', f'{P}/sessions/{SID}/comments', 201, {'target': target, 'text': '저장소로 갈 의견', 'kind': '의견', 'speaker': '고객'})
internal = expect('개발자가 내부 메모를 닮', 'dev', 'POST', f'{P}/sessions/{SID}/comments', 201, {'target': target, 'text': '올리지 않을 내부 메모', 'kind': '질문', 'speaker': '우리', 'internal': True})
expect('관리자가 내부 메모를 공유에서 뺌', 'admin', 'PATCH', f'{P}/sessions/{SID}/comments/{internal["id"]}', 200, {'include': False})
expect('확정 전에는 저장소에 올릴 수 없음', 'admin', 'POST', f'{P}/sessions/{SID}/publish', 409, {})
expect('저장소에만 있는 세션은 올릴 것이 없음', 'admin', 'POST', f'{P}/sessions/S-20261117-01/publish', 409, {})
expect('관리자가 확정해 공유', 'admin', 'POST', f'{P}/sessions/{SID}/share', 200, {})
if args.data_dir:
    clone = clone_dir('git-gl', REPO_ID)
    check('받아 온 사본은 서버가 고치지 않음(세션은 서버가 맡는 폴더에 씀)', git('status', '--porcelain', cwd=clone) == '' and not os.path.exists(os.path.join(clone, 'data', 'sessions', f'{SID}.json')), git('status', '--porcelain', cwd=clone))
    check('링크는 링크로 풀리지 않고 보통 파일로 놓임', not os.path.islink(os.path.join(clone, 'versions', 'v0.25', 'docs', '98-link.md')) and not os.path.islink(os.path.join(clone, 'data', 'sessions', 'S-29990101-01.json')))
    check('사본의 설정에 토큰이 남지 않음', token not in open(os.path.join(clone, '.git', 'config')).read() and not os.path.exists(os.path.join(args.data_dir, 'git-home', '.git-credentials')))

# ---- 저장소에 올리기 ---------------------------------------------------------
expect('개발자는 저장소에 올릴 수 없음', 'dev', 'POST', f'{P}/sessions/{SID}/publish', 403, {})
head_before = remote_head('gitlab', GL)
pub = expect('관리자가 확정본을 저장소에 올림', 'admin', 'POST', f'{P}/sessions/{SID}/publish', 200, {})
branch = f'feedev/feedback-{SID}'
check('새 가지에 올리고 병합 요청을 만듦', pub['branch'] == branch and pub['changeUrl'] == f'{BASE}/gitlab/{GL}/-/merge_requests/1' and pub['changeNumber'] == '1' and pub['error'] == '', pub)
check('기준 가지에는 바로 올리지 않음', remote_head('gitlab', GL) == head_before)
commit = remote_head('gitlab', GL, f'refs/heads/{branch}')
check('올린 커밋이 기준 가지의 맨 끝 위에 놓임', commit == pub['commit'] and git('--git-dir', bare('gitlab', GL), 'rev-parse', f'{commit}^') == head_before)
who = git('--git-dir', bare('gitlab', GL), 'log', '-1', '--format=%an <%ae> / %cn <%ce>', commit)
check('커밋에 올린 사람이 적힘', who == '시험 관리자 <admin@test.example> / 시험 관리자 <admin@test.example>', who)
changed = sorted(git('--git-dir', bare('gitlab', GL), 'diff', '--name-status', head_before, commit).split('\n'))
check('세션 기록과 확정본 세 파일만 더함', changed == [f'A\tdata/inbox/{SID}.json', f'A\tdata/inbox/{SID}.md', f'A\tdata/sessions/{SID}.json'], changed)
md = remote_show('gitlab', GL, commit, f'data/inbox/{SID}.md') or ''
check('확정본에 공유한 코멘트만 들어감', '저장소로 갈 의견' in md and '올리지 않을 내부 메모' not in md, md[:300])
mr = [e for e in fake.log if e['provider'] == 'gitlab' and e['method'] == 'POST']
check('병합 요청의 주소와 본문이 GitLab 문서의 모양', len(mr) == 1 and mr[0]['path'] == f'/projects/{GL}/merge_requests' and mr[0]['auth'] == 'bearer' and mr[0]['body']['source_branch'] == branch and mr[0]['body']['target_branch'] == 'main' and SID in mr[0]['body']['title'] and mr[0]['body']['remove_source_branch'] is True, mr)
pushes = len([u for u in fake.git_users if u == ('gitlab', 'oauth2', 'receive')])
again = expect('같은 내용을 다시 올리면 앞서 올린 것을 돌려줌', 'admin', 'POST', f'{P}/sessions/{SID}/publish', 200, {})
check('두 번 올리지 않고 병합 요청도 다시 만들지 않음', again['changeUrl'] == pub['changeUrl'] and len([u for u in fake.git_users if u == ('gitlab', 'oauth2', 'receive')]) == pushes and len([e for e in fake.log if e['provider'] == 'gitlab' and e['method'] == 'POST']) == 1)
shown = expect('관리자가 세션을 봄', 'admin', 'GET', f'{P}/sessions/{SID}', 200)
check('세션에 올린 기록이 붙음', (shown.get('publication') or {}).get('changeUrl') == pub['changeUrl'], shown.get('publication'))
check('고객에게는 올린 기록을 붙이지 않음', 'publication' not in call('cust', 'GET', f'{P}/sessions/{SID}')[1])
expect('저장소에 올린 세션은 공유를 취소할 수 없음', 'admin', 'POST', f'{P}/sessions/{SID}/unshare', 409, {})

# ---- 승인되어 합쳐지고 작업자가 반영한 뒤 ------------------------------------------
tmp = os.path.join(WORK, 'approver')
git('clone', '-q', bare('gitlab', GL), tmp)
git('merge', '-q', '--no-ff', '-m', 'merge feedback', f'origin/{branch}', cwd=tmp)
shutil.copytree(os.path.join(tmp, 'versions', 'v0.25'), os.path.join(tmp, 'versions', 'v0.26'), symlinks=True)
manifest = json.load(open(os.path.join(tmp, 'versions', 'v0.26', 'manifest.json')))
manifest.update({'id': 'v0.26', 'title': '저장소 연동 시험 반영', 'createdAt': '2026-11-22T10:00:00.000Z', 'basedOn': 'v0.25', 'sessions': [SID]})
json.dump(manifest, open(os.path.join(tmp, 'versions', 'v0.26', 'manifest.json'), 'w'), ensure_ascii=False, indent=2)
json.dump({'sessionId': SID, 'plan': '1건 반영', 'resultVersion': 'v0.26', 'items': {'C-001': {'status': '반영', 'version': 'v0.26', 'note': '시험 반영'}}}, open(os.path.join(tmp, 'data', 'responses', f'{SID}.json'), 'w'), ensure_ascii=False, indent=2)
git('add', '-A', cwd=tmp)
git('commit', '-q', '-m', 'v0.26: 피드백 반영', cwd=tmp)
git('push', '-q', 'origin', 'main', cwd=tmp)
expect('고객은 동기화할 수 없음', 'cust', 'POST', f'{G}/repos/{REPO_ID}/sync', 403, {})
expect('개발자가 저장소를 다시 받음', 'dev', 'POST', f'{G}/repos/{REPO_ID}/sync', 200, {})
ready = wait_ready('git-gl', REPO_ID, 'dev')
check('새 커밋까지 받아 옴', ready['state'] == 'ready' and ready['headCommit'] == remote_head('gitlab', GL) and ready['headSubject'] == 'v0.26: 피드백 반영', ready)
state = expect('검토 상태', 'cust', 'GET', f'{P}/state', 200)
check('새 버전이 보임', [v['id'] for v in state['versions']] == ['v0.1', 'v0.25', 'v0.26'], state['versions'])
mine = [s for s in state['sessions'] if s['id'] == SID]
check('세션이 한 번만 보이고 처리 결과가 붙음', len(mine) == 1 and mine[0]['hasResponse'] is True, state['sessions'])
shown = expect('세션 보기', 'cust', 'GET', f'{P}/sessions/{SID}', 200)
check('저장소에 올라온 처리 결과를 읽음', (shown.get('responses') or {}).get('items', {}).get('C-001', {}).get('status') == '반영', shown.get('responses'))
inbox = expect('확정된 피드백', 'dev', 'GET', '/api/projects/git-gl/inbox', 200)
check('확정본이 겹쳐 보이지 않음', [i['sessionId'] for i in inbox] == ['S-20261117-01', SID], [i['sessionId'] for i in inbox])
if args.data_dir:
    check('다시 받은 뒤에도 사본은 깨끗함', git('status', '--porcelain', cwd=clone_dir('git-gl', REPO_ID)) == '')

# ---- 폐기를 저장소에 알리기 ----------------------------------------------------
expect('관리자가 세션을 폐기', 'admin', 'POST', f'{P}/sessions/{SID}/discard', 200, {'reason': '시험 폐기'})
inbox = expect('확정된 피드백', 'dev', 'GET', '/api/projects/git-gl/inbox', 200)
check('폐기한 세션은 철회로 보임(저장소에 남은 예전 확정본을 보이지 않음)', [(i['sessionId'], i['withdrawn']) for i in inbox] == [('S-20261117-01', False), (SID, True)], [(i['sessionId'], i['withdrawn']) for i in inbox])
pub2 = expect('폐기를 저장소에 올림', 'admin', 'POST', f'{P}/sessions/{SID}/publish', 200, {})
check('앞서 올린 가지를 덮어쓰지 않고 새 가지에 올림', pub2['branch'] == f'{branch}-2' and pub2['changeNumber'] == '2' and remote_head('gitlab', GL, f'refs/heads/{branch}') == commit, pub2)
changed = sorted(git('--git-dir', bare('gitlab', GL), 'diff', '--name-status', remote_head('gitlab', GL), pub2['commit']).split('\n'))
check('확정본을 빼고 철회 표시를 넣음', changed == [f'A\tdata/inbox/{SID}.withdrawn.json', f'D\tdata/inbox/{SID}.json', f'D\tdata/inbox/{SID}.md', f'M\tdata/sessions/{SID}.json'], changed)

# ---- 토큰이 만료된 뒤 --------------------------------------------------------
fake.revoked.add(token)
expect('토큰이 죽은 뒤에 동기화를 시작', 'dev', 'POST', f'{G}/repos/{REPO_ID}/sync', 200, {})
failed = wait_ready('git-gl', REPO_ID, 'dev')
check('오류 상태가 되고 토큰을 확인하라고 알림', failed['state'] == 'error' and '토큰' in failed['error'] and token not in failed['error'], failed)
check('받아 둔 사본으로 검토는 그대로 됨', call('cust', 'GET', f'{P}/state')[0] == 200)
# 새 토큰으로 바꾼다. 저장소는 빼지 않는다
renewed = 'glpat-fakeGitlabRenewed00003'
expect('개발자는 토큰을 바꿀 수 없음', 'dev', 'PATCH', f'{G}/connections/{CONN}', 403, {'token': renewed})
expect('죽은 토큰으로는 바꾸지 않음', 'admin', 'PATCH', f'{G}/connections/{CONN}', 400, {'token': token})
expect('다른 프로젝트에서는 이 연결의 토큰을 바꿀 수 없음', 'admin', 'PATCH', f'/api/projects/git-gh/git/connections/{CONN}', 404, {'token': renewed})
expect('관리자가 새 토큰으로 바꿈', 'admin', 'PATCH', f'{G}/connections/{CONN}', 200, {'token': renewed})
listing = expect('연결 목록', 'admin', 'GET', G, 200)
check('토큰의 끝 글자가 새 것으로 바뀌고 저장소는 그대로', [x['tokenHint'] for x in listing['connections']][0] == renewed[-4:] and len(listing['repos']) == 1 and renewed not in json.dumps(listing), listing['connections'])
expect('새 토큰으로 다시 동기화', 'dev', 'POST', f'{G}/repos/{REPO_ID}/sync', 200, {})
check('다시 준비 상태가 됨', wait_ready('git-gl', REPO_ID, 'dev')['state'] == 'ready')
check('올린 기록도 그대로 남음', (call('admin', 'GET', f'{P}/sessions/{SID}')[1].get('publication') or {}).get('branch') == f'{branch}-2')

# ---- 설계 작업을 저장소에 올리기: 다시 올리기, 부분 실패, 남이 올린 커밋 ------------------
W = '/api/projects/git-gl/design/submit-pr'
receives = lambda: len([u for u in fake.git_users if u == ('gitlab', 'oauth2', 'receive')])
gl_posts = lambda: len([e for e in fake.log if e['provider'] == 'gitlab' and e['method'] == 'POST'])
base0 = remote_head('gitlab', GL)
work = {'branch': 'feedev/work-retry', 'title': '작업 규칙 보완', 'baseCommit': base0, 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n첫 판\n')}]}
fake.fail_changes['gitlab'] = 1
half = expect('병합 요청을 만들다 실패해도 가지는 올라감', 'dev', 'POST', W, 200, work)
check('부분 실패로 알리고, 다시 올리면 요청만 만든다고 안내', half.get('outcome') == 'partial' and half['changeUrl'] == '' and '만들지 못했습니다' in half['error'] and '다시 올리면' in half.get('nextStep', '') and remote_head('gitlab', GL, 'refs/heads/feedev/work-retry') == half['commit'], half)
pushes = receives()
again = expect('같은 내용으로 다시 올리면 병합 요청만 다시 만듦', 'dev', 'POST', W, 200, work)
check('가지를 다시 올리지 않고 요청이 생기며, 병합 뒤 할 일을 알림', again.get('outcome') == 'created' and again['commit'] == half['commit'] and again['changeUrl'] and again['error'] == '' and receives() == pushes and '동기화' in again.get('nextStep', ''), again)
posts = gl_posts()
same = expect('또 올리면 앞 결과를 돌려줌', 'dev', 'POST', W, 200, work)
check('두 번 올리지 않고 요청도 다시 만들지 않음', same.get('outcome') == 'same' and same['changeUrl'] == again['changeUrl'] and receives() == pushes and gl_posts() == posts, same)
blank = expect('가지 이름을 비워도 같은 내용이면 앞 결과를 돌려줌', 'dev', 'POST', W, 200, {**work, 'branch': ''})
check('누를 때마다 새 가지가 쌓이지 않음', blank.get('outcome') == 'same' and blank['branch'] == 'feedev/work-retry' and receives() == pushes, blank)
v2 = {**work, 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n리뷰 반영판\n')}]}
upd = expect('리뷰를 반영해 같은 가지로 다시 올림', 'dev', 'POST', W, 200, v2)
tip = remote_head('gitlab', GL, 'refs/heads/feedev/work-retry')
check('이 도구가 올린 가지라 새 내용으로 바꾸고, 열린 요청이 따라옴(새로 만들지 않음)', upd.get('outcome') == 'updated' and upd['changeUrl'] == again['changeUrl'] and tip == upd['commit'] and git('--git-dir', bare('gitlab', GL), 'rev-parse', f'{tip}^') == base0 and gl_posts() == posts, upd)
check('가지의 내용이 새것으로 바뀜', '리뷰 반영판' in (remote_show('gitlab', GL, tip, 'AGENTS.md') or ''))
mate = os.path.join(WORK, 'colleague')
git('clone', '-q', bare('gitlab', GL), mate)
git('checkout', '-q', '-b', 'feedev/work-retry', 'origin/feedev/work-retry', cwd=mate)
open(os.path.join(mate, 'NOTE.md'), 'w').write('동료 메모\n')
git('add', '-A', cwd=mate)
git('commit', '-q', '-m', '동료 커밋', cwd=mate)
git('push', '-q', 'origin', 'feedev/work-retry', cwd=mate)
foreign = expect('남이 올린 커밋이 있는 가지는 덮어쓰지 않음', 'dev', 'POST', W, 409, {**work, 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n셋째 판\n')}]})
check('까닭과 할 일을 우리말로 알림(git 힌트가 아님)', '이 도구가 올리지 않은 커밋' in foreign.get('error', '') and 'hint' not in foreign.get('error', ''), foreign)
check('동료 커밋이 그대로 남음', remote_head('gitlab', GL, 'refs/heads/feedev/work-retry') != tip and remote_show('gitlab', GL, 'refs/heads/feedev/work-retry', 'NOTE.md') == '동료 메모\n')

# ---- 뒤처진 작업 공간: 동료가 기준 가지에 먼저 병합한 변경을 되돌리지 않는다 -----------------
git('checkout', '-q', 'main', cwd=mate)
open(os.path.join(mate, 'AGENTS.md'), 'w').write('# 작업 규칙\n동료가 먼저 고친 판\n')
json.dump({'extraLeaks': ['사내전용']}, open(os.path.join(mate, 'feedev.json'), 'w'), ensure_ascii=False)
git('add', '-A', cwd=mate)
git('commit', '-q', '-m', '동료가 규칙과 검사 설정을 고침', cwd=mate)
git('push', '-q', 'origin', 'main', cwd=mate)
head1 = remote_head('gitlab', GL)
behind = expect('뒤처진 작업 공간이 동료가 고친 파일을 다시 올리면 막음', 'dev', 'POST', W, 409, {'branch': 'feedev/work-behind', 'title': '뒤처진 작업', 'baseCommit': base0, 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n뒤처진 판\n')}]})
check('겹친 파일과 할 일을 알림', 'AGENTS.md' in behind.get('error', '') and '최신을 받아 합친 뒤' in behind.get('error', ''), behind)
check('막은 가지는 올라가지 않음', not has_ref('gitlab', GL, 'refs/heads/feedev/work-behind'))
resp = {'sessionId': SID, 'plan': '1건 반영', 'resultVersion': 'v0.26', 'items': {'C-001': {'status': '반영', 'version': 'v0.26', 'note': '사내전용 문구 정리'}}}
sub = lambda body: {'branch': 'feedev/work-resp', 'title': '처리 결과', 'baseCommit': base0, 'sessionId': SID, 'files': [{'path': f'data/responses/{SID}.json', 'contentBase64': b64(json.dumps(body, ensure_ascii=False))}]}
leak = expect('검사는 실제로 커밋할 트리로 함(원격에 새로 생긴 feedev.json 의 낱말을 잡음)', 'dev', 'POST', W, 400, sub(resp))
check('받아 둔 사본이 아니라 원격 최신의 검사 설정을 씀', '사내전용' in leak.get('error', ''), leak)
resp['items']['C-001']['note'] = '문구를 정리해 반영함'
fine = expect('겹치지 않는 변경은 원격 최신 위에 올라감', 'dev', 'POST', W, 200, sub(resp))
check('새 커밋이 동료의 커밋 위에 놓이고 동료의 변경이 남음', fine.get('outcome') == 'created' and git('--git-dir', bare('gitlab', GL), 'rev-parse', f'{fine["commit"]}^') == head1 and '동료가 먼저 고친 판' in (remote_show('gitlab', GL, fine['commit'], 'AGENTS.md') or ''), fine)

# ---- 다른 사람이 FEEDEV로 올린 가지: 같은 가지 이름으로 다시 올려도 그 사람의 변경을 덮어쓰지 않는다 ----------------
# 개발자가 올린 feedev/work-resp(처리 결과)에, 그 변경이 없는 관리자가 같은 가지 이름으로 AGENTS.md 만 고쳐 올린다.
# 새 커밋은 기준 가지 위에 이번 파일만 얹어 지으므로, 덮어쓰면 개발자의 처리 결과가 열린 PR 에서 빠진다
admin_agents = [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n관리자 보완판\n')}]
posts_b, pushes_b = gl_posts(), receives()
theirs = expect('다른 사람이 FEEDEV로 올린 가지에 같은 가지 이름으로 올리면 막음(409)', 'admin', 'POST', W, 409, {'branch': 'feedev/work-resp', 'title': '관리자 보완', 'files': admin_agents})
check('누가 올린 가지인지와 쓸 새 가지 이름을 알리고, 그 가지와 PR 은 그대로 둠',
      '다른 사람(시험 개발자)이 FEEDEV로 올린 가지' in theirs.get('error', '') and '새 가지 이름(예: feedev/work-resp-2)' in theirs.get('error', '')
      and remote_head('gitlab', GL, 'refs/heads/feedev/work-resp') == fine['commit'] and gl_posts() == posts_b and receives() == pushes_b, theirs)
check('처리 결과가 그 가지에 그대로 남음', SID in (remote_show('gitlab', GL, 'refs/heads/feedev/work-resp', f'data/responses/{SID}.json') or ''))
own = expect('안내한 새 가지 이름으로는 올라감', 'admin', 'POST', W, 200, {'branch': 'feedev/work-resp-2', 'title': '관리자 보완', 'files': admin_agents})
check('관리자의 변경은 새 가지와 새 PR 로', own.get('outcome') == 'created' and own['branch'] == 'feedev/work-resp-2' and own['changeUrl'] and own['changeUrl'] != fine['changeUrl'], own)
resp['items']['C-001']['note'] = '문구를 다시 정리해 반영함'
mine = expect('올린 본인은 같은 가지를 새 내용으로 바꿀 수 있음', 'dev', 'POST', W, 200, sub(resp))
check('본인 가지는 새 내용으로 바뀌고 열린 PR 이 따라옴(새로 만들지 않음)',
      mine.get('outcome') == 'updated' and mine['changeUrl'] == fine['changeUrl'] and remote_head('gitlab', GL, 'refs/heads/feedev/work-resp') == mine['commit'] != fine['commit'], mine)
# 가지 이름을 비우면 시각에 짧은 난수 조각을 붙인다: 같은 초에 함께 올려도 가지가 겹쳐 앞 것을 덮어쓰지 않는다
blank_body = lambda n: {'branch': '', 'title': f'자동 가지 이름 {n}', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64(f'# 작업 규칙\n자동 이름 판 {n}\n')}]}
with ThreadPoolExecutor(max_workers=2) as pool:
    autos = list(pool.map(lambda n: call('dev', 'POST', W, blank_body(n)), (1, 2)))
auto_names = [body.get('branch', '') for _, body in autos]
check('함께 올린 두 변경이 서로 다른 자동 가지(feedev/work-<날짜>-<시각>-<조각>)로 올라가고 각자 자기 내용을 지님',
      [st for st, _ in autos] == [200, 200] and len(set(auto_names)) == 2
      and all(len(n.split('-')) == 4 and n.startswith('feedev/work-') and len(n.split('-')[-1]) == 6 for n in auto_names)
      and all(f'자동 이름 판 {i}' in (remote_show('gitlab', GL, f'refs/heads/{auto_names[i - 1]}', 'AGENTS.md') or '') for i in (1, 2)), autos)
# 같은 내용을 함께 두 번 보내면(두 번 누름·다시 보냄) 앞 요청이 가지를 올리고 PR 을 만들어 적은 뒤에 뒤 요청이 그 기록을 본다:
# 가지 이름을 비워도 가지와 PR 은 한 벌이고, 뒤 요청은 앞 결과를 돌려받는다
work_refs = lambda: set(git('--git-dir', bare('gitlab', GL), 'for-each-ref', '--format=%(refname)', 'refs/heads/feedev').split())
twice = {'branch': '', 'title': '두 번 누름', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n두 번 누른 판\n')}]}
refs_t, posts_t = work_refs(), gl_posts()
with ThreadPoolExecutor(max_workers=2) as pool:
    pair = list(pool.map(lambda _: call('dev', 'POST', W, twice), range(2)))
check('함께 온 같은 요청은 가지 하나와 PR 하나만 만들고, 둘이 같은 가지·커밋·PR 을 받음(하나는 만듦, 하나는 같음)',
      [s for s, _ in pair] == [200, 200] and sorted(b.get('outcome', '') for _, b in pair) == ['created', 'same']
      and len({(b['branch'], b['commit'], b['changeUrl']) for _, b in pair}) == 1 and pair[0][1]['changeUrl']
      and work_refs() - refs_t == {f"refs/heads/{pair[0][1]['branch']}"} and gl_posts() == posts_t + 1,
      (pair, sorted(work_refs() - refs_t), gl_posts() - posts_t))
# PR 만 못 만든 뒤 호스트에서 그 가지가 지워졌다(사람이나 정리 봇): 같은 내용으로 다시 올리면 없는 가지로 PR 을 다시 청하지 않고 가지부터 다시 올린다.
# 가지 이름을 비웠으면 새 자동 가지로, 이름을 적었으면 그 이름으로 올린다
gone = {'branch': '', 'title': '지워진 가지', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n지워진 가지 판\n')}]}
fake.fail_changes['gitlab'] = 1
half_gone = expect('가지 이름을 비우고 올리다 PR 만 실패', 'dev', 'POST', W, 200, gone)
check('가지만 올라감', half_gone.get('outcome') == 'partial' and remote_head('gitlab', GL, f"refs/heads/{half_gone['branch']}") == half_gone['commit'], half_gone)
git('--git-dir', bare('gitlab', GL), 'update-ref', '-d', f"refs/heads/{half_gone['branch']}")
posts_g = gl_posts()
regone = expect('그 가지가 지워진 뒤 같은 내용으로 다시 올림', 'dev', 'POST', W, 200, gone)
check('새 자동 가지에 다시 올리고 PR 을 만듦(지워진 가지로 PR 을 다시 청하지 않음)',
      regone.get('outcome') == 'created' and regone['changeUrl'] and regone['error'] == '' and regone['branch'] != half_gone['branch'] and regone['branch'].startswith('feedev/work-')
      and remote_head('gitlab', GL, f"refs/heads/{regone['branch']}") == regone['commit'] and gl_posts() == posts_g + 1, regone)
again_gone = expect('또 같은 내용으로 올림', 'dev', 'POST', W, 200, gone)
check('새로 올린 가지와 PR 을 돌려줌', again_gone.get('outcome') == 'same' and (again_gone['branch'], again_gone['changeUrl']) == (regone['branch'], regone['changeUrl']), again_gone)
named_gone = {'branch': 'feedev/work-gone', 'title': '지워진 가지(이름 적음)', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n이름을 적은 지워진 가지 판\n')}]}
fake.fail_changes['gitlab'] = 1
half_named = expect('가지 이름을 적어 올리다 PR 만 실패', 'dev', 'POST', W, 200, named_gone)
git('--git-dir', bare('gitlab', GL), 'update-ref', '-d', 'refs/heads/feedev/work-gone')
renamed = expect('그 가지가 지워진 뒤 같은 내용으로 다시 올림(이름 적음)', 'dev', 'POST', W, 200, named_gone)
check('같은 가지 이름으로 가지를 다시 올리고 PR 을 만듦',
      half_named.get('outcome') == 'partial' and renamed.get('outcome') == 'created' and renamed['branch'] == 'feedev/work-gone' and renamed['changeUrl'] and renamed['error'] == ''
      and remote_head('gitlab', GL, 'refs/heads/feedev/work-gone') == renamed['commit'], (half_named, renamed))
# PR 만 못 만든 기록을 같은 내용으로 함께 두 번 다시 올려도 PR 은 한 번만 청하고 둘이 같은 PR 을 받는다(앞 요청이 적은 PR 주소가 지워지지 않음)
retry_twice = {'branch': 'feedev/work-twice', 'title': '두 번 다시 올림', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n두 번 다시 올린 판\n')}]}
fake.fail_changes['gitlab'] = 1
half_twice = expect('PR 만 못 만든 기록을 남김', 'dev', 'POST', W, 200, retry_twice)
posts_r = gl_posts()
with ThreadPoolExecutor(max_workers=2) as pool:
    retried = list(pool.map(lambda _: call('dev', 'POST', W, retry_twice), range(2)))
check('함께 온 다시 올리기는 PR 을 한 번만 만들고 둘이 같은 PR 을 받으며, 그 뒤에도 기록에 그 PR 이 남음',
      half_twice.get('outcome') == 'partial' and [s for s, _ in retried] == [200, 200] and sorted(b.get('outcome', '') for _, b in retried) == ['created', 'same']
      and len({b['changeUrl'] for _, b in retried}) == 1 and retried[0][1]['changeUrl'] and gl_posts() == posts_r + 1
      and (lambda s: s.get('outcome') == 'same' and s['changeUrl'] == retried[0][1]['changeUrl'])(call('dev', 'POST', W, retry_twice)[1]), (half_twice, retried, gl_posts() - posts_r))
# 다른 사람이 같은 가지에 같은 내용을 이미 올렸으면 앞 결과를 돌려주되, '같은 가지 이름으로 다시 올리라'고 하지 않고 새 가지 이름을 권한다
# (고쳐서 같은 가지로 올리면 그 사람의 가지라 막히므로)
pushes_d, posts_d = receives(), gl_posts()
dup = expect('관리자가 올린 가지에 개발자가 같은 내용을 올리면 앞 결과를 돌려줌', 'dev', 'POST', W, 200, {'branch': 'feedev/work-resp-2', 'title': '같은 보완', 'files': admin_agents})
dup_step = dup.get('nextStep', '')
check('다른 사람의 가지라 고쳐 올릴 새 가지 이름을 권하고, 가지·PR 은 그대로 둠',
      dup.get('outcome') == 'same' and dup['changeUrl'] == own['changeUrl'] and dup['commit'] == own['commit'] and receives() == pushes_d and gl_posts() == posts_d
      and '다른 사람(시험 관리자)이 가지 feedev/work-resp-2 에 이미 올렸습니다' in dup_step and '새 가지 이름(예: feedev/work-resp-3)' in dup_step and '같은 가지 이름으로 다시' not in dup_step, dup)
# 그 PR 이 호스트에서 병합되었으면 빠질 변경이 없다. 다른 사람이 그 가지 이름을 다시 써도 막지 않고, 병합된 기준 가지 위에 새 PR 을 만든다
host_gl = os.path.join(WORK, 'host-gl')
git('clone', '-q', bare('gitlab', GL), host_gl)
git('fetch', '-q', 'origin', 'feedev/work-resp-2', cwd=host_gl)
git('merge', '-q', '--no-ff', '-m', '관리자 보완 병합', 'FETCH_HEAD', cwd=host_gl)
git('push', '-q', 'origin', 'main', cwd=host_gl)
gl_merged = remote_head('gitlab', GL)
reused = expect('병합된 다른 사람의 가지 이름으로 다시 올리면 막지 않음', 'dev', 'POST', W, 200, {'branch': 'feedev/work-resp-2', 'title': '병합 뒤 보완', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n병합 뒤 개발자 판\n')}]})
check('병합된 PR 을 따라가지 않고 새 PR 을 만들며 병합된 기준 가지 위에 커밋함(관리자의 변경은 기준 가지에 그대로)',
      reused.get('outcome') == 'created' and reused['branch'] == 'feedev/work-resp-2' and reused['changeUrl'] and reused['changeUrl'] != own['changeUrl']
      and git('--git-dir', bare('gitlab', GL), 'rev-parse', f"{reused['commit']}^") == gl_merged and remote_head('gitlab', GL, 'refs/heads/feedev/work-resp-2') == reused['commit']
      and '병합 뒤 개발자 판' in (remote_show('gitlab', GL, reused['commit'], 'AGENTS.md') or '') and '관리자 보완판' in (remote_show('gitlab', GL, 'refs/heads/main', 'AGENTS.md') or ''), reused)
# ---- 호스트에서 직접 만든 병합 요청: PR 만 못 만든 뒤 안내대로 사람이 호스트에서 만들었으면, 다시 청할 때 호스트가 '이미 있음'으로 거절한다.
# 그때 그 가지의 열린 요청을 찾아 기록에 주소·번호를 적는다(같은 내용을 다시 올렸으면 '같음', 가지를 새 내용으로 바꿨으면 '바꿈')
hand = lambda branch, text: {'branch': branch, 'title': '호스트에서 만든 요청', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64(f'# 작업 규칙\n{text}\n')}]}
gl_looks = lambda repo: [e for e in fake.log if e['provider'] == 'gitlab' and e['method'] == 'GET' and e['path'] == f'/projects/{repo}/merge_requests']
fake.fail_changes['gitlab'] = 1
half_hand = expect('PR 만 못 만든 기록을 남김(그 뒤 사람이 호스트에서 직접 만듦)', 'dev', 'POST', W, 200, hand('feedev/work-hand', '호스트에서 요청을 만든 판'))
check('가지만 올라감(호스트에서 만들 갈래)', half_hand.get('outcome') == 'partial' and half_hand['changeUrl'] == '' and remote_head('gitlab', GL, 'refs/heads/feedev/work-hand') == half_hand['commit'], half_hand)
hand_url, hand_number = fake.open_on_host('gitlab', GL, 'feedev/work-hand', 'main', '사람이 호스트에서 만든 요청')
twin = host_api('gitlab', 'POST', f"/projects/{urllib.parse.quote(GL, safe='')}/merge_requests", {'source_branch': 'feedev/work-hand', 'target_branch': 'main', 'title': '같은 가지의 둘째 요청'}, renewed)
check('시험용 호스트도 실제 호스트처럼 같은 가지의 열린 요청이 있으면 새로 만들지 않고 거절함(GitLab 409)', twin[0] == 409 and 'already exists' in json.dumps(twin[1]), twin)
pushes_h, posts_h, looks_h = receives(), gl_posts(), len(gl_looks(GL))
found = expect('호스트에서 요청을 직접 만든 뒤 같은 내용으로 다시 올림', 'dev', 'POST', W, 200, hand('feedev/work-hand', '호스트에서 요청을 만든 판'))
check("호스트가 거절하면 그 가지의 열린 요청을 찾아 주소·번호를 적고 '같음'으로 알림(부분 실패·오류가 아니고 가지는 다시 올리지 않음)",
      found.get('outcome') == 'same' and (found['changeUrl'], found['changeNumber'], found['error'], found['commit']) == (hand_url, hand_number, '', half_hand['commit'])
      and '호스트에 이미 열려 있는 병합 요청을 찾아 연결했습니다' in found.get('nextStep', '') and receives() == pushes_h and gl_posts() == posts_h + 1, found)
look = (gl_looks(GL)[looks_h:] or [{}])[-1]
check('찾을 때 GitLab 문서의 거르기(열림·그 가지·기준 가지)로 물음',
      len(gl_looks(GL)) == looks_h + 1 and urllib.parse.parse_qs(look.get('query', '')) == {'state': ['opened'], 'source_branch': ['feedev/work-hand'], 'target_branch': ['main']} and look.get('auth') == 'bearer', look)
again_hand = expect('또 같은 내용으로 올림(찾은 요청)', 'dev', 'POST', W, 200, hand('feedev/work-hand', '호스트에서 요청을 만든 판'))
check('기록에 적힌 요청을 돌려주고 호스트에 다시 청하지도 묻지도 않음', again_hand.get('outcome') == 'same' and again_hand['changeUrl'] == hand_url and gl_posts() == posts_h + 1 and len(gl_looks(GL)) == looks_h + 1, again_hand)
fake.fail_changes['gitlab'] = 1
half_next = expect('이름을 적은 가지에 올리다 PR 만 실패(그 뒤 사람이 호스트에서 직접 만듦)', 'dev', 'POST', W, 200, hand('feedev/work-hand-next', '첫 판'))
next_url, next_number = fake.open_on_host('gitlab', GL, 'feedev/work-hand-next', 'main', '사람이 호스트에서 만든 요청')
pushes_n, posts_n = receives(), gl_posts()
moved = expect('호스트에서 요청을 만든 뒤 고친 내용을 같은 가지로 올림', 'dev', 'POST', W, 200, hand('feedev/work-hand-next', '리뷰 반영판'))
check("가지를 새 내용으로 바꾸고, 호스트가 거절하면 그 가지의 열린 요청을 찾아 적으며 '바꿈'으로 알림(그 요청이 새 커밋을 따라옴)",
      half_next.get('outcome') == 'partial' and moved.get('outcome') == 'updated' and (moved['changeUrl'], moved['changeNumber'], moved['error']) == (next_url, next_number, '')
      and moved['commit'] != half_next['commit'] and remote_head('gitlab', GL, 'refs/heads/feedev/work-hand-next') == moved['commit'] and receives() > pushes_n and gl_posts() == posts_n + 1
      and '그 병합 요청에 새 내용이 반영되었습니다' in moved.get('nextStep', ''), moved)
third = expect('또 고쳐 같은 가지로 올림', 'dev', 'POST', W, 200, hand('feedev/work-hand-next', '셋째 판'))
check('기록에 요청이 있으니 그 요청이 따라오고 호스트에 다시 청하지 않음', third.get('outcome') == 'updated' and third['changeUrl'] == next_url and third['commit'] != moved['commit'] and gl_posts() == posts_n + 1, third)
posts_p = gl_posts()
again_pr = expect('그 가지로 [PR 만들기]를 눌러도 새로 만들지 않음', 'dev', 'POST', '/api/projects/git-gl/design/pr', 200, {'branch': 'feedev/work-hand', 'title': '다시 누른 PR 만들기'})
check("호스트가 거절하면 열린 요청을 찾아 돌려주고 '같음'으로 알림",
      again_pr.get('outcome') == 'same' and (again_pr['changeUrl'], again_pr['changeNumber'], again_pr['error']) == (hand_url, hand_number, '') and gl_posts() == posts_p + 1
      and '호스트에 이미 열려 있는 병합 요청을 찾아 연결했습니다' in again_pr.get('nextStep', ''), again_pr)
expect('저장소에 없는 기준 커밋은 막음', 'dev', 'POST', W, 409, {**work, 'branch': 'feedev/work-unknown', 'baseCommit': 'deadbeefdeadbeef'})
expect('기준 커밋 형식이 틀리면 거절', 'dev', 'POST', W, 400, {**work, 'branch': 'feedev/work-unknown', 'baseCommit': 'not-a-commit'})
check('막은 요청은 가지를 만들지 않음', not has_ref('gitlab', GL, 'refs/heads/feedev/work-unknown'))


def version_files(vid, title, sessions):
    """새 버전 한 벌(파일 하나와 버전 기록). treeHash 는 서버와 같은 방법으로 셈한다"""
    body = b'{}'
    manifest = {'id': vid, 'title': title, 'createdAt': '2026-11-29T00:00:00.000Z', 'basedOn': 'v0.26', 'sessions': sessions, 'note': '', 'treeHash': hashlib.sha256(b'model.json\0' + body + b'\0').hexdigest()}
    return [{'path': f'versions/{vid}/model.json', 'contentBase64': base64.b64encode(body).decode()}, {'path': f'versions/{vid}/manifest.json', 'contentBase64': b64(json.dumps(manifest, ensure_ascii=False))}]


nosess = expect('저장소로 올리는 새 버전에도 없는 세션 번호는 거절', 'dev', 'POST', W, 400, {'branch': 'feedev/work-ver', 'title': '새 버전', 'versionId': 'v0.27', 'files': version_files('v0.27', '2차 반영', ['S-29991231-99'])})
check('없는 세션 번호를 알림', 'S-29991231-99' in nosess.get('error', ''), nosess)
leaky = expect('저장소로 올리는 새 버전의 제목에도 내부 표기 검사', 'dev', 'POST', W, 400, {'branch': 'feedev/work-ver', 'title': '새 버전', 'versionId': 'v0.27', 'files': version_files('v0.27', 'Codex 리뷰 반영', [SID])})
check('제목에 걸린 낱말을 알림', "'Codex'" in leaky.get('error', '') and '버전 제목' in leaky.get('error', ''), leaky)
check('막은 새 버전은 올라가지 않음', not has_ref('gitlab', GL, 'refs/heads/feedev/work-ver'))

# ---- 읽기 전용 토큰, 받기만 하는 저장소 ------------------------------------------
RO = ro['id']
expect('읽기 전용 토큰으로는 저장소 목록을 받지 못하고 까닭을 알림', 'admin', 'GET', f'{G}/connections/{RO}/repos', 400)

# ---- GitHub: AS-IS 코드, 병합 요청을 못 만들었을 때 ---------------------------------
H = '/api/projects/git-gh/git'
gh_token = next(iter(TOKENS['github']))
gh = expect('GitHub 연결을 넣음', 'admin', 'POST', f'{H}/connections', 201, {'hostId': HOST['github'], 'label': 'GitHub 토큰', 'token': gh_token})
check('GitHub 계정 이름이 남음', gh['account'] == ACCOUNTS['github'], gh)
legacy_repo = expect('AS-IS 코드 저장소를 넣음', 'admin', 'POST', f'{H}/repos', 201, {'connectionId': gh['id'], 'role': 'as-is', 'path': 'acme/legacy-app'})
check('기본 가지가 main 이 아니어도 알아냄', legacy_repo['branch'] == 'develop', legacy_repo)
check('AS-IS 저장소를 받아 옴', wait_ready('git-gh', legacy_repo['id'])['state'] == 'ready')
detail = expect('프로젝트 정보', 'admin', 'GET', '/api/projects/git-gh', 200)
check('AS-IS 저장소만으로는 설계 원본이 생기지 않음', detail['designSource'] == 'none', detail)
if args.data_dir:
    legacy_clone = clone_dir('git-gh', legacy_repo['id'])
    check('AS-IS 코드는 지금 모습만 받음(이력 없이)', git('rev-list', '--count', 'HEAD', cwd=legacy_clone) == '1' and os.path.isfile(os.path.join(legacy_clone, 'Legacy2.java')))
gh_design = expect('GitHub 설계 저장소를 넣음', 'admin', 'POST', f'{H}/repos', 201, {'connectionId': gh['id'], 'role': 'design', 'path': GH})
check('GitHub 설계 저장소를 받아 옴', wait_ready('git-gh', gh_design['id'])['state'] == 'ready')
expect('설계 원본 저장소는 프로젝트에 하나만', 'admin', 'POST', f'{H}/repos', 409, {'connectionId': gh['id'], 'role': 'design', 'path': 'acme/legacy-app', 'branch': 'develop'})
check('git 은 GitHub이 정한 사용자 이름(x-access-token)으로 붙음', all(u == 'x-access-token' for p, u, _ in fake.git_users if p == 'github') and any(p == 'github' for p, _, _ in fake.git_users), [u for u in fake.git_users if u[0] == 'github'])
Q = '/p/git-gh/api'
sid = expect('세션을 만듦', 'admin', 'POST', f'{Q}/sessions', 201, {**new, 'date': '2026-11-22'})['id']
expect('코멘트를 닮', 'admin', 'POST', f'{Q}/sessions/{sid}/comments', 201, {'target': target, 'text': 'GitHub으로 갈 의견', 'kind': '합의', 'speaker': '우리'})
expect('확정해 공유', 'admin', 'POST', f'{Q}/sessions/{sid}/share', 200, {})
fake.fail_changes['github'] = 1
half = expect('풀 리퀘스트를 만들다 실패해도 올린 가지는 남음', 'admin', 'POST', f'{Q}/sessions/{sid}/publish', 200, {})
check('가지는 올렸고 요청은 못 만들었다고 알림', half['changeUrl'] == '' and '풀 리퀘스트' in half['error'] and remote_head('github', GH, f'refs/heads/feedev/feedback-{sid}') == half['commit'], half)
pushes = len([u for u in fake.git_users if u == ('github', 'x-access-token', 'receive')])
done = expect('다시 누르면 요청만 다시 만듦', 'admin', 'POST', f'{Q}/sessions/{sid}/publish', 200, {})
check('가지를 다시 올리지 않고 풀 리퀘스트가 생김', done['changeUrl'] == f'{BASE}/github/{GH}/pull/1' and done['branch'] == half['branch'] and done['error'] == '' and len([u for u in fake.git_users if u == ('github', 'x-access-token', 'receive')]) == pushes, done)
pr = [e for e in fake.log if e['provider'] == 'github' and e['method'] == 'POST'][-1]
check('풀 리퀘스트의 주소와 본문이 GitHub 문서의 모양', pr['path'] == f'/repos/{GH}/pulls' and pr['auth'] == 'bearer' and pr['body']['head'] == done['branch'] and pr['body']['base'] == 'main' and sid in pr['body']['title'], pr)
twin = host_api('github', 'POST', f'/repos/{GH}/pulls', {'title': '같은 가지의 둘째 PR', 'head': done['branch'], 'base': 'main'}, gh_token)
check('시험용 호스트도 같은 가지의 열린 PR 이 있으면 거절함(GitHub 422)', twin[0] == 422 and 'already exists' in json.dumps(twin[1]), twin)
gh_posts = lambda: len([e for e in fake.log if e['provider'] == 'github' and e['method'] == 'POST'])
gh_looks = lambda: [e for e in fake.log if e['provider'] == 'github' and e['method'] == 'GET' and e['path'] == f'/repos/{GH}/pulls']
posts_gh, looks_gh = gh_posts(), len(gh_looks())
gh_found = expect('PR 이 열려 있는 가지로 [PR 만들기]를 눌러도 새로 만들지 않음(GitHub)', 'admin', 'POST', '/api/projects/git-gh/design/pr', 200, {'branch': done['branch'], 'title': '다시 누른 PR 만들기'})
gh_look = gh_looks()[looks_gh:]
check("호스트가 거절하면 그 가지의 열린 PR 을 찾아 돌려주고 '같음'으로 알림(GitHub)",
      gh_found.get('outcome') == 'same' and (gh_found['changeUrl'], gh_found['changeNumber'], gh_found['error']) == (done['changeUrl'], done['changeNumber'], '') and gh_posts() == posts_gh + 1, gh_found)
check('찾을 때 GitHub 문서의 거르기(열림·소유자:가지·기준 가지)로 물음',
      len(gh_look) == 1 and urllib.parse.parse_qs(gh_look[0]['query']) == {'state': ['open'], 'head': [f"acme:{done['branch']}"], 'base': ['main']} and gh_look[0]['auth'] == 'bearer', gh_look)

# ---- 기존 코드 저장소를 쓰임 '설계 원본'으로 넣었을 때 ---------------------------------
expect('폴더 없이 프로젝트 git-legacy 를 만듦', 'admin', 'POST', '/api/projects', 201, {'slug': 'git-legacy', 'name': '레거시 연결 시험'})
lg = expect('GitHub 연결을 넣음', 'admin', 'POST', '/api/projects/git-legacy/git/connections', 201, {'hostId': HOST['github'], 'label': 'GitHub 토큰', 'token': gh_token})
wrong = expect('기존 코드 저장소를 쓰임 설계 원본으로 넣음', 'admin', 'POST', '/api/projects/git-legacy/git/repos', 201, {'connectionId': lg['id'], 'role': 'design', 'path': 'acme/legacy-app'})
got = wait_ready('git-legacy', wrong['id'])
check('받아 오기는 끝나지만 설계 원본이 아니라고 까닭과 할 일을 알림', got['state'] == 'ready' and '설계 원본 아님' in got['error'] and "'AS-IS 코드'" in got['error'], got)
detail = expect('프로젝트 정보', 'admin', 'GET', '/api/projects/git-legacy', 200)
check('design/·versions/ 가 없는 저장소는 준비됨으로 보지 않음', detail['designSource'] == 'git' and detail['designReady'] is False, detail)
unready = call('admin', 'GET', '/p/git-legacy/api/state')
check("검토는 열리지 않고, 받아 오지 못한 것이 아니라 design/·versions/ 가 없다고 [저장소]의 경고를 보라고 알림",
      unready[0] == 409 and 'design/·versions/가 없습니다' in str(unready[1]) and '[저장소]의 경고' in str(unready[1]) and '받아 오지 못했습니다' not in str(unready[1]), unready)
expect('고객을 git-legacy 에 넣음', 'admin', 'POST', '/api/projects/git-legacy/members', 200, {'email': 'cust@test.example', 'roleId': 'customer'})
cust_unready = call('cust', 'GET', '/p/git-legacy/api/state')
check("[저장소] 메뉴가 없는 고객에게는 그 메뉴와 폴더 이름 대신 관리자에게 설계 저장소 확인을 요청하라고 알림",
      cust_unready[0] == 409 and '관리자에게 설계 저장소 확인을 요청' in str(cust_unready[1]) and '[저장소]' not in str(cust_unready[1]) and 'design/' not in str(cust_unready[1]), cust_unready)
first = expect('아직 설계가 없는 저장소에도 첫 설계는 올릴 수 있음', 'admin', 'POST', '/api/projects/git-legacy/design/submit-pr', 200, {'branch': 'feedev/first-design', 'title': '첫 설계', 'files': [{'path': 'AGENTS.md', 'contentBase64': b64('# 작업 규칙\n')}]})
check('가지와 풀 리퀘스트가 생김(기본 가지 develop 위에)', first.get('outcome') == 'created' and first['changeUrl'] and git('--git-dir', bare('github', 'acme/legacy-app'), 'rev-parse', f'{first["commit"]}^') == git('--git-dir', bare('github', 'acme/legacy-app'), 'rev-parse', 'refs/heads/develop'), first)
expect('잘못 넣은 저장소를 뺌', 'admin', 'DELETE', f'/api/projects/git-legacy/git/repos/{wrong["id"]}', 200)

# ---- Bitbucket: 토큰 두 가지, 큰 저장소 안의 폴더 ------------------------------------
B = '/api/projects/git-bb/git'
bb_api = next(t for t, k in TOKENS['bitbucket'].items() if k == 'full')
bb_access = next(t for t, k in TOKENS['bitbucket'].items() if k == 'access')
expect('Bitbucket API 토큰은 계정 이메일이 틀리면 받지 않음', 'admin', 'POST', f'{B}/connections', 400, {'hostId': HOST['bitbucket'], 'label': 'x', 'username': 'wrong@example.com', 'token': bb_api})
bb = expect('Bitbucket API 토큰 연결을 넣음(계정 이메일과 함께)', 'admin', 'POST', f'{B}/connections', 201, {'hostId': HOST['bitbucket'], 'label': 'API 토큰', 'username': BITBUCKET_EMAIL, 'token': bb_api})
check('Bitbucket 계정 이름이 남음', bb['account'] == ACCOUNTS['bitbucket'], bb)
access = expect('Bitbucket 접근 토큰 연결을 넣음(이메일 없이, 계정은 모름)', 'admin', 'POST', f'{B}/connections', 201, {'hostId': HOST['bitbucket'], 'label': '접근 토큰', 'token': bb_access})
check('접근 토큰은 계정이 비어 있음', access['account'] == '', access)
mono = expect('큰 저장소 안의 폴더를 설계 원본으로 넣음', 'admin', 'POST', f'{B}/repos', 201, {'connectionId': bb['id'], 'role': 'design', 'path': BB, 'subdir': 'design-review'})
check('받아 옴', wait_ready('git-bb', mono['id'])['state'] == 'ready')
other = expect('접근 토큰으로도 저장소를 넣음', 'admin', 'POST', f'{B}/repos', 201, {'connectionId': access['id'], 'role': 'code', 'path': BB})
check('접근 토큰으로 받아 옴', wait_ready('git-bb', other['id'])['state'] == 'ready')
bb_users = {u for p, u, _ in fake.git_users if p == 'bitbucket'}
check('git 은 토큰 종류에 맞는 Bitbucket 사용자 이름으로 붙음', bb_users == {'x-bitbucket-api-token-auth', 'x-token-auth'}, bb_users)
R = '/p/git-bb/api'
check('폴더 안의 버전이 보임', [v['id'] for v in expect('검토 상태', 'admin', 'GET', f'{R}/state', 200)['versions']] == ['v0.1', 'v0.25'])
sid = expect('세션을 만듦', 'admin', 'POST', f'{R}/sessions', 201, {**new, 'date': '2026-11-22'})['id']
expect('코멘트를 닮', 'admin', 'POST', f'{R}/sessions/{sid}/comments', 201, {'target': target, 'text': 'Bitbucket으로 갈 의견', 'kind': '의견', 'speaker': '고객'})
expect('확정해 공유', 'admin', 'POST', f'{R}/sessions/{sid}/share', 200, {})
pub = expect('확정본을 저장소에 올림', 'admin', 'POST', f'{R}/sessions/{sid}/publish', 200, {})
check('풀 리퀘스트가 생김', pub['changeUrl'] == f'{BASE}/bitbucket/{BB}/pull-requests/1' and pub['error'] == '', pub)
changed = sorted(git('--git-dir', bare('bitbucket', BB), 'diff', '--name-only', 'refs/heads/main', pub['commit']).split('\n'))
check('파일이 그 폴더 아래에 놓임', changed == [f'design-review/data/inbox/{sid}.json', f'design-review/data/inbox/{sid}.md', f'design-review/data/sessions/{sid}.json'], changed)
pr = [e for e in fake.log if e['provider'] == 'bitbucket' and e['method'] == 'POST'][-1]
check('풀 리퀘스트의 주소와 본문이 Bitbucket 문서의 모양(API 토큰은 Basic 으로)', pr['path'] == f'/repositories/{BB}/pullrequests' and pr['auth'] == 'basic' and pr['body']['source']['branch']['name'] == pub['branch'] and pr['body']['destination']['branch']['name'] == 'main' and sid in pr['body']['title'], pr)
check('접근 토큰의 계정 확인은 Bearer 로 물었음', any(e['provider'] == 'bitbucket' and e['path'] == '/user' and e['auth'] == 'bearer' for e in fake.log))
twin = host_api('bitbucket', 'POST', f'/repositories/{BB}/pullrequests', {'title': '같은 가지의 둘째 PR', 'source': {'branch': {'name': pub['branch']}}, 'destination': {'branch': {'name': 'main'}}}, bb_api, user=BITBUCKET_EMAIL)
check('시험용 호스트도 같은 가지의 열린 PR 이 있으면 거절함(Bitbucket 400)', twin[0] == 400 and 'open' in json.dumps(twin[1]), twin)
bb_posts = lambda: len([e for e in fake.log if e['provider'] == 'bitbucket' and e['method'] == 'POST'])
bb_looks = lambda: [e for e in fake.log if e['provider'] == 'bitbucket' and e['method'] == 'GET' and e['path'] == f'/repositories/{BB}/pullrequests']
posts_bb, looks_bb = bb_posts(), len(bb_looks())
bb_found = expect('PR 이 열려 있는 가지로 [PR 만들기]를 눌러도 새로 만들지 않음(Bitbucket)', 'admin', 'POST', '/api/projects/git-bb/design/pr', 200, {'branch': pub['branch'], 'title': '다시 누른 PR 만들기'})
bb_look = bb_looks()[looks_bb:]
check("호스트가 거절하면 그 가지의 열린 PR 을 찾아 돌려주고 '같음'으로 알림(Bitbucket)",
      bb_found.get('outcome') == 'same' and (bb_found['changeUrl'], bb_found['changeNumber'], bb_found['error']) == (pub['changeUrl'], pub['changeNumber'], '') and bb_posts() == posts_bb + 1, bb_found)
check('찾을 때 Bitbucket 문서의 거르기(열림·q 로 가지와 기준 가지)로 물음(API 토큰은 Basic 으로)',
      len(bb_look) == 1 and urllib.parse.parse_qs(bb_look[0]['query']) == {'state': ['OPEN'], 'q': [f'source.branch.name="{pub["branch"]}" AND destination.branch.name="main"']} and bb_look[0]['auth'] == 'basic', bb_look)

# ---- 인프라 · 배포 준비: 인프라 파일을 개발 코드 저장소에 PR 로 올리기(UX-63) ---------------------------
IP = '/api/projects/infra-pr'
APP = 'acme/infra-app'
infra_root = os.path.join(WORK, 'infra-design')
os.makedirs(infra_root)
expect('설계 작업 폴더로 프로젝트 infra-pr 를 만듦', 'admin', 'POST', '/api/projects', 201, {'slug': 'infra-pr', 'name': '인프라 PR 시험', 'rootPath': infra_root})
for email, role in (('dev@test.example', 'developer'), ('cust@test.example', 'customer')):
    expect(f'{email} 을 infra-pr 의 {role} 로 넣음', 'admin', 'POST', f'{IP}/members', 200, {'email': email, 'roleId': role})
empty = expect('설계 원본이 아직 없어도 준비 요약은 200', 'dev', 'GET', f'{IP}/infra/readiness', 200)
check('빈 요약: 설계 기준·감사·운영 의존성이 비고 로컬 AWS 는 확인 전, 개발 코드 저장소·PR 없음',
      empty == {'version': '', 'treeHash': '', 'contentHash': '', 'auditCounts': [0, 0, 0], 'missingOps': [], 'localSmoke': 'not_run', 'codeRepoReady': False, 'lastPr': None}, empty)
check('설계 원본이 없으면 기준을 주어도 빈 요약', call('dev', 'GET', f'{IP}/infra/readiness?version=v0.1') == (200, empty))
expect('고객은 인프라 준비 요약을 볼 수 없음', 'cust', 'GET', f'{IP}/infra/readiness', 403)
expect('관리자가 설계 원본을 처음 만듦', 'admin', 'POST', f'{IP}/design/init', 201, {})
ready0 = expect('준비 요약(버전이 없어 작업본 기준)', 'dev', 'GET', f'{IP}/infra/readiness', 200)
bundle0 = expect('인프라 화면이 보이는 묶음(작업본)', 'dev', 'GET', f'{IP}/versions/work/infra', 200)
check('준비 요약의 기준·해시·감사 등급별 수가 화면의 인프라 묶음과 같음',
      ready0['version'] == 'work' and len(ready0['treeHash']) == 64 and (bundle0['version'], bundle0['treeHash']) == ('work', ready0['treeHash'])
      and ready0['auditCounts'] == [sum(1 for f in bundle0['audit']['findings'] if f['severity'] == lv) for lv in ('P0', 'P1', 'P2')]
      and ready0['codeRepoReady'] is False and ready0['lastPr'] is None and ready0['localSmoke'] == 'not_run', ready0)
check('준비 요약의 내용 해시는 인프라 PR 에 올라갈 파일(infra/·Dockerfile·compose)의 해시',
      len(ready0['contentHash']) == 64 and ready0['contentHash'] == infra_files_hash('infra-pr', 'work') and ready0['contentHash'] != ready0['treeHash'], ready0)
expect('요약 기준 이름이 틀리면 거절', 'dev', 'GET', f'{IP}/infra/readiness?version=../x', 400)
expect('없는 버전을 기준으로 달라고 하면 없다고 알림', 'dev', 'GET', f'{IP}/infra/readiness?version=v9.9', 404)
no_repo = expect('개발 코드 저장소가 없으면 인프라 PR 을 막음(409)', 'dev', 'POST', f'{IP}/infra/pr', 409, {'treeHash': ready0['treeHash']})
check('무엇을 연결하면 되는지 알림', no_repo.get('error') == '인프라를 올릴 개발 코드 저장소가 없습니다. [저장소]에서 쓰임을 개발 코드로 연결하십시오', no_repo)
expect('고객은 인프라 PR 을 올릴 수 없음', 'cust', 'POST', f'{IP}/infra/pr', 403, {})
# 개발 코드 저장소: 개발자가 만든 README 와 Dockerfile 이 이미 있다
app_src = os.path.join(WORK, 'seed', 'infra-app')
os.makedirs(app_src)
open(os.path.join(app_src, 'README.md'), 'w').write('# 새 주문 시스템\n')
open(os.path.join(app_src, 'Dockerfile'), 'w').write('FROM scratch\n')
git('init', '-q', '-b', 'main', cwd=app_src)
git('add', '-A', cwd=app_src)
git('commit', '-q', '-m', 'app seed', cwd=app_src)
os.makedirs(os.path.dirname(bare('gitlab', APP)), exist_ok=True)
git('clone', '-q', '--bare', app_src, bare('gitlab', APP))
app_conn = expect('infra-pr 에 GitLab 연결을 넣음', 'admin', 'POST', f'{IP}/git/connections', 201, {'hostId': HOST['gitlab'], 'label': '개발 코드 토큰', 'token': renewed})
app_repo = expect('쓰임 개발 코드 저장소를 넣음', 'admin', 'POST', f'{IP}/git/repos', 201, {'connectionId': app_conn['id'], 'role': 'code', 'path': APP})
check('개발 코드 저장소를 받아 옴', wait_ready('infra-pr', app_repo['id'])['state'] == 'ready')
ready1 = expect('준비 요약(개발 코드 저장소 연결 뒤)', 'dev', 'GET', f'{IP}/infra/readiness', 200)
check('개발 코드 저장소가 준비됨', ready1['codeRepoReady'] is True and ready1['treeHash'] == ready0['treeHash'], ready1)
# 동기화에 실패한 개발 코드 저장소를 고르면: 기다려도 풀리지 않으니 까닭과 함께 다시 동기화하라고 알린다
BROKEN = 'acme/infra-broken'
git('clone', '-q', '--bare', app_src, bare('gitlab', BROKEN))
broken = expect('쓰임 개발 코드 저장소를 하나 더 넣음', 'admin', 'POST', f'{IP}/git/repos', 201, {'connectionId': app_conn['id'], 'role': 'code', 'path': BROKEN})
check('더 넣은 저장소도 받아 옴', wait_ready('infra-pr', broken['id'])['state'] == 'ready')
shutil.rmtree(bare('gitlab', BROKEN))
expect('호스트에서 사라진 저장소를 다시 받음', 'dev', 'POST', f'{IP}/git/repos/{broken["id"]}/sync', 200, {})
check('동기화 오류로 남음', wait_ready('infra-pr', broken['id'])['state'] == 'error')
sick = expect('동기화에 실패한 저장소로는 인프라 PR 을 올리지 않음(409)', 'dev', 'POST', f'{IP}/infra/pr', 409, {'repoId': broken['id']})
check('까닭과 할 일(다시 동기화)을 알림', '받아 오지 못했습니다(동기화 오류: ' in sick.get('error', '') and '[저장소]에서 까닭을 확인하고 다시 동기화한 뒤' in sick.get('error', ''), sick)
check('동기화를 마친 저장소가 하나라도 있으면 개요는 준비됨', call('dev', 'GET', f'{IP}/infra/readiness')[1]['codeRepoReady'] is True)
expect('사라진 저장소를 뺌', 'admin', 'DELETE', f'{IP}/git/repos/{broken["id"]}', 200)
stale = expect('화면에 보인 묶음의 해시가 서버가 다시 만든 것과 다르면 막음(409)', 'dev', 'POST', f'{IP}/infra/pr', 409, {'treeHash': '0' * 64})
check('그 사이 바뀌었으니 다시 만든 뒤 올리라고 알림', stale.get('error') == '화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오', stale)
check('막은 요청은 가지를 만들지 않음', not has_ref('gitlab', APP, 'refs/heads/feedev/infra-work'))
app_head = remote_head('gitlab', APP)
sub1 = expect('개발자가 인프라 파일을 개발 코드 저장소에 PR 로 올림', 'dev', 'POST', f'{IP}/infra/pr', 200, {'treeHash': ready1['treeHash']})
check('feedev/infra-work 가지에 올리고 PR 을 만듦. 기준 설계·해시·저장소·올린 사람·때가 남음',
      sub1['branch'] == 'feedev/infra-work' and sub1['changeUrl'].startswith(f'{BASE}/gitlab/{APP}/-/merge_requests/') and sub1['changeNumber'] and sub1['error'] == ''
      and (sub1['version'], sub1['treeHash'], sub1['repoName'], sub1['submittedBy']) == ('work', ready1['treeHash'], APP, '시험 개발자') and sub1['submittedAt']
      and sub1['contentHash'] == ready1['contentHash'], sub1)
check('기준 가지에는 바로 올리지 않고, 그 맨 끝 위에 커밋함',
      remote_head('gitlab', APP) == app_head and remote_head('gitlab', APP, 'refs/heads/feedev/infra-work') == sub1['commit'] and git('--git-dir', bare('gitlab', APP), 'rev-parse', f"{sub1['commit']}^") == app_head)
status_of = {path: kind for kind, path in (line.split('\t') for line in git('--git-dir', bare('gitlab', APP), 'diff', '--name-status', app_head, sub1['commit']).split('\n'))}
check('infra/·Dockerfile·compose(인프라와 개발환경)만 올리고, 있던 Dockerfile 은 바뀜으로 남고 README 는 그대로',
      {'infra/terraform/main.tf', 'infra/k8s/deployment.yaml', 'infra/local-aws/provision.sh', 'docker-compose.yml', 'docker-compose.dev.yml'} <= set(status_of)
      and status_of.get('Dockerfile') == 'M' and all(infra_pr_path(p) for p in status_of)
      and remote_show('gitlab', APP, sub1['commit'], 'README.md') == '# 새 주문 시스템\n', status_of)
shown_files = [f for f in bundle0['files'] + bundle0['localAws']['files'] if infra_pr_path(f['path'])]
check('올린 파일은 화면의 인프라 묶음과 같은 생성기로 만든 것(infra/·Dockerfile·compose 모두)',
      len(shown_files) >= 8 and all(remote_show('gitlab', APP, sub1['commit'], f['path']) == f['content'] for f in shown_files), [f['path'] for f in shown_files])
check('셸 스크립트는 바로 돌릴 수 있게 실행 파일로 올라감', git('--git-dir', bare('gitlab', APP), 'ls-tree', sub1['commit'], 'infra/local-aws/provision.sh').startswith('100755'))
mr = [e for e in fake.log if e['provider'] == 'gitlab' and e['method'] == 'POST'][-1]
desc = mr['body'].get('description', '')
check('병합 요청의 대상·가지와 본문(기준 설계·바뀐 파일·감사 요약·확인 안내)',
      mr['path'] == f'/projects/{APP}/merge_requests' and mr['body']['source_branch'] == 'feedev/infra-work' and mr['body']['target_branch'] == 'main'
      and '작업본' in mr['body']['title'] and '기준 설계: 작업본' in desc and '`Dockerfile` (바뀜)' in desc and '`infra/terraform/main.tf` (새로 만듦)' in desc and '인프라 감사' in desc and 'terraform validate' in desc, mr)
pushes1, posts1 = receives(), gl_posts()
same = expect('같은 내용을 다시 올리면 앞 결과를 돌려줌', 'dev', 'POST', f'{IP}/infra/pr', 200, {'treeHash': ready1['treeHash']})
check('두 번 올리지 않고 PR 도 다시 만들지 않음', same == sub1 and receives() == pushes1 and gl_posts() == posts1, same)
# 작업본에 운영 의존성을 적고 첫 버전을 만든다. 준비 요약은 기준을 주지 않으면 작업본, ?version= 을 주면 그 버전으로 센다
model_path = os.path.join(infra_root, 'design', 'model.json')
model = json.load(open(model_path))
model.setdefault('internal', {})['opsDependencies'] = [
    {'kind': '캐시', 'name': 'Redis', 'detail': '세션 캐시', 'file': 'src/main/resources/application.properties', 'line': 3},
    {'kind': '메일', 'name': '메일 발송', 'detail': 'SMTP', 'file': 'src/main/resources/application.properties', 'line': 5},
]
json.dump(model, open(model_path, 'w'), ensure_ascii=False, indent=2)
v01 = expect('작업본으로 첫 버전 v0.1 을 만듦', 'dev', 'POST', f'{IP}/design/versions', 201, {'id': 'v0.1', 'title': '첫 설계'})
ready2 = expect('준비 요약(v0.1 기준)', 'dev', 'GET', f'{IP}/infra/readiness?version=v0.1', 200)
ready2w = expect('준비 요약(기준을 주지 않음)', 'dev', 'GET', f'{IP}/infra/readiness', 200)
check('기준을 주지 않으면 작업본(인프라 화면의 기본 기준)으로 세고, 응답에 실제로 쓴 기준을 적음',
      ready2w['version'] == 'work' and ready2w['treeHash'] == call('dev', 'GET', f'{IP}/versions/work/infra')[1]['treeHash'] and ready2w['contentHash'] == ready2['contentHash'], ready2w)
bundle1 = expect('v0.1 인프라 묶음', 'dev', 'GET', f'{IP}/versions/v0.1/infra', 200)
missing = [c for c in bundle1['opsCoverage'] if c['status'] == '빠짐']
check('준 기준(v0.1)으로 세고, 빠진 운영 의존성을 사람이 읽을 이름으로 알리며, 마지막 PR 이 붙음',
      (ready2['version'], ready2['treeHash']) == ('v0.1', v01['treeHash']) and ready2['treeHash'] == bundle1['treeHash'] and ready2['contentHash'] == infra_files_hash('infra-pr', 'v0.1')
      and ready2['missingOps'] == [c['name'] if c['name'].startswith(c['kind']) else f"{c['kind']} {c['name']}" for c in missing]
      and ready2['auditCounts'] == [sum(1 for f in bundle1['audit']['findings'] if f['severity'] == lv) for lv in ('P0', 'P1', 'P2')]
      and ready2['lastPr'] == sub1 and ready2['localSmoke'] == 'not_run', {'ready': ready2, 'missing': missing})
# 부분 실패: 가지는 올라가고 PR 만 못 만들면, 다시 올릴 때 PR 만 다시 만든다
fake.fail_changes['gitlab'] = 1
half = expect('PR 을 만들다 실패해도 가지는 올라감', 'dev', 'POST', f'{IP}/infra/pr', 200, {'version': 'v0.1', 'treeHash': ready2['treeHash']})
check('가지만 올라갔다고 오류와 다음 할 일을 알림',
      half['branch'] == 'feedev/infra-v0.1' and half['changeUrl'] == '' and '만들지 못했습니다' in half['error'] and '다시 누르면 가지는 그대로 두고' in half['error']
      and remote_head('gitlab', APP, 'refs/heads/feedev/infra-v0.1') == half['commit'] and half['version'] == 'v0.1', half)
pushes2 = receives()
retry = expect('같은 내용으로 다시 올리면 PR 만 다시 만듦', 'dev', 'POST', f'{IP}/infra/pr', 200, {'version': 'v0.1', 'treeHash': ready2['treeHash']})
check('가지를 다시 올리지 않고 PR 이 생김', retry['changeUrl'] and retry['error'] == '' and retry['commit'] == half['commit'] and receives() == pushes2, retry)
# 작업본이 바뀌면: 예전 해시로는 막고, 새 해시로 올리면 이 도구가 올린 가지를 새 내용으로 바꾼다(열린 PR 이 따라옴)
expect('작업본이 바뀐 뒤 예전 해시로 올리면 막음(409)', 'dev', 'POST', f'{IP}/infra/pr', 409, {'version': 'work', 'treeHash': ready1['treeHash']})
model['services'].append({'id': 'worker', 'label': '정산 작업', 'desc': '밤마다 정산'})
json.dump(model, open(model_path, 'w'), ensure_ascii=False, indent=2)
bundle2 = expect('바뀐 작업본의 인프라 묶음', 'dev', 'GET', f'{IP}/versions/work/infra', 200)
posts3, before_upd = gl_posts(), receives()
upd = expect('바뀐 작업본의 인프라를 같은 가지로 다시 올림', 'dev', 'POST', f'{IP}/infra/pr', 200, {'version': 'work', 'treeHash': bundle2['treeHash']})
one_push = receives() - before_upd  # 가지 한 번 올리기에 시험용 호스트가 받는 요청 수(뒤에서 '한 번만 올렸는지'를 셀 때 쓴다)
tip = remote_head('gitlab', APP, 'refs/heads/feedev/infra-work')
check('이 도구가 올린 가지라 새 내용으로 바꾸고 열린 PR 이 따라옴(새로 만들지 않음)',
      upd['branch'] == 'feedev/infra-work' and upd['changeUrl'] == sub1['changeUrl'] and upd['commit'] == tip != sub1['commit'] and upd['treeHash'] == bundle2['treeHash']
      and git('--git-dir', bare('gitlab', APP), 'rev-parse', f'{tip}^') == app_head and gl_posts() == posts3 and 'worker' in (remote_show('gitlab', APP, tip, 'infra/k8s/deployment.yaml') or ''), upd)
# 호스트에서 그 PR 을 병합 커밋으로 합치고 가지는 남긴다(GitHub 기본). 그 뒤 [저장소]에서 다시 받으면 서버의 사본은 얕아(--depth 1)
# 이력만으로는 병합을 모른다. 그래도 앞 PR 이 이미 합쳐졌음을 알아 새 PR 을 만들어야 한다(합쳐진 PR 에 '반영'했다고 하지 않는다)
host_app = os.path.join(WORK, 'host-app')
git('clone', '-q', bare('gitlab', APP), host_app)
git('fetch', '-q', 'origin', 'feedev/infra-work', cwd=host_app)
git('merge', '-q', '--no-ff', '-m', '인프라 PR 병합', 'FETCH_HEAD', cwd=host_app)
git('push', '-q', 'origin', 'main', cwd=host_app)
merged_head = remote_head('gitlab', APP)
expect('PR 을 병합한 뒤 개발 코드 저장소를 다시 받음', 'dev', 'POST', f'{IP}/git/repos/{app_repo["id"]}/sync', 200, {})
check('다시 받음', wait_ready('infra-pr', app_repo['id'])['state'] == 'ready')
model['services'].append({'id': 'notify', 'label': '알림 발송', 'desc': '주문 알림'})
json.dump(model, open(model_path, 'w'), ensure_ascii=False, indent=2)
bundle3 = expect('병합 뒤 다시 바뀐 작업본의 인프라 묶음', 'dev', 'GET', f'{IP}/versions/work/infra', 200)
pushes4, posts4 = receives(), gl_posts()
# 같은 요청이 함께 오면(두 번 누름) 앞 요청이 끝난 뒤에 뒤 요청이 그 기록을 본다
with ThreadPoolExecutor(max_workers=2) as pool:
    pair = list(pool.map(lambda _: call('dev', 'POST', f'{IP}/infra/pr', {'version': 'work', 'treeHash': bundle3['treeHash']}), range(2)))
again_work = pair[0][1]
check('함께 온 같은 요청은 가지를 한 번만 올리고 PR 도 하나만 만들며 둘이 같은 기록을 받음',
      [s for s, _ in pair] == [200, 200] and pair[0][1] == pair[1][1] and one_push > 0 and receives() == pushes4 + one_push and gl_posts() == posts4 + 1, (pair, one_push, receives() - pushes4, gl_posts() - posts4))
check('합쳐진 PR 을 따라가지 않고 새 PR 을 만들며, 병합된 기준 가지 위에 커밋함',
      again_work.get('branch') == 'feedev/infra-work' and again_work.get('changeUrl') and again_work['changeUrl'] != sub1['changeUrl'] and again_work['error'] == ''
      and git('--git-dir', bare('gitlab', APP), 'rev-parse', f"{again_work['commit']}^") == merged_head, again_work)
mate_app = os.path.join(WORK, 'colleague-app')
git('clone', '-q', bare('gitlab', APP), mate_app)
git('checkout', '-q', '-b', 'feedev/infra-work', 'origin/feedev/infra-work', cwd=mate_app)
open(os.path.join(mate_app, 'infra', 'NOTE.md'), 'w').write('동료가 손본 인프라 메모\n')
git('add', '-A', cwd=mate_app)
git('commit', '-q', '-m', '동료 커밋', cwd=mate_app)
git('push', '-q', 'origin', 'feedev/infra-work', cwd=mate_app)
model['services'].append({'id': 'batch', 'label': '내보내기 작업', 'desc': '파일 내보내기'})
json.dump(model, open(model_path, 'w'), ensure_ascii=False, indent=2)
foreign = expect('남이 올린 커밋이 있는 인프라 가지는 덮어쓰지 않음(409)', 'dev', 'POST', f'{IP}/infra/pr', 409, {'version': 'work'})
check('까닭과 할 일을 알리고 동료 커밋이 그대로 남음', '이 도구가 올리지 않은 커밋' in foreign.get('error', '') and remote_show('gitlab', APP, 'refs/heads/feedev/infra-work', 'infra/NOTE.md') == '동료가 손본 인프라 메모\n', foreign)
# 동료가 그 가지를 지운 뒤 올리다 PR 만 실패했고, 그 가지를 호스트에서 또 지웠다: 같은 내용으로 다시 누르면 없는 가지로 PR 을 만들려 하지 않고
# 가지부터 다시 올린다
git('--git-dir', bare('gitlab', APP), 'update-ref', '-d', 'refs/heads/feedev/infra-work')
fake.fail_changes['gitlab'] = 1
half_work = expect('지워진 가지에 다시 올리다 PR 만 실패', 'dev', 'POST', f'{IP}/infra/pr', 200, {'version': 'work'})
check('가지는 새로 올라가고 PR 은 없음', half_work['changeUrl'] == '' and half_work['error'] and remote_head('gitlab', APP, 'refs/heads/feedev/infra-work') == half_work['commit'], half_work)
git('--git-dir', bare('gitlab', APP), 'update-ref', '-d', 'refs/heads/feedev/infra-work')
pushes5, posts5 = receives(), gl_posts()
rebuilt = expect('가지가 지워진 뒤 같은 내용으로 다시 누름', 'dev', 'POST', f'{IP}/infra/pr', 200, {'version': 'work'})
check('가지를 다시 올리고 PR 을 만듦',
      rebuilt['changeUrl'] and rebuilt['error'] == '' and receives() == pushes5 + one_push and gl_posts() == posts5 + 1 and remote_head('gitlab', APP, 'refs/heads/feedev/infra-work') == rebuilt['commit'],
      (rebuilt, receives() - pushes5, gl_posts() - posts5))
# 올린 기록과 개요의 마지막 PR
subs = expect('인프라를 올린 기록(최근 것 먼저)', 'dev', 'GET', f'{IP}/infra/submissions', 200)
check('기록이 최근 것부터: 다시 올린 작업본, PR 만 실패한 작업본, 병합 뒤 작업본, 바꾼 작업본, v0.1(PR 은 다시 만든 것), 처음 올린 작업본',
      [(x['version'], x['commit']) for x in subs] == [('work', rebuilt['commit']), ('work', half_work['commit']), ('work', again_work['commit']), ('work', upd['commit']), ('v0.1', half['commit']), ('work', sub1['commit'])]
      and subs[4]['changeUrl'] == retry['changeUrl'] and subs[4]['error'] == '' and subs[1]['changeUrl'] == '' and '다시 누르면' in subs[1]['error'], subs)
expect('고객은 올린 기록을 볼 수 없음', 'cust', 'GET', f'{IP}/infra/submissions', 403)
check('개요의 마지막 PR 은 가장 최근 기록', call('dev', 'GET', f'{IP}/infra/readiness')[1]['lastPr'] == subs[0])
# 로컬 AWS 확인: 그 설계(같은 내용 해시)로 확인한 결과만 개요에 보인다
aws_probe = __import__('socket').socket()
aws_probe.bind(('127.0.0.1', 0))
aws_ep = f'http://127.0.0.1:{aws_probe.getsockname()[1]}'
aws_probe.close()
smoke_of = lambda ver='': call('dev', 'GET', f'{IP}/infra/readiness' + (f'?version={ver}' if ver else ''))[1]['localSmoke']
work_apply = expect('바뀐 작업본으로 로컬 AWS 에 인프라를 만들고 확인', 'dev', 'POST', f'{IP}/infra/local/apply', 200, {'version': 'work', 'endpoint': aws_ep, 'useBuiltinEmulator': True})
check('작업본으로 확인한 결과는 작업본 요약(기본 기준)에 보이고, 인프라 파일이 다른 v0.1 요약에는 쓰지 않음(확인 전)',
      work_apply['running'] is True and smoke_of() == ('passed' if work_apply['healthy'] else 'failed') and smoke_of('v0.1') == 'not_run', (work_apply.get('summary'), smoke_of(), smoke_of('v0.1')))
v_apply = expect('v0.1 로 로컬 AWS 에 인프라를 만들고 확인', 'dev', 'POST', f'{IP}/infra/local/apply', 200, {'version': 'v0.1', 'endpoint': aws_ep, 'useBuiltinEmulator': True})
smoke_state = smoke_of('v0.1')
check('같은 인프라 파일로 확인했으면 그 결과(통과·실패)를 보이고, 다른 기준(작업본)은 다시 확인 전', smoke_state == ('passed' if v_apply['healthy'] else 'failed') and v_apply['healthy'] is True and smoke_of() == 'not_run', (smoke_state, v_apply.get('summary')))
expect('로컬 AWS 리소스를 정리하고 에뮬레이터를 끔', 'dev', 'POST', f'{IP}/infra/local/destroy', 200, {'version': 'v0.1', 'endpoint': aws_ep, 'stopEmulator': True})
check('리소스를 정리하면 다시 확인 전', smoke_of('v0.1') == 'not_run')
if args.db:
    audited = subprocess.run(['psql', '-d', args.db, '-Atqc', "select a.detail->>'outcome' from audit_log a join projects p on p.id = a.project_id where p.slug = 'infra-pr' and a.action = 'infra.submit_pr' order by a.id"], capture_output=True, text=True)
    check('인프라 PR 을 올린 일이 감사 기록에 남음(만듦·같음·부분 실패·다시 만듦·바꿈·병합 뒤 만듦·함께 온 같음·부분 실패·가지부터 다시 만듦)',
          audited.stdout.split() == ['created', 'same', 'partial', 'created', 'updated', 'created', 'same', 'partial', 'created'], audited.stdout + audited.stderr)
# 저장소를 빼도 올린 기록은 남는다
expect('개발 코드 저장소를 뺌', 'admin', 'DELETE', f'{IP}/git/repos/{app_repo["id"]}', 200)
kept = expect('뺀 뒤의 올린 기록', 'dev', 'GET', f'{IP}/infra/submissions', 200)
check('저장소 이름과 함께 기록이 남음', len(kept) == 6 and all(x['repoName'] == APP for x in kept), kept)
check('개발 코드 저장소가 없으면 개요가 그렇게 알림', call('dev', 'GET', f'{IP}/infra/readiness')[1]['codeRepoReady'] is False)
expect('다시 막음(개발 코드 저장소 없음)', 'dev', 'POST', f'{IP}/infra/pr', 409, {'version': 'v0.1'})
expect('infra-pr 의 연결을 지움', 'admin', 'DELETE', f'{IP}/git/connections/{app_conn["id"]}', 200)

# ---- 인프라 파일이 그대로인 새 버전: 인프라 파일 내용 해시로 판정하고, 같은 파일을 다시 올리면 막지 않는다 ------------------
# 화면 문구만 고친 새 버전은 같은 인프라 파일을 만든다. 준비 요약은 '다시 올리라'고 하지 않고, 다시 올려도 409 가 아니라
# 앞 PR(열려 있거나 이미 병합됨)이나 '이미 반영됨' 기록을 200 으로 돌려준다. 로컬 AWS 확인도 인프라 파일 기준으로 이어진다
SP = '/api/projects/infra-same'
SAME_APP, SAME_COPY = 'acme/infra-same', 'acme/infra-same-copy'
same_root = os.path.join(WORK, 'infra-same-design')
os.makedirs(same_root)
expect('설계 작업 폴더로 프로젝트 infra-same 를 만듦', 'admin', 'POST', '/api/projects', 201, {'slug': 'infra-same', 'name': '같은 인프라 시험', 'rootPath': same_root})
expect('dev 를 infra-same 의 개발자로 넣음', 'admin', 'POST', f'{SP}/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
expect('관리자가 infra-same 의 설계 원본을 처음 만듦', 'admin', 'POST', f'{SP}/design/init', 201, {})
same_src = os.path.join(WORK, 'seed', 'infra-same')
os.makedirs(same_src)
open(os.path.join(same_src, 'README.md'), 'w').write('# 같은 인프라 시험\n')
git('init', '-q', '-b', 'main', cwd=same_src)
git('add', '-A', cwd=same_src)
git('commit', '-q', '-m', 'app seed', cwd=same_src)
os.makedirs(os.path.dirname(bare('gitlab', SAME_APP)), exist_ok=True)
git('clone', '-q', '--bare', same_src, bare('gitlab', SAME_APP))
same_conn = expect('infra-same 에 GitLab 연결을 넣음', 'admin', 'POST', f'{SP}/git/connections', 201, {'hostId': HOST['gitlab'], 'label': '개발 코드 토큰', 'token': renewed})
same_repo = expect('infra-same 에 쓰임 개발 코드 저장소를 넣음', 'admin', 'POST', f'{SP}/git/repos', 201, {'connectionId': same_conn['id'], 'role': 'code', 'path': SAME_APP})
check('infra-same 의 개발 코드 저장소를 받아 옴', wait_ready('infra-same', same_repo['id'])['state'] == 'ready')
same_model = os.path.join(same_root, 'design', 'model.json')


def retitle(text):
    """화면 문구만 고친다(인프라 생성기는 화면을 읽지 않는다)"""
    m = json.load(open(same_model))
    m['screens'][0]['title'] = text
    json.dump(m, open(same_model, 'w'), ensure_ascii=False, indent=2)


expect('infra-same v0.1 을 만듦', 'dev', 'POST', f'{SP}/design/versions', 201, {'id': 'v0.1', 'title': '첫 설계'})
r1 = expect('준비 요약(v0.1)', 'dev', 'GET', f'{SP}/infra/readiness?version=v0.1', 200)
p1 = expect('v0.1 인프라를 PR 로 올림', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.1', 'treeHash': r1['treeHash']})
check('올린 기록의 내용 해시가 준비 요약의 내용 해시(올라갈 파일의 해시)와 같음',
      p1['branch'] == 'feedev/infra-v0.1' and p1['changeUrl'] and p1['error'] == '' and p1['contentHash'] == r1['contentHash'] == infra_files_hash('infra-same', 'v0.1'), p1)
retitle('공지 목록(문구 정리)')
expect('화면 문구만 고쳐 v0.2 를 만듦', 'dev', 'POST', f'{SP}/design/versions', 201, {'id': 'v0.2', 'title': '화면 문구 정리'})
r2 = expect('준비 요약(v0.2)', 'dev', 'GET', f'{SP}/infra/readiness?version=v0.2', 200)
check('화면만 바뀐 새 버전: 설계 해시는 다르지만 인프라 파일 내용 해시가 마지막 PR 과 같음(다시 올리라고 하지 않을 근거)',
      r2['version'] == 'v0.2' and r2['treeHash'] != r1['treeHash'] and r2['contentHash'] == r1['contentHash'] and r2['lastPr'] == p1 and r2['lastPr']['contentHash'] == r2['contentHash'], r2)
pushes_s, posts_s = receives(), gl_posts()
p2 = expect('같은 인프라 파일을 v0.2 로 올려도 막지 않음(같은 파일의 PR 이 열려 있음)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.2', 'treeHash': r2['treeHash']})
check('새 가지·PR 을 또 만들지 않고, 열린 PR 을 v0.2 기준으로 적어 돌려줌',
      (p2['version'], p2['treeHash'], p2['branch'], p2['commit'], p2['changeUrl'], p2['contentHash'], p2['error']) == ('v0.2', r2['treeHash'], p1['branch'], p1['commit'], p1['changeUrl'], p1['contentHash'], '')
      and not has_ref('gitlab', SAME_APP, 'refs/heads/feedev/infra-v0.2') and receives() == pushes_s and gl_posts() == posts_s, p2)
check('준비 요약의 마지막 PR 이 v0.2 기준이 됨', call('dev', 'GET', f'{SP}/infra/readiness?version=v0.2')[1]['lastPr'] == p2)
again2 = expect('v0.2 로 한 번 더 올림', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.2'})
check('또 눌러도 같은 기록을 돌려주고 기록이 늘지 않음', again2 == p2 and len(call('dev', 'GET', f'{SP}/infra/submissions')[1]) == 2 and receives() == pushes_s and gl_posts() == posts_s, again2)
# 호스트에서 그 PR 을 병합한 뒤 화면 문구만 또 고친 v0.3: 같은 파일이 이미 기준 가지에 있으므로 '올릴 변경이 없습니다'(409)가 아니다
host_same = os.path.join(WORK, 'host-same')
git('clone', '-q', bare('gitlab', SAME_APP), host_same)
git('fetch', '-q', 'origin', 'feedev/infra-v0.1', cwd=host_same)
git('merge', '-q', '--no-ff', '-m', '인프라 PR 병합', 'FETCH_HEAD', cwd=host_same)
git('push', '-q', 'origin', 'main', cwd=host_same)
expect('병합 뒤 infra-same 의 개발 코드 저장소를 다시 받음', 'dev', 'POST', f'{SP}/git/repos/{same_repo["id"]}/sync', 200, {})
check('다시 받음(infra-same)', wait_ready('infra-same', same_repo['id'])['state'] == 'ready')
retitle('공지 목록(두 번째 정리)')
expect('화면 문구만 또 고쳐 v0.3 을 만듦', 'dev', 'POST', f'{SP}/design/versions', 201, {'id': 'v0.3', 'title': '화면 문구 다시 정리'})
p3 = expect('병합된 것과 같은 인프라 파일을 v0.3 으로 올려도 409 가 아님', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.3'})
check('이미 기준 가지에 들어간 PR 을 v0.3 기준으로 적어 돌려주고 새 가지·PR 은 만들지 않음',
      (p3['version'], p3['branch'], p3['changeUrl'], p3['contentHash'], p3['error']) == ('v0.3', p1['branch'], p1['changeUrl'], p1['contentHash'], '')
      and not has_ref('gitlab', SAME_APP, 'refs/heads/feedev/infra-v0.3') and receives() == pushes_s and gl_posts() == posts_s, p3)
ready_same = expect('준비 요약(기준을 주지 않음: 작업본)', 'dev', 'GET', f'{SP}/infra/readiness', 200)
check('작업본 기준 요약도 마지막 PR 과 같은 인프라 파일', ready_same['version'] == 'work' and ready_same['contentHash'] == p3['contentHash'] and ready_same['lastPr'] == p3, ready_same)
# 같은 파일이 이미 기준 가지에 있는 다른 개발 코드 저장소(그 파일로 PR 을 올린 기록은 없음): '이미 반영됨' 기록(가지는 기준 가지, 커밋은 그 머리)
git('clone', '-q', '--bare', bare('gitlab', SAME_APP), bare('gitlab', SAME_COPY))
copy_repo = expect('같은 파일이 이미 있는 개발 코드 저장소를 하나 더 넣음', 'admin', 'POST', f'{SP}/git/repos', 201, {'connectionId': same_conn['id'], 'role': 'code', 'path': SAME_COPY})
check('더 넣은 저장소를 받아 옴(infra-same)', wait_ready('infra-same', copy_repo['id'])['state'] == 'ready')
p4 = expect('기준 가지에 이미 같은 인프라 파일이 있으면 막지 않고 이미 반영됨으로 돌려줌', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.3', 'repoId': copy_repo['id']})
check("'이미 반영됨' 기록: 가지는 기준 가지(main), 커밋은 그 머리, PR 은 없고 '이미 반영됨' 까닭을 적음(앱이 실패로 읽지 않게), 내용 해시는 같음. 가지·PR 을 만들지 않음",
      (p4['branch'], p4['commit'], p4['changeUrl'], p4['changeNumber'], p4['repoName'], p4['version'], p4['contentHash']) == ('main', remote_head('gitlab', SAME_COPY), '', '', SAME_COPY, 'v0.3', p3['contentHash'])
      and p4['error'].startswith('이미 반영됨: 기준 가지(main)') and '올릴 변경이 없습니다' in p4['error']
      and not has_ref('gitlab', SAME_COPY, 'refs/heads/feedev/infra-v0.3') and receives() == pushes_s and gl_posts() == posts_s, p4)
again4 = expect('이미 반영됨인 저장소에 또 올림', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.3', 'repoId': copy_repo['id']})
check('또 눌러도 같은 기록(늘지 않음)', again4 == p4 and len(call('dev', 'GET', f'{SP}/infra/submissions')[1]) == 4, again4)
if args.db:
    audited = subprocess.run(['psql', '-d', args.db, '-Atqc', "select a.detail->>'outcome' from audit_log a join projects p on p.id = a.project_id where p.slug = 'infra-same' and a.action = 'infra.submit_pr' order by a.id"], capture_output=True, text=True)
    check('감사 기록: 만듦 · 같음(열린 PR) · 같음 · 이미 반영됨(병합된 PR) · 이미 반영됨(기준 가지) · 이미 반영됨', audited.stdout.split() == ['created', 'same', 'same', 'already', 'already', 'already'], audited.stdout + audited.stderr)
# 로컬 AWS 확인은 인프라 파일 기준: v0.1 로 확인한 결과가 화면만 바뀐 v0.3·작업본 요약에도 이어지고, 인프라가 바뀐 작업본에는 이어지지 않는다
same_probe = __import__('socket').socket()
same_probe.bind(('127.0.0.1', 0))
same_ep = f'http://127.0.0.1:{same_probe.getsockname()[1]}'
same_probe.close()
same_smoke = lambda ver='': call('dev', 'GET', f'{SP}/infra/readiness' + (f'?version={ver}' if ver else ''))[1]['localSmoke']
v1_apply = expect('infra-same v0.1 로 로컬 AWS 에 인프라를 만들고 확인', 'dev', 'POST', f'{SP}/infra/local/apply', 200, {'version': 'v0.1', 'endpoint': same_ep, 'useBuiltinEmulator': True})
want_smoke = 'passed' if v1_apply['healthy'] else 'failed'
check('v0.1 로 한 확인이 같은 인프라 파일인 v0.3 과 작업본 요약에도 보임(설계 해시는 달라도)',
      v1_apply['healthy'] is True and same_smoke('v0.1') == same_smoke('v0.3') == same_smoke() == want_smoke, (v1_apply.get('summary'), same_smoke('v0.3'), same_smoke()))
m = json.load(open(same_model))
m['services'].append({'id': 'worker', 'label': '정산 작업', 'desc': '밤마다 정산'})
json.dump(m, open(same_model, 'w'), ensure_ascii=False, indent=2)
changed = call('dev', 'GET', f'{SP}/infra/readiness')[1]
check('작업본의 인프라가 바뀌면 그 요약은 확인 전이고 내용 해시가 마지막 PR 과 달라짐(v0.3 요약은 그대로 통과)',
      changed['localSmoke'] == 'not_run' and changed['contentHash'] != p4['contentHash'] and changed['lastPr']['contentHash'] == p4['contentHash'] and same_smoke('v0.3') == want_smoke, changed)
expect('infra-same 의 로컬 AWS 리소스를 정리하고 에뮬레이터를 끔', 'dev', 'POST', f'{SP}/infra/local/destroy', 200, {'version': 'v0.3', 'endpoint': same_ep, 'stopEmulator': True})
check('정리하면 확인 전(infra-same)', same_smoke('v0.3') == 'not_run')
# 이 가지에 올린 PR 이 열려 있으면 그 PR 을 새 내용으로 바꾼다. 같은 파일의 다른 가지 PR 로 돌려주지 않는다(돌려주면 이 가지의 PR 이
# 바꾸기 전 내용으로 열린 채 남는다): 작업본 PR(정산 작업) → 그 작업본으로 v0.4 → 작업본에 메일 발송을 더해 올림 → v0.4 를 올림(제 가지)
# → 작업본에서 메일 발송을 빼서(되돌려) 올림
work1 = expect('정산 작업을 더한 작업본을 PR 로 올림', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'work', 'repoId': same_repo['id']})
check('작업본 가지와 새 PR', work1['branch'] == 'feedev/infra-work' and work1['changeUrl'] and work1['error'] == '' and work1['contentHash'] == changed['contentHash'], work1)
expect('그 작업본으로 v0.4 를 만듦', 'dev', 'POST', f'{SP}/design/versions', 201, {'id': 'v0.4', 'title': '정산 작업'})
m = json.load(open(same_model))
m['services'].append({'id': 'mailer', 'label': '메일 발송', 'desc': '알림 메일'})
json.dump(m, open(same_model, 'w'), ensure_ascii=False, indent=2)
work2 = expect('메일 발송을 더한 작업본을 같은 가지로 올림', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'work', 'repoId': same_repo['id']})
check('열린 작업본 PR 이 새 내용을 따라감', work2['branch'] == 'feedev/infra-work' and work2['changeUrl'] == work1['changeUrl'] and work2['commit'] != work1['commit'] and work2['contentHash'] != work1['contentHash'], work2)
v4 = expect('v0.4 를 올림(작업본 PR 은 이제 다른 내용)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.4', 'repoId': same_repo['id']})
check('v0.4 는 제 가지와 새 PR 로 올라감', v4['branch'] == 'feedev/infra-v0.4' and v4['changeUrl'] and v4['changeUrl'] != work1['changeUrl'] and v4['contentHash'] == work1['contentHash'], v4)
m = json.load(open(same_model))
m['services'] = [s for s in m['services'] if s['id'] != 'mailer']
json.dump(m, open(same_model, 'w'), ensure_ascii=False, indent=2)
pushes_w, posts_w = receives(), gl_posts()
back = expect('작업본에서 메일 발송을 빼서 다시 올림(v0.4 PR 과 같은 파일)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'work', 'repoId': same_repo['id']})
work_tip = remote_head('gitlab', SAME_APP, 'refs/heads/feedev/infra-work')
check('작업본 PR 을 되돌린 내용으로 바꾸고(v0.4 PR 로 돌려주지 않음) 그 PR 에 메일 발송이 남지 않음. 새 PR 은 만들지 않음',
      (back['branch'], back['changeUrl'], back['contentHash'], back['error']) == ('feedev/infra-work', work1['changeUrl'], v4['contentHash'], '') and back['commit'] == work_tip != work2['commit']
      and 'mailer' not in (remote_show('gitlab', SAME_APP, work_tip, 'infra/k8s/deployment.yaml') or 'mailer') and receives() > pushes_w and gl_posts() == posts_w, back)
# 기본 기준이 작업본이라, 고치는 중인 작업본의 model.json 이 깨지면 요약이 어느 기준을 읽지 못했는지와 할 일을 알린다(버전 기준 요약은 그대로)
good_model = open(same_model, encoding='utf-8').read()
open(same_model, 'w', encoding='utf-8').write(good_model[: len(good_model) // 2])
broken = expect('작업본의 model.json 이 깨지면 기본 기준 요약은 거절(400)', 'dev', 'GET', f'{SP}/infra/readiness', 400)
check('작업본 기준을 읽지 못했다고 알리고 원본 형식을 고치라고 함',
      broken.get('error', '').startswith('작업본 기준의 인프라를 만들지 못했습니다(원본을 읽지 못했습니다') and broken['error'].endswith('설계 원본(model.json)의 형식을 고친 뒤 다시 보십시오'), broken)
check('버전 기준 요약은 그대로 받음', call('dev', 'GET', f'{SP}/infra/readiness?version=v0.4')[1].get('version') == 'v0.4')
open(same_model, 'w', encoding='utf-8').write(good_model)
check('작업본을 되돌리면 다시 받음', call('dev', 'GET', f'{SP}/infra/readiness')[1].get('version') == 'work')
# 호스트에서 직접 만든 인프라 PR: PR 만 못 만든 뒤 사람이 호스트에서 만들었으면, 다시 청할 때 호스트가 거절한다. 그 가지의 열린 PR 을 찾아 기록에 적는다
# (같은 내용을 다시 누르면 '같음', 작업본을 고쳐 같은 가지로 올리면 '바꿈'). 앞 기록과 섞이지 않게 새 개발 코드 저장소에서 한다
FOUND_APP = 'acme/infra-found'
git('clone', '-q', '--bare', same_src, bare('gitlab', FOUND_APP))
found_repo = expect('호스트에서 PR 을 직접 만들 개발 코드 저장소를 넣음', 'admin', 'POST', f'{SP}/git/repos', 201, {'connectionId': same_conn['id'], 'role': 'code', 'path': FOUND_APP})
check('받아 옴(infra-found)', wait_ready('infra-same', found_repo['id'])['state'] == 'ready')
fake.fail_changes['gitlab'] = 1
half_f = expect('인프라 PR 만 못 만든 기록을 남김(그 뒤 사람이 호스트에서 직접 만듦)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.4', 'repoId': found_repo['id']})
check('가지만 올라감(infra-found)', half_f['branch'] == 'feedev/infra-v0.4' and half_f['changeUrl'] == '' and '만들지 못했습니다' in half_f['error'] and remote_head('gitlab', FOUND_APP, 'refs/heads/feedev/infra-v0.4') == half_f['commit'], half_f)
f_url, f_number = fake.open_on_host('gitlab', FOUND_APP, 'feedev/infra-v0.4', 'main', '사람이 호스트에서 만든 인프라 PR')
pushes_f, posts_f, looks_f = receives(), gl_posts(), len(gl_looks(FOUND_APP))
retry_f = expect('호스트에서 PR 을 만든 뒤 같은 내용으로 다시 누름', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.4', 'repoId': found_repo['id']})
f_look = gl_looks(FOUND_APP)[looks_f:]
check('호스트가 거절하면 그 가지의 열린 PR 을 찾아 주소·번호를 적고 오류를 지움(가지는 다시 올리지 않음)',
      (retry_f['branch'], retry_f['commit'], retry_f['changeUrl'], retry_f['changeNumber'], retry_f['error']) == (half_f['branch'], half_f['commit'], f_url, f_number, '')
      and receives() == pushes_f and gl_posts() == posts_f + 1
      and len(f_look) == 1 and urllib.parse.parse_qs(f_look[0]['query']) == {'state': ['opened'], 'source_branch': ['feedev/infra-v0.4'], 'target_branch': ['main']}, (retry_f, f_look))
again_f = expect('또 누름(찾은 인프라 PR)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'v0.4', 'repoId': found_repo['id']})
check('기록에 적힌 PR 을 돌려주고 호스트에 다시 청하지 않음', again_f == retry_f and gl_posts() == posts_f + 1, again_f)
m = json.load(open(same_model))
m['services'].append({'id': 'archive', 'label': '보관 작업', 'desc': '지난 주문 보관'})
json.dump(m, open(same_model, 'w'), ensure_ascii=False, indent=2)
fake.fail_changes['gitlab'] = 1
half_fw = expect('작업본 인프라 PR 만 못 만든 기록(그 뒤 사람이 호스트에서 직접 만듦)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'work', 'repoId': found_repo['id']})
fw_url, fw_number = fake.open_on_host('gitlab', FOUND_APP, 'feedev/infra-work', 'main', '사람이 호스트에서 만든 작업본 인프라 PR')
m['services'].append({'id': 'ledger', 'label': '장부 마감', 'desc': '월말 마감'})
json.dump(m, open(same_model, 'w'), ensure_ascii=False, indent=2)
pushes_fw, posts_fw = receives(), gl_posts()
next_fw = expect('작업본을 고쳐 같은 가지로 다시 올림(infra-found)', 'dev', 'POST', f'{SP}/infra/pr', 200, {'version': 'work', 'repoId': found_repo['id']})
check('가지를 새 내용으로 바꾸고, 호스트가 거절하면 그 가지의 열린 PR 을 찾아 적음(새 PR 을 만들지 않고 그 PR 이 새 커밋을 따라옴)',
      half_fw['branch'] == next_fw['branch'] == 'feedev/infra-work' and half_fw['changeUrl'] == '' and (next_fw['changeUrl'], next_fw['changeNumber'], next_fw['error']) == (fw_url, fw_number, '')
      and next_fw['commit'] != half_fw['commit'] and remote_head('gitlab', FOUND_APP, 'refs/heads/feedev/infra-work') == next_fw['commit'] and receives() > pushes_fw and gl_posts() == posts_fw + 1, next_fw)
if args.db:
    audited = subprocess.run(['psql', '-d', args.db, '-Atqc', f"select a.detail->>'outcome' from audit_log a where a.action = 'infra.submit_pr' and a.detail->>'repo' = '{FOUND_APP}' order by a.id"], capture_output=True, text=True)
    check('감사 기록(infra-found): 부분 실패 · 같음(찾은 PR) · 같음 · 부분 실패 · 바꿈(찾은 PR)', audited.stdout.split() == ['partial', 'same', 'same', 'partial', 'updated'], audited.stdout + audited.stderr)
open(same_model, 'w', encoding='utf-8').write(good_model)
for rid in (copy_repo['id'], same_repo['id'], found_repo['id']):
    expect('infra-same 의 저장소를 뺌', 'admin', 'DELETE', f'{SP}/git/repos/{rid}', 200)
expect('infra-same 의 연결을 지움', 'admin', 'DELETE', f'{SP}/git/connections/{same_conn["id"]}', 200)

# ---- 빼기 -----------------------------------------------------------------
expect('저장소가 있는 연결은 지울 수 없음', 'admin', 'DELETE', f'{G}/connections/{CONN}', 409)
expect('쓰는 연결이 있는 호스트는 지울 수 없음', 'admin', 'DELETE', f'/api/git/hosts/{HOST["gitlab"]}', 409)
expect('개발자는 저장소를 뺄 수 없음', 'dev', 'DELETE', f'{G}/repos/{REPO_ID}', 403)
kept = clone_dir('git-gl', REPO_ID) if args.data_dir else None
expect('관리자가 설계 저장소를 뺌', 'admin', 'DELETE', f'{G}/repos/{REPO_ID}', 200)
if kept:
    check('받아 둔 사본이 지워짐', not os.path.exists(kept))
check('설계 원본이 다시 없어짐', call('admin', 'GET', '/api/projects/git-gl')[1]['designSource'] == 'none' and call('cust', 'GET', f'{P}/state')[0] == 409)
expect('연결을 지움', 'admin', 'DELETE', f'{G}/connections/{CONN}', 200)
expect('읽기 전용 연결을 지움', 'admin', 'DELETE', f'{G}/connections/{RO}', 200)
expect('쓰는 곳이 없는 호스트를 지움', 'admin', 'DELETE', f'/api/git/hosts/{HOST["gitlab"]}', 200)
leaked = [t for tokens in TOKENS.values() for t in tokens if t in json.dumps(fake.log)]
check('REST 요청의 주소와 본문에 토큰이 실리지 않음(머리말로만 보냄)', not leaked, leaked)

fake.stop()
shutil.rmtree(WORK, ignore_errors=True)
c.finish('Git 연동 시험')
