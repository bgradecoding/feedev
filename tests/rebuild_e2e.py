#!/usr/bin/env python3
"""기존 코드(AS-IS) 리빌드 E2E 테스트:
- 다중 도메인·다중 앱(웹+관리자)·외부연계·비동기 잡·리빌드 위험을 가진 현실적인 기존 코드베이스를 준비
- 시스템 관리자의 localCodePaths 분석 + 비관리자 개발자의 clientAsIs 로컬 분석 전달(및 localCodePaths 403 차단)
- 리빌드 설계 SSOT 초안 합성(11종 문서 01~11 · 다중 앱/화면 · 시스템 단계 · 보류 화면 · SVG 4종 · AS-IS 매핑)
- design/check 100% 통과 · v0.1 발행 · 외부/내부 보기 분리 · 단일 HTML 내보내기
- 피드백 세션 생성 · 코멘트 등록 · 종류/발언/공유 인라인 변경 · 확정/취소/폐기(discardReason 포함)
- 신규 코드 저장소 대비 AS-IS → TO-BE 동등성(asIsParity) 및 인계 문서 검증
- 레거시 운영 의존성(메일·환경 변수)마다 새 리소스(SES·SSM·이름만 있는 비밀값)를 만들고 로컬 AWS 에서 확인

쓰는 법: python3 tests/rebuild_e2e.py http://127.0.0.1:4329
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

WORK = tempfile.mkdtemp(prefix='feedev-rebuild-')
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


def write_files(root, files_map):
    for rel, content in files_map.items():
        full = os.path.join(root, rel)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, 'w', encoding='utf-8') as f:
            f.write(content)


def make_bare(host_dir, provider, repo_path, files_map):
    src = os.path.join(WORK, 'seed', repo_path.replace('/', '_'))
    os.makedirs(src, exist_ok=True)
    write_files(src, files_map)
    git('init', '-q', '-b', 'main', cwd=src)
    git('add', '-A', cwd=src)
    git('commit', '-q', '-m', 'seed', cwd=src)
    bare = os.path.join(host_dir, provider, repo_path + '.git')
    os.makedirs(os.path.dirname(bare), exist_ok=True)
    git('clone', '-q', '--bare', src, bare)


# 1. 현실적인 기존 코드베이스(AS-IS) 로컬 폴더 구성
legacy_dir = os.path.join(WORK, 'legacy-commerce')
write_files(legacy_dir, {
    'package.json': json.dumps({
        'name': 'legacy-order-hub',
        'dependencies': {
            'express': '^4.19.0',
            'next': '^14.2.0',
            'react': '^18.3.0',
            'jsonwebtoken': '^9.0.0',
            'ioredis': '^5.4.0',
            'nodemailer': '^6.9.0',
            'bullmq': '^5.8.0',
            'stripe': '^15.0.0',
        },
    }),
    'src/server/orders.ts': """import express from 'express';
const router = express.Router();
const secret = "hardcoded_legacy_secret_value_123456"; // P0 risk signal
router.get('/api/orders', listOrders);
router.post('/api/orders', createOrder);
router.patch('/api/orders/:id/cancel', cancelOrder);
router.get('/api/products', listProducts);
router.get('/api/admin/audit-logs', listAuditLogs);
const dbUrl = process.env.DATABASE_URL;
const stripeKey = process.env.STRIPE_API_KEY;
export async function findRaw(id: string) {
  return db.query(`SELECT * FROM orders WHERE id = '${id}'`);
}
""",
    'app/orders/page.tsx': "export default function OrdersPage() { return <main>Orders</main>; }\n",
    'app/orders/[id]/page.tsx': "export default function OrderDetailPage() { return <main>Order Detail</main>; }\n",
    'app/admin/dashboard/page.tsx': "export default function AdminDashboardPage() { return <main>Admin Dashboard</main>; }\n",
    'app/api/health/route.ts': "export async function GET() { return Response.json({ ok: true }); }\n",
    'src/workers/settlement.ts': """import { Queue, Worker } from 'bullmq';
import nodemailer from 'nodemailer';
import Redis from 'ioredis';
export const settlementQueue = new Queue('daily-settlement');
export const worker = new Worker('daily-settlement', async () => {});
""",
    'prisma/schema.prisma': """model Order {
  id String @id
  customerId String
  status String
  totalAmount Int
  createdAt DateTime
}

model Product {
  id String @id
  name String
  price Int
  stock Int
}

model AuditLog {
  id String @id
  actor String
  action String
  createdAt DateTime
}
""",
})

# 2. 프로젝트 및 권한 구성
proj_dir = os.path.join(WORK, 'rebuild-design')
os.makedirs(proj_dir, exist_ok=True)
expect('리빌드 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {
    'slug': 'rebuild-hub',
    'name': '주문 정산 리빌드',
    'rootPath': proj_dir,
    'description': '기존 레거시 주문·정산 시스템 리빌드',
})
expect('개발자 등록', 'admin', 'POST', '/api/projects/rebuild-hub/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
expect('고객 등록', 'admin', 'POST', '/api/projects/rebuild-hub/members', 200, {'email': 'cust@test.example', 'roleId': 'customer'})

# 3. 보안 경계 + 로컬 AS-IS 분석(시스템 관리자 localCodePaths & 개발자 clientAsIs)
expect('비시스템관리자는 서버 localCodePaths 분석 차단(403)', 'dev', 'POST', '/api/projects/rebuild-hub/analysis', 403, {
    'localCodePaths': [legacy_dir],
})

rep_admin = expect('시스템 관리자가 localCodePaths 로 기존 코드 정적 역공학 실행', 'admin', 'POST', '/api/projects/rebuild-hub/analysis', 201, {
    'localCodePaths': [legacy_dir],
})
as_is = rep_admin['asIs']
check('다중 프레임워크·인증·외부연계·비동기 잡 감지',
      'Express' in as_is['frameworks']
      and 'Next.js' in as_is['frameworks']
      and 'JWT' in as_is['authSignals']
      and len(as_is['integrations']) >= 2
      and len(as_is['backgroundJobs']) >= 1,
      as_is)
check('엔드포인트·엔티티·화면(웹+관리자)·도메인·리빌드 위험 감지',
      len(as_is['endpoints']) >= 5
      and len(as_is['entities']) >= 3
      and any(sc.get('appGroup') == 'admin' for sc in as_is['screens'])
      and len(as_is['domains']) >= 2
      and len(as_is['rebuildRisks']) >= 1,
      {'eps': len(as_is['endpoints']), 'ents': len(as_is['entities']), 'screens': as_is['screens'], 'domains': as_is['domains'], 'risks': as_is['rebuildRisks']})
check('연계는 의존성 좌표로 판정하고 위치를 남김(메일·캐시·큐·결제, 거짓 신호 없음)',
      {'이메일/SMTP/SES', 'Redis', '메시지 큐/SQS/Kafka', '결제/PG'}.issubset(set(as_is['integrations']))
      and 'PostgreSQL' not in as_is['integrations']
      and any(o['kind'] == '메일' and o['file'] == 'package.json' and o['line'] > 0 for o in as_is['opsDependencies']),
      {'integrations': as_is['integrations'], 'ops': as_is['opsDependencies']})
check('레거시 스택(빌드 도구·프레임워크 버전)과 결정 필요 질문(목표 스택)을 담음',
      any(st['kind'] == '빌드 도구' and st['name'] == 'npm' for st in as_is['stack'])
      and any(st['name'] == 'Next.js' and st['version'] == '^14.2.0' for st in as_is['stack'])
      and any(q.startswith('목표 스택') for q in as_is['openQuestions'])
      and as_is['partial'] is False,
      {'stack': as_is['stack'], 'questions': as_is['openQuestions'], 'skipped': as_is['skipped']})
check('환경 변수는 처음 나온 파일:줄과 함께 남음',
      any(o['kind'] == '환경 변수' and o['name'] == 'DATABASE_URL' and o['file'] == 'src/server/orders.ts' and o['line'] == 9 for o in as_is['opsDependencies']),
      [o for o in as_is['opsDependencies'] if o['kind'] == '환경 변수'])

check('서버 컴퓨터의 폴더를 분석하면 그 폴더 이름을 원천으로 남김(git 이 아니면 커밋 없음)',
      (rep_admin.get('source') or {}).get('folder') == 'legacy-commerce' and rep_admin['source'].get('commit') is None,
      rep_admin.get('source'))

# 개발자(비시스템관리자)가 데스크톱 앱에서 로컬 분석한 clientAsIs 를 전달하는 경로 검증
client_source = {'folder': 'legacy-commerce', 'commit': 'a5ac5b2', 'branch': 'main', 'dirty': True}
rep_dev = expect('비시스템관리자 개발자가 clientAsIs 로 로컬 분석 결과 제출', 'dev', 'POST', '/api/projects/rebuild-hub/analysis', 201, {
    'clientAsIs': as_is,
    'clientSource': client_source,
})
check('clientAsIs 결과가 리포트에 보존됨', len(rep_dev['asIs']['endpoints']) == len(as_is['endpoints']) and len(rep_dev['asIs']['domains']) == len(as_is['domains']))
check('앱이 보낸 원천(폴더·커밋·가지·커밋하지 않은 변경)이 분석 기록에 남고 응답에 source 로 나옴', rep_dev.get('source') == client_source, rep_dev.get('source'))

# 4. 리빌드 설계 SSOT 초안 합성(11종 문서 · 다중 화면 · 시스템 단계 · 보류 화면 · 4종 SVG)
draft = expect('리빌드 SSOT 초안 생성 및 폴더 적용', 'dev', 'POST', '/api/projects/rebuild-hub/analysis/draft', 200, {
    'analysisId': rep_dev['id'],
    'writeToFolder': True,
})
paths = [f['path'] for f in draft['files']]
check('10종 글/혼합 문서(01~10)가 모두 합성됨',
      sum(1 for p in paths if p.startswith('design/docs/') and p.endswith('.md')) == 10,
      [p for p in paths if p.startswith('design/docs/')])
check('SVG 그림 4종(screens/flow/system/data)이 모두 합성됨',
      'design/assets/figures/screens.svg' in paths
      and 'design/assets/figures/system.svg' in paths
      and 'design/assets/figures/data.svg' in paths
      and any(p.startswith('design/assets/figures/flow-') and p.endswith('.svg') for p in paths),
      [p for p in paths if p.startswith('design/assets/')])
check('다중 앱(웹+관리자) 화면 시연본(HTML 3개 이상) 합성됨',
      sum(1 for p in paths if p.startswith('design/screens/') and p.endswith('.html')) >= 3,
      [p for p in paths if p.startswith('design/screens/')])

chk = expect('합성된 리빌드 SSOT 가 design/check 100% 통과', 'dev', 'POST', '/api/projects/rebuild-hub/design/check', 200, {})
check('정합성 검사 오류 0건', chk['passed'] is True and chk['errors'] == [], chk)

# 5. 첫 버전 v0.1 발행 및 검토 API(모델 · 10+1 문서 · 내부/회의용 분리 · HTML 내보내기) 검증
expect('초안으로 v0.1 버전 발행', 'dev', 'POST', '/api/projects/rebuild-hub/design/versions', 201, {
    'id': 'v0.1',
    'title': '기존 주문 정산 시스템 리빌드 초안',
})
model_int = expect('내부용 v0.1 모델 조회', 'dev', 'GET', '/p/rebuild-hub/api/versions/v0.1/model?view=internal', 200)
model_ext = expect('회의용(고객) v0.1 모델 조회', 'cust', 'GET', '/p/rebuild-hub/api/versions/v0.1/model?view=external', 200)
check('다중 앱·다중 화면·보류 화면·시스템 단계·AS-IS 매핑이 모델에 포함됨',
      len(model_int['apps']) >= 2
      and len(model_int['screens']) >= 3
      and any(pl.get('status') == '보류' for pl in model_int.get('planned', []))
      and any(st.get('actor') == '시스템' and not st.get('screen') and st.get('actions') for p in model_int['processes'] for st in p['steps'])
      and any((sc.get('internal') or {}).get('asIsSource') for sc in model_int['screens'])
      and any(itf.get('asIs') for itf in model_int['interfaces']),
      {'apps': len(model_int['apps']), 'screens': len(model_int['screens']), 'planned': model_int.get('planned')})
check('회의용 보기에서는 내부 메모(internal)가 제거됨',
      all('internal' not in el for sc in model_ext['screens'] for el in sc['elements'])
      and all('internal' not in st for a in model_ext['actions'] for st in a['steps']))
ext_text = json.dumps(model_ext, ensure_ascii=False)
check('회의용 원본에는 AS-IS 소스 경로·내부 낱말이 없음(AS-IS 출처는 내부용에만)',
      all('internal' not in sc and 'asIsSource' not in sc for sc in model_ext['screens'])
      and all('internal' not in (itf.get('asIs') or {}) for itf in model_ext['interfaces'])
      and not any(bad in ext_text for bad in ('src/server/', 'app/orders/page.tsx', 'prisma/schema.prisma', '역공학', '정적 분석')),
      [bad for bad in ('src/server/', 'app/orders/page.tsx', 'prisma/schema.prisma', '역공학', '정적 분석') if bad in ext_text])
check('분석한 화면마다 초안 화면(주문 목록·주문 상세·관리자 화면), 고정 두 칸 제목 없음',
      {'주문 목록', '주문 상세'}.issubset({sc['title'] for sc in model_int['screens']})
      and any(sc['app'] == 'admin' for sc in model_int['screens'])
      and not any('현황 목록' in sc['title'] or '상세 및 처리' in sc['title'] for sc in model_int['screens']),
      [(sc['id'], sc['app'], sc['title']) for sc in model_int['screens']])
check('목표 스택은 제안 + 확인 질문(RL-SY-02 기본안)',
      model_int['infra']['services'][0].get('runtimeStatus') == '제안'
      and any(r['id'] == 'RL-SY-02' and r['status'] == '기본안' and r['ask'].startswith('목표 스택 확인') for r in model_int['rules']),
      model_int['infra'])

prose_docs = expect('v0.1 글/혼합 문서 10종 조회(셸에서 11번 추적표까지 11종 표시)', 'dev', 'GET', '/p/rebuild-hub/api/versions/v0.1/prose?view=internal', 200)
check('문서 번호 01~10 모두 응답', [d['no'] for d in prose_docs] == [f'{i:02d}' for i in range(1, 11)], [d['no'] for d in prose_docs])

st_code, html_raw = call('dev', 'GET', '/api/projects/rebuild-hub/versions/v0.1/docs/html?view=external')
html_doc = html_raw.decode('utf-8', errors='replace') if isinstance(html_raw, (bytes, bytearray)) else str(html_raw)
check('단일 파일 HTML 내보내기에 11번 추적표와 SVG 그림 포함',
      st_code == 200 and '요구사항 추적표' in html_doc and 'data:image/svg+xml;base64,' in html_doc)

# 5-1. 다시 분석해 초안을 덮어쓰면: 이전 design/ 은 지우지 않고 체크포인트로 옮기고, 같은 항목은 같은 번호를 이어받는다
work_before = json.load(open(os.path.join(proj_dir, 'design', 'model.json'), encoding='utf-8'))
expect('design/ 이 있으면 force 없이 덮어쓰지 않음(409)', 'dev', 'POST', '/api/projects/rebuild-hub/analysis/draft', 409, {'analysisId': rep_dev['id'], 'writeToFolder': True})
redraft = expect('force 로 초안 다시 쓰기', 'dev', 'POST', '/api/projects/rebuild-hub/analysis/draft', 200, {'analysisId': rep_dev['id'], 'writeToFolder': True, 'force': True})
backup_dir = os.path.join(proj_dir, redraft.get('backup') or '-')
check('바꾸기 전 design/ 을 .feedev/checkpoint/draft-<시각>/ 에 옮겨 두고 응답에 그 자리를 알림',
      (redraft.get('backup') or '').startswith('.feedev/checkpoint/draft-') and os.path.isfile(os.path.join(backup_dir, 'design', 'model.json'))
      and json.load(open(os.path.join(backup_dir, 'design', 'model.json'), encoding='utf-8')) == work_before,
      redraft.get('backup'))
work_after = json.load(open(os.path.join(proj_dir, 'design', 'model.json'), encoding='utf-8'))
ids_of = lambda m: {(i['method'], i['path']): (i['id'], i['function']) for i in m['interfaces']}
screens_of = lambda m: {(s.get('internal') or {}).get('asIsSource') or s['title']: s['id'] for s in m['screens']}
check('다시 써도 같은 API·화면은 같은 번호(고객 코멘트가 엉뚱한 항목을 가리키지 않게)',
      ids_of(work_after) == ids_of(work_before) and screens_of(work_after) == screens_of(work_before)
      and (redraft.get('carry') or {}).get('kept', 0) > 10 and (redraft.get('carry') or {}).get('retired') in (None, []),
      {'carry': redraft.get('carry'), 'before': ids_of(work_before), 'after': ids_of(work_after)})
chk2 = expect('다시 쓴 초안도 검사 통과', 'dev', 'POST', '/api/projects/rebuild-hub/design/check', 200, {})
check('다시 쓴 초안 검사 오류 0건', chk2['passed'] is True, chk2)

# 6. 피드백 세션 · 코멘트 · 종류/발언 인라인 수정 · 확정 · 공유 취소 · 폐기(discardReason)
sess = expect('리빌드 검토 세션 시작', 'admin', 'POST', '/p/rebuild-hub/api/sessions', 201, {
    'versionId': 'v0.1',
    'title': '리빌드 1차 협의',
    'date': '2026-11-24',
    'attendees': '개발팀, 운영팀',
    'owner': '시험 관리자',
})
sid = sess['id']
sys_step = next(st for p in model_int['processes'] for st in p['steps'] if st.get('actor') == '시스템')
first_el = model_int['screens'][0]['elements'][0]
c1 = expect('화면 항목에 코멘트 등록', 'cust', 'POST', f'/p/rebuild-hub/api/sessions/{sid}/comments', 201, {
    'target': {'type': 'element', 'id': first_el['id'], 'label': first_el['label'], 'screen': model_int['screens'][0]['id'], 'state': 'default'},
    'kind': '의견',
    'speaker': '고객',
    'text': '기존 주문번호 검색 조건을 그대로 유지해 주세요',
})
c2 = expect('시스템 단계에 내부 코멘트 등록', 'dev', 'POST', f'/p/rebuild-hub/api/sessions/{sid}/comments', 201, {
    'target': {'type': 'step', 'id': sys_step['id'], 'label': sys_step['text'], 'screen': '', 'state': ''},
    'kind': '질문',
    'speaker': '우리',
    'internal': True,
    'text': '정산 배치 재시도 횟수는 3회로 고정할지 확인 필요',
})
expect('검토·확정 표에서 종류·발언 인라인 변경', 'admin', 'PATCH', f'/p/rebuild-hub/api/sessions/{sid}/comments/{c1["id"]}', 200, {
    'kind': '합의',
    'speaker': '고객',
    'include': True,
})
expect('피드백 확정 및 공유', 'admin', 'POST', f'/p/rebuild-hub/api/sessions/{sid}/share', 200, {})
expect('반영 전 공유 취소', 'admin', 'POST', f'/p/rebuild-hub/api/sessions/{sid}/unshare', 200, {})
discarded = expect('사유를 적어 세션 폐기', 'admin', 'POST', f'/p/rebuild-hub/api/sessions/{sid}/discard', 200, {'reason': '2차 회의에 통합'})
check('폐기 사유(discardReason)가 저장·반환됨', discarded.get('discardReason') == '2차 회의에 통합', discarded)

# 7. 신규 리빌드 코드(부분 구현) 연결 후 AS-IS → TO-BE 동등성(Parity) 추적 검증
no_code = expect('개발 코드 저장소가 없으면 서버 추적은 설계 폴더를 코드로 훑지 않고 멈춤(409)', 'dev', 'POST', '/api/projects/rebuild-hub/trace', 409, {'version': 'v0.1'})
check('개발 코드 저장소 연결이나 [로컬 코드 추적]을 쓰라고 알림', '개발 코드 저장소' in str(no_code.get('error', '')) and '[로컬 코드 추적]' in str(no_code.get('error', '')), no_code)
fake = FakeHost(os.path.join(WORK, 'hosts'))
BASE = fake.start()
make_bare(os.path.join(WORK, 'hosts'), 'gitlab', 'rb/new-order-hub', {
    'src/orders.ts': "// @feedev RQ-AN-01 FN-AN-01 IF-AN-01\nrouter.get('/api/orders', listOrders);\nrouter.post('/api/orders', createOrder);\n",
    'src/schema.sql': "CREATE TABLE orders (id uuid PRIMARY KEY, customer_id text NOT NULL, status text NOT NULL);\n",
    'tests/orders.test.ts': "// @feedev RQ-AN-01 TS-AN-01\ntest('orders parity', () => {});\n",
})
gl_host = expect('리빌드 GitLab 호스트 등록', 'admin', 'POST', '/api/git/hosts', 201, {
    'provider': 'gitlab', 'name': 'Rebuild GitLab', 'baseUrl': f'{BASE}/gitlab', 'apiUrl': f'{BASE}/api/gitlab',
})['id']
gl_token = next(t for t, k in TOKENS['gitlab'].items() if k == 'full')
conn_id = expect('리빌드 GitLab 연결', 'admin', 'POST', '/api/projects/rebuild-hub/git/connections', 201, {
    'hostId': gl_host, 'label': 'Rebuild Token', 'token': gl_token,
})['id']
code_repo = expect('리빌드 개발 코드 저장소 등록', 'admin', 'POST', '/api/projects/rebuild-hub/git/repos', 201, {
    'connectionId': conn_id, 'role': 'code', 'path': 'rb/new-order-hub',
})
for _ in range(120):
    repos = call('dev', 'GET', '/api/projects/rebuild-hub/git')[1]['repos']
    hit = [r for r in repos if r['id'] == code_repo['id']][0]
    if hit['state'] != 'syncing':
        break
    time.sleep(0.2)
check('리빌드 개발 코드 저장소 동기화 완료', hit['state'] == 'ready', hit)

trace = expect('양방향 추적 + AS-IS→TO-BE 동등성(Parity) 실행', 'dev', 'POST', '/api/projects/rebuild-hub/trace', 200, {'version': 'v0.1'})
parity = trace.get('asIsParity')
check('asIsParity 리포트가 계산되고 미구현 AS-IS API/테이블을 정확히 감지함',
      parity is not None
      and parity['endpointsTotal'] >= 5
      and parity['endpointsInNewCode'] >= 2
      and len(parity['missingEndpointsInNewCode']) >= 1
      and parity['entitiesTotal'] >= 3
      and parity['entitiesInNewCode'] >= 1
      and len(parity['missingEntitiesInNewCode']) >= 1
      and '## 6. 기존 코드(AS-IS) 경로·테이블 이관률' in trace['handoverMarkdown']
      and '동작 비교 아님' in trace['handoverMarkdown']
      and '동등성' not in trace['handoverMarkdown'],
      parity)
first_part = trace['handoverMarkdown'].split('## 2.')[0]
check('인계 문서 맨 위에 반영되지 않은 기존 API·테이블이 기존 코드 위치 없이 나옴',
      '## 1. 먼저 확인할 것' in first_part and '새 코드에 없는 기존 API' in first_part and 'src/server/' not in trace['handoverMarkdown'],
      first_part)

# 8. 로컬 AWS 에뮬레이터(LocalStack / 내장 에뮬레이터) 백엔드 인프라 프로비저닝 E2E
import socket
import urllib.request

s = socket.socket()
s.bind(('127.0.0.1', 0))
aws_port = s.getsockname()[1]
s.close()
aws_ep = f'http://127.0.0.1:{aws_port}'

inf = expect('v0.1 인프라 + 로컬 AWS 에뮬레이터 구성 조회', 'dev', 'GET', '/api/projects/rebuild-hub/versions/v0.1/infra', 200)
local_aws = inf.get('localAws') or {}
infra_paths = {f['path'] for f in inf['files']}
check('로컬 AWS 에뮬레이터 6종 실행 파일(LocalStack Compose·Terraform·init/provision/.env)과 리소스 유도',
      infra_paths == {'infra/terraform/main.tf', 'infra/terraform/variables.tf', 'infra/k8s/deployment.yaml', 'docker-compose.yml', 'Dockerfile', 'infra/terraform/ops.tf'}
      and len(local_aws.get('files', [])) == 6
      and any(f['path'].endswith('docker-compose.local-aws.yml') for f in local_aws['files'])
      and any(f['path'].endswith('provider.localstack.tf') for f in local_aws['files'])
      and any(r['service'] == 's3' for r in local_aws.get('resources', []))
      and any(r['service'] == 'sqs' for r in local_aws.get('resources', []))
      and any(r['service'] == 'secretsmanager' for r in local_aws.get('resources', [])),
      local_aws.get('summary'))
check('인프라 묶음에 만든 설계 기준(버전·내용 해시)이 실리고, 리소스 이름은 프로젝트 주소로 시작함(다른 프로젝트와 겹치지 않게)',
      inf.get('version') == 'v0.1' and len(inf.get('treeHash') or '') == 64
      and all(r['name'].startswith(('rebuild-hub', '/rebuild-hub', '/feedev/rebuild-hub', 'alias/rebuild-hub', 'no-reply@rebuild-hub')) for r in local_aws.get('resources', [])),
      {'version': inf.get('version'), 'treeHash': inf.get('treeHash'), 'names': [r['name'] for r in local_aws.get('resources', [])]})
cov = {c['kind']: c for c in inf.get('opsCoverage', [])}
check('인프라가 레거시 운영 의존성 대응을 보임(메일·캐시·큐 대응, 결제는 확인 필요)',
      cov.get('메일', {}).get('status') == '대응'
      and cov.get('캐시', {}).get('status') == '대응'
      and cov.get('메시지 큐', {}).get('status') == '대응'
      and cov.get('결제', {}).get('status') == '확인 필요'
      and inf['spec']['datastores'][0].get('engine') == 'PostgreSQL 16'
      and inf['spec']['datastores'][0].get('kindStatus') == '제안',
      {'coverage': inf.get('opsCoverage'), 'datastores': inf['spec']['datastores']})
ops_tf = next((f['content'] for f in inf['files'] if f['path'] == 'infra/terraform/ops.tf'), '')
env_cov = cov.get('환경 변수', {})
check('운영 의존성 대응: 메일은 SES 보낸이, 환경 변수는 SSM 매개변수(DATABASE_URL)와 값 없는 비밀값(STRIPE_API_KEY)으로 만들고 대응으로 셈',
      env_cov.get('status') == '대응'
      and 'SSM 매개변수 /rebuild-hub/local/env/' in env_cov.get('target', '') and 'Secrets Manager rebuild-hub/local/env/' in env_cov.get('target', '')
      and 'resource "aws_ses_email_identity" "mail_from"' in ops_tf
      and 'name        = "/${var.project_name}/${var.env}/env/DATABASE_URL"' in ops_tf
      and 'resource "aws_secretsmanager_secret" "env_stripe_api_key"' in ops_tf and 'aws_secretsmanager_secret_version' not in ops_tf
      and not any(f['path'].startswith('infra/migration/') for f in inf['files']),
      {'coverage': env_cov, 'ops.tf': ops_tf[:1500]})

expect('고객은 로컬 AWS 프로비저닝 차단(403)', 'cust', 'POST', '/api/projects/rebuild-hub/infra/local/apply', 403, {
    'version': 'v0.1', 'endpoint': aws_ep, 'useBuiltinEmulator': True,
})
expect('루프백이 아닌 외부 AWS 주소는 차단(400)', 'dev', 'POST', '/api/projects/rebuild-hub/infra/local/apply', 400, {
    'version': 'v0.1', 'endpoint': 'https://s3.amazonaws.com', 'useBuiltinEmulator': True,
})

st_before = expect('프로비저닝 전 로컬 AWS 상태는 중지됨', 'dev', 'GET', f'/api/projects/rebuild-hub/infra/local/status?version=v0.1&endpoint={aws_ep}', 200)
check('시작 전 running=False', st_before['running'] is False and st_before['mode'] == 'stopped', st_before)

applied = expect('내장 AWS 에뮬레이터 자동 기동 + 전체 백엔드 인프라 프로비저닝 + 스모크 검증', 'dev', 'POST', '/api/projects/rebuild-hub/infra/local/apply', 200, {
    'version': 'v0.1', 'endpoint': aws_ep, 'useBuiltinEmulator': True,
})
check('프로비저닝 리소스 전부 생성 및 STS/S3/SQS/Secrets 왕복 스모크 검증 통과',
      applied['running'] is True
      and applied['mode'] == 'builtin'
      and applied['healthy'] is True
      and len(applied['provisioned']) >= 6
      and all(p['status'] != 'error' for p in applied['provisioned'])
      and len(applied['smokeChecks']) >= 4
      and all(sc['passed'] is True for sc in applied['smokeChecks']),
      applied)
r_prov = {(p['service'], p['name']) for p in applied['provisioned']}
check('로컬 AWS 에 기존 환경 변수의 SSM 매개변수·이름만 있는 비밀값과 SES 보낸이를 만들고, 보낸 메일함·매개변수 확인이 통과',
      ('ssm', '/rebuild-hub/local/env/DATABASE_URL') in r_prov and ('secretsmanager', 'rebuild-hub/local/env/STRIPE_API_KEY') in r_prov
      and ('ses', 'no-reply@rebuild-hub.local.test') in r_prov
      and any(sc['service'] == 'ses' and sc['operation'].startswith('신원·보낸 메일함') and sc['passed'] for sc in applied['smokeChecks'])
      and any(sc['service'] == 'ssm' and sc['operation'] == 'GetParameter (/rebuild-hub/local/env/DATABASE_URL)' and sc['passed'] for sc in applied['smokeChecks']),
      {'provisioned': sorted(r_prov), 'smoke': applied['smokeChecks']})

# 실제 로컬 HTTP 에뮬레이터에 직접 S3 객체 Put/Get 및 /_localstack/health 확인
with urllib.request.urlopen(f'{aws_ep}/_localstack/health', timeout=5) as resp:
    health_json = json.loads(resp.read().decode('utf-8'))
check('에뮬레이터 /_localstack/health 직접 응답 정상', health_json.get('edition') == 'feedev-builtin' and health_json.get('services', {}).get('s3') == 'running', health_json)

first_bucket = next(p['name'] for p in applied['provisioned'] if p['service'] == 's3')
put_req = urllib.request.Request(f'{aws_ep}/{first_bucket}/hello-rebuild.txt', data=b'local-aws-ok', method='PUT')
with urllib.request.urlopen(put_req, timeout=5) as resp:
    put_status = resp.status
with urllib.request.urlopen(f'{aws_ep}/{first_bucket}/hello-rebuild.txt', timeout=5) as resp:
    got_body = resp.read()
check('실제 에뮬레이터 S3 버킷에 파일 직접 업로드/조회 왕복 성공', put_status == 200 and got_body == b'local-aws-ok', (put_status, got_body))

st_live = expect('프로비저닝 후 상태 조회에서 모든 리소스 ready 확인', 'dev', 'GET', f'/api/projects/rebuild-hub/infra/local/status?version=v0.1&endpoint={aws_ep}', 200)
check('모든 로컬 AWS 리소스 ready', st_live['running'] is True and st_live['healthy'] is True and all(p['status'] == 'ready' for p in st_live['provisioned']), st_live['provisioned'])

destroyed = expect('로컬 AWS 리소스 정리 및 내장 에뮬레이터 중지', 'dev', 'POST', '/api/projects/rebuild-hub/infra/local/destroy', 200, {
    'version': 'v0.1', 'endpoint': aws_ep, 'stopEmulator': True,
})
check('정리 후 에뮬레이터 중지됨', destroyed['running'] is False and destroyed['mode'] == 'stopped', destroyed)

fake.stop()
shutil.rmtree(WORK, ignore_errors=True)
c.finish('기존 코드 리빌드 E2E 시험')
