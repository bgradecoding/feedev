#!/usr/bin/env python3
"""로컬 백엔드 실호출 관문 시험. 서버를 띄운 설정에 따라 백엔드 번들의 liveAllowed 와 실호출 요청이 맞게 열리고 닫히는지 본다.

tests/run.sh 가 같은 DB 로 서버를 한 번 더 띄워 부른다(시험 재료의 isos 프로젝트, 개발자 계정을 쓴다).
  open   : --allow-live-backend(관리자 스위치)로 띄운 서버. 프록시 머리글이 붙어도 열린다
  closed : --cookie-secure(https 프록시 뒤 설정)로 띄운 서버. 루프백에 떠 있어도 닫힌다

쓰는 법: python3 tests/live_gate_smoke.py http://127.0.0.1:4331 open|closed
"""
import socket
import sys

from helpers import Client

base, want = sys.argv[1], sys.argv[2]
c = Client(base)
c.login_all()
model = c.expect('개발자 v0.1 모델 조회', 'dev', 'GET', '/p/isos/api/versions/v0.1/model?view=internal', 200)
iface = (model.get('interfaces') or [{}])[0].get('id', '') if isinstance(model, dict) else ''
c.check('v0.1 에 인터페이스가 있음', bool(iface), model if not isinstance(model, dict) else list(model))

# 아무도 듣지 않는 루프백 포트(열린 관문이면 502, 닫힌 관문이면 보내기 전에 403)
with socket.socket() as s:
    s.bind(('127.0.0.1', 0))
    idle = s.getsockname()[1]
live = {'version': 'v0.1', 'view': 'internal', 'interfaceId': iface, 'mode': 'live', 'baseUrl': f'http://127.0.0.1:{idle}'}
proxy = {'X-Forwarded-For': '203.0.113.7'}

bundle = c.expect('개발자 v0.1 백엔드 번들', 'dev', 'GET', '/p/isos/api/versions/v0.1/backend?view=internal', 200)
bundle_proxied = c.expect('프록시 머리글이 붙은 백엔드 번들', 'dev', 'GET', '/p/isos/api/versions/v0.1/backend?view=internal', 200, headers=proxy)
if want == 'open':
    c.check('관리자 스위치(--allow-live-backend)를 켠 서버는 실호출을 허용(liveAllowed=true · 까닭 없음)',
            bundle.get('liveAllowed') is True and bundle.get('liveBlockedReason') == '', bundle)
    c.check('관리자 스위치를 켠 서버는 프록시 머리글이 붙어도 허용', bundle_proxied.get('liveAllowed') is True, bundle_proxied.get('liveAllowed'))
    c.expect('열린 관문: 실호출을 보내고, 듣지 않는 포트라 502', 'dev', 'POST', '/p/isos/api/backend/simulate', 502, live, headers=proxy)
    c.expect('열린 관문이어도 고객은 403', 'cust', 'POST', '/p/isos/api/backend/simulate', 403, live)
else:
    c.check('https 프록시 설정(--cookie-secure)을 켠 서버는 루프백이어도 실호출을 막고 까닭을 알림(liveAllowed=false)',
            bundle.get('liveAllowed') is False and str(bundle.get('liveBlockedReason') or '').strip() != '', bundle)
    c.expect('닫힌 관문: 실호출 요청은 보내기 전에 403', 'dev', 'POST', '/p/isos/api/backend/simulate', 403, live)
    c.expect('닫힌 관문이어도 계약 Mock 은 된다', 'dev', 'POST', '/p/isos/api/backend/simulate', 200, {**live, 'mode': 'mock'})
c.finish(f'로컬 백엔드 실호출 관문({want})')
