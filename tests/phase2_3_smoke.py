#!/usr/bin/env python3
"""Phase 2 & 3 E2E 파이프라인을 끝에서 끝까지 확인한다:
- 자료실 RFP/OpenAPI 업로드 + AS-IS Git 저장소 연결 → 정적 역공학 분석 (/analysis)
- 검사 통과 설계 SSOT 초안 자동 합성 및 폴더 적용 (/analysis/draft) → design/check 통과 → v0.1 생성
- 기계 판독형 구현 계약 (/versions/v0.1/spec: OpenAPI 3.1, DDL, Gherkin, 권한 매트릭스)
- 인프라 IaC 생성 + 보안·Drift 감사 (/versions/v0.1/infra)
- 개발환경 표준 파일 생성 (/versions/v0.1/devenv)
- 시맨틱 Diff & 구현 태스크 DAG 영속화 (/design/diff, /tasks, PATCH /tasks/{id})
- 자동화 시험 실행 기록 (/test-runs)
- 설계↔코드↔테스트 양방향 추적 · Spec Drift 감지(shadow_api / missing_impl) · 인계 리포트 (/trace)
- 고객 역할 권한 차단(403)

쓰는 법: python3 tests/phase2_3_smoke.py http://127.0.0.1:4329
"""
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
c.login_all()
call, check, expect = c.call, c.check, c.expect

WORK = tempfile.mkdtemp(prefix='feedev-p23-')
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


def make_bare(host_dir, provider, repo_path, files_map):
    src = os.path.join(WORK, 'seed', repo_path.replace('/', '_'))
    os.makedirs(src, exist_ok=True)
    for rel, content in files_map.items():
        full = os.path.join(src, rel)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        open(full, 'w').write(content)
    git('init', '-q', '-b', 'main', cwd=src)
    git('add', '-A', cwd=src)
    git('commit', '-q', '-m', 'seed', cwd=src)
    bare = os.path.join(host_dir, provider, repo_path + '.git')
    os.makedirs(os.path.dirname(bare), exist_ok=True)
    git('clone', '-q', '--bare', src, bare)


fake = FakeHost(os.path.join(WORK, 'hosts'))
BASE = fake.start()

# AS-IS 저장소(RealWorld Conduit 간이 버전) & 개발 코드 저장소(1개 구현 + 1개 Shadow API + 테스트)
make_bare(os.path.join(WORK, 'hosts'), 'gitlab', 'rw/asis-conduit', {
    'package.json': json.dumps({'name': 'conduit-legacy', 'dependencies': {'express': '^4.19.0', 'jsonwebtoken': '^9.0.0'}}),
    'src/routes.js': "app.get('/api/articles', listArticles);\napp.post('/api/articles', createArticle);\nconst key = process.env.JWT_SECRET;\n",
    'src/schema.sql': "CREATE TABLE articles (id uuid PRIMARY KEY, slug text NOT NULL, title text NOT NULL);\n",
})
make_bare(os.path.join(WORK, 'hosts'), 'gitlab', 'rw/code-conduit', {
    'src/articles.js': "// @feedev RQ-AN-01 FN-AN-01 IF-AN-01\napp.get('/api/articles', listArticles);\napp.delete('/api/internal-debug', debugOnly);\n",
    'src/schema.sql': "CREATE TABLE articles (id uuid PRIMARY KEY, slug text NOT NULL, title text NOT NULL);\n",
    'tests/articles.test.js': "// @feedev RQ-AN-01 TS-AN-01\ntest('list articles', () => {});\n",
})

proj_dir = os.path.join(WORK, 'conduit-design')
os.makedirs(proj_dir, exist_ok=True)
expect('Phase 2/3 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'conduit', 'name': 'Conduit 플랫폼', 'rootPath': proj_dir})
expect('개발자 등록', 'admin', 'POST', '/api/projects/conduit/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
expect('고객 등록', 'admin', 'POST', '/api/projects/conduit/members', 200, {'email': 'cust@test.example', 'roleId': 'customer'})

# 새 메뉴 권한 확인
menus = {w: {m['id']: m['stage'] for m in call(w, 'GET', '/api/projects/conduit')[1]['menu']} for w in ('admin', 'dev', 'cust')}
check('개발자 메뉴에 analysis·develop·infra·devenv 가 모두 ready', all(menus['dev'].get(k) == 'ready' for k in ('analysis', 'develop', 'infra', 'devenv')), menus['dev'])
check('고객 메뉴에는 개발 메뉴가 없음', not any(k in menus['cust'] for k in ('analysis', 'develop', 'infra', 'devenv')), menus['cust'])

# 자료실에 RFP + OpenAPI YAML 업로드
rfp_md = """# Conduit 요구사항 명세
- 방문자는 전체 게시글 목록을 최신순으로 조회한다
- 로그인한 사용자는 제목과 본문으로 새 게시글을 등록한다
- 작성자는 본인 게시글에 댓글을 작성하고 삭제한다

## 결정 필요 질문
- 게시글 본문 최대 길이는 10000자로 제한할지?

## 범위 외
- 외부 소셜 로그인(OAuth) 연동
"""
openapi_yaml = """openapi: 3.1.0
info:
  title: Conduit API
paths:
  /api/articles:
    get:
      summary: 게시글 목록 조회
    post:
      summary: 게시글 등록
  /api/articles/{slug}/comments:
    post:
      summary: 댓글 등록
"""
expect('RFP 업로드', 'dev', 'POST', '/api/projects/conduit/files?name=rfp.md&category=rfp', 201, raw=rfp_md.encode(), headers={'content-type': 'text/markdown'})
expect('OpenAPI 업로드', 'dev', 'POST', '/api/projects/conduit/files?name=openapi.yaml&category=requirement', 201, raw=openapi_yaml.encode(), headers={'content-type': 'text/yaml'})

# Git 호스트 + AS-IS / code 저장소 연결
gl_host = expect('Phase 2/3 GitLab 호스트 등록', 'admin', 'POST', '/api/git/hosts', 201, {
    'provider': 'gitlab', 'name': 'P23 GitLab', 'baseUrl': f'{BASE}/gitlab', 'apiUrl': f'{BASE}/api/gitlab',
})['id']
gl_token = next(t for t, k in TOKENS['gitlab'].items() if k == 'full')
conn_id = expect('GitLab 연결', 'admin', 'POST', '/api/projects/conduit/git/connections', 201, {'hostId': gl_host, 'label': 'P23 토큰', 'token': gl_token})['id']
asis_repo = expect('AS-IS 저장소 등록', 'admin', 'POST', '/api/projects/conduit/git/repos', 201, {'connectionId': conn_id, 'role': 'as-is', 'path': 'rw/asis-conduit'})
code_repo = expect('개발 코드 저장소 등록', 'admin', 'POST', '/api/projects/conduit/git/repos', 201, {'connectionId': conn_id, 'role': 'code', 'path': 'rw/code-conduit'})


def wait_repo(rid):
    for _ in range(120):
        repos = call('dev', 'GET', '/api/projects/conduit/git')[1]['repos']
        hit = [r for r in repos if r['id'] == rid][0]
        if hit['state'] != 'syncing':
            return hit
        time.sleep(0.2)
    return {'state': 'timeout'}


check('AS-IS 저장소 동기화 완료', wait_repo(asis_repo['id'])['state'] == 'ready')
check('개발 코드 저장소 동기화 완료', wait_repo(code_repo['id'])['state'] == 'ready')

# ---- 1. 정적 분석 + 초안 설계 생성 + 검사 통과 + v0.1 생성
expect('고객은 분석 API 접근 불가', 'cust', 'GET', '/api/projects/conduit/analysis', 403)
rep = expect('개발자가 AS-IS + RFP/OpenAPI 분석 실행', 'dev', 'POST', '/api/projects/conduit/analysis', 201, {})
check('Express·JWT·요구사항·API·엔티티·질문·범위외 추출',
      'Express' in rep['asIs']['frameworks']
      and 'JWT' in rep['asIs']['authSignals']
      and len(rep['extracted']['requirements']) == 3
      and len(rep['extracted']['endpoints']) == 3
      and len(rep['asIs']['entities']) == 1
      and len(rep['extracted']['openQuestions']) == 1
      and len(rep['extracted']['outOfScope']) == 1,
      rep)

draft = expect('분석 결과로 검사 통과 초안 설계 생성 및 폴더 기록', 'dev', 'POST', '/api/projects/conduit/analysis/draft', 200, {'analysisId': rep['id'], 'writeToFolder': True})
check('초안 파일 9개 생성', len(draft['files']) >= 8 and '초안 설계 생성 완료' in draft['summary'], draft['summary'])
chk = expect('생성된 초안이 design/check 통과', 'dev', 'POST', '/api/projects/conduit/design/check', 200, {})
check('초안 정합성 검사 100% 통과', chk['passed'] is True and chk['errors'] == [], chk)
expect('초안으로 v0.1 버전 생성', 'dev', 'POST', '/api/projects/conduit/design/versions', 201, {'id': 'v0.1', 'title': 'Conduit 초기 초안'})

# ---- 2. Executable Spec (OpenAPI / DDL / Gherkin / 권한 매트릭스)
expect('고객은 구현 계약 접근 불가', 'cust', 'GET', '/api/projects/conduit/versions/v0.1/spec', 403)
spec = expect('개발자가 v0.1 구현 계약 추출', 'dev', 'GET', '/api/projects/conduit/versions/v0.1/spec', 200)
check('OpenAPI 3.1 · DDL · Gherkin · 권한 매트릭스 모두 포함',
      spec['openapiJson']['openapi'] == '3.1.0'
      and 'CREATE TABLE IF NOT EXISTS articles' in spec['ddlSql']
      and len(spec['features']) >= 1
      and len(spec['permissions']) == 3
      and spec['coverage']['interfacesWithContract'] == 3,
      spec['coverage'])

# ---- 3. 인프라(IaC) + 개발환경(devenv)
expect('고객은 인프라 API 접근 불가', 'cust', 'GET', '/api/projects/conduit/versions/v0.1/infra', 403)
inf = expect('v0.1 IaC 생성 및 보안 감사', 'dev', 'GET', '/api/projects/conduit/versions/v0.1/infra', 200)
check('Terraform·K8s·Compose·Dockerfile 생성 및 보안 감사 통과', inf['audit']['passed'] is True and len(inf['files']) == 5, inf['audit'])
devenv = expect('v0.1 개발환경 표준 파일 생성', 'dev', 'GET', '/api/projects/conduit/versions/v0.1/devenv', 200)
check('Devcontainer·Compose·env·seed.sql 4개 생성', len(devenv['files']) == 4 and any(f['path'] == 'scripts/seed.sql' for f in devenv['files']))

# ---- 4. 시맨틱 Diff & 구현 태스크 DAG 영속화
diff_res = expect('전체 신규 시맨틱 Diff 및 DAG 미리보기', 'dev', 'GET', '/api/projects/conduit/design/diff?to=v0.1', 200)
check('신규 항목과 계층별 태스크(db/backend/frontend/infra/test) 도출', diff_res['diff']['added'] >= 10 and len(diff_res['tasks']) >= 4, diff_res['diff'])
tasks = expect('구현 태스크 DAG DB 생성', 'dev', 'POST', '/api/projects/conduit/tasks', 201, {'fromVersion': '', 'toVersion': 'v0.1'})
check('DB 에 태스크가 저장되고 선행 의존성이 연결됨', len(tasks) >= 4 and any(t['layer'] == 'backend' and t['dependsOn'] for t in tasks), [(t['taskKey'], t['layer'], t['dependsOn']) for t in tasks])
first_id = tasks[0]['id']
updated = expect('태스크 상태 및 가지 갱신', 'dev', 'PATCH', f'/api/projects/conduit/tasks/{first_id}', 200, {'status': 'done', 'branch': 'feedev/task-001', 'note': 'DDL 적용 완료'})
check('태스크 상태가 done 으로 반영됨', updated['status'] == 'done' and updated['branch'] == 'feedev/task-001', updated)

# ---- 5. 시험 실행 기록 + 양방향 추적성 & Spec Drift 감지
expect('고객은 시험 기록 접근 불가', 'cust', 'GET', '/api/projects/conduit/test-runs', 403)
tr = expect('자동화 시험 실행 결과 기록', 'dev', 'POST', '/api/projects/conduit/test-runs', 201, {
    'taskId': first_id,
    'command': 'npm test',
    'passed': True,
    'exitCode': 0,
    'durationMs': 840,
    'summary': '1 test passed',
    'linkedRefs': ['RQ-AN-01', 'TS-AN-01'],
    'outputTail': 'PASS tests/articles.test.js',
})
check('시험 실행이 통과로 저장됨', tr['passed'] is True and tr['command'] == 'npm test', tr)

expect('고객은 추적 API 접근 불가', 'cust', 'POST', '/api/projects/conduit/trace', 403, {})
trace = expect('설계↔코드↔테스트 양방향 추적 및 Drift 검사 실행', 'dev', 'POST', '/api/projects/conduit/trace', 200, {'version': 'v0.1'})
check('RQ-AN-01 검증 완료 · 미구현 IF 감지 · Shadow API 감지 · 인계 리포트 생성',
      trace['verifiedCount'] == 1
      and any(d['kind'] == 'missing_impl' for d in trace['drifts'])
      and any(d['kind'] == 'shadow_api' and '/api/internal-debug' in d['target'] for d in trace['drifts'])
      and '/api/internal-debug' in trace['reverseSyncPrompt']
      and 'E2E 요구사항 추적표' in trace['handoverMarkdown'],
      {'verified': trace['verifiedCount'], 'drifts': trace['drifts']})

fake.stop()
shutil.rmtree(WORK, ignore_errors=True)
c.finish('Phase 2·3 E2E 시험')
