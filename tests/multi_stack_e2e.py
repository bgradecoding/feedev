#!/usr/bin/env python3
"""다중 스택 역공학 · PostgreSQL 예약어 DDL/시드 실실행 · 로컬 AWS 데이터 탐색기/라이브 테스트 이벤트 E2E 테스트.

외부 네트워크 없이 hermetic 으로 실행되며 다음을 검증한다:
1. Spring Boot / Django+DRF / FastAPI+SQLModel / Go Gin+GORM / Next.js 재수출 + 인용 SQL 테이블 역공학 분석
2. 합성된 11종 리빌드 SSOT 초안의 design/check 100% 통과
3. 예약어("user", "order", "else")가 포함된 스키마의 schema.sql + seed.sql 실제 PostgreSQL(psql) 실행 통과
4. 로컬 AWS 에뮬레이터 프로비저닝 → 라이브 데이터 탐색기(/infra/local/inspect) → 테스트 이벤트(/infra/local/test-event)
   및 고객 권한 차단(403) · 비루프백 차단(400) · 정리·중지까지 전 구간 검증.
5. Spring Boot 2.3 · Java 8 · MariaDB 레거시의 빌드·설정·보안·운영 의존성 분석, 화면마다 초안, 회의용 보기의 소스 경로 감춤,
   운영 의존성마다 새 리소스(SES·EventBridge Scheduler·S3·SSM·Secrets)와 '대응' 판정, DB 이관 계획(실제 PostgreSQL 에서 옮기기·확인 SQL 실행),
   개발환경 .env.example·로컬 메일함·이관 원본 DB, 로컬 AWS 에서 새 리소스 확인, 태스크 맨 앞의 'AS-IS 동작 고정'

쓰는 법: python3 tests/multi_stack_e2e.py http://127.0.0.1:4329
"""
import json
import os
import re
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

    # 6. Spring Boot 2.3 · Java 8 · MariaDB 레거시: 빌드·설정·보안·운영 의존성 분석 → 화면마다 초안 → 회의용 보기 → 인프라 대응 · 개발환경
    spring_root = os.path.join(WORK, 'legacy-order')
    discount = ''.join(f'  // 레거시 할인 규칙 {n}: 등급과 금액 구간마다 다른 할인율(하드코딩)\n' for n in range(1, 21))
    write_files(spring_root, {
        'pom.xml': '<project>\n<parent><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-parent</artifactId><version>2.3.12.RELEASE</version></parent>\n'
                   '<properties><java.version>1.8</java.version></properties>\n<dependencies>\n'
                   '<dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-security</artifactId></dependency>\n'
                   '<dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-mail</artifactId></dependency>\n'
                   '<dependency><groupId>org.mariadb.jdbc</groupId><artifactId>mariadb-java-client</artifactId></dependency>\n</dependencies>\n</project>\n',
        'src/main/resources/application.properties': 'spring.datasource.url=${DB_URL:jdbc:mariadb://localhost:3306/orders}\nspring.datasource.password=${DB_PASSWORD}\n'
                                                     'spring.mail.host=${SMTP_HOST:smtp.example.com}\norder.export.dir=${EXPORT_DIR:/var/legacy/export}\n',
        'src/main/java/com/acme/order/config/SecurityConfig.java': 'public class SecurityConfig extends WebSecurityConfigurerAdapter {\n'
                                                                   '  protected void configure(HttpSecurity http) throws Exception {\n'
                                                                   '    http.authorizeRequests().antMatchers("/api/**").authenticated().and().formLogin().loginPage("/login");\n  }\n}\n',
        'src/main/java/com/acme/order/web/OrderController.java': '@RestController\n@RequestMapping("/api/orders")\npublic class OrderController {\n'
                                                                 '  @GetMapping\n  public List<Order> list() { return service.list(); }\n'
                                                                 '  @GetMapping("/{id}")\n  public Order get(@PathVariable Long id) { return service.get(id); }\n'
                                                                 '  @PutMapping("/{id}/status")\n  public Order changeStatus(@PathVariable Long id) { return service.get(id); }\n'
                                                                 '  @DeleteMapping("/{id}")\n  public void cancel(@PathVariable Long id) { service.cancel(id); }\n}\n',
        'src/main/java/com/acme/order/service/OrderService.java': 'import org.springframework.mail.javamail.JavaMailSender;\npublic class OrderService {\n'
                                                                  '  // TODO: 재고 확인 없이 주문을 받음\n  public void cancel(Long id) { orders.deleteById(id); }\n'
                                                                  '  @Scheduled(cron = "0 0 2 * * *")\n  public void exportDailyOrders() { /* CSV 내보내기 */ }\n' + discount + '}\n',
        'src/main/java/com/acme/order/domain/Order.java': 'import javax.persistence.*;\n@Entity\n@Table(name = "orders")\npublic class Order {\n'
                                                          '  @Id private Long id;\n  @Column(nullable = false) private String status; // RECEIVED, PAID, SHIPPED, CANCELED\n}\n',
        'src/test/java/com/acme/order/OrderServiceTest.java': 'public class OrderServiceTest { }\n',
        'src/main/resources/templates/order-list-page.html': '<html><body><h1>주문 목록</h1></body></html>',
        'src/main/resources/templates/order-detail-page.html': '<html><body><h1>주문 상세</h1></body></html>',
        'src/main/resources/templates/admin/order-dashboard-page.html': '<html><body><h1>주문 현황</h1></body></html>',
    })
    spring_proj = os.path.join(WORK, 'legacy-order-design')
    os.makedirs(spring_proj, exist_ok=True)
    expect('Spring 레거시 리빌드 프로젝트 생성', 'admin', 'POST', '/api/projects', 201, {'slug': 'legacy-order', 'name': '주문 관리 리빌드', 'rootPath': spring_proj})
    expect('개발자 등록(Spring)', 'admin', 'POST', '/api/projects/legacy-order/members', 200, {'email': 'dev@test.example', 'roleId': 'developer'})
    expect('고객 등록(Spring)', 'admin', 'POST', '/api/projects/legacy-order/members', 200, {'email': 'cust@test.example', 'roleId': 'customer'})
    srep = expect('Spring 레거시 분석', 'admin', 'POST', '/api/projects/legacy-order/analysis', 201, {'localCodePaths': [spring_root]})
    sa = srep['asIs']
    check('Spring Security·폼 로그인을 인증 신호로 읽고 /api/** 인증 필요를 남김(인증 신호 없음 P1 없음)',
          'Spring Security' in sa['authSignals'] and '폼 로그인(세션)' in sa['authSignals']
          and any(r['pattern'] == '/api/**' and r['access'] == '인증 필요' for r in sa['accessRules'])
          and not any(r['category'] == '인증/보안' for r in sa['rebuildRisks']),
          {'auth': sa['authSignals'], 'rules': sa['accessRules']})
    check('MariaDB·메일·환경 변수(위치)·서버 폴더·예약 작업을 운영 의존성으로 꺼냄',
          'MariaDB' in sa['integrations'] and '이메일/SMTP/SES' in sa['integrations']
          and {'DB_URL', 'DB_PASSWORD', 'SMTP_HOST', 'EXPORT_DIR'}.issubset(set(sa['envVars']))
          and any(o['kind'] == '환경 변수' and o['name'] == 'SMTP_HOST' and o['file'] == 'src/main/resources/application.properties' and o['line'] == 3 for o in sa['opsDependencies'])
          and any(o['kind'] == '파일 경로' and o['name'] == 'order.export.dir' for o in sa['opsDependencies'])
          and any(j['name'] == 'exportDailyOrders' and j['when'] == '매일 02:00' for j in sa['scheduledJobs']),
          {'ops': sa['opsDependencies'], 'jobs': sa['scheduledJobs']})
    check('Spring Boot 2.3.12 지원 종료(P1)·Java 1.8·Maven·javax 사용처',
          any(st['name'] == 'Spring Boot' and st['version'] == '2.3.12.RELEASE' and st['support'] == '지원 종료' for st in sa['stack'])
          and any(st['name'] == 'Java' and st['version'] == '1.8' for st in sa['stack'])
          and any(st['kind'] == '빌드 도구' and st['name'] == 'Maven' for st in sa['stack'])
          and any(r['severity'] == 'P1' and r['category'] == '지원 종료 버전' for r in sa['rebuildRisks'])
          and any(u['text'] == 'javax.persistence' for u in sa['upgradeItems']),
          {'stack': sa['stack']})
    check('빈 시험 클래스는 시험 0개로 세고 P1 테스트 부재를 냄',
          sa['testCases'] == 0 and len(sa['emptyTestFiles']) == 1
          and any(r['category'] == '테스트 부재' and '빈 시험 파일' in r['detail'] for r in sa['rebuildRisks']),
          {'tests': sa['testFiles'], 'cases': sa['testCases']})
    check('TODO 위치와 규칙 후보(물리 삭제·상태 값·되풀이 규칙 주석 1건)를 남김',
          any(d['kind'] == 'TODO' and d['line'] == 3 for d in sa['debtItems'])
          and any(f['kind'] == '물리 삭제' and f['symbol'] == 'cancel' for f in sa['ruleCandidates'])
          and any(f['kind'] == '상태 값' and 'CANCELED' in f['text'] for f in sa['ruleCandidates'])
          and [f['count'] for f in sa['ruleCandidates'] if f['kind'] == '규칙 주석'] == [20],
          sa['ruleCandidates'])
    check('화면 경로에 꼬리 붙임표가 없고 가짜 도메인이 없음',
          {sc['route'] for sc in sa['screens']} == {'/order-list', '/order-detail', '/admin/order-dashboard'}
          and [d['name'] for d in sa['domains']] == ['orders'],
          {'screens': sa['screens'], 'domains': sa['domains']})
    expect('Spring 레거시 초안 합성', 'dev', 'POST', '/api/projects/legacy-order/analysis/draft', 200, {'analysisId': srep['id'], 'writeToFolder': True})
    schk = expect('Spring 레거시 초안 검사', 'dev', 'POST', '/api/projects/legacy-order/design/check', 200, {})
    check('Spring 레거시 초안 검사 통과', schk['passed'] is True, schk)
    expect('Spring 레거시 v0.1 발행', 'dev', 'POST', '/api/projects/legacy-order/design/versions', 201, {'id': 'v0.1', 'title': '주문 관리 리빌드 초안'})
    sm_int = expect('Spring 레거시 내부용 모델', 'dev', 'GET', '/p/legacy-order/api/versions/v0.1/model?view=internal', 200)
    sm_ext = expect('Spring 레거시 회의용 모델(고객)', 'cust', 'GET', '/p/legacy-order/api/versions/v0.1/model?view=external', 200)
    check('분석한 화면 3개(관리자 주문 현황 포함)가 초안에 하나씩',
          sorted(sc['title'] for sc in sm_int['screens']) == ['주문 목록', '주문 상세', '주문 현황']
          and any(sc['app'] == 'admin' for sc in sm_int['screens']),
          [(sc['id'], sc['app'], sc['title']) for sc in sm_int['screens']])
    s_ifs = {(i['method'], i['path']): i for i in sm_int['interfaces']}
    check('레거시 API 4건이 모두 인터페이스로 옮겨지고, /api/** 인증 필요 설정대로 공개 API 가 없음',
          {('GET', '/api/orders'), ('GET', '/api/orders/{id}'), ('PUT', '/api/orders/{id}/status'), ('DELETE', '/api/orders/{id}')}.issubset(set(s_ifs))
          and all(i['contract']['auth'] == 'bearer' for i in sm_int['interfaces'])
          and not any('공개' in a['access'] for a in sm_int['actions'])
          and not any(r['name'] == 'API 접근 기준 확인' for r in sm_int['rules']),
          [(k, i['contract']['auth']) for k, i in s_ifs.items()])
    id_param = next(p for p in s_ifs[('GET', '/api/orders/{id}')]['contract']['params'] if p['name'] == 'id')
    check('경로 값은 레거시 선언(@PathVariable Long id)대로 숫자 타입·숫자 예시(실호출이 EX-001 로 형식 오류가 나지 않게)',
          id_param['type'] == 'integer' and id_param.get('example') == 1, id_param)
    ext_json = json.dumps(sm_ext, ensure_ascii=False)
    check('회의용 원본에 레거시 소스 경로·역공학 낱말이 없음',
          not any(bad in ext_json for bad in ('src/main/', '.java', '역공학', '정적 분석')),
          [bad for bad in ('src/main/', '.java', '역공학', '정적 분석') if bad in ext_json])
    check('업무 규칙 후보마다 동작 조건(기본안 + 확인 질문)',
          any(r['status'] == '기본안' and '물리 삭제' in r['text'] for r in sm_int['rules'])
          and any(r['status'] == '기본안' and 'RECEIVED' in r['text'] for r in sm_int['rules'])
          and len({r['text'] for r in sm_int['rules']}) == len(sm_int['rules']),
          [(r['id'], r['text']) for r in sm_int['rules']])
    sinf = expect('Spring 레거시 v0.1 인프라', 'dev', 'GET', '/api/projects/legacy-order/versions/v0.1/infra', 200)
    scov = {c['kind']: c['status'] for c in sinf.get('opsCoverage', [])}
    sops = {c['kind']: c for c in sinf.get('opsCoverage', [])}
    check('인프라가 레거시 운영 의존성마다 새 리소스로 대응(메일 SES · 예약 작업 EventBridge Scheduler · 서버 폴더 S3 · 환경 변수 SSM/Secrets · DB 이관 계획)하고 빠짐이 없음',
          scov.get('예약 작업') == '대응' and scov.get('파일 경로') == '대응' and scov.get('메일') == '대응' and scov.get('데이터베이스') == '대응' and scov.get('환경 변수') == '대응'
          and sops['예약 작업']['target'] == 'EventBridge Scheduler legacy-order-local-export-daily-orders · cron(0 2 * * ? *)'
          and sops['파일 경로']['target'] == 'S3 버킷 legacy-order-local-order-export'
          and 'infra/migration/README.md' in sops['데이터베이스']['target']
          and 'Secrets Manager legacy-order/local/env/' in sops['환경 변수']['target']
          and sinf['audit']['passed'] is True and '빠짐' not in sinf['audit']['summary']
          and sinf['spec']['datastores'][0].get('legacyEngine') == 'MariaDB'
          and sinf['spec']['services'][0].get('runtimeStatus') == '제안',
          {'coverage': sinf.get('opsCoverage'), 'audit': sinf['audit']['summary']})
    sfiles = {f['path']: f['content'] for f in sinf['files']}
    ops_tf = sfiles.get('infra/terraform/ops.tf', '')
    check('운영 Terraform(ops.tf): SES 보낸이 · EventBridge Scheduler 일정(Spring cron 0 0 2 * * * → cron(0 2 * * ? *), 작업 큐·역할) · 서버 폴더 S3 · 환경 변수 SSM · 비밀값은 이름만',
          'resource "aws_ses_email_identity" "mail_from"' in ops_tf
          and 'schedule_expression          = "cron(0 2 * * ? *)"' in ops_tf
          and 'schedule_expression_timezone = var.schedule_timezone' in ops_tf
          and 'arn      = aws_sqs_queue.scheduled_jobs.arn' in ops_tf
          and 'bucket = "${var.project_name}-${var.env}-order-export"' in ops_tf
          and '/env/SMTP_HOST"' in ops_tf and '/env/EXPORT_DIR"' in ops_tf
          and 'resource "aws_secretsmanager_secret" "env_db_password"' in ops_tf and 'aws_secretsmanager_secret_version' not in ops_tf,
          ops_tf[:3000])
    mig = sfiles.get('infra/migration/README.md', '')
    check('DB 엔진이 바뀌므로(MariaDB → PostgreSQL) 이관 계획(차례·확인 목록·되돌리기)과 pgloader 설정·새 표로 옮기기·행 수 확인 SQL',
          mig.startswith('# 데이터 이관 계획: 기존 MariaDB → 새 PostgreSQL 16(제안)')
          and all(f'- [ ] {label}' in mig for label in ('자료형:', 'AUTO_INCREMENT→IDENTITY:', '대소문자:', '날짜:', '문자 집합:', '예약어:'))
          and '## 차례' in mig and '## 되돌리기' in mig
          and 'FROM {{LEGACY_DB_URL}}' in sfiles.get('infra/migration/pgloader.load', '')
          and {'infra/migration/transform.sql', 'infra/migration/verify.sql'}.issubset(sfiles),
          {'files': sorted(sfiles), 'readme': mig[:800]})
    check('감사가 옮길 데이터 이관을 주의(IAC-MIG-01, P2)로 남기고, 새 파일에 비밀값 경고·빠짐은 없음',
          any(f['rule'] == 'IAC-MIG-01' and f['severity'] == 'P2' for f in sinf['audit']['findings'])
          and not any(f['rule'] in ('IAC-SEC-01', 'IAC-OPS-01') for f in sinf['audit']['findings']),
          sinf['audit']['findings'])

    # 이관 연습을 실제 PostgreSQL 에서: pgloader 가 싣는 자리(legacy 스키마)에 기존 자료를 두고 transform.sql → verify.sql
    sspec = expect('Spring 레거시 v0.1 구현 계약(schema.sql)', 'dev', 'GET', '/api/projects/legacy-order/versions/v0.1/spec', 200)
    sdev = expect('Spring 레거시 v0.1 개발환경', 'dev', 'GET', '/api/projects/legacy-order/versions/v0.1/devenv', 200)
    sseed = next(f['content'] for f in sdev['files'] if f['path'].endswith('seed.sql'))
    mig_tables = re.search(r"FOREACH t IN ARRAY ARRAY\[([^\]]*)\]", sfiles['infra/migration/transform.sql'])
    mig_tables = [t.strip().strip("'") for t in mig_tables.group(1).split(',')] if mig_tables else []
    mig_dir = os.path.join(WORK, 'migration-rehearsal')
    os.makedirs(mig_dir, exist_ok=True)
    for name, body in (('schema.sql', sspec['ddlSql']), ('transform.sql', sfiles['infra/migration/transform.sql']), ('verify.sql', sfiles['infra/migration/verify.sql']),
                       # 확인 목록(AUTO_INCREMENT→IDENTITY)대로 번호 열을 GENERATED ALWAYS AS IDENTITY 로 바꾼 새 표
                       ('identity.sql', 'ALTER TABLE public."orders" ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY;\n'),
                       ('legacy.sql', 'CREATE SCHEMA legacy;\n' + ''.join(f'CREATE TABLE legacy."{t}" (LIKE public."{t}" INCLUDING DEFAULTS);\nALTER TABLE legacy."{t}" ADD COLUMN legacy_memo text DEFAULT \'기존 메모\';\n' for t in mig_tables)),
                       ('legacy-seed.sql', 'SET search_path TO legacy;\n' + sseed)):
        open(os.path.join(mig_dir, name), 'w', encoding='utf-8').write(body)
    mig_db = f'feedev_p2_mig_{os.getpid()}'
    psql = lambda f: subprocess.run(['psql', '-d', mig_db, '-v', 'ON_ERROR_STOP=1', '-f', os.path.join(mig_dir, f)], capture_output=True, text=True)
    try:
        subprocess.run(['dropdb', '--if-exists', mig_db], stderr=subprocess.DEVNULL)
        subprocess.run(['createdb', mig_db], check=True, capture_output=True)
        steps = [(f, psql(f)) for f in ('schema.sql', 'identity.sql', 'legacy.sql', 'legacy-seed.sql', 'transform.sql', 'verify.sql')]
        out = {f: r.stdout + r.stderr for f, r in steps}
        moved = subprocess.run(['psql', '-d', mig_db, '-Atc', 'select count(*) from public.orders'], capture_output=True, text=True).stdout.strip()
        next_id = subprocess.run(['psql', '-d', mig_db, '-Atc', "select nextval(pg_get_serial_sequence('public.orders', 'id')) = (select max(id) + 1 from public.orders)"], capture_output=True, text=True).stdout.strip()
        check('이관 연습: 새 표(번호 열 GENERATED ALWAYS AS IDENTITY) → 기존 자료(legacy 스키마) → transform.sql(같은 이름의 열만, 기존 번호 그대로) → verify.sql(행 수 같음)이 실제 PostgreSQL 에서 통과하고, 번호 생성기가 가장 큰 번호 다음부터 매김',
              mig_tables and all(r.returncode == 0 for _, r in steps) and moved == '1' and next_id == 't'
              and 'orders : 기존 1 · 새 1 · 같음' in out['verify.sql'] and 'legacy_memo' not in out['transform.sql'],
              {'tables': mig_tables, 'steps': [(f, r.returncode, (r.stderr or '')[-400:]) for f, r in steps], 'moved': moved, 'nextId': next_id, 'verify': out['verify.sql'][-600:]})
    finally:
        subprocess.run(['dropdb', '--if-exists', mig_db], stderr=subprocess.DEVNULL)

    senv = next(f['content'] for f in sdev['files'] if f['path'] == '.env.example')
    scompose = next(f['content'] for f in sdev['files'] if f['path'] == 'docker-compose.dev.yml')
    check('.env.example 에 레거시 환경 변수 이름을 옮기고 DB 엔진 차이와 이관 계획을 알림',
          '\nSMTP_HOST=\n' in senv and '\nEXPORT_DIR=\n' in senv and '\nNEW_DB_URL=' in senv and '\nMAIL_SMTP_HOST=127.0.0.1\n' in senv
          and any('MariaDB' in n and 'infra/migration/README.md' in n for n in sdev.get('notes', [])),
          {'env': senv, 'notes': sdev.get('notes')})
    compose_ok = True
    try:
        import yaml
        parsed = yaml.safe_load(scompose)
        compose_ok = parsed['services']['legacy-db']['profiles'] == ['migration'] and parsed['services']['pgloader']['profiles'] == ['migration'] and 'profiles' not in parsed['services']['mail']
    except ImportError:
        pass
    check('개발환경 compose 에 로컬 확인용 메일함(Mailpit)과, 이관 연습 때만 뜨는 이관 원본 DB(MariaDB)·pgloader(migration 프로필)',
          compose_ok and 'axllent/mailpit' in scompose and 'MAIL_SMTP_HOST: mail' in scompose
          and 'legacy-db:\n    image: mariadb:10.11\n    profiles: ["migration"]' in scompose
          and 'pgloader:\n    image: dimitri/pgloader:latest' in scompose,
          scompose)

    # 로컬 AWS: 운영 의존성 리소스까지 만들고 확인(SES 신원·보낸 메일함 · 예약 작업 일정 · 서버 폴더 버킷 · SSM 매개변수)
    s_ep = f'http://127.0.0.1:{free_port()}'
    s_enc = urllib.parse.quote(s_ep, safe='')
    sapplied = expect('Spring 레거시 로컬 AWS 만들기·확인', 'dev', 'POST', '/api/projects/legacy-order/infra/local/apply', 200, {'version': 'v0.1', 'endpoint': s_ep, 'useBuiltinEmulator': True})
    sprov = {(p['service'], p['name']) for p in sapplied.get('provisioned', [])}
    ssmoke = sapplied.get('smokeChecks', [])
    check('로컬 AWS 에 SES 신원·예약 작업 일정·서버 폴더 버킷·SSM 매개변수·이름만 있는 비밀값이 생기고, 보낸 메일함·일정·버킷·매개변수 확인이 모두 통과',
          sapplied.get('healthy') is True
          and {('ses', 'no-reply@legacy-order.local.test'), ('scheduler', 'legacy-order-local-export-daily-orders'), ('sqs', 'legacy-order-local-scheduled-jobs'),
               ('s3', 'legacy-order-local-order-export'), ('ssm', '/legacy-order/local/env/SMTP_HOST'), ('secretsmanager', 'legacy-order/local/env/DB_PASSWORD')}.issubset(sprov)
          and any(c['service'] == 'ses' and c['operation'].startswith('신원·보낸 메일함') and c['passed'] for c in ssmoke)
          and any(c['service'] == 'scheduler' and c['passed'] and 'cron(0 2 * * ? *)' in c['detail'] for c in ssmoke)
          and any(c['service'] == 's3' and c['operation'].startswith('서버 폴더 버킷') and c['passed'] for c in ssmoke)
          and any(c['service'] == 'ssm' and c['passed'] for c in ssmoke)
          and all(c['passed'] for c in ssmoke),
          {'provisioned': sapplied.get('provisioned'), 'smoke': ssmoke})
    sfire = expect('예약 작업 시험: 일정이 보낼 작업을 지금 작업 큐로 보냄', 'dev', 'POST', '/api/projects/legacy-order/infra/local/test-event', 200, {'version': 'v0.1', 'endpoint': s_ep, 'kind': 'scheduler', 'payload': ''})
    jobs_q = next((q for q in sfire.get('queues', []) if q['name'] == 'legacy-order-local-scheduled-jobs'), {})
    check('작업 큐에 job=exportDailyOrders 메시지가 들어오고 탐색기 요약에 예약 작업 일정이 보이며, 보낸 메일함에 확인 메일이 있음',
          jobs_q.get('messageCount') == 1 and jobs_q.get('sampleBodies') == ['{"job":"exportDailyOrders"}'] and '예약 작업 일정 1개' in sfire.get('summary', '')
          and any(m['from'] == 'no-reply@legacy-order.local.test' for m in sfire.get('sentEmails', [])),
          {'queue': jobs_q, 'summary': sfire.get('summary'), 'mail': sfire.get('sentEmails')})
    sst = expect('Spring 레거시 로컬 AWS 상태', 'dev', 'GET', f'/api/projects/legacy-order/infra/local/status?version=v0.1&endpoint={s_enc}', 200)
    check('상태 조회에서 예약 작업 일정까지 모두 ready', sst.get('healthy') is True and all(p['status'] == 'ready' for p in sst.get('provisioned', [])), sst.get('provisioned'))
    sgone = expect('Spring 레거시 로컬 AWS 정리 및 중지', 'dev', 'POST', '/api/projects/legacy-order/infra/local/destroy', 200, {'version': 'v0.1', 'endpoint': s_ep, 'stopEmulator': True})
    check('정리 후 에뮬레이터 중지', sgone.get('running') is False, sgone)

    # 구현 태스크: 기존 시스템이 있으면 맨 앞에 'AS-IS 동작 고정'(나란히 비교로 기준 응답 저장 · 기존 시험 고정)
    sdiff = expect('Spring 레거시 처음 구현 태스크 미리보기', 'dev', 'GET', '/api/projects/legacy-order/design/diff?to=v0.1', 200)
    st0 = sdiff['tasks'][0]
    sctx = st0.get('contextSlice') or {}
    check("태스크 맨 앞에 'AS-IS 동작 고정' 시험 태스크: 선행 없음 · 맥락에 기존 API·기존 시험(빈 시험 파일)·규칙 후보 · 마지막 검증이 이를 선행으로 둠",
          st0['layer'] == 'test' and st0['title'].startswith('AS-IS 동작 고정') and st0['dependsOn'] == [] and '나란히 비교' in st0['description']
          and (sctx.get('legacyTests') or {}).get('emptyFiles') == ['src/test/java/com/acme/order/OrderServiceTest.java']
          and any(c['kind'] == '물리 삭제' for c in sctx.get('ruleCandidates', []))
          and {'GET /api/orders', 'DELETE /api/orders/{id}'}.issubset({f"{i['method']} {i['path']}" for i in sctx.get('interfaces', [])})
          and any(t['layer'] == 'test' and st0['taskKey'] in t['dependsOn'] for t in sdiff['tasks'][1:]),
          st0)
finally:
    shutil.rmtree(WORK, ignore_errors=True)

c.finish('다중 스택 · PostgreSQL · 로컬 AWS 탐색기 E2E')
