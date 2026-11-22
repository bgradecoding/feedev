#!/usr/bin/env python3
"""처음 설정을 확인한다: 계정이 하나도 없는 서버에서 첫 관리자 계정 만들기.

데스크톱 앱이 이 컴퓨터에 서버를 띄울 때의 길이다. 서버를 띄운 쪽만 아는 표가 있어야 계정을 만들 수 있다.
쓰는 법: python3 tests/setup_smoke.py http://127.0.0.1:4330 <서버에 준 표>
"""
import sys

from helpers import Client

c = Client(sys.argv[1])
TOKEN = sys.argv[2]
call, check, expect = c.call, c.check, c.expect

status = expect('로그인 없이 서버가 무엇인지 물음', None, 'GET', '/api/setup', 200)
check('FEEDEV 서버이고 처음 설정이 필요하다고 답함', status == {'service': 'feedev', 'version': status.get('version'), 'needsSetup': True, 'canSetup': True}, status)
new = {'email': 'First@Test.Example', 'name': '첫 관리자', 'password': 'first-admin-pass-01'}
expect('표 없이는 첫 계정을 만들 수 없음', None, 'POST', '/api/setup', 403, {**new, 'token': ''})
expect('틀린 표로는 첫 계정을 만들 수 없음', None, 'POST', '/api/setup', 403, {**new, 'token': TOKEN + 'x'})
expect('짧은 비밀번호는 받지 않음', None, 'POST', '/api/setup', 400, {**new, 'password': 'short', 'token': TOKEN})
expect('틀린 이메일은 받지 않음', None, 'POST', '/api/setup', 400, {**new, 'email': 'not-an-email', 'token': TOKEN})
made = expect('맞는 표로 첫 관리자 계정을 만듦', None, 'POST', '/api/setup', 201, {**new, 'token': TOKEN})
check('시스템 관리자로 만들어지고 바로 로그인된 상태', made.get('user', {}).get('systemAdmin') is True and made['user']['email'] == 'first@test.example' and len(made.get('token', '')) > 20, made)
c.tokens['first'] = made['token']
me = expect('받은 로그인으로 내 정보를 봄', 'first', 'GET', '/api/me', 200)
check('계정 관리와 Git 호스트 메뉴가 보임', [m['id'] for m in me['menu']] == ['projects', 'users', 'git-hosts'], me['menu'])
expect('계정이 생긴 뒤에는 같은 표로도 또 만들 수 없음', None, 'POST', '/api/setup', 409, {**new, 'email': 'second@test.example', 'token': TOKEN})
status = expect('다시 물으면', None, 'GET', '/api/setup', 200)
check('처음 설정이 끝났다고 답함', status['needsSetup'] is False and status['canSetup'] is False, status)
expect('만든 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, {'email': 'first@test.example', 'password': new['password'], 'client': 'desktop'})
c.finish('처음 설정 시험')
