//! 서버와 주고받기. 요청은 기다리는 동안 화면이 멈추지 않게 뒤쪽 실행기에서 부른다(`ui::run`).

use std::{sync::Arc, time::Duration};

use feedev_core::{
    AddProjectRepo, AgentRun, AnalysisReportRecord, ApplyDraftRequest, CheckResult, CheckoutRequest, CreateAgentRun, CreateDesignPr, CreateDesignReview, CreateGitConnection, CreateGitHost,
    CreateProject, CreateTestRun, CreateUser, DesignReviewRecord, DesignSourceFile, DesignSourceList, DesignStatus, DiffAndTasksResponse, FigureReport, FileEntry, FinishAgentRun, GenerateTasksRequest, GitHost, ImplTaskRecord,
    InboxItem, LoginRequest, LoginResponse, Me, Member, ProjectDetail, ProjectFolder, ProjectGit, ProjectRepo, ProjectSummary, Publication, RemoteRepoSummary, RepoBundle, RepoTreeEntry, Responses, Role,
    RotateGitToken, RunAnalysisRequest, RunTraceRequest, SetMember, SetupRequest, SubmitWorkPr, TestRunRecord, Ticket, UpdateImplTask, UpdateProject, UpdateUser, User, WorkSubmission, WriteDesignSourceFile,
    design::{
        analyze::SynthesizedDraft,
        devenv::DevEnvBundle,
        infra::{InfraBundle, LocalAwsActionRequest, LocalAwsInspectorSnapshot, LocalAwsStatus, LocalAwsTestEventRequest},
        spec::SpecBundle,
        trace::TraceReport,
        version::{Manifest, NewVersion},
    },
    review::{Comment, CommentInput, Model, NewSession, ReviewState, Session},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

pub type Res<T> = Result<T, String>;

/// 설계 원본 파일과 그 지문. 저장할 때 지문을 돌려보내면 서버가 그 사이 바뀐 파일을 덮지 않는다(예전 서버는 지문을 보내지 않는다)
#[derive(Debug, Clone, Deserialize)]
pub struct DesignSourceSnapshot {
    #[serde(flatten)]
    pub file: DesignSourceFile,
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Clone)]
pub struct Api {
    /// `http://127.0.0.1:4320` 처럼 끝에 빗금이 없는 서버 주소
    pub server: Arc<str>,
    token: Arc<str>,
    agent: Pool,
}

/// 오류 상태(413 등)나 연결 오류로 끝난 요청이 생길 때마다 하나씩 는다. 연결 묶음(`Pool`)이 이것을 보고 새로 만든다
static SPOILED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 서버에 붙는 연결 묶음. 요청이 오류로 끝난 뒤에는 묶음을 새로 만들어, 앞서 쓰던 연결을 다시 쓰지 않는다.
/// 서버는 본문을 다 읽지 않고 답한 요청(본문 한도를 넘은 413 등)의 연결을 닫는다. 그 연결을 다음 요청이 다시 쓰면 '서버에 붙지 못했습니다'로 한 번 거짓 실패한다
#[derive(Clone)]
struct Pool(Arc<std::sync::Mutex<(u64, ureq::Agent)>>);

impl Pool {
    fn new(agent: ureq::Agent) -> Self {
        Self(Arc::new(std::sync::Mutex::new((SPOILED.load(std::sync::atomic::Ordering::SeqCst), agent))))
    }

    /// 이번 요청에 쓸 묶음. 그 사이 오류로 끝난 요청이 있었으면 새 묶음으로 바꾼다
    fn current(&self) -> ureq::Agent {
        let now = SPOILED.load(std::sync::atomic::Ordering::SeqCst);
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.0 != now {
            *slot = (now, agent());
        }
        slot.1.clone()
    }
}

/// 사용자가 적은 서버 주소를 다듬는다. 다른 사람의 컴퓨터에 있는 서버에는 https 로만 붙는다(비밀번호가 그대로 지나가지 않게).
pub fn clean_server(input: &str) -> Res<String> {
    let s = input.trim().trim_end_matches('/');
    let (scheme, rest) = s.split_once("://").ok_or("서버 주소는 http:// 또는 https:// 로 시작해야 합니다")?;
    let host = rest.split(['/', ':']).next().unwrap_or("");
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
        return Err("서버 주소에는 주소와 포트만 적습니다. 예: https://feedev.example.com".into());
    }
    match scheme {
        "https" => Ok(s.to_string()),
        "http" if matches!(host, "127.0.0.1" | "localhost") => Ok(s.to_string()),
        "http" => Err("이 컴퓨터가 아닌 서버에는 https 주소로만 붙습니다".into()),
        _ => Err("서버 주소는 http:// 또는 https:// 로 시작해야 합니다".into()),
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(60)).redirects(0).build()
}

fn fail(err: ureq::Error) -> String {
    // 서버가 이 요청의 연결을 닫았을 수 있다. 다음 요청은 새 연결로 보낸다(`Pool::current`)
    SPOILED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    match err {
        ureq::Error::Status(code, res) => res.into_json::<Value>().ok().and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| status_message(code)),
        ureq::Error::Transport(_) => "서버에 붙지 못했습니다. 서버 주소와 연결을 확인하십시오".into(),
    }
}

/// 서버가 까닭을 적어 보내지 않은 오류의 글. 본문 한도를 넘은 요청(413)은 서버가 영어 한 줄만 돌려주므로 할 일을 알린다
fn status_message(code: u16) -> String {
    match code {
        413 => "보낸 내용이 서버가 한 번에 받는 크기를 넘었습니다(413). 내용을 줄이거나 나눠서 다시 보내십시오".into(),
        _ => format!("요청을 처리하지 못했습니다({code})"),
    }
}

fn read<T: DeserializeOwned>(res: Result<ureq::Response, ureq::Error>) -> Res<T> {
    res.map_err(fail)?.into_json().map_err(|_| "서버의 답을 읽지 못했습니다".to_string())
}

pub fn login(server: &str, email: &str, password: &str) -> Res<(Api, User)> {
    let server = clean_server(server)?;
    let agent = agent();
    let body = LoginRequest { email: email.trim().to_string(), password: password.to_string(), client: "desktop".into() };
    let res: LoginResponse = read(agent.post(&format!("{server}/api/auth/login")).send_json(&body))?;
    Ok((Api { server: server.into(), token: res.token.into(), agent: Pool::new(agent) }, res.user))
}

/// 처음 설정: 계정이 하나도 없는 이 컴퓨터의 서버에 첫 관리자 계정을 만들고 로그인한다
pub fn setup(server: &str, body: &SetupRequest) -> Res<(Api, User)> {
    let server = clean_server(server)?;
    let agent = agent();
    let res: LoginResponse = read(agent.post(&format!("{server}/api/setup")).send_json(body))?;
    Ok((Api { server: server.into(), token: res.token.into(), agent: Pool::new(agent) }, res.user))
}

impl Api {
    /// 이 컴퓨터에서 도는 서버에 붙어 있는지(서버의 폴더를 이 컴퓨터에서 고를 수 있다)
    pub fn is_local(&self) -> bool {
        self.server.starts_with("http://127.0.0.1") || self.server.starts_with("http://localhost")
    }

    fn req(&self, method: &str, path: &str) -> ureq::Request {
        self.agent.current().request(method, &format!("{}{path}", self.server)).set("authorization", &format!("Bearer {}", self.token))
    }
    fn get<T: DeserializeOwned>(&self, path: &str) -> Res<T> {
        read(self.req("GET", path).call())
    }
    fn send<T: DeserializeOwned>(&self, method: &str, path: &str, body: &impl Serialize) -> Res<T> {
        read(self.req(method, path).send_json(body))
    }

    pub fn logout(&self) {
        let _ = self.req("POST", "/api/auth/logout").send_json(Value::Null);
    }
    pub fn me(&self) -> Res<Me> {
        self.get("/api/me")
    }
    /// 가운데 웹뷰에 로그인을 넘길 주소. 한 번만 쓸 수 있다
    pub fn webview_login_url(&self, next: &str) -> Res<String> {
        let t: Ticket = self.send("POST", "/api/auth/ticket", &Value::Null)?;
        Ok(format!("{}/auth/ticket/{}?next={}", self.server, t.ticket, encode(next)))
    }

    // ---- 프로젝트 · 구성원 · 계정
    pub fn project(&self, slug: &str) -> Res<ProjectDetail> {
        self.get(&format!("/api/projects/{slug}"))
    }
    /// 같은 컴퓨터에서만 경로를 비교한다. 고른 폴더 이름은 서버로 보내지 않는다.
    pub fn project_folders(&self) -> Res<Vec<ProjectFolder>> {
        if !self.is_local() {
            return Err("설계 폴더로 프로젝트를 찾으려면 이 컴퓨터의 서버에 연결하세요.".into());
        }
        match self.req("GET", "/api/project-folders").call() {
            // 따로 띄운 구버전 서버도 프로젝트 설정에서 실제 설계 원본을 확인할 수 있다.
            Err(ureq::Error::Status(404, _)) => {
                let mut folders = Vec::new();
                for p in self.me()?.projects {
                    let detail = self.project(&p.slug)?;
                    if detail.design_source == "folder" && let Some(root_path) = detail.root_path {
                        folders.push(ProjectFolder { slug: p.slug, name: p.name, root_path, archived: p.archived, analysis_count: None });
                    }
                }
                Ok(folders)
            }
            result => read(result),
        }
    }
    pub fn create_project(&self, body: &CreateProject) -> Res<ProjectSummary> {
        self.send("POST", "/api/projects", body)
    }
    pub fn update_project(&self, slug: &str, body: &UpdateProject) -> Res<Value> {
        self.send("PATCH", &format!("/api/projects/{slug}"), body)
    }
    pub fn roles(&self) -> Res<Vec<Role>> {
        self.get("/api/roles")
    }
    pub fn members(&self, slug: &str) -> Res<Vec<Member>> {
        self.get(&format!("/api/projects/{slug}/members"))
    }
    pub fn set_member(&self, slug: &str, body: &SetMember) -> Res<Value> {
        self.send("POST", &format!("/api/projects/{slug}/members"), body)
    }
    pub fn remove_member(&self, slug: &str, user_id: &str) -> Res<Value> {
        read(self.req("DELETE", &format!("/api/projects/{slug}/members/{user_id}")).call())
    }
    pub fn users(&self) -> Res<Vec<User>> {
        self.get("/api/users")
    }
    pub fn create_user(&self, body: &CreateUser) -> Res<User> {
        self.send("POST", "/api/users", body)
    }
    pub fn update_user(&self, id: &str, body: &UpdateUser) -> Res<Value> {
        self.send("PATCH", &format!("/api/users/{id}"), body)
    }
    pub fn inbox(&self, slug: &str) -> Res<Vec<InboxItem>> {
        self.get(&format!("/api/projects/{slug}/inbox"))
    }

    // ---- Git 호스트 · 연결 · 저장소
    pub fn git_hosts(&self) -> Res<Vec<GitHost>> {
        self.get("/api/git/hosts")
    }
    pub fn create_git_host(&self, body: &CreateGitHost) -> Res<GitHost> {
        self.send("POST", "/api/git/hosts", body)
    }
    pub fn delete_git_host(&self, id: &str) -> Res<Value> {
        read(self.req("DELETE", &format!("/api/git/hosts/{id}")).call())
    }
    pub fn project_git(&self, slug: &str) -> Res<ProjectGit> {
        self.get(&format!("/api/projects/{slug}/git"))
    }
    pub fn create_git_connection(&self, slug: &str, body: &CreateGitConnection) -> Res<Value> {
        self.send("POST", &format!("/api/projects/{slug}/git/connections"), body)
    }
    pub fn rotate_git_token(&self, slug: &str, id: &str, token: &str) -> Res<Value> {
        self.send("PATCH", &format!("/api/projects/{slug}/git/connections/{id}"), &RotateGitToken { token: token.to_string(), username: String::new() })
    }
    pub fn delete_git_connection(&self, slug: &str, id: &str) -> Res<Value> {
        read(self.req("DELETE", &format!("/api/projects/{slug}/git/connections/{id}")).call())
    }
    /// 그 연결의 토큰으로 볼 수 있는 저장소
    pub fn git_connection_repos(&self, slug: &str, id: &str) -> Res<Vec<RemoteRepoSummary>> {
        self.get(&format!("/api/projects/{slug}/git/connections/{id}/repos"))
    }
    pub fn add_repo(&self, slug: &str, body: &AddProjectRepo) -> Res<ProjectRepo> {
        self.send("POST", &format!("/api/projects/{slug}/git/repos"), body)
    }
    pub fn sync_repo(&self, slug: &str, id: &str) -> Res<ProjectRepo> {
        self.send("POST", &format!("/api/projects/{slug}/git/repos/{id}/sync"), &Value::Null)
    }
    pub fn remove_repo(&self, slug: &str, id: &str) -> Res<Value> {
        read(self.req("DELETE", &format!("/api/projects/{slug}/git/repos/{id}")).call())
    }
    #[allow(dead_code)]
    pub fn repo_tree(&self, slug: &str, id: &str) -> Res<Vec<RepoTreeEntry>> {
        self.get(&format!("/api/projects/{slug}/git/repos/{id}/tree"))
    }
    pub fn repo_bundle(&self, slug: &str, id: &str) -> Res<RepoBundle> {
        read(self.req("GET", &format!("/api/projects/{slug}/git/repos/{id}/bundle")).timeout(Duration::from_secs(300)).call())
    }
    /// 확정한 세션을 저장소의 새 가지에 올리고 병합 요청을 만든다. 받고 올리는 데 시간이 걸릴 수 있다
    pub fn publish_session(&self, slug: &str, session: &str) -> Res<Publication> {
        read(self.req("POST", &format!("/p/{slug}/api/sessions/{session}/publish")).timeout(Duration::from_secs(300)).send_json(Value::Null))
    }

    // ---- 설계 작업
    pub fn design_status(&self, slug: &str) -> Res<DesignStatus> {
        self.get(&format!("/api/projects/{slug}/design"))
    }
    pub fn design_init(&self, slug: &str) -> Res<DesignStatus> {
        self.send("POST", &format!("/api/projects/{slug}/design/init"), &Value::Null)
    }
    pub fn design_check(&self, slug: &str) -> Res<CheckResult> {
        self.send("POST", &format!("/api/projects/{slug}/design/check"), &Value::Null)
    }
    pub fn design_figures(&self, slug: &str) -> Res<FigureReport> {
        self.send("POST", &format!("/api/projects/{slug}/design/figures"), &Value::Null)
    }
    pub fn design_snapshot(&self, slug: &str, body: &NewVersion) -> Res<Manifest> {
        self.send("POST", &format!("/api/projects/{slug}/design/versions"), body)
    }
    pub fn design_checkout(&self, slug: &str, id: &str, force: bool) -> Res<DesignStatus> {
        self.send("POST", &format!("/api/projects/{slug}/design/checkout"), &CheckoutRequest { id: id.to_string(), force })
    }
    pub fn design_files(&self, slug: &str, version: &str) -> Res<DesignSourceList> {
        self.get(&format!("/api/projects/{slug}/design/files?version={}", encode(version)))
    }
    pub fn design_file(&self, slug: &str, version: &str, path: &str) -> Res<DesignSourceSnapshot> {
        self.get(&format!("/api/projects/{slug}/design/file?version={}&path={}", encode(version), encode(path)))
    }
    /// `revision` 은 이 내용을 만들 때 읽은 파일의 지문이다. 그 사이 파일이 바뀌었으면 서버가 저장하지 않는다
    pub fn write_design_file(&self, slug: &str, body: &WriteDesignSourceFile, revision: Option<&str>) -> Res<DesignSourceFile> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Guarded<'a> {
            #[serde(flatten)]
            file: &'a WriteDesignSourceFile,
            #[serde(skip_serializing_if = "Option::is_none")]
            expected_revision: Option<&'a str>,
        }
        self.send("PUT", &format!("/api/projects/{slug}/design/file"), &Guarded { file: body, expected_revision: revision })
    }
    pub fn submit_work_pr(&self, slug: &str, body: &SubmitWorkPr) -> Res<WorkSubmission> {
        read(self.req("POST", &format!("/api/projects/{slug}/design/submit-pr")).timeout(Duration::from_secs(300)).send_json(body))
    }
    /// 이미 올린 가지에 병합 요청(PR)만 만든다(가지는 올렸는데 PR 만 실패했을 때)
    pub fn create_design_pr(&self, slug: &str, body: &CreateDesignPr) -> Res<WorkSubmission> {
        read(self.req("POST", &format!("/api/projects/{slug}/design/pr")).timeout(Duration::from_secs(120)).send_json(body))
    }
    pub fn write_responses(&self, slug: &str, session: &str, body: &Responses) -> Res<Value> {
        self.send("PUT", &format!("/api/projects/{slug}/responses/{session}"), body)
    }
    /// 설계 문서를 Markdown 으로 받는다: `{ files: [{ name, text }], figures: [{ name, text }] }`
    pub fn export_docs(&self, slug: &str, version: &str, internal: bool) -> Res<Value> {
        self.get(&format!("/api/projects/{slug}/versions/{}/docs?view={}", encode(version), if internal { "internal" } else { "external" }))
    }
    /// 읽기용 HTML 한 파일로 받는다
    pub fn export_docs_html(&self, slug: &str, version: &str, internal: bool) -> Res<String> {
        let res = self.req("GET", &format!("/api/projects/{slug}/versions/{}/docs/html?view={}", encode(version), if internal { "internal" } else { "external" })).timeout(Duration::from_secs(120)).call().map_err(fail)?;
        res.into_string().map_err(|_| "HTML 문서를 읽지 못했습니다".to_string())
    }

    // ---- 실행 이력 · 독립 리뷰 기록
    /// 최근 실행 기록(에이전트가 남긴 답 `summary` 와 실행 전 승인 `approval` 포함). 모양이 틀린 기록 한 건 때문에 목록 전체를 잃지 않게 한 건씩 읽는다
    pub fn runs(&self, slug: &str) -> Res<Vec<AgentRun>> {
        let raw: Vec<Value> = self.get(&format!("/api/projects/{slug}/runs"))?;
        Ok(runs_of(raw))
    }
    /// 실행 기록을 만든다. 마치기 전에 앱을 끝내면 그 기록을 '멈춤'으로 마친다(`close_open_runs`)
    pub fn create_run(&self, slug: &str, body: &CreateAgentRun) -> Res<AgentRun> {
        self.create_run_in(&OPEN_RUNS, slug, body)
    }
    fn create_run_in(&self, book: &OpenRuns, slug: &str, body: &CreateAgentRun) -> Res<AgentRun> {
        if book.quitting() {
            return Err(QUITTING_ERROR.into());
        }
        let run: AgentRun = self.send("POST", &format!("/api/projects/{slug}/runs"), body)?;
        // 기록을 만드는 사이에 앱을 끝내기 시작했으면(앱을 끝낼 때 마칠 목록은 이미 꺼냈다) 이 기록은 바로 '멈춤'으로 마친다('진행 중'으로 남았다가 '끊김'이 되지 않게)
        if run.finished_at.is_none() && !book.opened(self, slug, &run.id) {
            let _ = self.send::<Value>("PATCH", &format!("/api/projects/{slug}/runs/{}", run.id), &quit_body(QUIT_SUMMARY, 0, ""));
            return Err(QUITTING_ERROR.into());
        }
        Ok(run)
    }
    /// 실행을 마친다. 에이전트가 마지막에 남긴 답(한 일 · 확인하지 못한 것)은 `body.summary` 에 싣는다
    pub fn finish_run(&self, slug: &str, id: &str, body: &FinishAgentRun) -> Res<AgentRun> {
        // 앱을 끝내며 '멈춤'으로 마친 기록을 끝나는 도구의 결과(실패 등)로 덮지 않는다
        if OPEN_RUNS.quitting() {
            return Err(QUITTING_ERROR.into());
        }
        if body.status != "running" {
            OPEN_RUNS.forget(id);
        } else {
            // 도는 중 소식(구현 화면은 이 길로 보낸다): 앱을 끝내며 마칠 때 이 로그 끝을 함께 보낸다
            OPEN_RUNS.progressed(id, &body.log_tail);
        }
        self.send("PATCH", &format!("/api/projects/{slug}/runs/{id}"), body)
    }
    /// 아직 도는 실행의 소식(끝내지 않는다). 서버는 15분 넘게 소식이 없는 실행을 '끊김'으로 보이므로 오래 도는 실행은 몇 분마다 보낸다
    pub fn run_progress(&self, slug: &str, id: &str, log_tail: &str) -> Res<AgentRun> {
        if OPEN_RUNS.quitting() {
            return Err(QUITTING_ERROR.into());
        }
        // 앱을 끝내며 마칠 때 이 로그 끝을 함께 보낸다(서버는 마칠 때 받은 로그 끝으로 바꾼다)
        OPEN_RUNS.progressed(id, log_tail);
        self.send("PATCH", &format!("/api/projects/{slug}/runs/{id}"), &progress_body(log_tail))
    }
    pub fn reviews(&self, slug: &str) -> Res<Vec<DesignReviewRecord>> {
        self.get(&format!("/api/projects/{slug}/reviews"))
    }
    pub fn create_review(&self, slug: &str, body: &CreateDesignReview) -> Res<DesignReviewRecord> {
        self.send("POST", &format!("/api/projects/{slug}/reviews"), body)
    }

    // ---- Phase 2 & 3: 분석·초안 · 구현 명세 · 태스크 DAG · 인프라 · 개발환경 · 추적
    pub fn list_analysis(&self, slug: &str) -> Res<Vec<AnalysisReportRecord>> {
        self.get(&format!("/api/projects/{slug}/analysis"))
    }
    pub fn run_analysis(&self, slug: &str, body: &RunAnalysisRequest) -> Res<AnalysisReportRecord> {
        read(self.req("POST", &format!("/api/projects/{slug}/analysis")).timeout(Duration::from_secs(180)).send_json(body))
    }
    pub fn apply_draft(&self, slug: &str, body: &ApplyDraftRequest) -> Res<SynthesizedDraft> {
        read(self.req("POST", &format!("/api/projects/{slug}/analysis/draft")).timeout(Duration::from_secs(120)).send_json(body))
    }
    pub fn version_spec(&self, slug: &str, version: &str) -> Res<SpecBundle> {
        self.get(&format!("/api/projects/{slug}/versions/{}/spec", encode(version)))
    }
    pub fn design_diff(&self, slug: &str, from: &str, to: &str) -> Res<DiffAndTasksResponse> {
        self.get(&format!("/api/projects/{slug}/design/diff?from={}&to={}", encode(from), encode(to)))
    }
    pub fn list_tasks(&self, slug: &str) -> Res<Vec<ImplTaskRecord>> {
        self.get(&format!("/api/projects/{slug}/tasks"))
    }
    pub fn generate_tasks(&self, slug: &str, body: &GenerateTasksRequest) -> Res<Vec<ImplTaskRecord>> {
        self.send("POST", &format!("/api/projects/{slug}/tasks"), body)
    }
    pub fn update_task(&self, slug: &str, id: &str, body: &UpdateImplTask) -> Res<ImplTaskRecord> {
        self.send("PATCH", &format!("/api/projects/{slug}/tasks/{id}"), body)
    }
    pub fn list_test_runs(&self, slug: &str) -> Res<Vec<TestRunRecord>> {
        self.get(&format!("/api/projects/{slug}/test-runs"))
    }
    /// 동작 비교(같은 요청을 AS-IS·TO-BE에 나란히 보내 견준 결과) 요약. 가장 최근 버전, API마다 가장 최근 결과. 이름 대조 이관률과 따로 센다
    pub fn equivalence(&self, slug: &str) -> Res<feedev_core::EquivalenceSummary> {
        self.get(&format!("/api/projects/{slug}/equivalence"))
    }
    pub fn create_test_run(&self, slug: &str, body: &CreateTestRun) -> Res<TestRunRecord> {
        self.send("POST", &format!("/api/projects/{slug}/test-runs"), body)
    }
    pub fn version_infra(&self, slug: &str, version: &str) -> Res<InfraBundle> {
        self.get(&format!("/api/projects/{slug}/versions/{}/infra", encode(version)))
    }
    /// 개요 4단계 '인프라 · 배포 준비' 요약
    pub fn infra_readiness(&self, slug: &str) -> Res<feedev_core::InfraReadiness> {
        self.get(&format!("/api/projects/{slug}/infra/readiness"))
    }
    pub fn local_aws_status(&self, slug: &str, version: &str, endpoint: &str) -> Res<LocalAwsStatus> {
        self.get(&format!("/api/projects/{slug}/infra/local/status?version={}&endpoint={}", encode(version), encode(endpoint)))
    }
    pub fn local_aws_apply(&self, slug: &str, body: &LocalAwsActionRequest) -> Res<LocalAwsStatus> {
        read(self.req("POST", &format!("/api/projects/{slug}/infra/local/apply")).timeout(Duration::from_secs(120)).send_json(body))
    }
    pub fn local_aws_destroy(&self, slug: &str, body: &LocalAwsActionRequest) -> Res<LocalAwsStatus> {
        read(self.req("POST", &format!("/api/projects/{slug}/infra/local/destroy")).timeout(Duration::from_secs(120)).send_json(body))
    }
    /// 인프라 파일(`infra/` · Dockerfile · compose)을 개발 코드 저장소의 새 가지(`feedev/infra-<버전>`)에 올리고 PR을 만든다. 받고 올리는 데 시간이 걸릴 수 있다
    pub fn submit_infra_pr(&self, slug: &str, body: &feedev_core::SubmitInfraPr) -> Res<feedev_core::InfraSubmission> {
        read(self.req("POST", &format!("/api/projects/{slug}/infra/pr")).timeout(Duration::from_secs(300)).send_json(body))
    }
    /// 인프라 PR을 올린 기록(최근 먼저)
    pub fn infra_submissions(&self, slug: &str) -> Res<Vec<feedev_core::InfraSubmission>> {
        self.get(&format!("/api/projects/{slug}/infra/submissions"))
    }
    /// 그 설계 기준(`work` 또는 버전)으로 센 '인프라 · 배포 준비' 요약(F-1 `?version=`). 응답의 version은 서버가 실제로 쓴 기준이다
    pub fn infra_readiness_at(&self, slug: &str, version: &str) -> Res<feedev_core::InfraReadiness> {
        self.get(&format!("/api/projects/{slug}/infra/readiness?version={}", encode(version)))
    }
    pub fn local_aws_inspect(&self, slug: &str, version: &str, endpoint: &str) -> Res<LocalAwsInspectorSnapshot> {
        self.get(&format!("/api/projects/{slug}/infra/local/inspect?version={}&endpoint={}", encode(version), encode(endpoint)))
    }
    pub fn local_aws_test_event(&self, slug: &str, body: &LocalAwsTestEventRequest) -> Res<LocalAwsInspectorSnapshot> {
        read(self.req("POST", &format!("/api/projects/{slug}/infra/local/test-event")).timeout(Duration::from_secs(60)).send_json(body))
    }
    pub fn version_devenv(&self, slug: &str, version: &str) -> Res<DevEnvBundle> {
        self.get(&format!("/api/projects/{slug}/versions/{}/devenv", encode(version)))
    }
    pub fn run_trace(&self, slug: &str, body: &RunTraceRequest) -> Res<TraceReport> {
        read(self.req("POST", &format!("/api/projects/{slug}/trace")).timeout(Duration::from_secs(180)).send_json(body))
    }

    // ---- 자료실
    pub fn files(&self, slug: &str) -> Res<Vec<FileEntry>> {
        self.get(&format!("/api/projects/{slug}/files"))
    }
    pub fn upload(&self, slug: &str, name: &str, category: &str, bytes: &[u8]) -> Res<Value> {
        let path = format!("/api/projects/{slug}/files?name={}&category={}", encode(name), encode(category));
        read(self.req("POST", &path).set("content-type", "application/octet-stream").timeout(Duration::from_secs(600)).send_bytes(bytes))
    }
    pub fn download(&self, slug: &str, id: &str) -> Res<Vec<u8>> {
        let res = self.req("GET", &format!("/api/projects/{slug}/files/{id}")).timeout(Duration::from_secs(600)).call().map_err(fail)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut res.into_reader(), &mut bytes).map_err(|_| "내려받다가 끊겼습니다".to_string())?;
        Ok(bytes)
    }
    pub fn delete_file(&self, slug: &str, id: &str) -> Res<Value> {
        read(self.req("DELETE", &format!("/api/projects/{slug}/files/{id}")).call())
    }

    // ---- 설계 검토
    pub fn review_state(&self, slug: &str) -> Res<ReviewState> {
        self.get(&format!("/p/{slug}/api/state"))
    }
    /// 검토 상태와, 이 사람이 코멘트를 달 수 있는지(서버가 `viewer.canComment` 로 알린다. 예전 서버는 알리지 않으므로 그때는 있다고 본다)
    pub fn review_state_and_access(&self, slug: &str) -> Res<(ReviewState, bool)> {
        let raw: Value = self.get(&format!("/p/{slug}/api/state"))?;
        let can_comment = viewer_can_comment(&raw);
        let state = serde_json::from_value(raw).map_err(|_| "서버의 답을 읽지 못했습니다".to_string())?;
        Ok((state, can_comment))
    }
    pub fn model_json(&self, slug: &str, version: &str, internal: bool) -> Res<Value> {
        self.get(&format!("/p/{slug}/api/versions/{}/model?view={}", encode(version), if internal { "internal" } else { "external" }))
    }
    pub fn internal_model_json(&self, slug: &str, version: &str) -> Res<Value> {
        self.get(&format!("/api/projects/{slug}/versions/{}/model", encode(version)))
    }
    pub fn model(&self, slug: &str, version: &str, internal: bool) -> Res<Model> {
        let raw: Value = self.model_json(slug, version, internal)?;
        // null 로 적힌 칸은 없는 칸으로 읽는다
        serde_json::from_value(lift_screen_as_is(feedev_core::review::drop_nulls(raw))).map_err(|err| format!("설계 원본의 형식이 맞지 않습니다: {err}"))
    }
    pub fn session(&self, slug: &str, id: &str) -> Res<Session> {
        self.get(&format!("/p/{slug}/api/sessions/{id}"))
    }
    pub fn create_session(&self, slug: &str, body: &NewSession) -> Res<Session> {
        self.send("POST", &format!("/p/{slug}/api/sessions"), body)
    }
    pub fn add_comment(&self, slug: &str, session: &str, body: &CommentInput) -> Res<Comment> {
        self.send("POST", &format!("/p/{slug}/api/sessions/{session}/comments"), body)
    }
    pub fn update_comment(&self, slug: &str, session: &str, comment: &str, body: &CommentInput) -> Res<Comment> {
        self.send("PATCH", &format!("/p/{slug}/api/sessions/{session}/comments/{comment}"), body)
    }
    pub fn delete_comment(&self, slug: &str, session: &str, comment: &str) -> Res<Value> {
        read(self.req("DELETE", &format!("/p/{slug}/api/sessions/{session}/comments/{comment}")).call())
    }
    /// `share` · `unshare` · `discard`
    pub fn session_action(&self, slug: &str, session: &str, action: &str, reason: &str) -> Res<Session> {
        self.send("POST", &format!("/p/{slug}/api/sessions/{session}/{action}"), &serde_json::json!({ "reason": reason }))
    }
    pub fn choose_meeting_session(&self, slug: &str, session: &str) -> Res<Value> {
        self.send("POST", &format!("/p/{slug}/api/meeting-session"), &serde_json::json!({ "sessionId": session }))
    }
}

/// 실행 기록 목록을 한 건씩 읽는다(모양이 틀린 기록은 건너뛴다)
fn runs_of(raw: Vec<Value>) -> Vec<AgentRun> {
    raw.into_iter().filter_map(|v| serde_json::from_value::<AgentRun>(v).ok()).collect()
}

/// 서버가 실행 기록에 남기는 에이전트의 마지막 답의 길이(서버 runs.rs 의 SUMMARY_MAX 와 같다)
pub const SUMMARY_LIMIT: usize = 8_000;

/// 에이전트가 마지막에 남긴 답을 실행 기록(`FinishAgentRun.summary`)에 실을 꼴로 다듬는다: 앞뒤 빈칸을 떼고 서버가 받는 길이까지
pub fn run_summary(answer: &str) -> String {
    answer.trim().chars().take(SUMMARY_LIMIT).collect()
}

/// 도는 중이라는 소식의 본문: 끝내지 않고 갱신한 때와 로그 끝만 남긴다
fn progress_body(log_tail: &str) -> FinishAgentRun {
    FinishAgentRun { status: "running".into(), log_tail: log_tail.to_string(), ..Default::default() }
}

// ---- 앱을 끝낼 때 마치지 않은 실행 기록 ----------------------------------------------

/// 앱을 끝내며 '멈춤'으로 마친 실행 기록에 남기는 글
pub const QUIT_SUMMARY: &str = "앱을 끝내 멈춤(검사하지 않음)";
/// 앱을 끝낼 때 실행 기록을 마치려고 기다리는 시간. 서버가 답하지 않아도 앱이 닫히는 것을 오래 붙잡지 않는다
pub const QUIT_WAIT: Duration = Duration::from_secs(3);
/// 앱을 끝내는 중이라 실행 기록을 보내지 않았을 때의 글
const QUITTING_ERROR: &str = "앱을 끝내는 중이라 실행 기록을 보내지 않았습니다";

/// 앱을 끝내며 '멈춤'으로 마칠 때 보내는 본문. 서버는 마칠 때 받은 걸린 시간 · 로그 끝으로 바꾸므로(비워 보내면 앞서 남긴 도는 중 로그가 지워진다) 아는 것을 싣는다
fn quit_body(why: &str, duration_ms: i64, log_tail: &str) -> FinishAgentRun {
    FinishAgentRun { status: "stopped".into(), duration_ms, check_summary: why.to_string(), log_tail: log_tail.to_string(), ..Default::default() }
}

/// 서버에 만든 뒤 아직 마치지 않은 실행 기록 하나
struct OpenRun {
    api: Api,
    slug: String,
    id: String,
    /// 기록을 만든 때(앱을 끝내며 마칠 때 걸린 시간으로 보낸다)
    started: std::time::Instant,
    /// 마지막으로 보낸 도는 중 소식의 로그 끝(앱을 끝내며 마칠 때 함께 보낸다)
    tail: String,
}

/// 서버에 만든 뒤 아직 마치지 않은 실행 기록(설계 작업 · 구현). 앱을 끝낼 때 남은 기록을 '멈춤'으로 마친다.
/// 그러지 않으면 기록이 '진행 중'으로 남았다가 15분 뒤 '끊김'으로 보인다
pub struct OpenRuns {
    /// (앱을 끝내는 중인지, 마치지 않은 기록)
    inner: std::sync::Mutex<(bool, Vec<OpenRun>)>,
}

/// 앱을 끝내며 꺼낸, 마치지 않은 실행 기록
pub struct UnfinishedRuns(Vec<OpenRun>);

impl OpenRuns {
    pub const fn new() -> Self {
        Self { inner: std::sync::Mutex::new((false, Vec::new())) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (bool, Vec<OpenRun>)> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn quitting(&self) -> bool {
        self.lock().0
    }

    /// 만든 기록을 적는다. 앱을 끝내는 중이면 적지 않고 거짓이다(부르는 쪽이 그 기록을 바로 마친다)
    fn opened(&self, api: &Api, slug: &str, id: &str) -> bool {
        let mut open = self.lock();
        if open.0 {
            return false;
        }
        if !open.1.iter().any(|r| r.id == id) {
            open.1.push(OpenRun { api: api.clone(), slug: slug.to_string(), id: id.to_string(), started: std::time::Instant::now(), tail: String::new() });
        }
        true
    }

    /// 도는 중 소식으로 보낸 로그 끝을 적어 둔다(빈 글이면 앞의 것을 둔다)
    fn progressed(&self, id: &str, tail: &str) {
        if tail.trim().is_empty() {
            return;
        }
        if let Some(run) = self.lock().1.iter_mut().find(|r| r.id == id) {
            run.tail = tail.to_string();
        }
    }

    /// 마친(마치려고 보낸) 기록을 뺀다
    fn forget(&self, id: &str) {
        self.lock().1.retain(|r| r.id != id);
    }

    /// 앱을 끝낸다: 앞으로 실행 기록을 보내지 않게 하고(끝나는 도구가 '실패' 따위로 덮지 않게), 마치지 않은 기록을 꺼낸다
    pub fn close(&self) -> UnfinishedRuns {
        let mut open = self.lock();
        open.0 = true;
        UnfinishedRuns(std::mem::take(&mut open.1))
    }

    #[cfg(test)]
    fn contains(&self, id: &str) -> bool {
        self.lock().1.iter().any(|r| r.id == id)
    }

    #[cfg(test)]
    fn tail_of(&self, id: &str) -> Option<String> {
        self.lock().1.iter().find(|r| r.id == id).map(|r| r.tail.clone())
    }
}

impl UnfinishedRuns {
    /// '멈춤'(`why`)으로 마친다. 기록마다 따로 보내고 `wait` 까지만 기다린다. 마치려고 보낸 기록 수.
    /// 걸린 시간(기록을 만든 때부터)과 마지막 도는 중 로그 끝을 함께 보낸다
    pub fn finish(self, why: &str, wait: Duration) -> usize {
        let count = self.0.len();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        for OpenRun { api, slug, id, started, tail } in self.0 {
            let (tx, why) = (tx.clone(), why.to_string());
            std::thread::spawn(move || {
                let body = quit_body(&why, started.elapsed().as_millis() as i64, &tail);
                let _ = api.send::<Value>("PATCH", &format!("/api/projects/{slug}/runs/{id}"), &body);
                let _ = tx.send(());
            });
        }
        drop(tx);
        let deadline = std::time::Instant::now() + wait;
        for _ in 0..count {
            if rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).is_err() {
                break;
            }
        }
        count
    }
}

/// 서버에 만든 뒤 아직 마치지 않은 실행 기록(앱 전체에 하나)
static OPEN_RUNS: OpenRuns = OpenRuns::new();

/// 앱을 끝낼 때: 앞으로 실행 기록을 보내지 않게 하고, 마치지 않은 기록을 꺼낸다. 도는 도구를 끝낸 뒤 `UnfinishedRuns::finish` 로 '멈춤'으로 마친다
pub fn close_open_runs() -> UnfinishedRuns {
    OPEN_RUNS.close()
}

fn viewer_can_comment(raw: &Value) -> bool {
    raw.pointer("/viewer/canComment").and_then(Value::as_bool).unwrap_or(true)
}

/// 화면의 기존 코드 경로는 새 초안부터 `internal.asIsSource` 에 있다(내부용 보기에만 내려온다).
/// 맨 위 `asIsSource` 가 비었으면 그 값으로 채워, 예전 원본과 같은 칸(`Screen::as_is_source`)으로 읽는다. 회의용 보기에는 둘 다 없다
fn lift_screen_as_is(mut model: Value) -> Value {
    if let Some(screens) = model.get_mut("screens").and_then(Value::as_array_mut) {
        for screen in screens.iter_mut().filter_map(Value::as_object_mut) {
            let top_empty = screen.get("asIsSource").and_then(Value::as_str).is_none_or(|s| s.trim().is_empty());
            let inner = screen.get("internal").and_then(|i| i.get("asIsSource")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            if top_empty && let Some(source) = inner {
                screen.insert("asIsSource".into(), Value::String(source));
            }
        }
    }
    model
}

/// 주소의 값으로 넣을 글자를 바꾼다
pub fn encode(value: &str) -> String {
    value.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finishing_a_run_carries_the_last_answer_and_reading_keeps_it() {
        // 마지막 답은 구조체 칸(summary) 하나로 보낸다. 앞뒤 빈칸은 떼고 서버가 받는 길이까지만 싣는다
        let body = FinishAgentRun { status: "stopped".into(), log_tail: "끝 줄".into(), summary: run_summary("  한 일: 화면 2개 수정  "), ..Default::default() };
        let sent = serde_json::to_value(&body).unwrap();
        assert_eq!((sent["status"].as_str(), sent["logTail"].as_str(), sent["summary"].as_str()), (Some("stopped"), Some("끝 줄"), Some("한 일: 화면 2개 수정")));
        assert_eq!(run_summary(&"가".repeat(SUMMARY_LIMIT + 5)).chars().count(), SUMMARY_LIMIT);
        assert_eq!(run_summary("  \n "), "");
        // 목록은 마지막 답과 승인을 AgentRun 칸으로 읽는다. 모양이 틀린 기록 한 건은 건너뛰고 나머지는 읽는다
        let raw = vec![
            serde_json::json!({ "id": "r1", "kind": "feedback", "agentId": "claude", "prompt": "p", "status": "interrupted", "userName": "김", "createdAt": "2026-11-29T00:00:00Z", "summary": "확인하지 못한 것: 모바일",
                "approval": { "approvedBy": "김담당", "approvedAt": "2026-11-29T00:00:00+00:00", "provider": "anthropic", "external": true, "text": "확인 창에서 승인" } }),
            serde_json::json!({ "id": "broken" }),
            // 서버가 마지막 답·승인을 아직 돌려주지 않아도 읽는다
            serde_json::json!({ "id": "r2", "kind": "fix", "agentId": "codex", "prompt": "p", "status": "running", "userName": "", "createdAt": "x" }),
        ];
        let runs = runs_of(raw);
        assert_eq!(runs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["r1", "r2"]);
        assert_eq!((runs[0].status.as_str(), runs[0].summary.as_str()), ("interrupted", "확인하지 못한 것: 모바일"));
        let approval = runs[0].approval.as_ref().expect("승인 기록");
        assert_eq!((approval.approved_by.as_str(), approval.provider.as_str(), approval.external), ("김담당", "anthropic", true));
        assert_eq!((runs[1].summary.as_str(), runs[1].approval.is_none()), ("", true));
    }

    #[test]
    fn errors_without_a_reason_still_say_what_to_do() {
        // 본문 한도를 넘은 요청은 서버가 영어 한 줄(length limit exceeded)만 돌려준다
        assert!(status_message(413).starts_with("보낸 내용이 서버가 한 번에 받는 크기를 넘었습니다(413)"));
        assert_eq!(status_message(502), "요청을 처리하지 못했습니다(502)");
    }

    #[test]
    fn a_long_run_reports_progress_without_finishing() {
        // 도는 중 소식은 끝낸 것처럼 보내지 않는다: 상태 running 과 로그 끝만(검사·바뀐 파일·마지막 답은 끝날 때 보낸다)
        let sent = serde_json::to_value(progress_body("12분째 · 화면 2개 고침")).unwrap();
        assert_eq!((sent["status"].as_str(), sent["logTail"].as_str()), (Some("running"), Some("12분째 · 화면 2개 고침")));
        assert_eq!((sent["summary"].as_str(), sent["checkPassed"].is_null(), sent["changedFiles"].as_array().map(Vec::len)), (Some(""), true, Some(0)));
    }

    #[test]
    fn comment_permission_comes_from_the_server_viewer() {
        let state = |viewer: Value| serde_json::json!({ "versions": [], "sessions": [], "meeting": false, "team": true, "viewer": viewer, "meetingSession": null });
        assert!(!viewer_can_comment(&state(serde_json::json!({ "role": "member", "name": "고객", "login": "c@x", "canComment": false }))));
        assert!(viewer_can_comment(&state(serde_json::json!({ "role": "owner", "name": "담당", "login": "o@x", "canComment": true }))));
        // 예전 서버는 알리지 않는다: 있다고 본다(프로젝트 권한으로 다시 거른다)
        assert!(viewer_can_comment(&state(serde_json::json!({ "role": "member", "name": null, "login": null }))));
        // 상태 자체는 그대로 읽힌다(모르는 칸은 버린다)
        let parsed: ReviewState = serde_json::from_value(state(serde_json::json!({ "role": "owner", "name": "담당", "login": "o@x", "canComment": true }))).unwrap();
        assert_eq!(parsed.viewer.role, "owner");
    }

    #[test]
    fn screen_as_is_paths_are_read_from_the_internal_block() {
        let raw = serde_json::json!({ "screens": [
            { "id": "UI-AN-010", "internal": { "asIsSource": "src/main/resources/templates/order-list.html", "key": "k" } },
            { "id": "UI-AN-020", "asIsSource": "templates/old.html", "internal": { "asIsSource": "templates/new.html" } },
            { "id": "UI-AN-030", "asIsSource": "" },
            { "id": "UI-AN-040", "internal": { "asIsSource": "   " } }
        ] });
        let model: Model = serde_json::from_value(lift_screen_as_is(raw)).unwrap();
        let sources: Vec<&str> = model.screens.iter().map(|s| s.as_is_source.as_str()).collect();
        // 새 초안은 internal 에서 읽고, 예전 원본(맨 위 칸)은 그대로 둔다. 비어 있으면 비운 채로 둔다
        assert_eq!(sources, ["src/main/resources/templates/order-list.html", "templates/old.html", "", ""]);
        // 회의용 보기(서버가 internal 과 asIsSource 를 모두 뺀 원본)에는 경로가 생기지 않는다
        let meeting: Model = serde_json::from_value(lift_screen_as_is(serde_json::json!({ "screens": [{ "id": "UI-AN-010" }] }))).unwrap();
        assert!(meeting.screens[0].as_is_source.is_empty());
    }

    /// 이 컴퓨터에만 여는 가짜 서버(연결을 이어 쓴다). `big_path` 로 온 요청에는 본문을 다 읽지 않고 413으로 답한 뒤,
    /// 읽지 않은 본문을 남긴 채 연결을 닫는다(그러면 그 연결은 끊김(RST)으로 닫힌다. 실제 서버가 본문 한도를 넘은 요청에 하는 일).
    /// 받은 요청의 첫 줄을 `seen` 으로 알린다
    fn keep_alive_server(big_path: &'static str, seen: std::sync::mpsc::Sender<String>) -> u16 {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let seen = seen.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut out = stream;
                    loop {
                        let (mut first, mut len) = (String::new(), 0usize);
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            if line == "\r\n" {
                                break;
                            }
                            if first.is_empty() {
                                first = line.trim().to_string();
                            }
                            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let _ = seen.send(first.clone());
                        if first.contains(big_path) {
                            let body = r#"{"error":"보낼 분석 결과가 너무 큽니다(최대 16MB). 하위 폴더로 나눠 분석하십시오."}"#;
                            let _ = write!(out, "HTTP/1.1 413 Payload Too Large\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                            let _ = out.flush();
                            std::thread::sleep(Duration::from_millis(200));
                            return;
                        }
                        let mut body = vec![0u8; len];
                        if reader.read_exact(&mut body).is_err() {
                            return;
                        }
                        let reply = if first.starts_with("POST /api/auth/login") {
                            r#"{"token":"t","user":{"id":"u","email":"dev@int.example","name":"개발자","systemAdmin":false,"active":true}}"#.to_string()
                        } else if first.starts_with("GET /api/projects/p/equivalence") {
                            r#"{"version":"v0.2","total":5,"same":3,"different":1,"errors":0,"lastCheckedAt":"2026-11-30T01:00:00Z","items":[{"interfaceId":"IF-AN-01","method":"GET","path":"/api/orders","verdict":"different","asIsStatus":200,"toBeStatus":200,"diffSummary":"total 값이 다름","checkedAt":"2026-11-30T01:00:00Z"}]}"#.to_string()
                        } else {
                            "{}".to_string()
                        };
                        if write!(out, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{reply}", reply.len()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        port
    }

    #[test]
    fn a_request_after_a_413_does_not_reuse_the_connection_the_server_dropped() {
        let (tx, seen) = std::sync::mpsc::channel();
        let port = keep_alive_server("/api/projects/p/analysis", tx);
        let (api, _) = login(&format!("http://127.0.0.1:{port}"), "dev@int.example", "pw").unwrap();
        // 본문 한도를 넘은 요청: 서버 문구를 그대로 보인다
        let big = serde_json::json!({ "report": "가".repeat(20_000) });
        let err = api.send::<Value>("POST", "/api/projects/p/analysis", &big).unwrap_err();
        assert!(err.starts_with("보낼 분석 결과가 너무 큽니다"), "{err}");
        // 서버가 그 연결을 끊은 뒤에 보내는 다음 요청은 새 연결로 간다('서버에 붙지 못했습니다'로 한 번 거짓 실패하지 않는다)
        std::thread::sleep(Duration::from_millis(700));
        let next = api.send::<Value>("POST", "/api/projects/p/runs", &serde_json::json!({ "kind": "code-task" }));
        assert!(next.is_ok(), "{next:?}");
        let got: Vec<String> = seen.try_iter().collect();
        assert!(got.iter().any(|l| l.starts_with("POST /api/projects/p/runs")), "{got:?}");
    }

    #[test]
    fn the_equivalence_summary_is_read_from_the_server() {
        let (tx, seen) = std::sync::mpsc::channel();
        let port = keep_alive_server("/never", tx);
        let (api, _) = login(&format!("http://127.0.0.1:{port}"), "dev@int.example", "pw").unwrap();
        let s = api.equivalence("p").unwrap();
        assert_eq!((s.version.as_str(), s.total, s.same, s.different, s.errors), ("v0.2", 5, 3, 1, 0));
        assert_eq!((s.items[0].interface_id.as_str(), s.items[0].verdict.as_str(), s.items[0].as_is_status, s.items[0].diff_summary.as_str()), ("IF-AN-01", "different", Some(200), "total 값이 다름"));
        assert!(seen.try_iter().any(|l| l == "GET /api/projects/p/equivalence HTTP/1.1"));
    }

    /// 이 컴퓨터에만 여는 가짜 서버: 로그인과 실행 기록 만들기(프로젝트 q)에 답하고, 받은 다른 요청(첫 줄과 본문)을 알린다
    fn recording_server() -> (String, std::sync::mpsc::Receiver<String>) {
        recording_server_with(|| {})
    }

    /// `recording_server` 와 같되, 실행 기록 만들기에 답하기 직전에 `on_create` 를 부른다(그 사이에 일어나는 일을 흉내 낸다)
    fn recording_server_with(on_create: fn()) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let (mut first, mut len) = (String::new(), 0usize);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            first = line.trim().to_string();
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = reader.read_exact(&mut body);
                    let reply = if first.starts_with("POST /api/auth/login") {
                        r#"{"token":"t","user":{"id":"u","email":"dev@int.example","name":"개발자","systemAdmin":false,"active":true}}"#.to_string()
                    } else if first.starts_with("POST /api/projects/q/runs ") {
                        on_create();
                        r#"{"id":"run-open-1","kind":"instruction","agentId":"claude","prompt":"p","status":"running","userName":"개발자","createdAt":"2026-11-30T00:00:00Z"}"#.to_string()
                    } else {
                        let _ = tx.send(format!("{first} {}", String::from_utf8_lossy(&body)));
                        "{}".to_string()
                    };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), rx)
    }

    /// 읽을 때 받은 지문을 저장할 때 돌려보내야 서버가 그 사이 바뀐 파일을 덮지 않는다. 지문을 모르는 예전 서버와도 그대로 주고받는다
    #[test]
    fn a_design_file_is_written_with_the_revision_it_was_read_at() {
        let (server, rx) = recording_server();
        let (api, _) = login(&server, "dev@int.example", "pw").unwrap();
        let body = WriteDesignSourceFile { path: "design/model.json".into(), content: "{}".into() };
        for (revision, want) in [(Some("abc"), serde_json::json!({ "path": "design/model.json", "content": "{}", "expectedRevision": "abc" })), (None, serde_json::json!({ "path": "design/model.json", "content": "{}" }))] {
            let _ = api.write_design_file("p", &body, revision);
            let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(got.starts_with("PUT /api/projects/p/design/file "), "{got}");
            assert_eq!(serde_json::from_str::<Value>(&got[got.find('{').unwrap()..]).unwrap(), want);
        }
        let read = |reply: Value| serde_json::from_value::<DesignSourceSnapshot>(reply).unwrap();
        let old = serde_json::json!({ "version": "work", "path": "design/model.json", "content": "{}", "writable": true });
        assert_eq!((read(old.clone()).revision, read(old.clone()).file.content.as_str()), (None, "{}"));
        let mut new = old;
        new["revision"] = "abc".into();
        assert_eq!(read(new).revision.as_deref(), Some("abc"));
    }

    /// 앱을 끝낼 때 마치지 않은 실행 기록을 '멈춤'으로 마치고, 그 뒤로는 실행 기록을 보내지 않는다(끝나는 도구가 '실패'로 덮지 않게)
    #[test]
    fn quitting_finishes_unfinished_runs_as_stopped_and_sends_nothing_after() {
        static BOOK: OpenRuns = OpenRuns::new();
        let (server, rx) = recording_server();
        let (api, _) = login(&server, "dev@int.example", "pw").unwrap();
        assert!(BOOK.opened(&api, "p", "r1") && BOOK.opened(&api, "p", "r2") && BOOK.opened(&api, "p", "r1"));
        // 도는 중 소식으로 보낸 로그 끝은 마칠 때 함께 보낸다(빈 소식은 앞의 것을 지우지 않는다)
        BOOK.progressed("r1", "에이전트: model.json 고치는 중");
        BOOK.progressed("r1", "  ");
        // 마친 기록은 빠진다
        BOOK.forget("r2");
        std::thread::sleep(Duration::from_millis(30));
        let open = BOOK.close();
        assert!(BOOK.quitting());
        // 끝내는 중에 만든 기록은 적지 않는다(부르는 쪽이 바로 마친다)
        assert!(!BOOK.opened(&api, "p", "r3"));
        assert!(!BOOK.contains("r3"));
        assert_eq!(open.finish(QUIT_SUMMARY, Duration::from_secs(5)), 1);
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("마치지 않은 기록을 마쳐야 함");
        assert!(got.starts_with("PATCH /api/projects/p/runs/r1 "), "{got}");
        // 서버는 마칠 때 받은 걸린 시간 · 로그 끝으로 바꾼다: 0초 · 빈 로그로 덮지 않는다
        let sent: Value = serde_json::from_str(&got[got.find('{').unwrap()..]).unwrap();
        assert_eq!((sent["status"].as_str(), sent["checkSummary"].as_str(), sent["logTail"].as_str()), (Some("stopped"), Some(QUIT_SUMMARY), Some("에이전트: model.json 고치는 중")), "{got}");
        assert!(sent["durationMs"].as_i64().is_some_and(|ms| ms >= 30), "{got}");
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "마친 기록과 끝내는 중에 만든 기록은 보내지 않는다");
        assert_eq!(BOOK.close().finish(QUIT_SUMMARY, Duration::from_secs(1)), 0);
        // 서버가 답하지 않아도 앱이 닫히는 것을 오래 붙잡지 않는다
        static SILENT: OpenRuns = OpenRuns::new();
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hung = Api { server: format!("http://127.0.0.1:{}", silent.local_addr().unwrap().port()).into(), token: "t".into(), agent: Pool::new(agent()) };
        SILENT.opened(&hung, "p", "r9");
        let begun = std::time::Instant::now();
        assert_eq!(SILENT.close().finish(QUIT_SUMMARY, Duration::from_millis(300)), 1);
        assert!(begun.elapsed() < Duration::from_secs(2), "{:?}", begun.elapsed());
        drop(silent);
    }

    /// 만든 실행 기록은 마칠 때까지 '앱을 끝낼 때 마칠 것'에 적히고, 마치면 빠진다(도는 중 소식은 마친 것이 아니다)
    #[test]
    fn a_created_run_is_kept_for_quitting_until_it_is_finished() {
        let (server, _rx) = recording_server();
        let (api, _) = login(&server, "dev@int.example", "pw").unwrap();
        let body = CreateAgentRun { kind: "instruction".into(), session_id: String::new(), agent_id: "claude".into(), model: String::new(), branch: String::new(), prompt: "p".into(), approval: None };
        let run = api.create_run("q", &body).unwrap();
        assert_eq!(run.id, "run-open-1");
        assert!(OPEN_RUNS.contains("run-open-1"));
        let _ = api.run_progress("q", "run-open-1", "도는 중");
        assert!(OPEN_RUNS.contains("run-open-1"), "도는 중 소식은 마친 것이 아니다");
        assert_eq!(OPEN_RUNS.tail_of("run-open-1").as_deref(), Some("도는 중"), "앱을 끝내며 마칠 때 보낼 로그 끝");
        // 구현 화면의 도는 중 소식(finish_run 에 running)도 같다
        let _ = api.finish_run("q", "run-open-1", &FinishAgentRun { status: "running".into(), log_tail: "검증 명령 도는 중".into(), ..Default::default() });
        assert_eq!(OPEN_RUNS.tail_of("run-open-1").as_deref(), Some("검증 명령 도는 중"));
        let _ = api.finish_run("q", "run-open-1", &FinishAgentRun { status: "succeeded".into(), ..Default::default() });
        assert!(!OPEN_RUNS.contains("run-open-1"));
    }

    /// 실행 기록을 만드는 사이에 앱을 끝내기 시작했으면(앱을 끝낼 때 마칠 목록은 이미 꺼냄) 그 기록은 바로 '멈춤'으로 마친다('진행 중'으로 남았다가 '끊김'이 되지 않게)
    #[test]
    fn a_run_created_while_quitting_is_finished_as_stopped_at_once() {
        static BOOK: OpenRuns = OpenRuns::new();
        // 서버가 기록을 만들어 답하기 직전에 앱을 끝내기 시작한다
        let (server, rx) = recording_server_with(|| {
            let _ = BOOK.close();
        });
        let (api, _) = login(&server, "dev@int.example", "pw").unwrap();
        let body = CreateAgentRun { kind: "instruction".into(), session_id: String::new(), agent_id: "claude".into(), model: String::new(), branch: String::new(), prompt: "p".into(), approval: None };
        assert_eq!(api.create_run_in(&BOOK, "q", &body).err().as_deref(), Some(QUITTING_ERROR));
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("만든 기록을 바로 마쳐야 함");
        assert!(got.starts_with("PATCH /api/projects/q/runs/run-open-1 ") && got.contains(r#""status":"stopped""#) && got.contains(QUIT_SUMMARY), "{got}");
        assert!(!BOOK.contains("run-open-1"));
        // 끝내기 시작한 뒤에는 새로 만들지 않는다
        assert_eq!(api.create_run_in(&BOOK, "q", &body).err().as_deref(), Some(QUITTING_ERROR));
    }

    #[test]
    fn plain_http_only_to_this_computer() {
        assert_eq!(clean_server(" http://127.0.0.1:4320/ ").unwrap(), "http://127.0.0.1:4320");
        assert!(clean_server("https://feedev.example.com").is_ok());
        assert!(clean_server("http://feedev.example.com").is_err());
        assert!(clean_server("http://127.0.0.1.evil.example").is_err());
        assert!(clean_server("https://user@evil.example").is_err());
        assert!(clean_server("feedev.example.com").is_err());
    }
}
