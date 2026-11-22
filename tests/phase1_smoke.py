#!/usr/bin/env python3
"""Phase 1 설계 E2E 기능을 끝에서 끝까지 확인한다:
- 프로젝트별 feedev.json 내부 표기 정책
- 모델 기반 구성도(SVG) 생성 API
- 단일 파일 읽기용 HTML 내보내기 API (회의용 / 내부용 / 권한)
- 시스템 관리자의 프로젝트 rootPath 변경·해제
- 에이전트 실행 이력(agent_runs) · 교차 모델 독립 리뷰 기록(design_reviews) DB 영속화
- Git 저장소 묶음 내려받기(/tree, /bundle) 및 서버 재검사 기반 설계 작업 PR 제출(/design/submit-pr)

준비: run.sh (design_smoke.py 직후 실행; second 프로젝트 폴더에 초기 설계와 v0.1 이 이미 만들어져 있음).
쓰는 법: python3 tests/phase1_smoke.py http://127.0.0.1:4329 <second 프로젝트 폴더>
"""
import base64
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

from fake_git_host import TOKENS, FakeHost
from helpers import Client

c = Client(sys.argv[1])
SECOND_ROOT = sys.argv[2]
c.login_all()
call, check, expect = c.call, c.check, c.expect

WORK = tempfile.mkdtemp(prefix='feedev-p1-')
GIT_ENV = {
    'PATH': os.environ['PATH'],
    'HOME': WORK,
    'GIT_CONFIG_GLOBAL': '/dev/null',
    'GIT_CONFIG_NOSYSTEM': '1',
    'GIT_AUTHOR_NAME': 'seed',
    'GIT_AUTHOR_EMAIL': 'seed@test.example',
    'GIT_COMMITTER_NAME': 'seed',
    'GIT_COMMITTER_EMAIL': 'seed@test.example',
}


def git(*argv, cwd=None):
    return subprocess.run(['git', *argv], cwd=cwd, env=GIT_ENV, check=True, capture_output=True, text=True).stdout.strip()


def tree_hash(folder):
    items = []

    def walk(cur, rel):
        names = sorted(os.listdir(cur), key=lambda s: s.encode('utf-16-be'))
        for name in names:
            full = os.path.join(cur, name)
            sub = name if not rel else f'{rel}/{name}'
            if os.path.isdir(full):
                walk(full, sub)
            elif sub != 'manifest.json':
                items.append((sub, full))

    walk(folder, '')
    h = hashlib.sha256()
    for rel, full in items:
        h.update(rel.encode('utf-8'))
        h.update(b'\x00')
        with open(full, 'rb') as fp:
            h.update(fp.read())
        h.update(b'\x00')
    return h.hexdigest()


# ---- 1. 프로젝트별 feedev.json 내부 표기 정책 ---------------------------------
cfg_path = os.path.join(SECOND_ROOT, 'design', 'feedev.json')
model_path = os.path.join(SECOND_ROOT, 'design', 'model.json')
check('새 프로젝트에 design/feedev.json 이 놓임', os.path.isfile(cfg_path), cfg_path)
orig_cfg = open(cfg_path).read()
orig_model = open(model_path).read()
try:
    cfg = json.loads(orig_cfg)
    cfg['leakMode'] = 'custom'
    cfg['leaks'] = ['PROJECT_SECRET_TAG', 'Claude']
    json.dump(cfg, open(cfg_path, 'w'), ensure_ascii=False, indent=2)
    m = json.loads(orig_model)
    m['rules'][0]['text'] = 'PROJECT_SECRET_TAG 기준으로 처리함'
    json.dump(m, open(model_path, 'w'), ensure_ascii=False, indent=2)
    res = expect('사용자 정의 내부 표기 검사', 'cust', 'POST', '/api/projects/second/design/check', 200, {})
    check('feedev.json 에 넣은 표기를 잡음', (not res['passed']) and any('PROJECT_SECRET_TAG' in e for e in res['errors']), res)
finally:
    open(cfg_path, 'w').write(orig_cfg)
    open(model_path, 'w').write(orig_model)

# ---- 2. 모델 기반 구성도(SVG) 자동 생성 ---------------------------------------
expect('고객은 ISOS 구성도를 다시 만들 수 없음', 'cust', 'POST', '/api/projects/isos/design/figures', 403, {})
figs = expect('프로젝트 관리자가 second 구성도를 다시 만듦', 'cust', 'POST', '/api/projects/second/design/figures', 200, {})
check('screens.svg 와 flow-*.svg 가 만들어짐', 'screens.svg' in figs['generated'] and any(n.startswith('flow-') for n in figs['generated']), figs)
check('SVG 파일이 design/assets/figures/ 에 실제로 쓰임', os.path.isfile(os.path.join(SECOND_ROOT, 'design/assets/figures/screens.svg')))

# ---- 3. 단일 파일 읽기용 HTML 내보내기 -----------------------------------------
status, html_ext = call('cust', 'GET', '/api/projects/isos/versions/v0.25/docs/html')
html_ext_text = html_ext.decode('utf-8', 'replace') if isinstance(html_ext, bytes) else str(html_ext)
check('고객이 회의용 단일 파일 HTML 을 받음', status == 200 and '<!doctype html>' in html_ext_text and '내부 열람용' not in html_ext_text and ':::internal' not in html_ext_text, (status, html_ext_text[:160]))
expect('고객은 내부용 HTML 을 받을 수 없음', 'cust', 'GET', '/api/projects/isos/versions/v0.25/docs/html?view=internal', 403)
status, html_int = call('dev', 'GET', '/api/projects/isos/versions/v0.25/docs/html?view=internal')
html_int_text = html_int.decode('utf-8', 'replace') if isinstance(html_int, bytes) else str(html_int)
check('개발자가 내부용 HTML 을 받음(내부 배지 포함)', status == 200 and '내부 열람용' in html_int_text and 'data:image/svg+xml;base64,' in html_int_text, (status, html_int_text[:160]))

# ---- 4. rootPath 수정 및 해제(Git 전환) ----------------------------------------
tmp_root = os.path.join(WORK, 'root-proj')
os.makedirs(tmp_root, exist_ok=True)
expect('임시 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'p1-root', 'name': '루트 시험', 'rootPath': tmp_root})
expect('개발자 추가', 'admin', 'POST', '/api/projects/p1-root/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
expect('일반 사용자는 rootPath 를 바꿀 수 없음', 'dev', 'PATCH', '/api/projects/p1-root', 403, {'rootPath': ''})
expect('시스템 관리자가 rootPath 를 비움(Git 전환)', 'admin', 'PATCH', '/api/projects/p1-root', 200, {'rootPath': ''})
detail = expect('비운 뒤 프로젝트 정보', 'admin', 'GET', '/api/projects/p1-root', 200)
check('designSource 가 none 으로 바뀜', detail['designSource'] == 'none' and detail.get('rootPath') is None, detail)
expect('시스템 관리자가 rootPath 를 다시 지정', 'admin', 'PATCH', '/api/projects/p1-root', 200, {'rootPath': tmp_root})
detail2 = expect('다시 지정한 뒤 정보', 'admin', 'GET', '/api/projects/p1-root', 200)
check('designSource 가 folder 로 복귀', detail2['designSource'] == 'folder' and detail2.get('rootPath') == tmp_root, detail2)

# ---- 5. 실행 이력(agent_runs) · 독립 리뷰 기록(design_reviews) -----------------
expect('고객은 실행 이력을 볼 수 없음', 'cust', 'GET', '/api/projects/isos/runs', 403)
expect('고객은 리뷰 기록을 볼 수 없음', 'cust', 'GET', '/api/projects/isos/reviews', 403)
run = expect('개발자가 에이전트 실행 시작을 기록', 'dev', 'POST', '/api/projects/isos/runs', 201, {
    'kind': 'instruction',
    'agentId': 'claude',
    'model': 'sonnet',
    'prompt': '예시 화면 설명 보완',
})
check('실행 상태는 running', run['status'] == 'running' and run['agentId'] == 'claude', run)
done_run = expect('개발자가 에이전트 실행 종료를 기록', 'dev', 'PATCH', f'/api/projects/isos/runs/{run["id"]}', 200, {
    'status': 'succeeded',
    'exitCode': 0,
    'durationMs': 4200,
    'agentSessionId': 'sess-xyz-01',
    'model': 'claude-sonnet',
    'costUsd': 0.08,
    'turns': 3,
    'checkPassed': True,
    'checkSummary': '검사 통과',
    'changedFiles': ['design/model.json'],
    'logTail': '끝남 · 3턴',
})
check('비용·턴·세션 ID·검사 결과가 저장됨', done_run['status'] == 'succeeded' and done_run['turns'] == 3 and done_run['agentSessionId'] == 'sess-xyz-01' and done_run['checkPassed'] is True, done_run)
runs = expect('실행 이력 목록 조회', 'dev', 'GET', '/api/projects/isos/runs', 200)
check('방금 실행이 목록 맨 위에 있음', len(runs) >= 1 and runs[0]['id'] == run['id'], runs[:1])

bad_rev = {
    'reviewerKind': 'agent',
    'reviewerLabel': 'Codex CLI',
    'model': 'gpt-5',
    'external': True,
    'approvalText': '',
    'bundleDigest': 'a' * 64,
    'fileCount': 5,
    'p0': 0, 'p1': 1, 'p2': 0, 'p3': 0,
    'summary': '1건 발견',
    'findings': [{'id': 'F-01', 'severity': 'P1', 'location': 'UI-EX-010'}],
    'markdown': '# 리뷰',
}
expect('외부 독립 리뷰는 승인 문구 없이 저장 거절', 'dev', 'POST', '/api/projects/isos/reviews', 400, bad_rev)
saved_rev = expect('승인 문구가 있는 외부 독립 리뷰 저장', 'dev', 'POST', '/api/projects/isos/reviews', 201, {**bad_rev, 'approvalText': '김담당: 외부 전송 승인'})
check('독립 리뷰가 저장되고 심각도 집계가 유지됨', saved_rev['p1'] == 1 and saved_rev['approvalText'] == '김담당: 외부 전송 승인', saved_rev)
revs = expect('독립 리뷰 목록 조회', 'dev', 'GET', '/api/projects/isos/reviews', 200)
check('방금 리뷰가 목록에 있음', len(revs) >= 1 and revs[0]['id'] == saved_rev['id'], revs[:1])

# ---- 6. Git 저장소 로컬 작업 공간 묶음(/tree, /bundle) + 작업 PR(/design/submit-pr)
fake = FakeHost(os.path.join(WORK, 'hosts'))
BASE = fake.start()

# 설계 저장소 시드(second 의 검사를 통과하는 설계 + v0.1 복사)
design_seed = os.path.join(WORK, 'seed', 'design')
shutil.copytree(SECOND_ROOT, design_seed)
git('init', '-q', '-b', 'main', cwd=design_seed)
git('add', '-A', cwd=design_seed)
git('commit', '-q', '-m', 'initial design', cwd=design_seed)
bare_design = os.path.join(WORK, 'hosts', 'gitlab', 'team', 'p1-design.git')
os.makedirs(os.path.dirname(bare_design), exist_ok=True)
git('clone', '-q', '--bare', design_seed, bare_design)

# AS-IS 저장소 시드
asis_seed = os.path.join(WORK, 'seed', 'asis')
os.makedirs(asis_seed)
open(os.path.join(asis_seed, 'NoticeController.java'), 'w').write('public class NoticeController {}\n')
git('init', '-q', '-b', 'main', cwd=asis_seed)
git('add', '-A', cwd=asis_seed)
git('commit', '-q', '-m', 'legacy code', cwd=asis_seed)
bare_asis = os.path.join(WORK, 'hosts', 'gitlab', 'team', 'p1-asis.git')
git('clone', '-q', '--bare', asis_seed, bare_asis)

gl_host = expect('Phase1 시험용 GitLab 호스트 등록', 'admin', 'POST', '/api/git/hosts', 201, {
    'provider': 'gitlab', 'name': 'Phase1 GitLab', 'baseUrl': f'{BASE}/gitlab', 'apiUrl': f'{BASE}/api/gitlab',
})['id']
expect('Git 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'git-p1', 'name': 'Git 작업 시험'})
expect('개발자 등록', 'admin', 'POST', '/api/projects/git-p1/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
expect('고객 등록', 'admin', 'POST', '/api/projects/git-p1/members', 200, {'email': 'cust@test.example', 'roleId': 'customer'})
gl_token = next(t for t, k in TOKENS['gitlab'].items() if k == 'full')
conn_id = expect('GitLab 연결 생성', 'admin', 'POST', '/api/projects/git-p1/git/connections', 201, {
    'hostId': gl_host, 'label': 'Phase1 토큰', 'token': gl_token,
})['id']
design_repo = expect('설계 저장소 등록', 'admin', 'POST', '/api/projects/git-p1/git/repos', 201, {
    'connectionId': conn_id, 'role': 'design', 'path': 'team/p1-design',
})
asis_repo = expect('AS-IS 저장소 등록', 'admin', 'POST', '/api/projects/git-p1/git/repos', 201, {
    'connectionId': conn_id, 'role': 'as-is', 'path': 'team/p1-asis',
})


def wait_repo(rid):
    for _ in range(120):
        repos = call('dev', 'GET', '/api/projects/git-p1/git')[1]['repos']
        hit = [r for r in repos if r['id'] == rid][0]
        if hit['state'] != 'syncing':
            return hit
        time.sleep(0.2)
    return {'state': 'timeout'}


check('설계 저장소 동기화 완료', wait_repo(design_repo['id'])['state'] == 'ready')
check('AS-IS 저장소 동기화 완료', wait_repo(asis_repo['id'])['state'] == 'ready')

st = expect('Git 프로젝트 설계 상태에 designRepo 포함', 'dev', 'GET', '/api/projects/git-p1/design', 200)
check('designRepo 가 ready 상태로 내려옴', st.get('designRepo') and st['designRepo']['state'] == 'ready' and st['source'] == 'git', st)

expect('고객은 저장소 묶음을 받을 수 없음', 'cust', 'GET', f'/api/projects/git-p1/git/repos/{design_repo["id"]}/bundle', 403)
tree = expect('개발자가 설계 저장소 파일 목록 조회', 'dev', 'GET', f'/api/projects/git-p1/git/repos/{design_repo["id"]}/tree', 200)
check('tree 에 design/model.json 포함', any(e['path'] == 'design/model.json' for e in tree), tree[:5])
bundle = expect('개발자가 설계 저장소 묶음 내려받기', 'dev', 'GET', f'/api/projects/git-p1/git/repos/{design_repo["id"]}/bundle', 200)
check('bundle 에 design/model.json 과 AGENTS.md 포함', any(f['path'] == 'design/model.json' for f in bundle['files']) and any(f['path'] == 'AGENTS.md' for f in bundle['files']))
asis_bundle = expect('개발자가 AS-IS 저장소 묶음 내려받기', 'dev', 'GET', f'/api/projects/git-p1/git/repos/{asis_repo["id"]}/bundle', 200)
check('AS-IS bundle 에 NoticeController.java 포함', any(f['path'] == 'NoticeController.java' for f in asis_bundle['files']), asis_bundle['files'])

# PR 제출 검증: 경로 탈출, 허용 밖 경로, 기존 버전 덮어쓰기, 검사 실패 설계 모두 차단
b64 = lambda s: base64.b64encode(s.encode('utf-8')).decode('ascii')
expect('경로 탈출 파일은 거절', 'dev', 'POST', '/api/projects/git-p1/design/submit-pr', 400, {
    'title': 'bad', 'files': [{'path': '../evil.txt', 'contentBase64': b64('x')}],
})
expect('허용 범위 밖 경로(data/sessions)는 거절', 'dev', 'POST', '/api/projects/git-p1/design/submit-pr', 400, {
    'title': 'bad', 'files': [{'path': 'data/sessions/S-1.json', 'contentBase64': b64('{}')}],
})
expect('이미 있는 고정 버전(v0.1)은 덮어쓸 수 없음', 'dev', 'POST', '/api/projects/git-p1/design/submit-pr', 409, {
    'title': 'bad', 'versionId': 'v0.1', 'files': [{'path': 'versions/v0.1/manifest.json', 'contentBase64': b64('{}')}],
})
broken_model = json.loads(orig_model)
del broken_model['screens'][0]['elements'][0]['desc']
expect('검사를 통과하지 못하는 설계 변경은 422 로 차단', 'dev', 'POST', '/api/projects/git-p1/design/submit-pr', 422, {
    'title': 'broken', 'files': [{'path': 'design/model.json', 'contentBase64': b64(json.dumps(broken_model, ensure_ascii=False))}],
})

# 정상 수정 + 새 버전 v0.2 함께 제출 → 새 가지 푸시 + MR 생성 확인
good_model = json.loads(orig_model)
good_model['rules'][0]['text'] = '최신순으로 정렬해 최대 20건까지 표시함'
good_model_str = json.dumps(good_model, ensure_ascii=False, indent=2) + '\n'
v02_dir = os.path.join(WORK, 'v0.2')
shutil.copytree(os.path.join(SECOND_ROOT, 'design'), v02_dir)
open(os.path.join(v02_dir, 'model.json'), 'w').write(good_model_str)
v02_manifest = {
    'id': 'v0.2',
    'title': '정렬 기준 보완',
    'createdAt': '2026-11-23T01:00:00.000Z',
    'basedOn': 'v0.1',
    'sessions': [],
    'note': '',
    'treeHash': tree_hash(v02_dir),
}
open(os.path.join(v02_dir, 'manifest.json'), 'w').write(json.dumps(v02_manifest, ensure_ascii=False, indent=2) + '\n')

submit_files = [{'path': 'design/model.json', 'contentBase64': b64(good_model_str)}]
for root_d, _, filenames in os.walk(v02_dir):
    for fn in sorted(filenames):
        full = os.path.join(root_d, fn)
        rel = os.path.relpath(full, v02_dir).replace(os.sep, '/')
        submit_files.append({'path': f'versions/v0.2/{rel}', 'contentBase64': base64.b64encode(open(full, 'rb').read()).decode('ascii')})

head_before = git('--git-dir', bare_design, 'rev-parse', 'refs/heads/main')
sub = expect('개발자가 검증된 설계 변경과 v0.2 를 새 가지로 올리고 MR 생성', 'dev', 'POST', '/api/projects/git-p1/design/submit-pr', 200, {
    'branch': 'feedev/work-phase1',
    'title': '정렬 기준 보완 및 v0.2 생성',
    'description': '로컬 작업 공간에서 검증 후 제출',
    'versionId': 'v0.2',
    'files': submit_files,
})
check('새 가지와 MR 주소가 돌아오고 기준 가지는 바뀌지 않음',
      sub['branch'] == 'feedev/work-phase1'
      and sub['changeNumber'] == '1'
      and '/merge_requests/1' in sub['changeUrl']
      and sub['error'] == ''
      and git('--git-dir', bare_design, 'rev-parse', 'refs/heads/main') == head_before
      and git('--git-dir', bare_design, 'rev-parse', 'refs/heads/feedev/work-phase1') == sub['commit'],
      sub)

fake.stop()
shutil.rmtree(WORK, ignore_errors=True)
c.finish('Phase 1 E2E 시험')
