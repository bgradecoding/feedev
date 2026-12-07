#!/usr/bin/env python3
"""설계 작업 API를 확인한다: 설계 원본 만들기, 검사, 버전 만들기와 되돌리기, 문서 내보내기, 처리 결과 적기.

준비는 smoke.py 와 같다. 둘째 인자는 빈 폴더로 등록한 프로젝트(second)의 폴더다(작업본을 일부러 고쳐 보려고 받는다).
쓰는 법: python3 tests/design_smoke.py http://127.0.0.1:4321 <second 프로젝트 폴더>
"""
import json, os, sys

from helpers import Client

c = Client(sys.argv[1])
ROOT = sys.argv[2]
c.login_all()
call, check, expect = c.call, c.check, c.expect
D = '/api/projects/second/design'

# ---- 빈 폴더의 프로젝트: 설계 원본 만들기
expect('구성원이 아니면 설계 작업을 볼 수 없음', 'dev', 'GET', D, 404)
st = expect('관리자: 설계 작업 상태', 'cust', 'GET', D, 200)
check('빈 폴더는 작업본이 없고 만들 수 있다고 알림', (st['source'], st['canWork'], st['hasDesign'], st['canInit'], st['versions']) == ('folder', True, False, True, []), st)
expect('작업본이 없으면 검사할 수 없음', 'cust', 'POST', f'{D}/check', 409, {})
expect('작업본이 없으면 버전을 만들 수 없음', 'cust', 'POST', f'{D}/versions', 409, {'id': 'v0.1', 'title': 'x'})
state = expect('설계 원본이 없는 프로젝트의 검토 상태', 'cust', 'GET', '/p/second/api/state', 200)
check('버전이 하나도 없음', state['versions'] == [], state['versions'])
st = expect('설계 원본을 만듦', 'cust', 'POST', f'{D}/init', 201, {})
check('작업본이 생기고 내부용 보기에 보이게 됨', st['hasDesign'] and st['showWork'] and not st['canInit'] and st['sameAs'] is None, st)
expect('두 번 만들 수 없음', 'cust', 'POST', f'{D}/init', 409, {})
check('규칙 파일과 폴더가 놓임', all(os.path.exists(os.path.join(ROOT, p)) for p in ('AGENTS.md', 'design/model.json', 'design/screens/ex-010.html', 'design/assets/proto.js', 'versions', 'data')))
model = json.load(open(os.path.join(ROOT, 'design/model.json')))
check('원본에 프로젝트 이름이 들어감', model['meta']['project'] == '둘째 프로젝트', model['meta'])
state = expect('만든 뒤의 검토 상태', 'cust', 'GET', '/p/second/api/state', 200)
check('작업본이 버전 목록에 보임', [v['id'] for v in state['versions']] == ['work'], state['versions'])
expect('예시 화면이 열림', 'cust', 'GET', '/p/second/v/work/screens/ex-010.html', 200)
expect('예시 화면이 쓰는 파일이 열림', 'cust', 'GET', '/p/second/v/work/assets/mock.js', 200)
m = expect('작업본의 원본을 받음', 'cust', 'GET', '/p/second/api/versions/work/model?view=internal', 200)
check('예시 화면 하나와 처리 흐름 둘', len(m['screens']) == 1 and len(m['actions']) == 2, (len(m['screens']), len(m['actions'])))

# ---- 검사와 버전
res = expect('검사', 'cust', 'POST', f'{D}/check', 200, {})
check('예시 설계가 검사를 통과', res['passed'] and res['summary'].startswith('검사 통과: 화면 1') and res['errors'] == [], res)
expect('버전 이름이 틀리면 거절', 'cust', 'POST', f'{D}/versions', 400, {'id': '../v', 'title': 'x'})
expect('작업본 이름으로는 만들 수 없음', 'cust', 'POST', f'{D}/versions', 400, {'id': 'work', 'title': 'x'})
expect('설명이 없으면 거절', 'cust', 'POST', f'{D}/versions', 400, {'id': 'v0.1', 'title': '  '})
expect('없는 기준 버전은 거절', 'cust', 'POST', f'{D}/versions', 400, {'id': 'v0.1', 'title': '첫 버전', 'basedOn': 'v9'})
made = expect('버전을 만듦', 'cust', 'POST', f'{D}/versions', 201, {'id': 'v0.1', 'title': '첫 버전'})
check('버전 기록이 기존 도구와 같은 모양', list(made) == ['id', 'title', 'createdAt', 'basedOn', 'sessions', 'note', 'treeHash'] and len(made['treeHash']) == 64, made)
check('만든 버전에 기록 파일이 있음', json.load(open(os.path.join(ROOT, 'versions/v0.1/manifest.json'))) == made)
expect('같은 이름으로 다시 만들 수 없음', 'cust', 'POST', f'{D}/versions', 409, {'id': 'v0.1', 'title': '다시'})
st = expect('버전을 만든 뒤 상태', 'cust', 'GET', D, 200)
check('작업본이 버전과 같다고 알림', st['sameAs'] == 'v0.1' and [v['id'] for v in st['versions']] == ['v0.1'], st)
state = expect('검토 상태', 'cust', 'GET', '/p/second/api/state', 200)
check('버전과 작업본이 함께 보임', [v['id'] for v in state['versions']] == ['v0.1', 'work'], state['versions'])
expect('버전의 화면이 열림', 'cust', 'GET', '/p/second/v/v0.1/screens/ex-010.html', 200)

# 작업본을 일부러 망가뜨린다
path = os.path.join(ROOT, 'design/model.json')
model = json.load(open(path))
del model['screens'][0]['elements'][0]['desc']
model['rules'][0]['text'] = 'Claude 가 정한 값'
json.dump(model, open(path, 'w'), ensure_ascii=False)
res = expect('망가뜨린 작업본 검사', 'cust', 'POST', f'{D}/check', 200, {})
check('빠진 설명과 내부 표기를 잡음', not res['passed'] and res['summary'] == '검사 실패 2건' and any("'desc' 가 비어 있음" in e for e in res['errors']) and any("내부 표기 'Claude'" in e for e in res['errors']), res)
expect('검사를 통과하지 못하면 버전을 만들지 않음', 'cust', 'POST', f'{D}/versions', 422, {'id': 'v0.2', 'title': '둘째', 'basedOn': 'v0.1'})
check('만들다 만 폴더가 남지 않음', sorted(os.listdir(os.path.join(ROOT, 'versions'))) == ['v0.1'], os.listdir(os.path.join(ROOT, 'versions')))
st = expect('고친 뒤 상태', 'cust', 'GET', D, 200)
check('버전으로 남기지 않은 변경이 있다고 알림', st['sameAs'] is None, st)
expect('남기지 않은 변경이 있으면 되돌리기 전에 물음', 'cust', 'POST', f'{D}/checkout', 409, {'id': 'v0.1'})
expect('없는 버전으로는 되돌릴 수 없음', 'cust', 'POST', f'{D}/checkout', 400, {'id': 'v9', 'force': True})
st = expect('변경을 버리고 되돌림', 'cust', 'POST', f'{D}/checkout', 200, {'id': 'v0.1', 'force': True})
check('되돌린 작업본이 버전과 같음', st['sameAs'] == 'v0.1' and not os.path.exists(os.path.join(ROOT, 'design/manifest.json')), st)
check('되돌리다 만 폴더가 남지 않음', not [n for n in os.listdir(ROOT) if n.startswith('.design-')], os.listdir(ROOT))
v = expect('버전이 만든 뒤 바뀌지 않았는지 봄', 'cust', 'GET', f'{D}/verify', 200)
check('바뀐 버전이 없음', v == {'versions': 1, 'changed': []}, v)
css = os.path.join(ROOT, 'versions/v0.1/assets/base.css')
keep = open(css).read()
open(css, 'a').write('/* 몰래 고침 */')
check('만든 뒤 고친 버전을 잡음', call('cust', 'GET', f'{D}/verify')[1]['changed'] == ['v0.1'])
open(css, 'w').write(keep)

# ---- 문서 내보내기
docs = expect('설계 문서를 내보냄', 'cust', 'GET', '/api/projects/second/versions/v0.1/docs', 200)
check('원본에서 뽑는 문서 다섯 종', [f['name'][:2] for f in docs['files']] == ['02', '03', '04', '05', '08'] and docs['files'][3]['text'].startswith('# 화면 정의서'), [f['name'] for f in docs['files']])
docs = expect('고객이 ISOS 문서를 내보냄', 'cust', 'GET', '/api/projects/isos/versions/v0.25/docs', 200)
check('글 문서와 추적표까지 열한 종, 그림 포함, 내부 메모 없음', len(docs['files']) == 11 and docs['figures'] and not any(':::internal' in f['text'] or '내부 메모' in f['text'] for f in docs['files']), (len(docs['files']), len(docs['figures'])))
expect('고객은 내부용으로 내보낼 수 없음', 'cust', 'GET', '/api/projects/isos/versions/v0.25/docs?view=internal', 403)
internal = expect('개발자가 내부용으로 내보냄', 'dev', 'GET', '/api/projects/isos/versions/v0.25/docs?view=internal', 200)
check('내부용에는 내부 메모가 붙음', any('내부 메모' in f['text'] for f in internal['files']))
expect('없는 버전은 내보낼 수 없음', 'dev', 'GET', '/api/projects/isos/versions/v9/docs', 404)

# ---- 권한: 고객은 설계 작업을 할 수 없고, 개발자는 할 수 있다
I = '/api/projects/isos/design'
expect('고객은 설계 작업 상태를 볼 수 없음', 'cust', 'GET', I, 403)
expect('고객은 검사를 돌릴 수 없음', 'cust', 'POST', f'{I}/check', 403, {})
expect('고객은 버전을 만들 수 없음', 'cust', 'POST', f'{I}/versions', 403, {'id': 'v9', 'title': 'x'})
st = expect('개발자: 설계 작업 상태', 'dev', 'GET', I, 200)
check('기존 도구로 만든 버전과 작업본을 그대로 읽음', st['sameAs'] == 'v0.25' and [v['id'] for v in st['versions']] == ['v0.1', 'v0.25'] and st['folder'], st)
expect('개발자는 설계 원본을 새로 만들 수 없음(이미 있고, 설정 권한도 없음)', 'dev', 'POST', f'{I}/init', 403, {})
res = expect('개발자가 ISOS 작업본을 검사', 'dev', 'POST', f'{I}/check', 200, {})
check('ISOS 작업본이 통과', res['passed'] and '화면 42' in res['summary'], res['summary'])
menus = {w: [m['id'] for m in call(w, 'GET', '/api/projects/isos')[1]['menu']] for w in ('admin', 'dev', 'cust')}
check('설계 작업 메뉴는 개발자와 관리자에게만', 'work' in menus['admin'] and 'work' in menus['dev'] and 'work' not in menus['cust'], menus)

# ---- 처리 결과 적기
S = 'S-20261117-01'
R = f'/api/projects/isos/responses/{S}'
ok = {'plan': '코멘트 1건 반영', 'resultVersion': 'v0.25', 'items': {'C-001': {'status': '반영', 'version': 'v0.25', 'note': '기관 카드 맨 앞에 기관 이미지를 둠', 'refs': ['UI-PT-210-05']}}}
expect('고객은 처리 결과를 적을 수 없음', 'cust', 'PUT', R, 403, ok)
expect('확정본에 없는 코멘트는 거절', 'dev', 'PUT', R, 400, {**ok, 'items': {'C-999': ok['items']['C-001']}})
expect('처리 구분이 틀리면 거절', 'dev', 'PUT', R, 400, {**ok, 'items': {'C-001': {**ok['items']['C-001'], 'status': '완료'}}})
expect('글이 없으면 거절', 'dev', 'PUT', R, 400, {**ok, 'items': {'C-001': {'status': '보류', 'note': ' '}}})
expect('없는 버전은 거절', 'dev', 'PUT', R, 400, {**ok, 'items': {'C-001': {**ok['items']['C-001'], 'version': 'v9'}}})
expect('내부 표기가 있으면 거절', 'dev', 'PUT', R, 400, {**ok, 'items': {'C-001': {**ok['items']['C-001'], 'note': 'Claude 가 고침'}}})
expect('한 건도 없으면 거절', 'dev', 'PUT', R, 400, {**ok, 'items': {}})
saved = expect('개발자가 처리 결과를 적음', 'dev', 'PUT', R, 200, ok)
check('기존 도구와 같은 모양으로 남음', list(saved) == ['sessionId', 'plan', 'resultVersion', 'respondedAt', 'items'] and saved['items']['C-001'] == ok['items']['C-001'], saved)
sess = expect('고객이 세션을 봄', 'cust', 'GET', f'/p/isos/api/sessions/{S}', 200)
check('처리 결과가 코멘트 아래에 보임', sess['responses']['items']['C-001']['note'] == '기관 카드 맨 앞에 기관 이미지를 둠', sess['responses'])
new = expect('진행 중인 세션을 만듦', 'admin', 'POST', '/p/isos/api/sessions', 201, {'versionId': 'v0.25', 'title': '처리 결과 시험', 'date': '2026-11-22', 'owner': '시험 관리자'})
expect('확정하지 않은 세션에는 처리 결과를 적을 수 없음', 'dev', 'PUT', f'/api/projects/isos/responses/{new["id"]}', 409, ok)
expect('시험 세션을 폐기', 'admin', 'POST', f'/p/isos/api/sessions/{new["id"]}/discard', 200, {'reason': '시험'})

# ---- 폴더가 없는 프로젝트
expect('폴더 없이 프로젝트를 만듦', 'admin', 'POST', '/api/projects', 201, {'slug': 'nofolder', 'name': '폴더 없는 프로젝트'})
st = expect('폴더가 없는 프로젝트의 상태', 'admin', 'GET', '/api/projects/nofolder/design', 200)
check('작업할 수 없다고 알림', (st['source'], st['canWork'], st['canInit']) == ('none', False, False), st)
no_check = expect('폴더가 없으면 검사할 수 없음', 'admin', 'POST', '/api/projects/nofolder/design/check', 409, {})
expect('폴더가 없으면 설계 원본을 만들 수 없음', 'admin', 'POST', '/api/projects/nofolder/design/init', 409, {})
# 설계 원본이 없을 때의 안내는 화면마다 같은 문구다(이 서버는 이 컴퓨터 서버가 아니므로 관리자에게 요청하라고 알린다)
REMOTE_NO_DESIGN = '관리자에게 설계 폴더 지정이나 설계 저장소 연결을 요청하십시오'
_, no_state = call('admin', 'GET', '/p/nofolder/api/state')
_, no_draft = call('admin', 'POST', '/api/projects/nofolder/analysis/draft', {'writeToFolder': True})
_, no_spec = call('admin', 'GET', '/api/projects/nofolder/versions/work/spec')
ready = expect('설계 원본이 없는 프로젝트의 인프라 준비 요약도 200', 'admin', 'GET', '/api/projects/nofolder/infra/readiness', 200)
check('빈 요약(설계 기준·감사·빠진 운영 의존성 없음, 로컬 AWS 확인 전, 개발 코드 저장소·PR 없음)',
      ready == {'version': '', 'treeHash': '', 'contentHash': '', 'auditCounts': [0, 0, 0], 'missingOps': [], 'localSmoke': 'not_run', 'codeRepoReady': False, 'lastPr': None}, ready)
check('설계 원본이 없으면 기준(?version=)을 주어도 같은 빈 요약', call('admin', 'GET', '/api/projects/nofolder/infra/readiness?version=work') == (200, ready))
no_pr = expect('개발 코드 저장소가 없으면 인프라 PR 을 막음', 'admin', 'POST', '/api/projects/nofolder/infra/pr', 409, {})
check('개발 코드 저장소부터 연결하라고 알림', '[저장소]에서 쓰임을 개발 코드로 연결' in str((no_pr or {}).get('error', '')), no_pr)
_, no_submit = call('admin', 'POST', '/api/projects/nofolder/design/submit-pr', {'title': '첫 설계', 'files': [{'path': 'AGENTS.md', 'contentBase64': 'eA=='}]})
check('설계 원본 저장소가 없으면 설계 작업 PR 은 Git 설계 저장소에서만 된다고 알림', 'Git 저장소에서 받는 프로젝트에서만' in str((no_submit or {}).get('error', '')), no_submit)
check('설계 원본이 없을 때 검사·검토·설계 문서 API 가 같은 안내를 냄',
      all(REMOTE_NO_DESIGN in str((x or {}).get('error', '')) for x in (no_check, no_state, no_spec))
      and '분석' in str((no_draft or {}).get('error', '')),
      {'check': no_check, 'state': no_state, 'spec': no_spec, 'draft': no_draft})

c.finish('설계 작업 시험')
