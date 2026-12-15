#!/usr/bin/env python3
"""로컬 백엔드 실호출 관문 시험. 서버를 띄운 설정에 따라 백엔드 번들의 liveAllowed 와 실호출 요청이 맞게 열리고 닫히는지 본다.

tests/run.sh 가 같은 DB 로 서버를 한 번 더 띄워 부른다(시험 재료의 isos 프로젝트, 개발자 계정을 쓴다).
  open   : --allow-live-backend(관리자 스위치)로 띄운 서버. 프록시 머리글이 붙어도 열린다
  closed : --cookie-secure(https 프록시 뒤 설정)로 띄운 서버. 루프백에 떠 있어도 닫힌다
동작 비교(같은 요청을 AS-IS·TO-BE 에 나란히 보내기)와 저장된 비교 결과(받기·지우기)도 같은 관문을 따른다. 요약(주소·본문 없음)은 관문과 상관없이 본다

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
# (동작 비교에는 서로 다른 두 포트가 있어야 하므로 두 소켓을 함께 잡았다 놓는다)
with socket.socket() as s, socket.socket() as s2:
    s.bind(('127.0.0.1', 0))
    s2.bind(('127.0.0.1', 0))
    idle, idle2 = s.getsockname()[1], s2.getsockname()[1]
live = {'version': 'v0.1', 'view': 'internal', 'interfaceId': iface, 'mode': 'live', 'baseUrl': f'http://127.0.0.1:{idle}'}
compare = {'version': 'v0.1', 'view': 'internal', 'interfaceId': iface, 'asIsUrl': f'http://127.0.0.1:{idle}', 'toBeUrl': f'http://127.0.0.1:{idle2}'}
SAVED = '/p/isos/api/backend/equivalence?version=v0.1&view=internal'
proxy = {'X-Forwarded-For': '203.0.113.7'}

bundle = c.expect('개발자 v0.1 백엔드 번들', 'dev', 'GET', '/p/isos/api/versions/v0.1/backend?view=internal', 200)
bundle_proxied = c.expect('프록시 머리글이 붙은 백엔드 번들', 'dev', 'GET', '/p/isos/api/versions/v0.1/backend?view=internal', 200, headers=proxy)
if want == 'open':
    c.check('관리자 스위치(--allow-live-backend)를 켠 서버는 실호출을 허용(liveAllowed=true · 까닭 없음)',
            bundle.get('liveAllowed') is True and bundle.get('liveBlockedReason') == '', bundle)
    c.check('관리자 스위치를 켠 서버는 프록시 머리글이 붙어도 허용', bundle_proxied.get('liveAllowed') is True, bundle_proxied.get('liveAllowed'))
    c.expect('열린 관문: 실호출을 보내고, 듣지 않는 포트라 502', 'dev', 'POST', '/p/isos/api/backend/simulate', 502, live, headers=proxy)
    c.expect('열린 관문이어도 고객은 403', 'cust', 'POST', '/p/isos/api/backend/simulate', 403, live)
    got = c.expect('열린 관문: 동작 비교를 두 주소에 보내고(프록시 머리글이 붙어도), 듣지 않는 포트라 결과는 오류로 저장', 'dev', 'POST', '/p/isos/api/backend/equivalence', 200, compare, headers=proxy)
    first = ((got or {}).get('results') or [{}])[0] if isinstance(got, dict) else {}
    c.check('열린 관문의 동작 비교 결과는 두 쪽 모두 연결 실패(오류)', first.get('verdict') == 'error' and first.get('diffSummary') == 'AS-IS 연결 실패 · TO-BE 연결 실패', first)
    saved = c.expect('열린 관문: 저장된 비교 결과를 받음', 'dev', 'GET', SAVED, 200, headers=proxy)
    c.check('저장된 결과에 방금 견준 API 가 오류로 있음', any(r.get('interfaceId') == iface and r.get('verdict') == 'error' for r in (saved or {}).get('results') or []), saved)
    c.expect('열린 관문이어도 고객은 동작 비교 403', 'cust', 'POST', '/p/isos/api/backend/equivalence', 403, compare)
    # 비교 기록 지우기(F-3)도 저장된 결과를 받는 길과 같은 관문: 열린 관문이면 프록시 머리글이 붙어도 지우고, 고객은 403
    c.expect('열린 관문이어도 고객은 비교 기록을 지울 수 없음(403)', 'cust', 'DELETE', f'{SAVED}&interface={iface}', 403)
    gone = c.expect('열린 관문: 방금 견준 API 의 비교 기록을 지움', 'dev', 'DELETE', f'{SAVED}&interface={iface}', 200, headers=proxy)
    c.check("지운 수를 {'deleted': n} 으로 돌려줌(n ≥ 1)", isinstance(gone, dict) and set(gone) == {'deleted'} and gone.get('deleted', 0) >= 1, gone)
    left = c.expect('열린 관문: 지운 뒤 저장된 결과', 'dev', 'GET', SAVED, 200, headers=proxy)
    c.check('지운 API 는 저장된 결과에서 빠짐', not any(r.get('interfaceId') == iface for r in (left or {}).get('results') or []), left)
else:
    c.check('https 프록시 설정(--cookie-secure)을 켠 서버는 루프백이어도 실호출을 막고 까닭을 알림(liveAllowed=false)',
            bundle.get('liveAllowed') is False and str(bundle.get('liveBlockedReason') or '').strip() != '', bundle)
    c.expect('닫힌 관문: 실호출 요청은 보내기 전에 403', 'dev', 'POST', '/p/isos/api/backend/simulate', 403, live)
    c.expect('닫힌 관문이어도 계약 Mock 은 된다', 'dev', 'POST', '/p/isos/api/backend/simulate', 200, {**live, 'mode': 'mock'})
    blocked = c.expect('닫힌 관문: 동작 비교는 보내기 전에 403', 'dev', 'POST', '/p/isos/api/backend/equivalence', 403, compare)
    c.check('닫힌 관문이 동작 비교를 막은 까닭은 실호출과 같음(--cookie-secure)', '--cookie-secure' in str((blocked or {}).get('error', '')), blocked)
    c.expect('닫힌 관문: 저장된 비교 결과(이 컴퓨터 주소·응답 본문)도 주지 않음(403)', 'dev', 'GET', SAVED, 403)
    c.expect('닫힌 관문: 비교 기록도 지우지 않음(403)', 'dev', 'DELETE', SAVED, 403)
    summary = c.expect('닫힌 관문이어도 동작 비교 요약(주소·본문 없음)은 봄', 'dev', 'GET', '/api/projects/isos/equivalence', 200)
    c.check('요약은 K-2 모양(버전·전체·같음·다름·오류·최근·목록)', isinstance(summary, dict) and {'version', 'total', 'same', 'different', 'errors', 'lastCheckedAt', 'items'} <= set(summary), summary)
c.finish(f'로컬 백엔드 실호출 관문({want})')
