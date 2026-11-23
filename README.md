# FEEDEV

설계 검토와 설계 작업을 여러 프로젝트와 여러 역할이 함께 하는 협업 도구다. 개발자와 관리자는 데스크톱 앱으로, 고객은 브라우저로 들어온다. 프로젝트마다 설계 저장소 한 벌(`design/`, `versions/`, `data/`)을 읽는다.

| 위치 | 내용 |
|---|---|
| `shell/` | 검토 페이지(HTML·JS). 고객이 브라우저로 보는 화면이고, 데스크톱 앱의 가운데 웹뷰도 이것을 띄운다. 서버가 `--shell-dir`로 받아 `/p/<프로젝트>/`에서 내보낸다 |
| `crates/core` | 서버와 앱이 함께 쓰는 형식: 역할, 권한, 메뉴, 요청·응답. 설계 도구(`design/`: 검사, 버전, 문서 뽑기와 내보내기)도 여기 있다 |
| `crates/server` | 서버(Axum, PostgreSQL). 계정·프로젝트·구성원, 프로젝트별 설계 검토, 설계 작업, 자료실, Git 호스트 연동. 새 프로젝트에 놓는 설계 원본은 `template/` |
| `crates/desktop` | 데스크톱 앱(GPUI). 바깥은 네이티브, 가운데(화면 시연·문서)만 웹뷰. 설계 작업, 이 컴퓨터의 LLM·코드 에이전트 연결 |
| `tools/package-macos.sh` | macOS 앱 묶음(`dist/FEEDEV.app`)을 만듦. 아이콘은 `tools/make-icon.py`가 그림 |
| `tests/run.sh` | 서버 시험을 모두 돌림: 시험용 DB와 폴더를 새로 만들어 서버를 띄우고, 끝나면 지움 |
| `tests/smoke.py` | 역할별 권한과 검토 흐름 |
| `tests/design_smoke.py` | 설계 작업: 설계 원본 만들기, 검사, 버전 만들기와 되돌리기, 문서 내보내기, 처리 결과 적기 |
| `tests/phase1_smoke.py` | Phase 1 E2E: `feedev.json` 정책, 구성도 SVG 생성, 단일 파일 HTML 내보내기, `rootPath` 전환, 실행·리뷰 이력 DB, Git 묶음 내려받기 및 서버 검증 PR 제출 |
| `tests/phase2_3_smoke.py` | Phase 2·3 E2E: AS-IS·RFP·OpenAPI 분석, 검사 통과 초안 생성, OpenAPI·DDL·Gherkin·권한 계약, 시맨틱 Diff·태스크 DAG, IaC 생성·보안 감사, 개발환경, 양방향 추적·Drift·인계 리포트 |
| `tests/rebuild_e2e.py` | 기존 코드 리빌드 E2E: 다중 도메인 AS-IS 코드 정적 역공학(로컬 분석 전달 포함) → 11종 문서·다중 화면·시스템 단계·SVG 4종 초안 합성 → 로컬 AWS 에뮬레이터(S3·SQS·SNS·Secrets·SSM·KMS·Logs·Events·SES·ECR·STS) 프로비저닝·스모크 검증 → 세션/코멘트/확정 → AS-IS→TO-BE 동등성(Parity) 검증 |
| `crates/core/tests/node_parity.rs` | 옮긴 설계 도구가 예전 도구(Node)와 같은 결과를 내는지 맞춰 봄(예전 설계 저장소가 있을 때만 돈다) |
| `tests/git_smoke.py` · `fake_git_host.py` | Git 연동을 끝에서 끝까지. 실제 호스트 대신 이 컴퓨터에 띄운 시험용 호스트에 붙음 |

## 누가 무엇으로 들어오나

- 개발자, 관리자: 데스크톱 앱(`feedev`)
- 고객: 브라우저. 서버 주소로 들어와 로그인하면 참여 중인 프로젝트가 보이고, 프로젝트를 누르면 검토 페이지(`shell/`)가 `/p/<프로젝트>/`에서 열린다

메뉴는 서버가 그 사람의 프로젝트 권한에서 계산해 내려 준다(`crates/core/src/lib.rs`). 같은 사람이 프로젝트마다 다른 역할을 가질 수 있다. 역할은 권한의 묶음이고 DB의 표라서 뒤에 역할을 더할 수 있다.

| 역할 | 하는 일 |
|---|---|
| 관리자 | 구성원·설정 관리, 세션 만들기, 검토·확정·공유, 내부용 보기, Git 연결과 저장소 관리, 확정본을 저장소에 올리기, 설계 원본 만들기 |
| 개발자 | 내부용 보기, 코멘트, 확정된 피드백 읽기, 설계 작업(검사, 버전 만들기, 처리 결과 적기), 자료실, 저장소 보기와 동기화 |
| 고객 | 회의용 보기, 코멘트(자기 코멘트 고치기·지우기). 내부 메모는 서버가 빼고 보낸다 |

시스템 관리자(계정의 속성)는 계정과 프로젝트를 만들고, 쓸 수 있는 Git 호스트를 정한다.

## 데스크톱 앱으로 쓰기 (macOS)

```
tools/package-macos.sh        # dist/FEEDEV.app 을 만든다(배포용 빌드)
open dist/FEEDEV.app          # 또는 응용 프로그램 폴더로 옮겨서 연다
```

앱 묶음에는 데스크톱 앱, 서버, 브라우저용 검토 화면이 함께 들어 있다. 앱을 열면 이 컴퓨터의 서버(`127.0.0.1:4320`)가 함께 뜨고, 앱을 닫으면 함께 꺼진다. 따로 준비할 것은 이 컴퓨터에 떠 있는 PostgreSQL뿐이다(`brew services start postgresql@14`).

- 처음 열면 DB(`feedev`)를 스스로 만들고, 관리자 계정을 만드는 화면이 나온다. 그 뒤로는 로그인 화면이 나온다
- 비밀번호는 왼쪽 아래 [내 계정]에서 바꾼다
- 프로젝트를 만들 때 [폴더 고르기]로 이 컴퓨터의 설계 저장소 폴더를 고르거나, 폴더 없이 만들고 [저장소]에서 Git 저장소를 연결한다
- 앱이 쓰는 폴더는 `~/Library/Application Support/FEEDEV/`: 서버 자료(`server/`: 받아 온 저장소, 검토 기록, 자료실, 암호화 열쇠), 서버 기록(`server.log`), 로그인 화면이 기억하는 서버 주소와 이메일(`login.json`)
- 이미 그 포트에 FEEDEV 서버가 떠 있으면(아래 '띄우기'로 따로 띄운 것) 그것을 쓰고, 앱을 닫아도 끄지 않는다
- 다른 컴퓨터의 서버에 붙으려면 로그인 화면의 서버 주소에 https 주소를 적는다

바꿀 수 있는 것(환경 변수): `FEEDEV_DATABASE_URL`(기본 `postgres://localhost/feedev`), `FEEDEV_LOCAL_PORT`(기본 4320), `FEEDEV_APP_DATA_DIR`(앱이 쓰는 폴더).

이 묶음은 이 컴퓨터에서 쓰는 서명만 되어 있다. 다른 사람의 Mac에 나눠 주려면 Developer ID 서명과 공증이 따로 필요하다. 앱을 닫으면 서버도 꺼지므로, 고객이 브라우저로 들어와야 할 때는 아래처럼 서버를 따로 띄워 둔다.

## LLM과 코드 에이전트 연결 (이 컴퓨터의 설정)

데스크톱 앱의 왼쪽 메뉴 [이 컴퓨터]에 있다. 여기서 정한 것은 서버에 올라가지 않는다. 이 컴퓨터에서 도는 모델과 이 컴퓨터에 설치된 에이전트는 이 컴퓨터에서만 뜻이 있기 때문이다. 공급자 목록과 설정 항목, 로컬 모델 서버를 찾는 방법은 Cline의 것을 참고했다.

**LLM 연결**

| 공급자 | 방식 | 기본 주소 |
|---|---|---|
| Anthropic (Claude) | Claude의 Messages API | `https://api.anthropic.com` |
| OpenAI | chat completions | `https://api.openai.com/v1` |
| Google Gemini | chat completions(호환 주소) | `https://generativelanguage.googleapis.com/v1beta/openai` |
| OpenRouter | chat completions | `https://openrouter.ai/api/v1` |
| Ollama (로컬) | Ollama 자체 API | `http://localhost:11434` |
| LM Studio (로컬) | chat completions | `http://localhost:1234/v1` |
| LiteLLM (로컬 게이트웨이) | chat completions | `http://localhost:4000/v1` |
| OpenAI 호환 서버 | chat completions | 직접 적음(llama.cpp, vLLM, 사내 게이트웨이) |
| Anthropic 호환 서버 | Claude의 Messages API | 직접 적음 |

- 연결마다 이름, 주소, API 키, 모델, 답을 기다리는 시간을 정한다. [모델 불러오기]로 공급자의 모델 목록에서 고르고, [연결 확인]으로 짧은 질문 하나를 보내 답이 오는지 본다
- 켜져 있는 Ollama와 LM Studio는 화면 위쪽에서 찾아 주고, 거기서 바로 연결을 만든다
- API 키는 설정 파일에 적지 않고 운영체제의 키 보관소(macOS 키체인)에 둔다. 설정은 `~/Library/Application Support/FEEDEV/connections.json`
- 밖으로 나가는 주소는 https만 받는다. http는 이 컴퓨터와 안쪽 망의 주소일 때만 받는다
- Ollama는 '한 번에 읽는 양'의 기본값이 작아 긴 글이 소리 없이 잘린다. 새 연결에는 32768을 넣어 둔다
- Claude는 Messages API로만 부른다. Anthropic에 바로 붙을 때는, 안전 분류기가 요청을 거절하면 서버가 다른 모델로 이어서 답하는 기능(`fallbacks`)을 켠다(받는 모델에서만)
- 요청을 만들고 답을 읽는 규칙은 `crates/core/src/llm.rs`에 있고 네트워크를 쓰지 않는다. 서버가 같은 규칙을 쓸 수 있게 하려는 것이다

**코드 에이전트 연결**

| 에이전트 | 명령 | 다른 LLM 연결로 돌리기 |
|---|---|---|
| Claude Code | `claude` | Anthropic, Anthropic 호환 서버, Ollama(0.14 이상) |
| Codex CLI | `codex` | 이 컴퓨터의 Ollama, LM Studio(`--oss`) |
| OpenCode | `opencode` | OpenCode의 설정을 따름 |
| Gemini CLI · Cline CLI · Aider | `gemini` · `cline` · `aider` | 각 도구의 설정을 따름 |

- 앱이 실행 파일을 찾아 버전을 보인다. 다른 자리에 깔았으면 자리를 적는다. 모델, 덧붙일 인자, 돌릴 LLM 연결을 에이전트마다 정한다
- [시험 실행]은 빈 임시 폴더에서, 파일을 고치지 않는 설정으로, 짧은 질문 하나를 시킨다. 에이전트의 계정으로 모델에 요청 한 번이 나간다. 실패하면 에이전트가 말한 까닭을 보인다
- LLM 연결을 고르면 그 주소와 키를 에이전트를 띄울 때만 환경 변수로 넘긴다. 키는 명령 줄과 화면에 적지 않는다
- Claude Code, Codex, OpenCode의 명령은 설치된 도구의 도움말에서 확인했다. 나머지 셋은 각 도구의 공개 문서를 따랐다

여기서 연결한 에이전트에게 프로젝트의 설계 작업을 맡기는 것은 아래 '설계 작업'에 있다.

## 설계 검토 (데스크톱 앱)

가운데는 웹뷰이고 양옆은 네이티브다.

- **가운데**: 웹뷰가 검토 페이지를 '끼워 넣기' 모드(`/p/<프로젝트>/?embed=1`)로 연다. 화면 시연(기기 틀, 코멘트 핀, 요소 강조), 설계 문서(표의 행·문단·그림마다 코멘트), 시스템 단계(화면 없는 프로세스 단계의 처리 흐름)를 그 화면이 그린다. 브라우저로 들어온 고객이 보는 것과 같은 코드다(`shell/shell.js`의 `EMBED`)
- **왼쪽**: 버전, 피드백 세션, 그리고 프로세스 · 화면(아직 그리지 않은 화면 포함) · 문서 목록. 항목마다 코멘트 수가 보인다
- **오른쪽**: 코멘트(쓰기, 대상을 누르면 그 화면·문서로 이동, 처리 결과) · 호출 흐름(구성도, 단계가 차례로 밝아짐, 앞선 동작) · 화면 항목(상태, 항목, 동작 조건, 관련 요구사항)
- **검토 · 확정**: 위쪽의 [검토 · 확정]을 누르면 웹뷰를 감추고 그 자리에 코멘트 표를 보인다. 공유에서 빼기, 고치기, 확정·공유, 공유 취소, 폐기, 저장소에 올리기
- 단축키: `1` 시연 · `2` 코멘트 · `[` 왼쪽 패널 · `]` 오른쪽 패널 · `Esc` 코멘트 대상 취소
- 앱과 가운데 화면은 짧은 알림을 주고받는다. 앱은 `window.__feedev.cmd({ type, … })`로 어느 화면·문서·단계를 열지 시키고, 화면은 고른 코멘트 대상과 일어난 호출을 앱에 알린다. 화면에서 온 값은 원본에 있는 번호인지 맞춰 본 뒤에 쓴다

웹뷰는 창 위에 얹히는 네이티브 뷰라서 그 자리에 겹치는 네이티브 요소를 가린다. 그래서 이 화면에서는 대화상자를 쓰지 않는다.

## 설계 작업: 피드백을 받아 고치는 흐름

확정된 피드백을 설계에 반영하고 새 버전으로 남기는 일이다. 앱의 [설계 작업]에서 한다.

1. **설계 원본 만들기 / 로컬 작업 공간 준비**: 폴더 프로젝트는 `AGENTS.md`·`design/feedev.json`·예시 화면 한 벌을 놓는다. Git 저장소 프로젝트(또는 원격 HTTPS 서버)는 [서버에서 작업본 내려받기]로 이 컴퓨터에 로컬 작업 공간을 풀거나 기존 클론 폴더를 연결한다
2. **참고 자료 스테이징 · 에이전트에게 맡기기**: 자료실 파일(RFP·요구사항)과 AS-IS 코드 저장소를 고르면 `.feedev/context/`에 스테이징된다. Claude Code, Codex, OpenCode, Gemini CLI, Cline CLI, Aider 6종 중 설치된 도구에 직접 지시하거나 확정된 피드백 세션을 맡긴다. 실행 전 자동으로 체크포인트(`.feedev/checkpoint/`)를 남기고, 실행 결과(비용·턴·세션 ID·변경 파일·검사 결과)는 DB(`agent_runs`)에 영속화된다. Claude Code는 `--resume`으로 이전 대화를 이어 갈 수 있다
3. **자동 검증(정적 검사 · 구성도 SVG · 헤드리스 브라우저 · Diff/롤백)**: 에이전트가 끝나면 `design/feedev.json` 정책을 반영해 정적 검사를 돌린다. [그림 다시 만들기]로 모델 기반 구성도(`screens.svg`, `flow-*.svg`)를 갱신하고, [브라우저 검증(Chrome)]으로 화면 폭·상태 전환·콘솔 오류·레이아웃 넘침·터치 영역을 점검한다. 직전 체크포인트 대비 파일별 Diff를 보고 한 번에 되돌릴 수 있다
4. **교차 모델 독립 리뷰 (전송 판정 · 승인 관문)**: 작성 에이전트와 다른 모델(저장된 LLM 연결 또는 격리된 임시 폴더에서 도는 읽기 전용 `claude`/`codex` CLI)로 설계 묶음만 독립 검토한다. `data/`와 `versions/`는 묶음에서 제외되며, 전송 전 비밀키·개인정보 스캔(P0 차단)과 SHA-256 지문 확인, 외부 전송 시 작업자 승인 문구 입력을 강제한다. 리뷰 결과는 DB(`design_reviews`)에 남고, [지적 사항을 작성 에이전트에게 수정 맡기기]로 바로 수정 루프를 돌릴 수 있다
5. **버전 만들기 · 처리 결과 · Git PR 올리기**: 사람이 확인한 뒤 새 버전을 만들고 코멘트별 처리 결과를 적는다. Git 저장소 프로젝트는 [검사 후 새 가지로 올리고 PR 만들기]를 누르면 서버가 변경분(`design/`, 선택적 새 버전·처리 결과)을 재검사한 뒤 새 가지로 푸시하고 PR/MR을 만든다
6. **문서 내보내기 (Markdown · 단일 파일 HTML)**: 회의용 또는 내부용으로 Markdown 폴더 내보내기와 모바일·PC 읽기용 단일 파일 HTML 내보내기(로컬 크롬 `--shots` 화면 그림 포함 선택)를 지원한다

에이전트에게 맡기는 조건

- 폴더 프로젝트(로컬 서버)뿐 아니라 Git 저장소 프로젝트 및 원격 HTTPS 서버에서도 이 컴퓨터의 로컬 작업 공간에서 에이전트를 돌리고 PR로 제출할 수 있다
- Claude Code는 `--permission-mode acceptEdits`와 허용 도구 제한으로, Codex는 `--sandbox workspace-write --json`으로, OpenCode·Gemini CLI·Cline CLI·Aider는 각 도구의 비대화식 플래그로 실행한다(실행 전 체크포인트·Diff·롤백으로 보호)
- 에이전트는 사용자의 계정과 설정으로 돈다. 모델에 요청이 나가고 비용이 든다(Claude Code는 턴 수와 비용을 실행 이력에 함께 남긴다)
- 새 버전 생성과 PR 병합 승인은 사람이 한다

명령 줄 도구(서버 없이 폴더에 대고 쓴다)

```
feedev-server design check --root <폴더>                       # 작업본 검사(--version v0.1 이면 그 버전)
feedev-server design figures [--check] --root <폴더>           # 모델 기반 구성도 SVG 생성/일치 확인
feedev-server design verify-screens --root <폴더>              # 헤드리스 크롬 화면 자동 검증
feedev-server design review-scan --root <폴더>                 # 독립 리뷰 묶음 전송 판정(비밀키·개인정보·SHA-256)
feedev-server design analyze [--code <폴더>] [--doc <문서>] [--draft-out <폴더>] [--force]  # AS-IS·RFP·OpenAPI 분석 및 초안 합성
feedev-server design spec --out <폴더> [--version v0.2] --root <폴더>   # OpenAPI 3.1 · PostgreSQL DDL · Gherkin · 권한 매트릭스 생성
feedev-server design diff --from v0.1 --to v0.2 [--json] --root <폴더>  # 시맨틱 Diff 및 구현 태스크 DAG
feedev-server design infra --out <폴더> [--version v0.2] --root <폴더>  # Terraform · K8s · Docker Compose · Dockerfile 생성 및 보안 감사
feedev-server design devenv --out <폴더> [--version v0.2] --root <폴더> # Devcontainer · Compose · .env.example · seed.sql 및 런타임 점검
feedev-server design trace --code <코드폴더> [--test-cmd "npm test"] [--strict] [--out handover.md] --root <폴더>  # 양방향 추적·Drift·인계 리포트
feedev-server design list --root <폴더>                        # 버전 목록
feedev-server design verify --root <폴더>                      # 만든 뒤 바뀐 버전이 있는지
feedev-server design snapshot v0.2 --title "1차 협의 반영" --based-on v0.1 --sessions S-20261201-01 --root <폴더>
feedev-server design checkout v0.1 --root <폴더>               # 작업본을 그 버전으로(--force 는 남기지 않은 변경을 버림)
feedev-server design docs --out <내보낼 폴더> --root <폴더>     # 설계 문서를 Markdown 으로(--version, --internal)
feedev-server design docs --html <파일.html> [--shots] --root <폴더>  # 읽기용 단일 파일 HTML 내보내기
feedev-server design init --name "<프로젝트 이름>" --root <폴더>  # 빈 폴더에 설계 원본 놓기
```

예전 도구와의 관계

- 이 도구는 Node로 만든 설계 검토 도구에서 나왔다. 검사, 버전의 내용 값(`treeHash`), 문서 뽑기와 Markdown 내보내기, 읽기용 HTML 한 파일, 모델 기반 구성도 SVG 생성, 전송 판정 기반 독립 리뷰를 Rust 플랫폼으로 통합했다. 예전 설계 저장소의 작업본과 버전 25개, 일부러 망가뜨린 사본 47가지에서 오류 목록이 같고, 내보낸 문서 249개가 글자까지 같았다(`node_parity.rs`)
- 예전 도구와 그 설계 저장소는 여기에 들어 있지 않다. 위 비교를 다시 돌리려면 그 폴더를 `FEEDEV_LEGACY_REPO`로 알려 준다(아래 '확인')
- 프로젝트별 내부 표기 규칙은 `design/feedev.json`으로 정의한다(없으면 기존 기본 목록 사용)
- 더한 검사: 없는 화면 폭, 상태가 하나도 없는 화면, 통째로 빠진 목록(검토 화면이 열지 못하는 값), 헤드리스 크롬 화면 검증
- 검토 페이지가 문서를 그리는 데는 `shell/`의 JS(`docs-model.js`, `prose-model.js`)를 쓰고, 내보내기는 Rust 쪽(`crates/core/src/design/`)이 한다. 두 쪽은 같은 결과를 내야 한다. 한쪽을 고치면 다른 쪽도 고친다

## 띄우기 (서버를 따로)

Rust는 `rust-toolchain.toml`에 적은 버전을 쓴다(처음 빌드할 때 받아진다). PostgreSQL이 필요하다.

```
createdb feedev
cargo build

# 처음 한 번: 시스템 관리자와 프로젝트
FEEDEV_PASSWORD='<10자 이상>' target/debug/feedev-server user-add --email <이메일> --name <이름> --system-admin
target/debug/feedev-server project-add --slug booking --name '예약 시스템'                       # 설계 원본은 앱의 [저장소]에서 Git 저장소를 연결
target/debug/feedev-server project-add --slug booking --name '예약 시스템' --root <설계 저장소 폴더>  # 또는 서버 컴퓨터의 폴더를 그대로 씀

# 서버(기본 127.0.0.1:4320, 이 컴퓨터에서만 접속). 검토 페이지 폴더를 넘긴다
target/debug/feedev-server serve --shell-dir shell

# 데스크톱 앱
target/debug/feedev

# (선택) 로컬 AWS 에뮬레이터만 단독 실행(DB 불필요, S3·SQS·SNS·Secrets·SSM·KMS·Logs·Events·SES·DynamoDB·ECR·STS)
target/debug/feedev-server aws-emulator --bind 127.0.0.1:4566
```

프로젝트의 [인프라] 메뉴에서는 설계 원본(`model.json`)에서 운영용 IaC(`infra/terraform/`, `infra/k8s/`, `docker-compose.yml`, `Dockerfile`)와 함께 **로컬 AWS 에뮬레이터 구성(`infra/local-aws/`: LocalStack Compose · Terraform LocalStack 프로바이더 · `init-aws.sh` · `provision.sh` · `.env.local-aws`)**을 자동 생성합니다. LocalStack(Docker)이 실행 중이면 그대로 연결하고, Docker 나 Terraform 이 없어도 [로컬 AWS 인프라 생성·적용] 한 번으로 FEEDEV 내장 AWS 에뮬레이터를 띄워 리소스 생성과 S3/SQS/Secrets/STS 왕복 스모크 검증까지 로컬에서 마칠 수 있습니다(루프백 `127.0.0.1`/`localhost` 주소만 허용해 운영 AWS 오접속을 차단합니다).

DB 주소는 `DATABASE_URL`(기본 `postgres://localhost/feedev`). 나머지 계정과 구성원은 앱의 [계정 관리], [구성원]에서 넣는다.

자료실은 기본으로 로컬 폴더(`--data-dir`)에 둔다. S3에 두려면 `--storage s3 --s3-bucket <버킷>`. 자격 증명과 리전은 AWS SDK의 기본 순서에서 읽는다. LocalStack·MinIO 같은 로컬 S3에는 `--s3-endpoint <주소>`를 준다.

서버가 쓰는 폴더(`--data-dir`, 기본 `.feedev-data`)에는 받아 온 저장소(`repos/`), 검토 기록(`review/`), 자료실(`files/`), Git 토큰을 암호화하는 열쇠(`secret.key`)가 있다. 이 폴더와 DB를 함께 지켜야 한다. 열쇠를 잃으면 넣어 둔 토큰을 풀 수 없어 다시 넣어야 한다. 열쇠를 밖에서 주려면 `FEEDEV_SECRET_KEY`(base64, 32바이트).

다른 컴퓨터에서 붙게 하려면 서버를 https 뒤에 두고 `--cookie-secure`를 켠다. 앱은 이 컴퓨터가 아닌 서버에는 https 주소로만 붙는다.

## Git 호스트 연동

GitHub, GitLab, Bitbucket Cloud에 https와 토큰으로 붙는다. 서버 컴퓨터에 `git`(2.32 이상)이 있어야 한다.

1. **호스트**: github.com, gitlab.com, bitbucket.org는 처음부터 들어 있다. 사내 GitLab·GitHub Enterprise는 시스템 관리자가 앱의 [Git 호스트]나 `feedev-server git-host-add --provider gitlab --name '사내 GitLab' --base-url https://gitlab.example.com`으로 넣는다. 프로젝트에서는 여기 있는 호스트만 고를 수 있다(프로젝트 관리자가 서버더러 아무 주소에나 요청을 보내게 할 수 없게).
2. **연결**: 프로젝트 관리자가 [저장소]에서 호스트를 고르고 토큰을 넣는다. 넣기 전에 호스트에 물어 살아 있는 토큰인지 확인한다. 토큰은 암호화해 DB에 두고 다시 내보내지 않는다. 만료되면 [토큰 바꾸기]로 새 토큰만 넣는다.
3. **저장소**: 연결을 골라 `소유자/이름`과 쓰임을 정해 넣으면 서버가 받아 온다. 쓰임은 설계 원본(프로젝트에 하나), AS-IS 코드, 개발 코드. 설계 원본은 이력까지, 나머지는 지금 모습만 받는다. 다시 받는 것은 [동기화]를 누를 때다.
4. **설계 검토**: 설계 원본 저장소를 받아 오면 설계 검토가 그 사본의 `versions/`를 읽는다. 받아 온 사본은 서버가 고치지 않는다. 세션과 확정본은 서버가 맡는 폴더에 쓰고, 저장소에 이미 올라와 있는 세션·확정본·처리 결과(`data/`)는 읽기만 한다.
5. **저장소에 올리기**: 확정한 세션에서 [저장소에 올리기]를 누르면 새 가지 `feedev/feedback-<세션>`에 세션 기록과 확정본을 커밋해 올리고 병합 요청(풀 리퀘스트)을 만든다. 기준 가지에 바로 올리지 않는다. 합쳐진 뒤 작업자가 `data/inbox/<세션>.md`를 읽고 반영하면, [동기화]로 새 버전과 처리 결과가 검토 화면에 보인다. 올린 세션을 폐기하면 다시 올려 철회를 알린다.

토큰에 필요한 권한

| 호스트 | 토큰 | 받기만 | 올리기와 병합 요청까지 |
|---|---|---|---|
| GitHub | 세분화된 개인 접근 토큰 | Contents 읽기 | Contents 읽기·쓰기, Pull requests 읽기·쓰기 |
| GitLab | 프로젝트·개인 접근 토큰 | `read_repository` | `api` |
| Bitbucket | API 토큰(계정 이메일과 함께) 또는 저장소·프로젝트·작업공간 접근 토큰 | `read:repository` | `read`·`write:repository`, `read`·`write:pullrequest` |

받은 저장소는 남의 것으로 다룬다: 훅을 돌리지 않고, 하위 모듈을 따라가지 않고, https 밖의 전송 수단을 쓰지 않는다. 저장소 안의 심볼릭 링크는 링크로 만들지 않고 보통 파일로 풀어 놓는다. git은 서버를 돌리는 계정의 설정과 자격 증명 저장소를 쓰지 않는다.

## 확인

```
cargo test                                               # 단위 시험
tests/run.sh                                             # 서버 시험(PostgreSQL이 떠 있어야 한다). 전부 돌리려면 아래 '시험 재료'
cargo test -p feedev-core --test node_parity -- --include-ignored   # 옮긴 설계 도구를 예전 도구와 맞춰 봄(Node와 '시험 재료' 필요)
cargo test -p feedev-server real_hosts -- --ignored      # 실제 GitHub·GitLab·Bitbucket의 공개 저장소에 토큰 없이 붙어 받기를 확인(읽기만, 네트워크 필요)
cargo test -p feedev-desktop installed_agents -- --ignored --nocapture   # 이 컴퓨터에 설치된 코드 에이전트를 찾아 버전을 물어봄(모델에는 아무것도 보내지 않음)
cargo test -p feedev-desktop real_public -- --ignored    # 키가 필요 없는 공개 모델 목록을 실제로 받아 봄(네트워크 필요)
cargo test -p feedev-desktop keychain -- --ignored       # 운영체제의 키 보관소에 임시 항목을 넣고 읽고 지워 봄
```

`tests/run.sh`는 실제 DB와 실제 세션 기록을 건드리지 않는다. Git 연동 시험의 토큰은 모두 `fake_git_host.py`에 적힌 가짜 값이다.

**시험 재료.** 검토·Git·설계 작업을 보는 서버 시험과 `node_parity`는 버전과 세션 기록이 쌓인 예전 설계 저장소 한 벌을 재료로 쓴다. 그 저장소는 여기에 들어 있지 않다. 폴더를 `FEEDEV_LEGACY_REPO`로 알려 준다.

```
FEEDEV_LEGACY_REPO=<예전 설계 저장소 폴더> tests/run.sh
FEEDEV_LEGACY_REPO=<예전 설계 저장소 폴더> cargo test -p feedev-core --test node_parity -- --include-ignored
```

주지 않으면 이 저장소의 윗폴더를 본다. 거기에도 없으면 `tests/run.sh`는 첫 설정 시험만 돌린 뒤 3으로 끝나고(다 돌린 것으로 읽히지 않게), `node_parity`의 무시 표시 없는 시험은 아무것도 하지 않고 지나간다.

## 아직 없는 것

- 분석·구현 고도화: PDF/DOCX/HWP 바이너리 문서 텍스트 추출, 실시간 코딩 에이전트 스트리밍 중지 버튼 및 worktree 병렬 실행, IaC 원격 클라우드 drift(`terraform plan` 자동 실행)
- LLM 연결: AWS Bedrock, Google Vertex AI, Azure, 사용자 정의 머리말, 서버 쪽(중앙)의 LLM 연결, 프로젝트별로 쓸 수 있는 모델을 정하는 정책
- Git: 저장소가 바뀌면 알아서 다시 받기(지금은 [동기화]를 눌러야 한다), SSH 접속, Bitbucket Data Center, OAuth 앱 연결
- SSO, 앱의 로그인 유지(앱을 켤 때마다 로그인한다), 자동 업데이트, 다른 Mac에 나눠 줄 수 있는 서명·공증, Windows·Linux 묶음
- 예전 설계 저장소 없이 도는 서버 시험 재료
