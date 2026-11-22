"""서버 시험이 함께 쓰는 조각: 요청 보내기, 확인하고 결과 모으기."""
import json
import sys
import urllib.error
import urllib.request

PASSWORDS = {'admin': 'admin-pass-0001', 'dev': 'dev-pass-000001', 'cust': 'cust-pass-00001', 'other': 'other-pass-0001'}


class Client:
    def __init__(self, base):
        self.base = base.rstrip('/')
        self.tokens = {}
        self.results = []

    def login_all(self):
        for who, pw in PASSWORDS.items():
            status, data = self.call(None, 'POST', '/api/auth/login', {'email': f'{who}@test.example', 'password': pw, 'client': 'desktop'})
            assert status == 200, (who, status, data)
            self.tokens[who] = data['token']

    def call(self, who, method, path, body=None, headers=None, raw=None):
        h = dict(headers or {})
        if who:
            h['authorization'] = f'Bearer {self.tokens[who]}'
        data = raw
        if body is not None:
            data = json.dumps(body).encode()
            h['content-type'] = 'application/json'
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=h)
        try:
            with urllib.request.urlopen(req) as res:
                payload, status = res.read(), res.status
        except urllib.error.HTTPError as err:
            payload, status = err.read(), err.code
        try:
            return status, json.loads(payload)
        except ValueError:
            return status, payload

    def check(self, name, ok, detail=''):
        self.results.append(bool(ok))
        print(('통과' if ok else '실패') + ' · ' + name + ('' if ok else f'  → {detail}'))

    def expect(self, name, who, method, path, status, body=None, **kw):
        got, data = self.call(who, method, path, body, **kw)
        self.check(name, got == status, f'{got} {str(data)[:300]}')
        return data

    def finish(self, title):
        passed = sum(self.results)
        print(f'\n{title} {len(self.results)}건 · 통과 {passed} · 실패 {len(self.results) - passed}')
        sys.exit(0 if all(self.results) else 1)
