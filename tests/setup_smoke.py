#!/usr/bin/env python3
"""처음 설정을 확인한다: 계정이 하나도 없는 서버에서 첫 관리자 계정 만들기.

데스크톱 앱이 이 컴퓨터에 서버를 띄울 때의 길이다. 서버를 띄운 쪽만 아는 표가 있어야 계정을 만들 수 있다.
쓰는 법: python3 tests/setup_smoke.py http://127.0.0.1:4330 <서버에 준 표>
"""
import os
import subprocess
import sys
import tempfile
import time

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
check('첫 관리자는 비밀번호를 스스로 정했으므로 처음 비밀번호로 보지 않음', me.get('mustChangePassword') is False, me)
# 첫 관리자가 동료 계정을 만들면 그 동료는 처음 로그인할 때 비밀번호를 바꾸게 된다
mate = expect('첫 관리자가 동료 계정을 만듦', 'first', 'POST', '/api/users', 201, {'email': 'mate@test.example', 'name': '동료 개발자', 'password': 'mate-first-pass-001'})
c.tokens['mate'] = expect('동료가 처음 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, {'email': 'mate@test.example', 'password': 'mate-first-pass-001', 'client': 'desktop'})['token']
check('동료는 처음 비밀번호로 알림', call('mate', 'GET', '/api/me')[1].get('mustChangePassword') is True)
expect('동료가 자기 비밀번호로 바꿈', 'mate', 'PATCH', f'/api/users/{mate["id"]}', 200, {'password': 'mate-own-pass-0001', 'currentPassword': 'mate-first-pass-001'})
check('바꾼 뒤에는 알리지 않음', call('mate', 'GET', '/api/me')[1].get('mustChangePassword') is False)
expect('계정이 생긴 뒤에는 같은 표로도 또 만들 수 없음', None, 'POST', '/api/setup', 409, {**new, 'email': 'second@test.example', 'token': TOKEN})
status = expect('다시 물으면', None, 'GET', '/api/setup', 200)
check('처음 설정이 끝났다고 답함', status['needsSetup'] is False and status['canSetup'] is False, status)
expect('만든 비밀번호로 로그인', None, 'POST', '/api/auth/login', 200, {'email': 'first@test.example', 'password': new['password'], 'client': 'desktop'})

# ---- 설계 작업 폴더로 이어 열기. 작업본을 저장하기 전에도 서버의 분석 기록을 찾는다.
folders = '/api/project-folders'
expect('로그인하지 않으면 설계 폴더를 볼 수 없음', None, 'GET', folders, 401)
with tempfile.TemporaryDirectory() as design, tempfile.TemporaryDirectory() as code:
    body = {'name': '주문 관리', 'slug': 'orders', 'rootPath': design}
    expect('빈 설계 폴더 등록', 'first', 'POST', '/api/projects', 201, body)
    expect('같은 경로의 다른 프로젝트도 등록', 'first', 'POST', '/api/projects', 201, {**body, 'slug': 'old'})
    expect('이전 프로젝트 보관', 'first', 'PATCH', '/api/projects/old', 200, {'archived': True})
    expect('기존 코드 분석 기록 저장', 'first', 'POST', '/api/projects/orders/analysis', 201, {'localCodePaths': [code]})
    rows = expect('시스템 관리자가 등록한 폴더 조회', 'first', 'GET', folders, 200)
    check('같은 경로여도 프로젝트마다 분석 건수를 따로 세고 보관한 것은 뒤에 둠', rows == [
        {**body, 'archived': False, 'analysisCount': 1},
        {**body, 'slug': 'old', 'archived': True, 'analysisCount': 0},
    ], rows)
    expect('보관한 프로젝트의 폴더 연결 해제', 'first', 'PATCH', '/api/projects/old', 200, {'rootPath': ''})
    members = '/api/projects/orders/members'
    expect('동료를 프로젝트 관리자로 지정', 'first', 'POST', members, 200, {'email': mate['email'], 'roleId': 'admin'})
    expect('프로젝트 관리자에게 전체 폴더 목록을 노출하지 않음', 'mate', 'GET', folders, 403)
    expect('시스템 관리자의 프로젝트 역할을 고객으로 변경', 'first', 'POST', members, 200, {'email': new['email'], 'roleId': 'customer'})
    rows = expect('고객 역할로 등록한 폴더 조회', 'first', 'GET', folders, 200)
    check('연결 해제한 폴더는 빼고 고객 역할이면 분석 건수는 숨김', rows == [{**body, 'archived': False, 'analysisCount': None}], rows)
    expect('시스템 관리자의 프로젝트 역할 해제', 'first', 'DELETE', f'{members}/{made["user"]["id"]}', 200)
    rows = expect('구성원이 아닌 시스템 관리자도 등록한 폴더 조회', 'first', 'GET', folders, 200)
    check('구성원이 아닌 시스템 관리자는 분석 건수를 볼 수 있음', rows == [{**body, 'archived': False, 'analysisCount': 1}], rows)

# ---- DB에 붙지 못할 때: 오래 기다리지 않고, 앱이 그대로 보일 할 일을 알린다
PLATFORM = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(os.environ.get('CARGO_TARGET_DIR') or os.path.join(PLATFORM, 'target'), 'debug', 'feedev-server')


def try_db(url):
    began = time.monotonic()
    done = subprocess.run([BIN, '--database-url', url, 'user-add', '--email', 'nobody@test.example', '--name', '없음'], env={'PATH': os.environ.get('PATH', ''), 'FEEDEV_PASSWORD': 'never-used-pass-01'}, capture_output=True, text=True, timeout=60)
    return done.returncode, done.stderr, time.monotonic() - began


if os.path.isfile(BIN):
    rc, err, took = try_db('postgres://127.0.0.1:1/feedev_uxfix_none')
    check('PostgreSQL 이 꺼져 있으면 30초를 기다리지 않고 바로 끝남', rc != 0 and took < 12, (rc, round(took, 1)))
    check('PostgreSQL 이 떠 있는지 보라는 말과 앱·서버의 DB 주소 설정 이름을 알림', 'PostgreSQL 이 떠 있는지' in err and 'FEEDEV_DATABASE_URL' in err and '--database-url' in err and 'Error:' in err, err[:400])
    base = (os.environ.get('DATABASE_URL') or 'postgres://localhost/x').rsplit('/', 1)[0]
    absent = f'feedev_uxfix_absent_{os.getpid()}'
    rc, err, took = try_db(f'{base}/{absent}')
    check('없는 DB 이면 만들 방법과 설정 이름을 알림(만들지는 않음)', rc != 0 and absent in err and 'createdb' in err and 'FEEDEV_DATABASE_URL' in err, err[:400])
else:
    print(f'건너뜀 · 서버 실행 파일이 없어 DB 연결 문구를 보지 못함: {BIN}')
c.finish('처음 설정 시험')
