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

check('분석 기록에 분석한 AS-IS 저장소(경로·가지·커밋)가 남음',
      (rep.get('source') or {}).get('folder') == 'rw/asis-conduit' and rep['source'].get('branch') == 'main' and len(rep['source'].get('commit') or '') >= 7,
      rep.get('source'))
listed = expect('분석 이력 조회', 'dev', 'GET', '/api/projects/conduit/analysis', 200)
check('분석 이력에도 원천이 함께 나옴', listed[0]['id'] == rep['id'] and listed[0].get('source') == rep['source'], listed[0].get('source'))
expect('없는 분석 번호로는 초안을 만들지 않음(404)', 'dev', 'POST', '/api/projects/conduit/analysis/draft', 404, {'analysisId': '00000000-0000-4000-8000-000000000000', 'writeToFolder': True})
draft = expect('분석 결과로 검사 통과 초안 설계 생성 및 폴더 기록', 'dev', 'POST', '/api/projects/conduit/analysis/draft', 200, {'analysisId': rep['id'], 'writeToFolder': True})
check('초안 응답에 쓴 폴더가 나오고, 처음 쓰는 것이라 옮겨 둔 이전 design/ 은 없음', draft.get('writtenTo') == proj_dir and not draft.get('backup'), {k: draft.get(k) for k in ('writtenTo', 'backup')})
model_draft = json.load(open(os.path.join(proj_dir, 'design', 'model.json'), encoding='utf-8'))
check('초안 원본의 내부 메모에 만든 분석(번호·시각·대상)이 남음',
      (model_draft['meta'].get('internal') or {}).get('draft', {}).get('analysisId') == rep['id'] and model_draft['meta']['internal']['draft'].get('source', {}).get('folder') == 'rw/asis-conduit',
      model_draft['meta'].get('internal'))
art_ifs = {(i['method'], i['path']): i for i in model_draft['interfaces']}
check('기존 API 3건이 모두 인터페이스가 되고, 첫 GET 이라고 공개가 되지 않음(접근 기준 확인 질문)',
      {('GET', '/api/articles'), ('POST', '/api/articles'), ('POST', '/api/articles/{slug}/comments')}.issubset(set(art_ifs))
      and all(i['contract']['auth'] == 'bearer' for i in model_draft['interfaces'])
      and any(r['name'] == 'API 접근 기준 확인' and r['status'] == '기본안' for r in model_draft['rules']),
      [(i['method'], i['path'], i['contract']['auth']) for i in model_draft['interfaces']])
req_of_fn = {f['id']: f['requirements'] for f in model_draft['functions']}
req_text = {r['id']: r['text'] for r in model_draft['requirements']}
comment_reqs = [req_text[r] for r in req_of_fn[art_ifs[('POST', '/api/articles/{slug}/comments')]['function']]]
check('요구사항은 뜻이 맞는 API 에 이어짐(댓글 작성 요구사항 → 댓글 등록 API)', any('댓글' in t for t in comment_reqs), comment_reqs)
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
list_schema = spec['openapiJson']['paths']['/api/articles']['get']['responses']['200']['content']['application/json']['schema']
check('목록 응답 스키마: item.* 필드는 items 배열 원소의 속성(최상위 속성이 아님)',
      list_schema['properties']['items']['type'] == 'array'
      and list_schema['properties']['items']['items']['type'] == 'object'
      and len(list_schema['properties']['items']['items'].get('properties') or {}) >= 1
      and not any(k.startswith('item.') for k in list_schema['properties']),
      list_schema)

# ---- 3. 인프라(IaC) + 개발환경(devenv)
expect('고객은 인프라 API 접근 불가', 'cust', 'GET', '/api/projects/conduit/versions/v0.1/infra', 403)
inf = expect('v0.1 IaC 생성 및 보안 감사', 'dev', 'GET', '/api/projects/conduit/versions/v0.1/infra', 200)
inf_paths = {f['path'] for f in inf['files']}
check('Terraform·K8s·Compose·Dockerfile 생성 및 보안 감사 통과, 기존 환경 변수(JWT_SECRET)는 운영 의존성 대응 파일(ops.tf)에 이름만 있는 비밀값으로',
      inf['audit']['passed'] is True
      and {'infra/terraform/main.tf', 'infra/terraform/variables.tf', 'infra/k8s/deployment.yaml', 'docker-compose.yml', 'Dockerfile', 'infra/terraform/ops.tf'}.issubset(inf_paths)
      and 'resource "aws_secretsmanager_secret" "env_jwt_secret"' in next(f['content'] for f in inf['files'] if f['path'] == 'infra/terraform/ops.tf'),
      {'audit': inf['audit'], 'paths': sorted(inf_paths)})
devenv = expect('v0.1 개발환경 표준 파일 생성', 'dev', 'GET', '/api/projects/conduit/versions/v0.1/devenv', 200)
check('Devcontainer·Compose·env·seed.sql 4개 생성', len(devenv['files']) == 4 and any(f['path'] == 'scripts/seed.sql' for f in devenv['files']))

# ---- 4. 시맨틱 Diff & 구현 태스크 DAG 영속화
diff_res = expect('전체 신규 시맨틱 Diff 및 DAG 미리보기', 'dev', 'GET', '/api/projects/conduit/design/diff?to=v0.1', 200)
check('신규 항목과 계층별 태스크(db/backend/frontend/infra/test) 도출', diff_res['diff']['added'] >= 10 and len(diff_res['tasks']) >= 4, diff_res['diff'])
tasks = expect('구현 태스크 DAG DB 생성', 'dev', 'POST', '/api/projects/conduit/tasks', 201, {'fromVersion': '', 'toVersion': 'v0.1'})
check('DB 에 태스크가 저장되고 선행 의존성이 연결됨', len(tasks) >= 4 and any(t['layer'] == 'backend' and t['dependsOn'] for t in tasks), [(t['taskKey'], t['layer'], t['dependsOn']) for t in tasks])
as_is_task = tasks[0]
check("기존 시스템(AS-IS 저장소)을 분석한 설계라 맨 앞에 'AS-IS 동작 고정' 시험 태스크: 선행 없음 · 기존 API 만 · 기존 시험이 없음을 알림 · 마지막 검증이 이를 선행으로 둠",
      as_is_task['layer'] == 'test' and as_is_task['title'].startswith('AS-IS 동작 고정') and as_is_task['dependsOn'] == []
      and as_is_task['contextSlice']['interfaces'] and all(i.get('asIs') for i in as_is_task['contextSlice']['interfaces'])
      and '기존 시험이 없으므로' in as_is_task['description']
      and any(t['layer'] == 'test' and as_is_task['taskKey'] in t['dependsOn'] for t in tasks[1:]),
      as_is_task)
first_task = next(t for t in tasks if t['layer'] == 'db')
first_id = first_task['id']
updated = expect('태스크 상태 및 가지 갱신', 'dev', 'PATCH', f'/api/projects/conduit/tasks/{first_id}', 200, {'status': 'done', 'branch': 'feedev/task-001', 'note': 'DDL 적용 완료'})
check('태스크 상태가 done 으로 반영됨', updated['status'] == 'done' and updated['branch'] == 'feedev/task-001', updated)
# 데스크톱은 가지를 만들지 못하면 빈 가지('')를 보낸다: '가지 없음'으로 저장하고 예전 가지 이름을 남기지 않는다. 가지를 보내지 않으면 그대로 둔다
kept = expect('가지 없이 메모만 고침', 'dev', 'PATCH', f'/api/projects/conduit/tasks/{first_id}', 200, {'note': 'DDL 적용 완료(확인)'})
cleared = expect('가지를 만들지 못해 빈 가지를 보냄', 'dev', 'PATCH', f'/api/projects/conduit/tasks/{first_id}', 200, {'branch': '', 'note': '가지 격리 실패'})
listed = next(t for t in expect('빈 가지를 보낸 뒤 태스크 목록', 'dev', 'GET', '/api/projects/conduit/tasks', 200) if t['id'] == first_id)
rebranched = expect('다시 가지를 만들어 보냄', 'dev', 'PATCH', f'/api/projects/conduit/tasks/{first_id}', 200, {'branch': 'feedev/task-002'})
blank = expect('빈칸만 든 가지를 보냄', 'dev', 'PATCH', f'/api/projects/conduit/tasks/{first_id}', 200, {'branch': '   '})
check("빈 가지는 '가지 없음'으로 저장되고 응답·목록 모두 빈 값 · 가지를 보내지 않은 갱신은 가지를 그대로 둠 · 상태는 그대로 done",
      kept['branch'] == 'feedev/task-001' and cleared['branch'] == '' and listed['branch'] == '' and listed['note'] == '가지 격리 실패'
      and rebranched['branch'] == 'feedev/task-002' and blank['branch'] == '' and cleared['status'] == listed['status'] == blank['status'] == 'done',
      {'kept': kept['branch'], 'cleared': cleared['branch'], 'listed': listed['branch'], 'rebranched': rebranched['branch'], 'blank': blank['branch']})
check('태스크 열쇠는 계층·서비스 이름이고 자리 번호(TASK-001)가 아님', all(t['taskKey'].startswith('T-') for t in tasks) and len({t['taskKey'] for t in tasks}) == len(tasks), [t['taskKey'] for t in tasks])
again = expect('같은 버전 쌍으로 태스크를 다시 만듦', 'dev', 'POST', '/api/projects/conduit/tasks', 201, {'fromVersion': '', 'toVersion': 'v0.1'})
all_tasks = expect('태스크 목록', 'dev', 'GET', '/api/projects/conduit/tasks', 200)
pair = [t for t in all_tasks if t['fromVersion'] == '' and t['toVersion'] == 'v0.1']
check('다시 만들어도 같은 일의 열쇠는 같고, 끝낸 태스크는 그대로 두고 겹쳐 만들지 않음',
      {t['taskKey'] for t in again} == {t['taskKey'] for t in tasks} - {first_task['taskKey']}
      and len([t for t in pair if t['taskKey'] == first_task['taskKey']]) == 1
      and len(pair) == len(tasks)
      and next(t for t in pair if t['id'] == first_id)['status'] == 'done',
      [(t['taskKey'], t['status']) for t in pair])
check("목록은 쌍 안에서 'AS-IS 동작 고정'(DAG 맨 앞)이 먼저, 그 뒤는 계층 차례(DB 가 먼저)",
      pair[0]['taskKey'] == as_is_task['taskKey'] and pair[0]['title'].startswith('AS-IS 동작 고정') and pair[1]['layer'] == 'db'
      and [t['taskKey'] for t in pair if t['layer'] == 'test'][-1] != as_is_task['taskKey'],
      [(t['taskKey'], t['layer']) for t in pair])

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

# ---- 6. 분석할 것이 없으면 '성공'으로 남기지 않는다
empty_dir = os.path.join(WORK, 'empty-design')
os.makedirs(empty_dir, exist_ok=True)
expect('빈 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'p23-empty', 'name': '빈 분석 시험', 'rootPath': empty_dir})
empty = expect('분석 대상이 하나도 없으면 400', 'admin', 'POST', '/api/projects/p23-empty/analysis', 400, {})
check('무엇을 고르면 되는지 알림', '기존 코드(AS-IS) 폴더를 고르거나' in str(empty.get('error', '')), empty)
check('빈 분석 기록이 남지 않음', expect('빈 프로젝트의 분석 이력', 'admin', 'GET', '/api/projects/p23-empty/analysis', 200) == [])
no_rep = expect('분석이 없으면 초안을 만들지 않음(409)', 'admin', 'POST', '/api/projects/p23-empty/analysis/draft', 409, {'writeToFolder': True})
check('먼저 분석하라고 알림', '먼저' in str(no_rep.get('error', '')), no_rep)
check('빈 프로젝트 폴더에 아무것도 쓰지 않음', os.listdir(empty_dir) == [], os.listdir(empty_dir))

fake.stop()
shutil.rmtree(WORK, ignore_errors=True)
c.finish('Phase 2·3 E2E 시험')
