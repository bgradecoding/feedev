//! 서버와 주고받기. 요청은 기다리는 동안 화면이 멈추지 않게 뒤쪽 실행기에서 부른다(`ui::run`).

use std::{sync::Arc, time::Duration};

use feedev_core::{
    AddProjectRepo, AgentRun, AnalysisReportRecord, ApplyDraftRequest, CheckResult, CheckoutRequest, CreateAgentRun, CreateDesignPr, CreateDesignReview, CreateGitConnection, CreateGitHost,
    CreateProject, CreateTestRun, CreateUser, DesignReviewRecord, DesignStatus, DiffAndTasksResponse, FigureReport, FileEntry, FinishAgentRun, GenerateTasksRequest, GitHost, ImplTaskRecord,
    InboxItem, LoginRequest, LoginResponse, Me, Member, ProjectDetail, ProjectGit, ProjectRepo, ProjectSummary, Publication, RemoteRepoSummary, RepoBundle, RepoTreeEntry, Responses, Role,
    RotateGitToken, RunAnalysisRequest, RunTraceRequest, SetMember, SetupRequest, SubmitWorkPr, TestRunRecord, Ticket, UpdateImplTask, UpdateProject, UpdateUser, User, WorkSubmission,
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
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

pub type Res<T> = Result<T, String>;

#[derive(Clone)]
pub struct Api {
    /// `http://127.0.0.1:4320` 처럼 끝에 빗금이 없는 서버 주소
    pub server: Arc<str>,
    token: Arc<str>,
    agent: ureq::Agent,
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
    match err {
        ureq::Error::Status(code, res) => res.into_json::<Value>().ok().and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| format!("요청을 처리하지 못했습니다({code})")),
        ureq::Error::Transport(_) => "서버에 붙지 못했습니다. 서버 주소와 연결을 확인하십시오".into(),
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
    Ok((Api { server: server.into(), token: res.token.into(), agent }, res.user))
}

/// 처음 설정: 계정이 하나도 없는 이 컴퓨터의 서버에 첫 관리자 계정을 만들고 로그인한다
pub fn setup(server: &str, body: &SetupRequest) -> Res<(Api, User)> {
    let server = clean_server(server)?;
    let agent = agent();
    let res: LoginResponse = read(agent.post(&format!("{server}/api/setup")).send_json(body))?;
    Ok((Api { server: server.into(), token: res.token.into(), agent }, res.user))
}

impl Api {
    /// 이 컴퓨터에서 도는 서버에 붙어 있는지(서버의 폴더를 이 컴퓨터에서 고를 수 있다)
    pub fn is_local(&self) -> bool {
        self.server.starts_with("http://127.0.0.1") || self.server.starts_with("http://localhost")
    }

    fn req(&self, method: &str, path: &str) -> ureq::Request {
        self.agent.request(method, &format!("{}{path}", self.server)).set("authorization", &format!("Bearer {}", self.token))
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
    pub fn submit_work_pr(&self, slug: &str, body: &SubmitWorkPr) -> Res<WorkSubmission> {
        read(self.req("POST", &format!("/api/projects/{slug}/design/submit-pr")).timeout(Duration::from_secs(300)).send_json(body))
    }
    #[allow(dead_code)]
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
    pub fn runs(&self, slug: &str) -> Res<Vec<AgentRun>> {
        self.get(&format!("/api/projects/{slug}/runs"))
    }
    pub fn create_run(&self, slug: &str, body: &CreateAgentRun) -> Res<AgentRun> {
        self.send("POST", &format!("/api/projects/{slug}/runs"), body)
    }
    pub fn finish_run(&self, slug: &str, id: &str, body: &FinishAgentRun) -> Res<AgentRun> {
        self.send("PATCH", &format!("/api/projects/{slug}/runs/{id}"), body)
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
    pub fn create_test_run(&self, slug: &str, body: &CreateTestRun) -> Res<TestRunRecord> {
        self.send("POST", &format!("/api/projects/{slug}/test-runs"), body)
    }
    pub fn version_infra(&self, slug: &str, version: &str) -> Res<InfraBundle> {
        self.get(&format!("/api/projects/{slug}/versions/{}/infra", encode(version)))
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
    pub fn model_json(&self, slug: &str, version: &str, internal: bool) -> Res<Value> {
        self.get(&format!("/p/{slug}/api/versions/{}/model?view={}", encode(version), if internal { "internal" } else { "external" }))
    }
    pub fn internal_model_json(&self, slug: &str, version: &str) -> Res<Value> {
        self.get(&format!("/api/projects/{slug}/versions/{}/model", encode(version)))
    }
    pub fn model(&self, slug: &str, version: &str, internal: bool) -> Res<Model> {
        let raw: Value = self.model_json(slug, version, internal)?;
        // null 로 적힌 칸은 없는 칸으로 읽는다
        serde_json::from_value(feedev_core::review::drop_nulls(raw)).map_err(|err| format!("설계 원본의 형식이 맞지 않습니다: {err}"))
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

/// 주소의 값으로 넣을 글자를 바꾼다
pub fn encode(value: &str) -> String {
    value.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
