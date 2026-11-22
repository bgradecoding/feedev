#!/usr/bin/env python3
"""Git 호스트 연동을 끝에서 끝까지 확인한다: 연결, 저장소 받기, 받은 저장소로 검토, 확정본을 저장소에 올리기.

실제 호스트 대신 이 컴퓨터에 띄운 시험용 호스트(`fake_git_host.py`)에 붙는다. 토큰은 모두 가짜 값이다.
준비는 `run.sh` 가 한다(시험용 DB, 계정 admin@/dev@/cust@/other@test.example, 서버).
시험용 저장소에 넣을 본(두 버전과 예전 세션 기록)은 `FEEDEV_LEGACY_REPO` 가 가리키는 설계 저장소에서 가져온다(없으면 이 저장소의 윗폴더).

쓰는 법: python3 tests/git_smoke.py http://127.0.0.1:4329 [--data-dir <서버 자료 폴더>] [--db <DB 이름>]
  --data-dir 를 주면 서버가 받아 둔 사본을 직접 들여다보는 확인을 더 한다. --db 를 주면 DB에 토큰이 그대로 들어가지 않았는지 본다.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse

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


def remote_show(provider, repo, ref, path):
    done = subprocess.run(['git', '--git-dir', bare(provider, repo), 'show', f'{ref}:{path}'], env=GIT_ENV, capture_output=True, text=True)
    return done.stdout if done.returncode == 0 else None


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
