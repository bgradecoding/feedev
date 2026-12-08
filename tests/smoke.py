#!/usr/bin/env python3
"""띄워 둔 FEEDEV 서버에 요청을 보내 역할별 권한과 검토 흐름을 확인한다.

준비(시험용 DB와 프로젝트 사본에서 한다. 실제 세션 기록에 시험 세션이 섞이지 않게):
  계정 admin@/dev@/cust@/other@test.example, 프로젝트 isos(개발자 dev, 고객 cust)와 second(관리자 cust)
쓰는 법: python3 tests/smoke.py http://127.0.0.1:4321
"""
import http.client, json, os, re, subprocess, sys, urllib.parse, urllib.request, urllib.error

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
check('고객은 코멘트를 달 수 있다고 화면에 알림', state['viewer'].get('canComment') is True, state['viewer'])
leak = expect('고객이 내부 메모로 보내면 말없이 버리지 않고 거절', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 400, {'target': target, 'text': '(우리끼리 메모) 견적 다시', 'kind': '의견', 'speaker': '고객', 'internal': True})
check('내부 메모는 내부용 보기 권한이 있는 사람만 쓴다고 알림', '내부용 보기 권한' in leak.get('error', ''), leak)
check('거절한 글은 세션에 남지 않음', all('우리끼리' not in x['text'] for x in call('admin', 'GET', f'{P}/sessions/{sid}')[1]['comments']))
c1 = expect('고객이 코멘트를 닮', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 201, {'target': target, 'text': '고객 의견', 'kind': '의견', 'speaker': '우리'})
check('고객의 코멘트는 내부 메모가 아니고, 보낸 발언자와 상관없이 늘 고객의 말로 남음', c1['internal'] is False and c1['speaker'] == '고객', c1)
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
# 공유에서 뺀 코멘트는 고객이 받는 응답에서도 빠진다(웹이 거르는 데만 기대지 않는다)
c3 = expect('고객이 뒤에 철회할 코멘트를 닮', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 201, {'target': target, 'text': '철회할 요청: 목록 색 바꾸기', 'kind': '의견', 'speaker': '고객'})
expect('관리자가 그 코멘트를 공유에서 뺌', 'admin', 'PATCH', f'{P}/sessions/{sid}/comments/{c3["id"]}', 200, {'include': False})
s = expect('고객: 공유에서 뺀 코멘트가 있는 세션', 'cust', 'GET', f'{P}/sessions/{sid}', 200)
check('고객이 받는 세션에는 공유에서 뺀 코멘트가 없고 그 건수도 알리지 않음', [x['id'] for x in s['comments']] == [c1['id']] and s['hiddenInternal'] == 1 and '철회할 요청' not in json.dumps(s, ensure_ascii=False), s)
listed = [x for x in expect('고객: 상태', 'cust', 'GET', f'{P}/state', 200)['sessions'] if x['id'] == sid][0]
check('고객의 세션 목록 건수에서도 공유에서 뺀 코멘트가 빠짐', listed['count'] == 1, listed)
expect('고객은 공유에서 뺀 코멘트를 고칠 수 없음(없는 코멘트로 답함)', 'cust', 'PATCH', f'{P}/sessions/{sid}/comments/{c3["id"]}', 404, {'text': '다시 고침'})
ours = expect('개발자: 같은 세션', 'dev', 'GET', f'{P}/sessions/{sid}', 200)
check('내부용 보기는 공유에서 뺀 코멘트도 받음(공유 제외 표시는 화면이 함)', any(x['id'] == c3['id'] and x['include'] is False for x in ours['comments']) and len(ours['comments']) == 3, ours['comments'])
check('개발자의 세션 목록 건수에는 모두 셈', [x for x in call('dev', 'GET', f'{P}/state')[1]['sessions'] if x['id'] == sid][0]['count'] == 3)

# ---- 확정 · 공유
expect('개발자는 확정할 수 없음', 'dev', 'POST', f'{P}/sessions/{sid}/share', 403, {})
expect('확정 전에는 확정된 피드백에 없음', 'dev', 'GET', '/api/projects/isos/inbox', 200)
shared = expect('관리자가 확정해 공유', 'admin', 'POST', f'{P}/sessions/{sid}/share', 200, {})
check('세션이 공유 상태가 됨', shared['status'] == 'shared')
expect('공유한 세션에는 코멘트를 달 수 없음', 'cust', 'POST', f'{P}/sessions/{sid}/comments', 409, {'target': target, 'text': 'x', 'kind': '의견', 'speaker': '고객'})
inbox = expect('개발자가 확정된 피드백을 읽음', 'dev', 'GET', '/api/projects/isos/inbox', 200)
item = [x for x in inbox if x['sessionId'] == sid]
check('확정본에 공유한 코멘트만 들어감', len(item) == 1 and item[0]['count'] == 1 and '고객 의견(수정)' in item[0]['markdown'] and '내부 검토 메모' not in item[0]['markdown'] and '철회할 요청' not in item[0]['markdown'], item)
s = expect('고객: 확정한 세션', 'cust', 'GET', f'{P}/sessions/{sid}', 200)
check('고객이 받는 확정 세션에는 확정본에 든 코멘트만 남음', s['status'] == 'shared' and [x['id'] for x in s['comments']] == [c1['id']], s['comments'])
expect('고객은 확정된 피드백 메뉴를 쓸 수 없음', 'cust', 'GET', '/api/projects/isos/inbox', 403)
expect('관리자가 공유를 취소', 'admin', 'POST', f'{P}/sessions/{sid}/unshare', 200, {})
expect('관리자가 세션을 폐기', 'admin', 'POST', f'{P}/sessions/{sid}/discard', 200, {'reason': '시험'})
expect('없는 동작은 없는 주소', 'admin', 'POST', f'{P}/sessions/{sid}/explode', 404, {})
state = expect('고객: 상태', 'cust', 'GET', f'{P}/state', 200)
check('폐기한 세션은 회의 세션으로 알리지 않음', state['meetingSession'] is None, state['meetingSession'])

# ---- 고객이 받는 버전 기록: 버전 메모는 내부용 보기에만
check('고객이 받는 버전 기록에는 버전 메모가 없음', len(state['versions']) == 2 and all('note' not in v for v in state['versions']), state['versions'])
dev_versions = expect('개발자: 상태', 'dev', 'GET', f'{P}/state', 200)['versions']
check('개발자는 버전 메모를 봄', [v.get('note') for v in dev_versions if v['id'] == 'v0.1'] == ['환자 5화면, 의료진 2화면'], dev_versions)

# ---- 코멘트 삭제 기록, 내부 메모의 처리 결과(고객이 받는 세션 응답에 실리지 않음)
s2 = expect('관리자가 처리 결과 시험 세션을 만듦', 'admin', 'POST', f'{P}/sessions', 201, {**new, 'title': '처리 결과 시험'})['id']
cc = expect('고객 코멘트', 'cust', 'POST', f'{P}/sessions/{s2}/comments', 201, {'target': target, 'text': '목록에 기관 수를 보여 주세요', 'kind': '의견', 'speaker': '고객'})
ci = expect('개발자 내부 메모', 'dev', 'POST', f'{P}/sessions/{s2}/comments', 201, {'target': target, 'text': '내부 메모: 원가 문제로 미룸', 'kind': '의견', 'speaker': '우리', 'internal': True})
check('개발자는 고른 발언자와 내부 메모 표시가 그대로 남음', ci['speaker'] == '우리' and ci['internal'] is True, ci)
gone = expect('고객이 지울 코멘트', 'cust', 'POST', f'{P}/sessions/{s2}/comments', 201, {'target': target, 'text': '잘못 적은 코멘트입니다', 'kind': '질문', 'speaker': '고객'})
expect('고객이 자기 코멘트를 지움', 'cust', 'DELETE', f'{P}/sessions/{s2}/comments/{gone["id"]}', 200)
gone_i = expect('개발자가 지울 내부 메모', 'dev', 'POST', f'{P}/sessions/{s2}/comments', 201, {'target': target, 'text': '내부 메모: 지울 것', 'kind': '의견', 'speaker': '우리', 'internal': True})
expect('개발자가 자기 내부 메모를 지움', 'dev', 'DELETE', f'{P}/sessions/{s2}/comments/{gone_i["id"]}', 200)
log = expect('관리자: 세션 기록', 'admin', 'GET', f'{P}/sessions/{s2}', 200)['log']
row = [e for e in log if e.get('comment') == gone['id']]
check('지운 코멘트의 번호·글 앞부분·지운 사람·시각이 세션 기록에 남음', len(row) == 1 and '잘못 적은 코멘트입니다' in row[0]['event'] and row[0]['by'] == 'cust@test.example' and row[0].get('at'), log)
check('내부 메모를 지운 기록도 내부용 보기에는 남음', any(e.get('comment') == gone_i['id'] for e in log), log)
cust_log = expect('고객: 세션 기록', 'cust', 'GET', f'{P}/sessions/{s2}', 200)['log']
check('내부 메모를 지운 기록은 고객에게 보이지 않음', any(e.get('comment') == gone['id'] for e in cust_log) and all(e.get('comment') != gone_i['id'] and '지울 것' not in e['event'] for e in cust_log), cust_log)
if os.environ.get('DATABASE_URL', '').startswith('postgres'):
    audit_q = ("select u.email || ' ' || (a.detail->>'session') || ' ' || (a.detail->>'comment') || ' ' || coalesce(a.detail->>'text', '-') from audit_log a join users u on u.id = a.user_id "
               f"where a.action = 'comment.delete' and a.detail->>'session' = '{s2}' order by a.id")
    audited = subprocess.run(['psql', '-d', os.environ['DATABASE_URL'], '-Atqc', audit_q], capture_output=True, text=True)
    check('코멘트 삭제는 서버 감사 기록에도 남음(지운 사람·세션·번호, 글은 남기지 않음)',
          audited.returncode == 0 and audited.stdout.split('\n')[:2] == [f"cust@test.example {s2} {gone['id']} -", f"dev@test.example {s2} {gone_i['id']} -"],
          audited.stdout + audited.stderr)
else:
    print('건너뜀 · DATABASE_URL 이 없어 코멘트 삭제 감사 기록을 세지 않음')
expect('관리자가 확정해 공유', 'admin', 'POST', f'{P}/sessions/{s2}/share', 200, {})
R2 = f'/api/projects/isos/responses/{s2}'
answer = lambda note: {'plan': '코멘트 2건 처리', 'items': {cc['id']: {'status': '반영', 'note': '목록 위에 기관 수를 보임'}, ci['id']: {'status': '보류', 'note': note}}}
expect('내부 메모의 처리 결과는 글이 없어도 받음', 'dev', 'PUT', R2, 200, answer(''))
expect('내부 메모의 처리 결과에는 내부 표기를 써도 받음(고객에게 가지 않음)', 'dev', 'PUT', R2, 200, answer('Codex 리뷰 뒤 다시 봄'))
expect('고객에게 가는 처리 결과는 여전히 내부 표기를 막음', 'dev', 'PUT', R2, 400, {**answer(''), 'items': {cc['id']: {'status': '반영', 'note': 'Claude 가 고침'}}})
seen = expect('고객: 처리 결과가 붙은 세션', 'cust', 'GET', f'{P}/sessions/{s2}', 200)
check('고객이 받는 처리 결과에는 내부 메모의 것이 없음', list(seen['responses']['items']) == [cc['id']] and 'Codex' not in json.dumps(seen, ensure_ascii=False), seen['responses'])
check('작업 요약도 보이는 코멘트의 것으로 다시 셈', seen['responses']['plan'] == '코멘트 1건 처리(반영 1)', seen['responses'])
ours = expect('개발자: 처리 결과가 붙은 세션', 'dev', 'GET', f'{P}/sessions/{s2}', 200)
check('개발자는 처리 결과를 그대로 받음', ours['responses']['plan'] == '코멘트 2건 처리' and ours['responses']['items'][ci['id']]['note'] == 'Codex 리뷰 뒤 다시 봄', ours['responses'])
expect('처리 결과 시험 세션을 폐기', 'admin', 'POST', f'{P}/sessions/{s2}/discard', 200, {'reason': '시험'})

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
# 시스템 관리자는 프로젝트 역할과 상관없이 구성원을 관리하고, 누가 하든 마지막 관리자는 없앨 수 없다(second 의 관리자는 cust 하나)
expect('시스템 관리자가 자기를 second 의 개발자로 넣음', 'admin', 'POST', '/api/projects/second/members', 200, {'email': 'admin@test.example', 'roleId': 'developer'})
roster = expect('개발자 역할이어도 시스템 관리자는 구성원 목록을 봄', 'admin', 'GET', '/api/projects/second/members', 200)
check('second 에 관리자 cust 와 개발자인 시스템 관리자가 있음', {m['email']: m['roleId'] for m in roster} == {'cust@test.example': 'admin', 'admin@test.example': 'developer'}, roster)
menu2 = [m['id'] for m in expect('시스템 관리자가 개발자로 든 프로젝트 정보', 'admin', 'GET', '/api/projects/second', 200)['menu']]
check('시스템 관리자의 메뉴에 구성원·설정이 남음', {'members', 'settings'} <= set(menu2), menu2)
expect('시스템 관리자도 마지막 관리자의 역할은 낮출 수 없음', 'admin', 'POST', '/api/projects/second/members', 409, {'email': 'cust@test.example', 'roleId': 'developer'})
lone = expect('마지막 관리자는 스스로 역할을 낮출 수 없음', 'cust', 'POST', '/api/projects/second/members', 409, {'email': 'cust@test.example', 'roleId': 'customer'})
check('먼저 다른 사람을 관리자로 정하라고 안내함', '관리자' in lone.get('error', '') and '먼저' in lone.get('error', ''), lone)
expect('시스템 관리자가 자기를 관리자로 바꿈', 'admin', 'POST', '/api/projects/second/members', 200, {'email': 'admin@test.example', 'roleId': 'admin'})
expect('관리자가 둘이면 한 사람의 역할을 낮출 수 있음', 'admin', 'POST', '/api/projects/second/members', 200, {'email': 'cust@test.example', 'roleId': 'developer'})
expect('혼자 남은 관리자가 시스템 관리자여도 자기 역할을 낮출 수 없음', 'admin', 'POST', '/api/projects/second/members', 409, {'email': 'admin@test.example', 'roleId': 'developer'})
expect('cust 를 다시 관리자로', 'admin', 'POST', '/api/projects/second/members', 200, {'email': 'cust@test.example', 'roleId': 'admin'})
admin_id = call('admin', 'GET', '/api/me')[1]['user']['id']
expect('시스템 관리자를 second 에서 뺌', 'admin', 'DELETE', f'/api/projects/second/members/{admin_id}', 200)
check('second 는 처음처럼 관리자 cust 하나', [(m['email'], m['roleId']) for m in call('cust', 'GET', '/api/projects/second/members')[1]] == [('cust@test.example', 'admin')])
expect('일반 계정은 계정 목록을 볼 수 없음', 'dev', 'GET', '/api/users', 403)
expect('일반 계정은 계정을 만들 수 없음', 'dev', 'POST', '/api/users', 403, {'email': 'a@test.example', 'name': 'a', 'password': 'long-password-1'})
expect('일반 계정은 프로젝트를 만들 수 없음', 'dev', 'POST', '/api/projects', 403, {'slug': 'x', 'name': 'x', 'rootPath': '/tmp'})
expect('짧은 비밀번호는 거절', 'admin', 'POST', '/api/users', 400, {'email': 'short@test.example', 'name': 'a', 'password': 'short'})
expect('남의 계정을 스스로 바꿀 수 없음', 'dev', 'PATCH', f'/api/users/{cust_id}', 403, {'name': '바꿈'})
expect('스스로 시스템 관리자가 될 수 없음', 'cust', 'PATCH', f'/api/users/{cust_id}', 403, {'systemAdmin': True})

# ---- 비밀번호 바꾸기
from helpers import PASSWORDS
dev_me = call('dev', 'GET', '/api/me')[1]
dev_id = dev_me['user']['id']
check('명령 줄에서 비밀번호를 정해 만든 계정은 처음 비밀번호로 보지 않음', dev_me.get('mustChangePassword') is False, dev_me)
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

# ---- 처음 비밀번호: 관리자가 정해 준 비밀번호로 로그인하면 앱이 먼저 바꾸게 한다(X-1)
me = expect('관리자가 다시 정해 준 비밀번호로 로그인한 뒤 내 정보', 'dev', 'GET', '/api/me', 200)
check('관리자가 다시 정해 준 비밀번호는 처음 비밀번호로 알림', me.get('mustChangePassword') is True, me)
expect('본인이 자기 비밀번호를 바꿈', 'dev', 'PATCH', f'/api/users/{dev_id}', 200, {'password': 'dev-temp-pass-0002', 'currentPassword': PASSWORDS['dev']})
check('본인이 바꾸면 처음 비밀번호 표시가 꺼짐', call('dev', 'GET', '/api/me')[1].get('mustChangePassword') is False)
expect('본인이 원래 비밀번호로 되돌림(뒤 시험이 쓰는 비밀번호)', 'dev', 'PATCH', f'/api/users/{dev_id}', 200, {'password': PASSWORDS['dev'], 'currentPassword': 'dev-temp-pass-0002'})
check('본인이 다시 바꿔도 꺼진 채', call('dev', 'GET', '/api/me')[1].get('mustChangePassword') is False)
admin_me = call('admin', 'GET', '/api/me')[1]
check('관리자 자신은 처음 비밀번호로 보지 않음', admin_me.get('mustChangePassword') is False, admin_me)
made = expect('시스템 관리자가 새 계정을 만듦', 'admin', 'POST', '/api/users', 201, {'email': 'newbie@test.example', 'name': '새 구성원', 'password': 'newbie-first-pass-01'})
newbie = expect('새 계정이 처음 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, {'email': 'newbie@test.example', 'password': 'newbie-first-pass-01', 'client': 'desktop'})
c.tokens['newbie'] = newbie['token']
first = expect('새 계정의 내 정보', 'newbie', 'GET', '/api/me', 200)
check('시스템 관리자가 만든 계정은 처음 비밀번호로 알림(로그인 직후 바꾸게)', first.get('mustChangePassword') is True and first['user']['id'] == made['id'], first)
expect('처음 비밀번호를 지금 비밀번호 없이 바꿀 수는 없음', 'newbie', 'PATCH', f'/api/users/{made["id"]}', 400, {'password': 'newbie-own-pass-001'})
check('바꾸지 못했으면 표시가 그대로', call('newbie', 'GET', '/api/me')[1].get('mustChangePassword') is True)
expect('새 계정이 자기 비밀번호로 바꿈', 'newbie', 'PATCH', f'/api/users/{made["id"]}', 200, {'password': 'newbie-own-pass-001', 'currentPassword': 'newbie-first-pass-01'})
check('바꾼 뒤에는 처음 비밀번호가 아님', call('newbie', 'GET', '/api/me')[1].get('mustChangePassword') is False)
expect('관리자가 이름만 바꾸면 표시를 켜지 않음', 'admin', 'PATCH', f'/api/users/{made["id"]}', 200, {'name': '새 구성원(영업)'})
check('이름만 바뀌고 표시는 꺼진 채', call('newbie', 'GET', '/api/me')[1].get('mustChangePassword') is False)
expect('관리자가 새 계정의 비밀번호를 다시 정함', 'admin', 'PATCH', f'/api/users/{made["id"]}', 200, {'password': 'newbie-reset-pass-01'})
again = expect('다시 정해 준 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, {'email': 'newbie@test.example', 'password': 'newbie-reset-pass-01', 'client': 'web'})
c.tokens['newbie'] = again['token']
check('관리자가 다시 정해 주면 다시 처음 비밀번호로 알림', call('newbie', 'GET', '/api/me')[1].get('mustChangePassword') is True)
# 처음 비밀번호인 사람이 쿠키로 검토 화면 주소를 바로 열면 로그인 화면의 비밀번호 바꾸기로 보낸다(바꾸면 그 화면이 이 주소로 돌려보낸다).
# 데스크톱 앱의 로그인과 웹뷰 표(앱이 먼저 바꾸게 함, 웹 E2E 도 이 길)로는 그대로 연다
expect('새 계정을 isos 고객으로 잠깐 넣음', 'admin', 'POST', '/api/projects/isos/members', 200, {'email': 'newbie@test.example', 'roleId': 'customer'})


def open_raw(path, token=None):
    """주소를 열고 넘겨주기(리다이렉트)를 따라가지 않는다: (상태, 넘겨줄 주소, 쿠키, 본문)"""
    u = urllib.parse.urlsplit(BASE)
    conn = http.client.HTTPConnection(u.hostname, u.port, timeout=30)
    conn.request('GET', path, headers={'cookie': f'feedev_session={token}'} if token else {})
    res = conn.getresponse()
    body = res.read()
    conn.close()
    return res.status, res.getheader('location'), res.getheader('set-cookie') or '', body


st, loc, _, _ = open_raw('/p/isos/', c.tokens['newbie'])
check('처음 비밀번호로 브라우저에서 로그인한 사람이 검토 주소를 바로 열면 로그인 화면의 비밀번호 바꾸기로 보냄(돌아올 주소와 함께)', st == 303 and loc == '/?next=/p/isos/', (st, loc))
desk = expect('같은 사람이 앱으로 로그인', None, 'POST', '/api/auth/login', 200, {'email': 'newbie@test.example', 'password': 'newbie-reset-pass-01', 'client': 'desktop'})
st, loc, _, body = open_raw('/p/isos/', desk['token'])
check('앱 로그인으로는 검토 화면이 그대로 열림(앱이 먼저 바꾸게 함)', st == 200 and b'<html' in body.lower(), (st, loc))
nt = expect('처음 비밀번호인 사람의 웹뷰 로그인 표', 'newbie', 'POST', '/api/auth/ticket', 200, {})['ticket']
st, loc, cookie, _ = open_raw(f'/auth/ticket/{nt}?next=/p/isos/')
webview = cookie.split(';')[0].split('=', 1)[1] if cookie.startswith('feedev_session=') else ''
st2, loc2, _, body2 = open_raw('/p/isos/', webview)
check('웹뷰 표로 받은 로그인은 검토 화면이 그대로 열림(웹뷰·E2E 길이 깨지지 않음)', st == 303 and loc == '/p/isos/' and webview and st2 == 200 and b'<html' in body2.lower(), (st, loc, st2, loc2))
expect('그 사람이 브라우저에서 비밀번호를 바꿈', 'newbie', 'PATCH', f'/api/users/{made["id"]}', 200, {'password': 'newbie-final-pass-01', 'currentPassword': 'newbie-reset-pass-01'})
st, loc, _, _ = open_raw('/p/isos/', c.tokens['newbie'])
check('바꾼 뒤에는 같은 브라우저 로그인으로 검토 화면이 열림', st == 200, (st, loc))
newbie_id = [m['userId'] for m in call('admin', 'GET', '/api/projects/isos/members')[1] if m['email'] == 'newbie@test.example'][0]
expect('새 계정을 isos 에서 뺌', 'admin', 'DELETE', f'/api/projects/isos/members/{newbie_id}', 200)
status, portal = call(None, 'GET', '/')
status_js, portal_js = call(None, 'GET', '/portal.js')
check('브라우저 로그인 화면도 처음 비밀번호면 먼저 바꾸게 함(바꾸는 칸과 그 안내, 다른 계정으로 로그인하는 길이 있음)',
      status == 200 and status_js == 200 and b'id="first-password"' in portal and '처음 비밀번호입니다'.encode() in portal and b'id="first-logout"' in portal
      and b'mustChangePassword' in portal_js and b"'first-logout'" in portal_js,
      (status, status_js))
status_css, portal_css = call(None, 'GET', '/portal.css')
check('브라우저 로그인 화면의 숨긴 폼(hidden)은 폼 배치(grid)보다 숨김이 앞서 보이지 않음(로그인 폼과 처음 비밀번호 폼이 함께 보이지 않게)',
      status_css == 200 and isinstance(portal_css, bytes) and re.search(rb'\[hidden\]\s*\{\s*display:\s*none\s*!important', portal_css) is not None,
      (status_css, portal_css[:300] if isinstance(portal_css, bytes) else portal_css))
check('처음 비밀번호를 바꾼 직후 내 정보를 받지 못하면 바뀌었다는 안내(로그인 폼 안)를 보이고, 서버에 닿지 못한 오류는 영어 글 대신 알림',
      b'id="notice"' in portal and '비밀번호를 바꿨습니다. 새 비밀번호로 다시 로그인하십시오'.encode() in portal_js and '서버에 연결하지 못했습니다'.encode() in portal_js,
      (status, status_js))
expect('관리자가 새 계정을 멈춤(뒤 시험에 남지 않게)', 'admin', 'PATCH', f'/api/users/{made["id"]}', 200, {'active': False})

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

# ---- 큰 분석 결과: 데스크톱 앱이 이 컴퓨터에서 분석한 결과를 통째로 보낸다(16MB까지)
big = json.dumps({'fileIds': [], 'pad': 'x' * (300 * 1024)}).encode()
status, body = call('cust', 'POST', '/api/projects/isos/analysis', raw=big, headers={'content-type': 'application/json'})
check('256KB 가 넘는 분석 결과도 본문 한도에 걸리지 않음(고객이라 권한에서 막힘)', status == 403, (status, str(body)[:200]))


def post_huge(path, size):
    """한도를 넘는 본문을 보낸다. 서버가 다 읽기 전에 답하면 보내기를 멈추고 답을 읽는다"""
    u = urllib.parse.urlsplit(BASE)
    conn = http.client.HTTPConnection(u.hostname, u.port, timeout=120)
    conn.putrequest('POST', path)
    conn.putheader('authorization', f'Bearer {TOKENS["dev"]}')
    conn.putheader('content-type', 'application/json')
    conn.putheader('content-length', str(size))
    conn.endheaders()
    chunk, sent = b' ' * (256 * 1024), 0
    try:
        while sent < size:
            n = min(len(chunk), size - sent)
            conn.send(chunk[:n])
            sent += n
    except OSError:
        pass
    try:
        res = conn.getresponse()
        return res.status, json.loads(res.read() or b'{}')
    except (OSError, ValueError, http.client.HTTPException) as err:
        return None, repr(err)
    finally:
        conn.close()


status, body = post_huge('/api/projects/isos/analysis', 16 * 1024 * 1024 + 4096)
check('16MB 를 넘으면 413 과 할 일을 알리는 글', status == 413 and body.get('error') == '보낼 분석 결과가 너무 큽니다(최대 16MB). 하위 폴더로 나눠 분석하십시오.', (status, str(body)[:200]))

# ---- 고객에게 보이는 글: 버전 제목·메모, 프로젝트 이름·설명
V = '/api/projects/isos/design/versions'
bad = expect('버전 제목에 내부 표기가 있으면 만들지 않음', 'dev', 'POST', V, 400, {'id': 'v0.26', 'title': 'Claude 에이전트로 1차 반영'})
check('걸린 낱말과 고객에게 보인다는 까닭을 알림', "'Claude'" in bad.get('error', '') and '고객 화면' in bad.get('error', ''), bad)
expect('버전 메모에 내부 표기가 있으면 만들지 않음', 'dev', 'POST', V, 400, {'id': 'v0.26', 'title': '1차 반영', 'note': '리뷰 대기, PR #12 참고'})
miss = expect('이 프로젝트에 없는 세션 번호는 거절', 'dev', 'POST', V, 400, {'id': 'v0.26', 'title': '1차 반영', 'sessions': ['S-29991231-99']})
check('없는 세션 번호를 알림', 'S-29991231-99' in miss.get('error', ''), miss)
same = expect('작업본이 바로 앞 버전과 같으면 만들지 않음(있는 세션 번호는 받음)', 'dev', 'POST', V, 409, {'id': 'v0.26', 'title': '1차 반영', 'sessions': ['S-20261117-01']})
check('어느 버전과 같은지 알림', 'v0.25' in same.get('error', '') and '바뀐 것이 없어' in same.get('error', ''), same)
check('버전이 늘지 않음', [v['id'] for v in call('dev', 'GET', '/api/projects/isos/design')[1]['versions']] == ['v0.1', 'v0.25'])
named = expect('프로젝트 이름에 내부 표기가 있으면 만들지 않음', 'admin', 'POST', '/api/projects', 400, {'slug': 'leak-name', 'name': 'Claude 리빌드'})
check('이름이 고객 화면에 보인다고 알림', '프로젝트 이름' in named.get('error', '') and '고객 화면' in named.get('error', ''), named)
expect('프로젝트 설명에 내부 표기가 있으면 만들지 않음', 'admin', 'POST', '/api/projects', 400, {'slug': 'leak-desc', 'name': '주문 리빌드', 'description': 'GPT 로 정리한 요구사항'})
expect('설명을 바꿀 때도 같은 검사', 'cust', 'PATCH', '/api/projects/second', 400, {'description': '에이전트 작업 대기'})
expect('그대로 둔 이름은 다시 보지 않음', 'cust', 'PATCH', '/api/projects/second', 200, {'name': '둘째 프로젝트'})
check('만들지 않은 프로젝트는 없음', all(call('admin', 'GET', f'/api/projects/{x}')[0] == 404 for x in ('leak-name', 'leak-desc')))

# ---- 실행 기록: 실행 전 승인, 도는 중 소식, 에이전트의 마지막 답, 끊긴 실행
R = '/api/projects/isos/runs'
note = '보낼 맥락: design/ 12개 파일(1.2MB)'
run = expect('승인과 함께 실행 시작을 기록', 'dev', 'POST', R, 201, {'kind': 'instruction', 'agentId': 'claude', 'model': 'sonnet', 'prompt': '시험 지시문', 'approval': {'provider': 'anthropic', 'external': True, 'text': note, 'approvedBy': '다른 이름'}})
ap = run.get('approval') or {}
check('승인한 사람은 로그인한 사람으로, 공급자·밖으로 나가는지·글·때가 남음', ap.get('approvedBy') == '시험 개발자' and ap.get('provider') == 'anthropic' and ap.get('external') is True and ap.get('text') == note and bool(ap.get('approvedAt')), run)
plain = expect('승인 없이 보내도 기록됨(예전 앱)', 'dev', 'POST', R, 201, {'kind': 'fix', 'agentId': 'codex', 'prompt': '오류를 고쳐 주세요'})
check('승인이 없으면 비어 있음', plain.get('approval') is None and plain.get('summary') == '' and plain['status'] == 'running', plain)
task = expect('구현 태스크 실행도 기록함', 'dev', 'POST', R, 201, {'kind': 'code-task', 'agentId': 'claude', 'prompt': '태스크 T-001 구현'})
expect('승인한 때의 형식이 틀리면 거절', 'dev', 'POST', R, 400, {'kind': 'fix', 'agentId': 'codex', 'prompt': 'x', 'approval': {'approvedAt': '어제'}})
tick = expect('도는 중 소식은 끝내지 않고 남김', 'dev', 'PATCH', f'{R}/{run["id"]}', 200, {'status': 'running', 'logTail': '3턴째'})
check('진행 중 그대로이고 로그 끝만 바뀜', tick['status'] == 'running' and tick['finishedAt'] is None and tick['logTail'] == '3턴째', tick)
summary = '한 일: 화면 설명 보완\n확인하지 못한 것: 결제 화면'
done = expect('에이전트의 마지막 답과 함께 끝냄', 'dev', 'PATCH', f'{R}/{run["id"]}', 200, {'status': 'succeeded', 'summary': summary, 'logTail': '끝'})
check('마지막 답이 남음', done['status'] == 'succeeded' and done['summary'] == summary and done['finishedAt'], done)
one = expect('실행 기록 하나를 봄', 'dev', 'GET', f'{R}/{run["id"]}', 200)
check('상세에도 마지막 답과 승인이 있음', one['summary'] == summary and (one.get('approval') or {}).get('provider') == 'anthropic' and one['prompt'] == '시험 지시문', one)
late = expect('끝난 뒤에 온 진행 소식은 기록을 바꾸지 않음', 'dev', 'PATCH', f'{R}/{run["id"]}', 200, {'status': 'running', 'logTail': '늦은 소식'})
check('끝난 상태와 로그가 그대로', late['status'] == 'succeeded' and late['logTail'] == '끝', late)
expect('없는 실행 기록', 'dev', 'GET', f'{R}/00000000-0000-4000-8000-000000000000', 404)
expect('다른 프로젝트 주소로는 볼 수 없음', 'cust', 'GET', f'/api/projects/second/runs/{run["id"]}', 404)
expect('고객은 실행 기록을 볼 수 없음', 'cust', 'GET', f'{R}/{run["id"]}', 403)
long = expect('긴 지시문을 기록', 'dev', 'POST', R, 201, {'kind': 'instruction', 'agentId': 'claude', 'prompt': '가' * 17000})
check('잘랐다고 끝에 적음', len(long['prompt']) == 16000 and long['prompt'].endswith('앞부분만 남겼습니다)'), long['prompt'][-40:])
expect('긴 지시문 실행을 멈춤으로 끝냄', 'dev', 'PATCH', f'{R}/{long["id"]}', 200, {'status': 'stopped'})
db_url = os.environ.get('DATABASE_URL', '')
if db_url.startswith('postgres'):
    stale = f"update agent_runs set created_at = now() - interval '20 minutes', updated_at = now() - interval '16 minutes' where id = '{plain['id']}'"
    moved = subprocess.run(['psql', '-d', db_url, '-Atqc', stale], capture_output=True, text=True)
    check('시험용으로 기록 하나를 16분 전 소식으로 돌려 둠', moved.returncode == 0, moved.stderr)
    listed = {r['id']: r['status'] for r in expect('실행 기록 목록', 'dev', 'GET', R, 200)}
    check('15분 넘게 소식이 없는 running 은 끊김으로 보이고 방금 것은 진행 중', listed.get(plain['id']) == 'interrupted' and listed.get(task['id']) == 'running', listed)
    check('기록 자체는 고치지 않음', subprocess.run(['psql', '-d', db_url, '-Atqc', f"select status from agent_runs where id = '{plain['id']}'"], capture_output=True, text=True).stdout.strip() == 'running')
    stopped = expect('끊긴 실행도 끝을 알리면 그 상태가 됨', 'dev', 'PATCH', f'{R}/{plain["id"]}', 200, {'status': 'stopped', 'summary': '화면을 떠나 멈춤'})
    check('멈춤으로 바뀜', stopped['status'] == 'stopped' and stopped['summary'] == '화면을 떠나 멈춤', stopped)
else:
    print('건너뜀 · DATABASE_URL 이 없어 끊긴 실행(15분) 확인을 하지 않음')
expect('구현 태스크 실행을 끝냄', 'dev', 'PATCH', f'{R}/{task["id"]}', 200, {'status': 'failed', 'exitCode': 1})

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
