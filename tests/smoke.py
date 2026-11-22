#!/usr/bin/env python3
"""띄워 둔 FEEDEV 서버에 요청을 보내 역할별 권한과 검토 흐름을 확인한다.

준비(시험용 DB와 프로젝트 사본에서 한다. 실제 세션 기록에 시험 세션이 섞이지 않게):
  계정 admin@/dev@/cust@/other@test.example, 프로젝트 isos(개발자 dev, 고객 cust)와 second(관리자 cust)
쓰는 법: python3 tests/smoke.py http://127.0.0.1:4321
"""
import json, sys, urllib.request, urllib.error

from helpers import Client

c = Client(sys.argv[1])
c.login_all()
BASE, TOKENS, results = c.base, c.tokens, c.results
call, check, expect = c.call, c.check, c.expect

P = '/p/isos/api'
# ---- 로그인과 메뉴
expect('로그인 없이 내 정보를 볼 수 없음', None, 'GET', '/api/me', 401)
expect('틀린 비밀번호는 거절', None, 'POST', '/api/auth/login', 401, {'email': 'admin@test.example', 'password': 'x'})
menus = {w: [m['id'] for m in expect(f'{w}: 프로젝트 정보', w, 'GET', '/api/projects/isos', 200)['menu']] for w in ('admin', 'dev', 'cust')}
check('관리자 메뉴에 구성원·설정이 있음', {'members', 'settings', 'review', 'feedback'} <= set(menus['admin']), menus['admin'])
check('개발자 메뉴에 구성원·설정이 없고 확정된 피드백이 있음', 'members' not in menus['dev'] and 'settings' not in menus['dev'] and 'feedback' in menus['dev'], menus['dev'])
check('고객 메뉴는 개요와 설계 검토뿐', menus['cust'] == ['overview', 'review'], menus['cust'])
me = expect('고객: 내 정보', 'cust', 'GET', '/api/me', 200)
check('같은 사람이 프로젝트마다 역할이 다름', {p['slug']: p['roleId'] for p in me['projects']} == {'isos': 'customer', 'second': 'admin'}, me['projects'])
expect('구성원이 아니면 없는 프로젝트로 답함', 'other', 'GET', '/api/projects/isos', 404)
expect('구성원이 아니면 검토 상태도 볼 수 없음', 'other', 'GET', f'{P}/state', 404)
expect('다른 프로젝트의 구성원은 이 프로젝트를 볼 수 없음', 'dev', 'GET', '/api/projects/second', 404)

# ---- 내부 메모
m = expect('개발자: 내부용 원본', 'dev', 'GET', f'{P}/versions/v0.25/model?view=internal', 200)
check('개발자의 내부용 보기에는 내부 메모가 있음', '"internal"' in json.dumps(m))
m = expect('고객: 내부용을 달라고 해도', 'cust', 'GET', f'{P}/versions/v0.25/model?view=internal', 200)
check('고객에게는 내부 메모가 가지 않음', '"internal"' not in json.dumps(m))
prose = expect('고객: 글 문서', 'cust', 'GET', f'{P}/versions/v0.25/prose?view=internal', 200)
check('고객의 글 문서에 내부 메모 묶음이 없음', all(':::internal' not in d['text'] for d in prose) and len(prose) > 0)
expect('원본 파일은 주소로 직접 열 수 없음', 'cust', 'GET', '/p/isos/v/v0.25/model.json', 404)
expect('화면 파일은 열림', 'cust', 'GET', '/p/isos/v/v0.25/screens/pt-210.html', 200)
expect('상위 폴더로 나가는 주소는 거절', 'cust', 'GET', '/p/isos/v/v0.25/screens/..%2Fmodel.json', 404)
expect('버전 이름으로 폴더를 벗어날 수 없음', 'cust', 'GET', '/p/isos/v/..%2F..%2Fdata/screens/x', 400)
expect('작업본은 설정을 켜기 전에는 없음', 'dev', 'GET', f'{P}/versions/work/model', 404)

# ---- 세션과 코멘트
new = {'versionId': 'v0.25', 'title': '시험 세션', 'date': '2026-11-22', 'attendees': '시험', 'owner': '시험 관리자'}
expect('고객은 세션을 만들 수 없음', 'cust', 'POST', f'{P}/sessions', 403, new)
expect('개발자는 세션을 만들 수 없음', 'dev', 'POST', f'{P}/sessions', 403, new)
sid = expect('관리자가 세션을 만듦', 'admin', 'POST', f'{P}/sessions', 201, new)['id']
state = expect('고객: 상태', 'cust', 'GET', f'{P}/state', 200)
check('새 세션이 회의 세션이 됨', state['meetingSession'] == sid, state['meetingSession'])
check('고객은 회의용 보기', state['meeting'] is True and state['viewer']['role'] == 'member')
target = {'type': 'element', 'id': 'UI-PT-210-03', 'label': '기관 목록', 'screen': 'UI-PT-210', 'state': 'normal'}
c1 = expect('고객이 코멘트를 닮', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 201, {'target': target, 'text': '고객 의견', 'kind': '의견', 'speaker': '고객', 'internal': True})
check('고객은 내부 메모로 표시할 수 없음', c1['internal'] is False)
check('작성자가 로그인한 사람으로 남음', c1['author'] == {'login': 'cust@test.example', 'name': '시험 고객'}, c1['author'])
c2 = expect('개발자가 내부 메모 코멘트를 닮', 'dev', 'POST', f'{P}/sessions/{sid}/comments', 201, {'target': target, 'text': '내부 검토 메모', 'kind': '질문', 'speaker': '우리', 'internal': True})
check('개발자는 내부 메모로 표시할 수 있음', c2['internal'] is True)
s = expect('고객: 세션 보기', 'cust', 'GET', f'{P}/sessions/{sid}', 200)
check('고객에게 내부 메모 코멘트가 보이지 않고 건수만 알림', [c['id'] for c in s['comments']] == [c1['id']] and s['hiddenInternal'] == 1, s)
listed = [x for x in expect('고객: 상태', 'cust', 'GET', f'{P}/state', 200)['sessions'] if x['id'] == sid][0]
check('세션 목록의 건수에도 내부 메모가 빠짐', listed['count'] == 1, listed)
expect('고객은 보이지 않는 코멘트를 고칠 수 없음', 'cust', 'PATCH', f'{P}/sessions/{sid}/comments/{c2["id"]}', 404, {'text': 'x'})
expect('개발자는 남의 코멘트를 고칠 수 없음', 'dev', 'PATCH', f'{P}/sessions/{sid}/comments/{c1["id"]}', 403, {'text': 'x'})
expect('개발자는 남의 코멘트를 지울 수 없음', 'dev', 'DELETE', f'{P}/sessions/{sid}/comments/{c1["id"]}', 403)
expect('고객은 자기 코멘트를 고침', 'cust', 'PATCH', f'{P}/sessions/{sid}/comments/{c1["id"]}', 200, {'text': '고객 의견(수정)'})
expect('고객은 공유 여부를 정할 수 없음', 'cust', 'PATCH', f'{P}/sessions/{sid}/comments/{c1["id"]}', 403, {'include': False})
expect('관리자는 남의 코멘트를 고치고 공유에서 뺌', 'admin', 'PATCH', f'{P}/sessions/{sid}/comments/{c2["id"]}', 200, {'include': False})
expect('종류가 틀린 코멘트는 거절', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 400, {'target': target, 'text': 'x', 'kind': '없는 종류', 'speaker': '고객'})
expect('대상이 없는 코멘트는 거절', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 400, {'text': 'x', 'kind': '의견', 'speaker': '고객'})

# ---- 확정 · 공유
expect('개발자는 확정할 수 없음', 'dev', 'POST', f'{P}/sessions/{sid}/share', 403, {})
expect('확정 전에는 확정된 피드백에 없음', 'dev', 'GET', '/api/projects/isos/inbox', 200)
shared = expect('관리자가 확정해 공유', 'admin', 'POST', f'{P}/sessions/{sid}/share', 200, {})
check('세션이 공유 상태가 됨', shared['status'] == 'shared')
expect('공유한 세션에는 코멘트를 달 수 없음', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 409, {'target': target, 'text': 'x', 'kind': '의견', 'speaker': '고객'})
inbox = expect('개발자가 확정된 피드백을 읽음', 'dev', 'GET', '/api/projects/isos/inbox', 200)
item = [x for x in inbox if x['sessionId'] == sid]
check('확정본에 공유한 코멘트만 들어감', len(item) == 1 and item[0]['count'] == 1 and '고객 의견(수정)' in item[0]['markdown'] and '내부 검토 메모' not in item[0]['markdown'], item)
expect('고객은 확정된 피드백 메뉴를 쓸 수 없음', 'cust', 'GET', '/api/projects/isos/inbox', 403)
expect('관리자가 공유를 취소', 'admin', 'POST', f'{P}/sessions/{sid}/unshare', 200, {})
expect('관리자가 세션을 폐기', 'admin', 'POST', f'{P}/sessions/{sid}/discard', 200, {'reason': '시험'})
expect('없는 동작은 없는 주소', 'admin', 'POST', f'{P}/sessions/{sid}/explode', 404, {})
state = expect('고객: 상태', 'cust', 'GET', f'{P}/state', 200)
check('폐기한 세션은 회의 세션으로 알리지 않음', state['meetingSession'] is None, state['meetingSession'])

# ---- 설정: 고객에게 보일 버전, 작업본
expect('개발자는 프로젝트 설정을 바꿀 수 없음', 'dev', 'PATCH', '/api/projects/isos', 403, {'name': 'x'})
expect('관리자가 고객에게 보일 버전을 정하고 작업본을 켬', 'admin', 'PATCH', '/api/projects/isos', 200, {'settings': {'showWork': True, 'customerVersions': ['v0.25']}})
vs = lambda w: [v['id'] for v in call(w, 'GET', f'{P}/state')[1]['versions']]
check('고객에게는 정한 버전만 보임', vs('cust') == ['v0.25'], vs('cust'))
check('개발자에게는 모든 버전과 작업본이 보임', vs('dev') == ['v0.1', 'v0.25', 'work'], vs('dev'))
expect('고객은 가린 버전을 주소로도 열 수 없음', 'cust', 'GET', '/p/isos/v/v0.1/screens/pt-210.html', 404)
expect('고객은 작업본을 열 수 없음', 'cust', 'GET', f'{P}/versions/work/model', 404)
check('고객에게는 가린 버전의 세션도 보이지 않음', all(x['versionId'] == 'v0.25' for x in call('cust', 'GET', f'{P}/state')[1]['sessions']))
expect('고객은 가린 버전의 세션을 번호로도 열 수 없음', 'cust', 'GET', f'{P}/sessions/S-20261117-01', 404)
expect('설정을 되돌림', 'admin', 'PATCH', '/api/projects/isos', 200, {'settings': {'showWork': False, 'customerVersions': []}})

# ---- 구성원과 계정
expect('개발자는 구성원 목록을 볼 수 없음', 'dev', 'GET', '/api/projects/isos/members', 403)
members = expect('관리자가 구성원 목록을 봄', 'admin', 'GET', '/api/projects/isos/members', 200)
check('구성원에 개발자와 고객이 있음', {m['email']: m['roleId'] for m in members} == {'dev@test.example': 'developer', 'cust@test.example': 'customer'}, members)
expect('없는 계정은 구성원으로 넣을 수 없음', 'admin', 'POST', '/api/projects/isos/members', 404, {'email': 'nobody@test.example', 'roleId': 'customer'})
expect('없는 역할은 거절', 'admin', 'POST', '/api/projects/isos/members', 400, {'email': 'other@test.example', 'roleId': 'boss'})
expect('관리자가 구성원을 넣음', 'admin', 'POST', '/api/projects/isos/members', 200, {'email': 'other@test.example', 'roleId': 'customer'})
expect('넣은 사람이 프로젝트를 봄', 'other', 'GET', '/api/projects/isos', 200)
other_id = [m['userId'] for m in call('admin', 'GET', '/api/projects/isos/members')[1] if m['email'] == 'other@test.example'][0]
expect('관리자가 구성원을 뺌', 'admin', 'DELETE', f'/api/projects/isos/members/{other_id}', 200)
expect('뺀 사람은 프로젝트를 볼 수 없음', 'other', 'GET', '/api/projects/isos', 404)
cust_id = me['user']['id']
expect('프로젝트의 마지막 관리자는 뺄 수 없음', 'cust', 'DELETE', f'/api/projects/second/members/{cust_id}', 409)
expect('일반 계정은 계정 목록을 볼 수 없음', 'dev', 'GET', '/api/users', 403)
expect('일반 계정은 계정을 만들 수 없음', 'dev', 'POST', '/api/users', 403, {'email': 'a@test.example', 'name': 'a', 'password': 'long-password-1'})
expect('일반 계정은 프로젝트를 만들 수 없음', 'dev', 'POST', '/api/projects', 403, {'slug': 'x', 'name': 'x', 'rootPath': '/tmp'})
expect('짧은 비밀번호는 거절', 'admin', 'POST', '/api/users', 400, {'email': 'short@test.example', 'name': 'a', 'password': 'short'})
expect('남의 계정을 스스로 바꿀 수 없음', 'dev', 'PATCH', f'/api/users/{cust_id}', 403, {'name': '바꿈'})
expect('스스로 시스템 관리자가 될 수 없음', 'cust', 'PATCH', f'/api/users/{cust_id}', 403, {'systemAdmin': True})

# ---- 비밀번호 바꾸기
from helpers import PASSWORDS
dev_id = call('dev', 'GET', '/api/me')[1]['user']['id']
login = lambda pw: {'email': 'dev@test.example', 'password': pw, 'client': 'desktop'}
expect('자기 비밀번호는 지금 비밀번호 없이 바꿀 수 없음', 'dev', 'PATCH', f'/api/users/{dev_id}', 400, {'password': 'new-dev-pass-0001'})
expect('지금 비밀번호가 틀리면 바꿀 수 없음', 'dev', 'PATCH', f'/api/users/{dev_id}', 403, {'password': 'new-dev-pass-0001', 'currentPassword': 'wrong-password'})
expect('지금 비밀번호가 맞으면 바꿈', 'dev', 'PATCH', f'/api/users/{dev_id}', 200, {'password': 'new-dev-pass-0001', 'currentPassword': PASSWORDS['dev']})
expect('바꾼 화면의 로그인은 그대로 남음', 'dev', 'GET', '/api/me', 200)
expect('예전 비밀번호로는 로그인할 수 없음', None, 'POST', '/api/auth/login', 401, login(PASSWORDS['dev']))
expect('새 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, login('new-dev-pass-0001'))
expect('관리자는 남의 비밀번호를 지금 비밀번호 없이 다시 정함', 'admin', 'PATCH', f'/api/users/{dev_id}', 200, {'password': PASSWORDS['dev']})
expect('관리자가 다시 정하면 그 사람의 열린 로그인이 모두 닫힘', 'dev', 'GET', '/api/me', 401)
TOKENS['dev'] = expect('다시 정한 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, login(PASSWORDS['dev']))['token']

# ---- 자료실
expect('고객은 자료실을 볼 수 없음', 'cust', 'GET', '/api/projects/isos/files', 403)
up = expect('개발자가 자료를 올림', 'dev', 'POST', '/api/projects/isos/files?name=RFP%20%EC%8B%9C%ED%97%98.txt&category=rfp', 201, raw='시험 자료'.encode(), headers={'content-type': 'text/plain'})
files = expect('개발자가 자료 목록을 봄', 'dev', 'GET', '/api/projects/isos/files', 200)
check('올린 자료가 목록에 있음', any(f['id'] == up['id'] and f['name'] == 'RFP 시험.txt' and f['category'] == 'rfp' for f in files), files)
status, body = call('dev', 'GET', f'/api/projects/isos/files/{up["id"]}')
check('올린 내용 그대로 내려받음', status == 200 and body == '시험 자료'.encode(), (status, body))
expect('다른 프로젝트의 주소로는 내려받을 수 없음', 'cust', 'GET', f'/api/projects/second/files/{up["id"]}', 404)
expect('구분이 틀린 자료는 거절', 'dev', 'POST', '/api/projects/isos/files?name=a&category=virus', 400, raw=b'x')
expect('자료를 지움', 'dev', 'DELETE', f'/api/projects/isos/files/{up["id"]}', 200)

# ---- 다른 사이트가 보낸 요청, 웹뷰 로그인 표
expect('다른 사이트에서 보낸 바꾸는 요청은 거절', 'admin', 'POST', f'{P}/sessions', 403, new, headers={'origin': 'https://evil.example'})
ticket = expect('웹뷰 로그인 표를 받음', 'cust', 'POST', '/api/auth/ticket', 200, {})['ticket']


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


opener = urllib.request.build_opener(NoRedirect)
def use(t, nxt):
    try:
        opener.open(f'{BASE}/auth/ticket/{t}?next={nxt}')
    except urllib.error.HTTPError as err:
        return err.code, err.headers.get('location'), err.headers.get('set-cookie') or ''
code, loc, cookie = use(ticket, '//evil.example/')
check('표로 쿠키를 받고, 밖으로 보내는 주소는 무시함', code == 303 and loc == '/' and 'HttpOnly' in cookie and 'SameSite=Strict' in cookie, (code, loc, cookie[:40]))
check('표는 한 번만 쓸 수 있음', use(ticket, '/')[0] == 403)
expect('로그아웃', 'other', 'POST', '/api/auth/logout', 200, {})
expect('로그아웃한 토큰은 쓸 수 없음', 'other', 'GET', '/api/me', 401)

c.finish('서버 시험')
