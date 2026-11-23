#!/usr/bin/env python3
"""다중 스택 역공학 · PostgreSQL 예약어 DDL/시드 실실행 · 로컬 AWS 데이터 탐색기/라이브 테스트 이벤트 E2E 테스트.

외부 네트워크 없이 hermetic 으로 실행되며 다음을 검증한다:
1. Spring Boot / Django+DRF / FastAPI+SQLModel / Go Gin+GORM / Next.js 재수출 + 인용 SQL 테이블 역공학 분석
2. 합성된 11종 리빌드 SSOT 초안의 design/check 100% 통과
3. 예약어("user", "order", "else")가 포함된 스키마의 schema.sql + seed.sql 실제 PostgreSQL(psql) 실행 통과
4. 로컬 AWS 에뮬레이터 프로비저닝 → 라이브 데이터 탐색기(/infra/local/inspect) → 테스트 이벤트(/infra/local/test-event)
   및 고객 권한 차단(403) · 비루프백 차단(400) · 정리·중지까지 전 구간 검증.

쓰는 법: python3 tests/multi_stack_e2e.py http://127.0.0.1:4329
"""
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import urllib.parse

from helpers import Client

c = Client(sys.argv[1])
c.login_all()
call, check, expect = c.call, c.check, c.expect

WORK = tempfile.mkdtemp(prefix='feedev-multistack-e2e-')


def write_files(root, files_map):
    for rel, content in files_map.items():
        full = os.path.join(root, rel)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, 'w', encoding='utf-8') as f:
            f.write(content)


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


try:
    # 1. 5개 스택(Spring·Django·FastAPI/SQLModel·Go Gin/GORM·Next.js 재수출 + 인용 PostgreSQL DDL) 복합 AS-IS 저장소 준비
    asis_root = os.path.join(WORK, 'polyglot-legacy')
    write_files(asis_root, {
        'pom.xml': '<project><dependencies><dependency><artifactId>spring-boot-starter-web</artifactId></dependency><dependency><artifactId>mybatis-spring-boot-starter</artifactId></dependency></dependencies></project>',
        'src/main/java/com/acme/CommentsApi.java': '''@RestController
@RequestMapping(path = "/articles/{slug}/comments")
public class CommentsApi {
  @GetMapping
  public void list() {}
  @PostMapping
  public void create() {}
  @RequestMapping(path = "{id}", method = RequestMethod.DELETE)
  public void remove() {}
}
''',
        'pyproject.toml': '[project]\ndependencies = ["fastapi", "sqlmodel", "django", "djangorestframework"]\n',
        'fastapi_app/routes/items.py': '''from fastapi import APIRouter
router = APIRouter(prefix="/items", tags=["items"])
@router.get("/")
def list_items(): pass
@router.post("/")
def create_item(): pass
@router.get("/{id}")
def get_item(): pass
''',
        'fastapi_app/models.py': '''from sqlmodel import SQLModel
class ItemBase(SQLModel):
    title: str
    description: str | None = None

class Item(ItemBase, table=True):
    id: str
    owner_id: str
''',
        'django_app/articles/urls.py': '''"""
Example: url(r'^$', views.home)
"""
router.register(r'posts', PostViewSet)
urlpatterns = [
    url(r'^', include(router.urls)),
    url(r'^posts/(?P<slug>[-\\w]+)/favorite/?$', FavoriteView.as_view()),
]
''',
        'django_app/articles/models.py': '''from django.db import models
class Post(models.Model):
    slug = models.SlugField(unique=True)
    title = models.CharField(max_length=255)
''',
        'go.mod': 'module example.com/poly\nrequire (\n  github.com/gin-gonic/gin v1.10.0\n  gorm.io/gorm v1.25.0\n)\n',
        'go_svc/articles/routers.go': '''package articles
func BillingRegister(router *gin.RouterGroup) {
    router.GET("", ListBilling)
    router.POST("/charge", ChargeBilling)
}
''',
        'go_svc/articles/models.go': '''package articles
type InvoiceModel struct {
    gorm.Model
    OrderCode string `gorm:"uniqueIndex"`
    Amount int
}
''',
        'next_app/app/api/auth/[...nextauth]/route.ts': "export { GET, POST } from 'app/auth';\n",
        'migrations/001_init.sql': '''CREATE TABLE IF NOT EXISTS "user" (
  id uuid PRIMARY KEY,
  email text NOT NULL,
  "order" integer NOT NULL
);
CREATE TABLE IF NOT EXISTS public."case" (
  id uuid PRIMARY KEY,
  "else" text NOT NULL
);
''',
    })

    # 2. 프로젝트 생성 및 다중 스택 분석 실행
    proj_dir = os.path.join(WORK, 'poly-design')
    os.makedirs(proj_dir, exist_ok=True)
    expect('다중 스택 E2E 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {
        'slug': 'poly-e2e',
        'name': '다중 스택 리빌드 검증',
        'rootPath': proj_dir,
    })
    expect('개발자 멤버 등록', 'admin', 'POST', '/api/projects/poly-e2e/members', 200, {
        'email': 'dev@test.example', 'roleId': 'developer',
    })
    expect('고객 멤버 등록', 'admin', 'POST', '/api/projects/poly-e2e/members', 200, {
        'email': 'cust@test.example', 'roleId': 'customer',
    })

    rep = expect('5개 스택 복합 AS-IS 역공학 분석', 'admin', 'POST', '/api/projects/poly-e2e/analysis', 201, {
        'localCodePaths': [asis_root],
        'includeFiles': False,
    })
    asis = rep['asIs']
    ep_keys = {(e['method'], e['path']) for e in asis['endpoints']}
    ent_tables = {e['table'] for e in asis['entities']}
    fws = set(asis['frameworks'])
    check('Spring/FastAPI/Django/Go/Next.js 프레임워크 전부 감지',
          {'Spring Boot', 'MyBatis', 'FastAPI', 'SQLModel', 'Django', 'DRF', 'Gin', 'GORM'}.issubset(fws),
          fws)
    check('Spring 클래스+메서드 매핑 정확 추출',
          ('GET', '/articles/{slug}/comments') in ep_keys
          and ('POST', '/articles/{slug}/comments') in ep_keys
          and ('DELETE', '/articles/{slug}/comments/{id}') in ep_keys,
          sorted(ep_keys))
    check('FastAPI APIRouter prefix + Django router.register/url + Go func prefix + Next.js 재수출 추출',
          ('GET', '/items') in ep_keys
          and ('GET', '/items/{id}') in ep_keys
          and ('GET', '/posts') in ep_keys
          and ('POST', '/posts/{slug}/favorite') in ep_keys
          and ('POST', '/billing/charge') in ep_keys
          and ('GET', '/api/auth/{nextauth}') in ep_keys
          and ('POST', '/api/auth/{nextauth}') in ep_keys,
          sorted(ep_keys))
    check('SQLModel·Django·GORM·인용 PostgreSQL 테이블("user", "case") 전부 추출',
          {'item', 'post', 'invoice', 'user', 'case'}.issubset(ent_tables),
          sorted(ent_tables))

    # 3. 리빌드 SSOT 합성 + design/check 통과 + v0.1 확정
    draft = expect('다중 스택 리빌드 SSOT 초안 합성', 'dev', 'POST', '/api/projects/poly-e2e/analysis/draft', 200, {
        'reportId': rep['id'],
        'writeToFolder': True,
        'force': True,
    })
    check('11종 문서 포함 리빌드 파일 생성', len(draft['files']) >= 14, len(draft['files']))
    chk = expect('리빌드 SSOT 설계 검사 통과', 'dev', 'POST', '/api/projects/poly-e2e/design/check', 200, {'work': True})
    check('설계 검사 오류 0건', chk['passed'] is True, chk)
    expect('v0.1 스냅샷 발행', 'dev', 'POST', '/api/projects/poly-e2e/design/versions', 201, {
        'id': 'v0.1', 'title': '다중 스택 리빌드 초안',
    })

    # 4. 생성된 schema.sql + seed.sql (예약어 테이블·컬럼 포함)을 실제 로컬 PostgreSQL에 적용 검증!
    spec = expect('v0.1 구현 명세(schema.sql) 조회', 'dev', 'GET', '/api/projects/poly-e2e/versions/v0.1/spec', 200)
    devenv = expect('v0.1 개발환경(seed.sql + .env.example) 조회', 'dev', 'GET', '/api/projects/poly-e2e/versions/v0.1/devenv', 200)
    env_ex = next(f['content'] for f in devenv['files'] if f['path'] == '.env.example')
    check('.env.example 에 AWS_ENDPOINT_URL 기본값 포함', 'AWS_ENDPOINT_URL=http://127.0.0.1:4566' in env_ex, env_ex)
    seed_sql = next(f['content'] for f in devenv['files'] if f['path'].endswith('seed.sql'))
    ddl_path = os.path.join(WORK, 'schema.sql')
    seed_path = os.path.join(WORK, 'seed.sql')
    open(ddl_path, 'w', encoding='utf-8').write(spec['ddlSql'])
    open(seed_path, 'w', encoding='utf-8').write(seed_sql)
    pg_db = f'feedev_ms_pg_{os.getpid()}'
    try:
        subprocess.run(['dropdb', '--if-exists', pg_db], stderr=subprocess.DEVNULL)
        subprocess.run(['createdb', pg_db], check=True, capture_output=True)
        p1 = subprocess.run(['psql', '-d', pg_db, '-v', 'ON_ERROR_STOP=1', '-f', ddl_path], capture_output=True, text=True)
        check('예약어 포함 schema.sql 실제 PostgreSQL 실행 통과', p1.returncode == 0, p1.stderr)
        p2 = subprocess.run(['psql', '-d', pg_db, '-v', 'ON_ERROR_STOP=1', '-f', seed_path], capture_output=True, text=True)
        check('예약어 포함 seed.sql 실제 PostgreSQL 실행 통과', p2.returncode == 0, p2.stderr)
    finally:
        subprocess.run(['dropdb', '--if-exists', pg_db], stderr=subprocess.DEVNULL)

    # 5. 로컬 AWS 에뮬레이터 프로비저닝 → 라이브 데이터 탐색기(/inspect) → 라이브 테스트 이벤트(/test-event) → 정리
    aws_ep = f'http://127.0.0.1:{free_port()}'
    enc_ep = urllib.parse.quote(aws_ep, safe='')
    expect('고객은 AWS 테스트 이벤트 발행 차단(403)', 'cust', 'POST', '/api/projects/poly-e2e/infra/local/test-event', 403, {
        'version': 'v0.1', 'endpoint': aws_ep, 'kind': 'all', 'payload': 'x',
    })
    expect('외부 AWS 주소 탐색 차단(400)', 'dev', 'GET', '/api/projects/poly-e2e/infra/local/inspect?version=v0.1&endpoint=https://s3.amazonaws.com', 400)

    applied = expect('내장 AWS 에뮬레이터 기동 및 프로비저닝', 'dev', 'POST', '/api/projects/poly-e2e/infra/local/apply', 200, {
        'version': 'v0.1', 'endpoint': aws_ep, 'useBuiltinEmulator': True,
    })
    check('로컬 AWS 프로비저닝 정상 및 스모크 통과', applied['running'] is True and applied['healthy'] is True, applied)

    snap0 = expect('프로비저닝 직후 데이터 탐색기(/inspect) 조회', 'dev', 'GET', f'/api/projects/poly-e2e/infra/local/inspect?version=v0.1&endpoint={enc_ep}', 200)
    check('탐색기가 실행 중 상태와 버킷·시크릿·SSM 목록을 반환',
          snap0['running'] is True and snap0['mode'] == 'builtin' and len(snap0['buckets']) >= 1 and len(snap0['secrets']) >= 1,
          snap0)

    snap1 = expect('라이브 테스트 이벤트(all: S3·SQS·SES·Logs) 발행', 'dev', 'POST', '/api/projects/poly-e2e/infra/local/test-event', 200, {
        'version': 'v0.1', 'endpoint': aws_ep, 'kind': 'all', 'payload': '다중 스택 테스트 이벤트',
    })
    check('테스트 이벤트 후 S3 객체·SQS 메시지·SES 개발 메일·CloudWatch 로그 실데이터 확인',
          any(b['objectCount'] >= 1 for b in snap1['buckets'])
          and any(q['messageCount'] >= 1 for q in snap1['queues'])
          and len(snap1['sentEmails']) >= 1
          and any(g['eventCount'] >= 1 for g in snap1['logGroups']),
          snap1)

    destroyed = expect('로컬 AWS 리소스 정리 및 에뮬레이터 중지', 'dev', 'POST', '/api/projects/poly-e2e/infra/local/destroy', 200, {
        'version': 'v0.1', 'endpoint': aws_ep, 'stopEmulator': True,
    })
    check('에뮬레이터 중지 확인', destroyed['running'] is False and destroyed['mode'] == 'stopped', destroyed)
finally:
    shutil.rmtree(WORK, ignore_errors=True)

c.finish('다중 스택 · PostgreSQL · 로컬 AWS 탐색기 E2E')
